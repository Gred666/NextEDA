//! The system calls a module can make: WASI preview 1, the set that Rust, C, Go, TinyGo and Zig
//! compile to. All of it is linked, since a module does not start with an import missing; what a
//! plugin has no use for answers with an error.
//!
//! Folders come with no links: none is followed and none can be made, so the names in a path say
//! where it leads. Every call costs fuel, and so does every byte moved, or a loop of calls would
//! run for free.

use anyhow::{Context, Result as Anyhow};
use std::fmt;
use std::fs::{self, File, Metadata, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use wasmtime::{AsContextMut, Caller, Error, Linker, StoreLimits, StoreLimitsBuilder, Trap};

const CALL_FUEL: u64 = 1_000;
const MAX_IOVS: u32 = 1024;
const MAX_OPEN: usize = 256;
const MAX_FILE_BYTES: u64 = 1024 * 1024 * 1024;
const MAX_TABLE_ELEMENTS: usize = 1_000_000;

const EACCES: i32 = 2;
const EBADF: i32 = 8;
const EEXIST: i32 = 20;
const EFAULT: i32 = 21;
const EFBIG: i32 = 22;
const EINVAL: i32 = 28;
const EIO: i32 = 29;
const EISDIR: i32 = 31;
const EMFILE: i32 = 33;
const ENOENT: i32 = 44;
const ENOSPC: i32 = 51;
const ENOTDIR: i32 = 54;
const ENOTEMPTY: i32 = 55;
const ENOTSUP: i32 = 58;
const EROFS: i32 = 69;
const ENOTCAPABLE: i32 = 76;

const CHARACTER_DEVICE: u8 = 2;
const DIRECTORY: u8 = 3;
const REGULAR_FILE: u8 = 4;

const RIGHT_READ: i64 = 1 << 1;
const RIGHT_WRITE: i64 = 1 << 6;

enum Fail {
    Errno(i32),
    Trap(Error),
}
type Answer<T = ()> = Result<T, Fail>;

impl From<io::Error> for Fail {
    fn from(err: io::Error) -> Self {
        use io::ErrorKind as K;
        Self::Errno(match err.kind() {
            K::NotFound => ENOENT,
            K::PermissionDenied => EACCES,
            K::AlreadyExists => EEXIST,
            K::NotADirectory => ENOTDIR,
            K::IsADirectory => EISDIR,
            K::DirectoryNotEmpty => ENOTEMPTY,
            K::InvalidInput => EINVAL,
            K::StorageFull => ENOSPC,
            _ => EIO,
        })
    }
}

fn errno<T>(code: i32) -> Answer<T> {
    Err(Fail::Errno(code))
}

#[derive(Debug)]
pub struct ProcExit(pub u32);

impl fmt::Display for ProcExit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "exit code {}", self.0)
    }
}
impl std::error::Error for ProcExit {}

struct Folder {
    path: PathBuf,
    /// Set for the folders given at the start: what the module knows them as.
    given_as: Option<String>,
    write: bool,
    /// What it held when the module began to list it.
    listing: Vec<(String, u8)>,
}

enum Handle {
    Stdin,
    Stdout,
    Stderr,
    Folder(Folder),
    File { file: File, append: bool },
}

pub struct State {
    pub limits: StoreLimits,
    fuel: u64,
    started: Instant,
    name: Vec<u8>,
    handles: Vec<Option<Handle>>,
}

impl State {
    pub fn new(
        name: &str,
        own: &Path,
        folders: &[(String, bool)],
        fuel: u64,
        max_memory: usize,
    ) -> Anyhow<Self> {
        let mut handles = vec![Handle::Stdin, Handle::Stdout, Handle::Stderr];
        let own = (own, &".".to_owned(), &false);
        let folders = folders
            .iter()
            .map(|(name, write)| (Path::new(name), name, write));
        for (path, given_as, write) in std::iter::once(own).chain(folders) {
            let path = verbatim(path);
            let meta =
                fs::symlink_metadata(&path).with_context(|| format!("open {}", path.display()))?;
            anyhow::ensure!(
                meta.is_dir() && !is_link(&meta),
                "{} is not a folder",
                path.display()
            );
            handles.push(Handle::Folder(Folder {
                path,
                given_as: Some(given_as.clone()),
                write: *write,
                listing: Vec::new(),
            }));
        }
        Ok(Self {
            limits: StoreLimitsBuilder::new()
                .memory_size(max_memory)
                .memories(1)
                .tables(8)
                .table_elements(MAX_TABLE_ELEMENTS)
                .instances(1)
                .build(),
            fuel,
            started: Instant::now(),
            name: [name.as_bytes(), b"\0"].concat(),
            handles: handles.into_iter().map(Some).collect(),
        })
    }

    fn handle(&mut self, fd: i32) -> Answer<&mut Handle> {
        let slot = usize::try_from(fd)
            .ok()
            .and_then(|fd| self.handles.get_mut(fd));
        slot.and_then(Option::as_mut).ok_or(Fail::Errno(EBADF))
    }

    fn folder(&mut self, fd: i32) -> Answer<&mut Folder> {
        match self.handle(fd)? {
            Handle::Folder(folder) => Ok(folder),
            _ => errno(ENOTDIR),
        }
    }

    fn file(&mut self, fd: i32) -> Answer<&mut File> {
        match self.handle(fd)? {
            Handle::File { file, .. } => Ok(file),
            Handle::Folder(_) => errno(EISDIR),
            _ => errno(ENOTSUP),
        }
    }

    /// To be asked before anything is opened or made.
    fn has_room(&self) -> bool {
        self.handles.iter().flatten().count() < MAX_OPEN
    }

    fn insert(&mut self, handle: Handle) -> u32 {
        let free = self.handles.iter().position(Option::is_none);
        let at = free.unwrap_or(self.handles.len());
        match free {
            Some(at) => self.handles[at] = Some(handle),
            None => self.handles.push(Some(handle)),
        }
        at as u32
    }

    /// Where `name` below folder `fd` is on this computer, and whether it may be changed there.
    fn locate(&mut self, fd: i32, name: &str) -> Answer<(PathBuf, bool)> {
        let folder = self.folder(fd)?;
        let (path, write) = (below(&folder.path, name)?, folder.write);
        // The last part too: a link is neither read through nor replaced.
        for step in path.ancestors().take_while(|p| *p != folder.path) {
            if fs::symlink_metadata(step).is_ok_and(|meta| is_link(&meta)) {
                return errno(ENOTCAPABLE);
            }
        }
        Ok((path, write))
    }

    fn locate_to_change(&mut self, fd: i32, name: &str) -> Answer<PathBuf> {
        let (path, write) = self.locate(fd, name)?;
        if !write {
            return errno(EROFS);
        }
        // The folder itself is not the plugin's to remove or rename.
        if path == self.folder(fd)?.path {
            return errno(EACCES);
        }
        Ok(path)
    }
}

/// `name` below `folder`, going by the names alone; never out of it.
fn below(folder: &Path, name: &str) -> Answer<PathBuf> {
    if name.is_empty() {
        return errno(ENOENT);
    }
    let mut parts: Vec<&str> = Vec::new();
    for part in name.split('/') {
        match part {
            "" | "." => {}
            ".." if parts.pop().is_none() => return errno(ENOTCAPABLE),
            ".." => {}
            // On Windows these name a drive, another folder or a hidden stream of a file.
            _ if part.contains(['\\', ':', '\0']) => return errno(EINVAL),
            _ => parts.push(part),
        }
    }
    if name.starts_with('/') {
        return errno(ENOTCAPABLE);
    }
    Ok(parts
        .iter()
        .fold(folder.to_path_buf(), |path, part| path.join(part)))
}

/// The form in which Windows takes every name literally (`CON`, `x.` and `.. ` are plain names).
fn verbatim(path: &Path) -> PathBuf {
    #[cfg(windows)]
    if let Some(text) = path.to_str().map(|t| t.replace('/', "\\"))
        && text.as_bytes().get(1..3) == Some(b":\\")
    {
        return PathBuf::from(format!(r"\\?\{}", text.trim_end_matches('\\')));
    }
    path.to_path_buf()
}

fn is_link(meta: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const REPARSE_POINT: u32 = 0x400;
        meta.file_attributes() & REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    meta.file_type().is_symlink()
}

fn kind_of(meta: &Metadata) -> u8 {
    match meta.is_dir() {
        true => DIRECTORY,
        false => REGULAR_FILE,
    }
}

fn nanos(since: Duration) -> u64 {
    u64::try_from(since.as_nanos()).unwrap_or(u64::MAX)
}

fn filestat(meta: &Metadata) -> [u8; 64] {
    let changed = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, nanos);
    let mut out = [0; 64];
    out[16] = kind_of(meta);
    out[24] = 1;
    out[32..40].copy_from_slice(&meta.len().to_le_bytes());
    for at in [40, 48, 56] {
        out[at..at + 8].copy_from_slice(&changed.to_le_bytes());
    }
    out
}

fn range(memory: &[u8], at: u32, len: u32) -> Answer<std::ops::Range<usize>> {
    let (at, len) = (at as usize, len as usize);
    match at.checked_add(len) {
        Some(end) if end <= memory.len() => Ok(at..end),
        _ => errno(EFAULT),
    }
}

fn put(memory: &mut [u8], at: u32, bytes: &[u8]) -> Answer {
    let len = u32::try_from(bytes.len()).map_err(|_| Fail::Errno(EFAULT))?;
    let to = range(memory, at, len)?;
    memory[to].copy_from_slice(bytes);
    Ok(())
}

fn get_u32(memory: &[u8], at: u32) -> Answer<u32> {
    let mut out = [0; 4];
    out.copy_from_slice(&memory[range(memory, at, 4)?]);
    Ok(u32::from_le_bytes(out))
}

fn get_u64(memory: &[u8], at: u32) -> Answer<u64> {
    let mut out = [0; 8];
    out.copy_from_slice(&memory[range(memory, at, 8)?]);
    Ok(u64::from_le_bytes(out))
}

fn get_name(memory: &[u8], at: u32, len: u32) -> Answer<String> {
    let bytes = memory[range(memory, at, len)?].to_vec();
    String::from_utf8(bytes).map_err(|_| Fail::Errno(EINVAL))
}

/// The buffers of one read or write, each inside the memory.
fn iovs(memory: &[u8], at: u32, count: u32) -> Answer<Vec<std::ops::Range<usize>>> {
    if count > MAX_IOVS {
        return errno(EINVAL);
    }
    range(memory, at, count * 8)?;
    let entry = |i: u32| {
        let at = at + i * 8;
        range(memory, get_u32(memory, at)?, get_u32(memory, at + 4)?)
    };
    (0..count).map(entry).collect()
}

type Call<'a> = Caller<'a, State>;

fn charge(caller: &mut Call<'_>, units: u64) -> Answer {
    let left = caller.get_fuel().map_err(Fail::Trap)?;
    let after = left.checked_sub(units);
    let spent = caller.set_fuel(after.unwrap_or(0));
    spent.map_err(Fail::Trap)?;
    after
        .map(|_| ())
        .ok_or_else(|| Fail::Trap(Trap::OutOfFuel.into()))
}

/// Runs `body` on the module's memory and what it has open, and turns its end into a WASI answer.
fn with<T>(
    caller: &mut Call<'_>,
    body: impl FnOnce(&mut [u8], &mut State) -> Answer<T>,
) -> Answer<T> {
    let memory = caller.get_export("memory").and_then(|e| e.into_memory());
    let memory = memory.ok_or(Fail::Errno(EFAULT))?;
    let (bytes, state) = memory.data_and_store_mut(caller.as_context_mut());
    body(bytes, state)
}

fn finish(answer: Answer) -> Result<i32, Error> {
    match answer {
        Ok(()) => Ok(0),
        Err(Fail::Errno(code)) => Ok(code),
        Err(Fail::Trap(err)) => Err(err),
    }
}

/// A call whose work does not depend on how much is moved.
fn simple(
    mut caller: Call<'_>,
    body: impl FnOnce(&mut [u8], &mut State) -> Answer,
) -> Result<i32, Error> {
    finish(charge(&mut caller, CALL_FUEL).and_then(|()| with(&mut caller, body)))
}

/// Read into, or write from, the module's buffers; at `offset`, or where the file stands.
fn transfer(
    mut caller: Call<'_>,
    (fd, at, count, moved): (i32, u32, u32, u32),
    offset: Option<u64>,
    writing: bool,
) -> Result<i32, Error> {
    let mut run = || {
        // Charge the call and per-iovec parsing cost up front so failing EFAULT/EINVAL loops
        // cannot allocate and scan 1024 iovecs per call without paying proportional fuel.
        charge(&mut caller, CALL_FUEL + u64::from(count.min(MAX_IOVS)) * 16)?;
        let (buffers, wanted) = with(&mut caller, |memory, _| {
            range(memory, moved, 4)?;
            let buffers = iovs(memory, at, count)?;
            let wanted: u64 = buffers.iter().map(|b| b.len() as u64).sum();
            // WASI `nread`/`nwritten` is `u32`; reject total lengths that would truncate.
            if u32::try_from(wanted).is_err() {
                return errno(EINVAL);
            }
            Ok((buffers, wanted))
        })?;
        // Before the work: what is not paid for is not done. A read is paid by what it brought.
        if writing && wanted > 0 {
            charge(&mut caller, wanted)?;
        }
        let (total, messages) = with(&mut caller, |memory, state| {
            let mut messages = 0;
            let total = match writing {
                true => write(state, fd, memory, &buffers, offset)?,
                false => read(state, fd, memory, &buffers, offset, &mut messages)?,
            };
            let moved_bytes = u32::try_from(total).map_err(|_| Fail::Errno(EINVAL))?;
            put(memory, moved, &moved_bytes.to_le_bytes())?;
            Ok((total, messages))
        })?;
        if messages > 0 {
            // One budget for each message from the host.
            let fuel = caller.data().fuel.saturating_mul(messages);
            return caller.set_fuel(fuel).map_err(Fail::Trap);
        }
        if !writing && total > 0 {
            charge(&mut caller, total as u64)?;
        }
        Ok(())
    };
    finish(run())
}

fn read(
    state: &mut State,
    fd: i32,
    memory: &mut [u8],
    buffers: &[std::ops::Range<usize>],
    offset: Option<u64>,
    messages: &mut u64,
) -> Answer<usize> {
    let retry = |err: &io::Error| err.kind() == io::ErrorKind::Interrupted;
    if matches!(state.handle(fd)?, Handle::Stdin) && offset.is_none() {
        // What has arrived, not all that would fit: the host waits for the answer to it.
        let Some(buffer) = buffers.iter().find(|b| !b.is_empty()) else {
            return Ok(0);
        };
        let buffer = &mut memory[buffer.clone()];
        let got = loop {
            match io::stdin().lock().read(buffer) {
                Err(err) if retry(&err) => {}
                other => break other?,
            }
        };
        *messages = buffer[..got].iter().filter(|b| **b == b'\n').count() as u64;
        return Ok(got);
    }
    let file = state.file(fd)?;
    at_offset(file, offset, |file| {
        let mut total = 0;
        for buffer in buffers {
            let got = loop {
                match file.read(&mut memory[buffer.clone()]) {
                    Err(err) if retry(&err) => {}
                    other => break other?,
                }
            };
            total += got;
            if got < buffer.len() {
                break;
            }
        }
        Ok(total)
    })
}

fn write(
    state: &mut State,
    fd: i32,
    memory: &[u8],
    buffers: &[std::ops::Range<usize>],
    offset: Option<u64>,
) -> Answer<usize> {
    let total = buffers.iter().map(|b| b.len()).sum();
    let all = |out: &mut dyn Write| -> Answer<usize> {
        for buffer in buffers {
            out.write_all(&memory[buffer.clone()])?;
        }
        out.flush()?;
        Ok(total)
    };
    match state.handle(fd)? {
        Handle::Stdout if offset.is_none() => all(&mut io::stdout().lock()),
        Handle::Stderr if offset.is_none() => all(&mut io::stderr().lock()),
        Handle::File { file, append } => {
            let append = *append && offset.is_none();
            at_offset(file, offset, |file| {
                let from = match append {
                    true => file.metadata()?.len(),
                    false => file.stream_position()?,
                };
                if from.saturating_add(total as u64) > MAX_FILE_BYTES {
                    return errno(EFBIG);
                }
                all(file)
            })
        }
        Handle::Folder(_) => errno(EISDIR),
        _ => errno(EBADF),
    }
}

/// `pread` and `pwrite` leave the file where it stood.
fn at_offset(
    file: &mut File,
    offset: Option<u64>,
    body: impl FnOnce(&mut File) -> Answer<usize>,
) -> Answer<usize> {
    let Some(offset) = offset else {
        return body(file);
    };
    let before = file.stream_position()?;
    file.seek(SeekFrom::Start(offset))?;
    let done = body(file);
    file.seek(SeekFrom::Start(before))?;
    done
}

/// `path_open`: what is asked for shows in the rights, as every libc sets them.
fn open(state: &mut State, fd: i32, name: &str, how: i32, rights: i64, flags: i32) -> Answer<u32> {
    const CREATE: i32 = 1;
    const FOLDER: i32 = 2;
    const NEW: i32 = 4;
    const EMPTY: i32 = 8;
    const APPEND: i32 = 1;
    if !state.has_room() {
        return errno(EMFILE);
    }
    let changes = rights & RIGHT_WRITE != 0 || how & (CREATE | NEW | EMPTY) != 0;
    let (path, write) = state.locate(fd, name)?;
    let found = fs::symlink_metadata(&path);
    if found.as_ref().is_ok_and(Metadata::is_dir) {
        if how & NEW != 0 {
            return errno(EEXIST);
        }
        return Ok(state.insert(Handle::Folder(Folder {
            path,
            given_as: None,
            write,
            listing: Vec::new(),
        })));
    }
    if let Ok(meta) = &found
        && !meta.is_file()
    {
        // A pipe or device would block or do something.
        return errno(EACCES);
    }
    if how & FOLDER != 0 {
        found?;
        return errno(ENOTDIR);
    }
    if changes && !write {
        return errno(EROFS);
    }
    let append = flags & APPEND != 0;
    let mut options = OpenOptions::new();
    options.read(rights & RIGHT_READ != 0 || !changes);
    options.write(changes && !append).append(changes && append);
    match how & NEW != 0 {
        true => options.create_new(true),
        false => options.create(how & CREATE != 0),
    };
    let file = options.open(&path)?;
    if how & EMPTY != 0 {
        file.set_len(0)?;
    }
    Ok(state.insert(Handle::File { file, append }))
}

fn list(state: &mut State, fd: i32, room: &mut [u8], from: u64) -> Answer<usize> {
    let folder = state.folder(fd)?;
    if from == 0 {
        folder.listing.clear();
        for entry in fs::read_dir(&folder.path)? {
            let entry = entry?;
            let meta = entry.metadata()?;
            // A name that is no text cannot be asked for, and a link not followed.
            if let Ok(name) = entry.file_name().into_string()
                && !is_link(&meta)
            {
                folder.listing.push((name, kind_of(&meta)));
            }
        }
        folder.listing.sort();
    }
    let mut used = 0;
    let from = usize::try_from(from).unwrap_or(usize::MAX);
    for (at, (name, kind)) in folder.listing.iter().enumerate().skip(from) {
        let mut entry = [0; 24];
        entry[..8].copy_from_slice(&(at as u64 + 1).to_le_bytes());
        entry[16..20].copy_from_slice(&(name.len() as u32).to_le_bytes());
        entry[20] = *kind;
        // The last entry is cut short when it does not fit; that is how a caller sees there is more.
        for byte in entry.iter().chain(name.as_bytes()) {
            if used == room.len() {
                return Ok(used);
            }
            room[used] = *byte;
            used += 1;
        }
    }
    Ok(used)
}

fn random(memory: &mut [u8], at: u32, len: u32) -> Answer {
    let to = range(memory, at, len)?;
    getrandom::fill(&mut memory[to]).map_err(|_| Fail::Errno(EIO))
}

fn clock(state: &State, id: i32) -> Answer<u64> {
    match id {
        0 => Ok(SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, nanos)),
        1..=3 => Ok(nanos(state.started.elapsed())),
        _ => errno(EINVAL),
    }
}

/// Sleep until the first timer, unless a file or stream is asked about: those are always ready.
fn poll(memory: &mut [u8], state: &State, from: u32, to: u32, count: u32, done: u32) -> Answer {
    const MAX_SUBSCRIPTIONS: u32 = 64;
    if count == 0 || count > MAX_SUBSCRIPTIONS {
        return errno(EINVAL);
    }
    let asked = memory[range(memory, from, count * 48)?].to_vec();
    range(memory, to, count * 32)?;
    let mut waits = Vec::new();
    for sub in asked.chunks_exact(48) {
        let wait = match sub[8] {
            0 => {
                let (id, until) = (get_u32(sub, 16)? as i32, get_u64(sub, 24)?);
                let absolute = sub[40] & 1 != 0;
                until.saturating_sub(if absolute { clock(state, id)? } else { 0 })
            }
            _ => 0,
        };
        waits.push(wait);
    }
    let first = waits.iter().copied().min().unwrap_or(0);
    std::thread::sleep(Duration::from_nanos(first));
    let mut events = 0;
    for (sub, _) in asked
        .chunks_exact(48)
        .zip(&waits)
        .filter(|(_, w)| **w == first)
    {
        let mut event = [0; 32];
        event[..8].copy_from_slice(&sub[..8]);
        event[10] = sub[8];
        event[16] = u8::from(sub[8] != 0);
        put(memory, to + events * 32, &event)?;
        events += 1;
    }
    put(memory, done, &events.to_le_bytes())
}

pub fn link(linker: &mut Linker<State>) -> Anyhow<()> {
    const WASI: &str = "wasi_snapshot_preview1";
    macro_rules! wasi {
        ($name:literal, $call:expr) => {
            linker
                .func_wrap(WASI, $name, $call)
                .map_err(|err| anyhow::anyhow!("{err:#}"))?
        };
    }

    // The program's own name is its only argument, and there is no environment.
    wasi!("args_sizes_get", |c: Call<'_>, count: u32, size: u32| {
        simple(c, |m, s| {
            put(m, count, &1u32.to_le_bytes())?;
            put(m, size, &(s.name.len() as u32).to_le_bytes())
        })
    });
    wasi!("args_get", |c: Call<'_>, list: u32, text: u32| {
        simple(c, |m, s| {
            put(m, list, &text.to_le_bytes())?;
            put(m, text, &s.name)
        })
    });
    wasi!("environ_sizes_get", |c: Call<'_>, count: u32, size: u32| {
        simple(c, |m, _| {
            put(m, count, &[0; 4])?;
            put(m, size, &[0; 4])
        })
    });
    wasi!("environ_get", |_: Call<'_>, _: u32, _: u32| 0);

    wasi!("clock_res_get", |c: Call<'_>, _: i32, to: u32| {
        simple(c, |m, _| put(m, to, &1u64.to_le_bytes()))
    });
    wasi!("clock_time_get", |c: Call<'_>, id: i32, _: i64, to: u32| {
        simple(c, |m, s| put(m, to, &clock(s, id)?.to_le_bytes()))
    });
    wasi!("random_get", |mut c: Call<'_>, at: u32, len: u32| {
        let paid = charge(&mut c, CALL_FUEL + u64::from(len));
        finish(paid.and_then(|()| with(&mut c, |m, _| random(m, at, len))))
    });
    wasi!("sched_yield", |c: Call<'_>| simple(c, |_, _| Ok(())));
    wasi!("poll_oneoff", |c: Call<'_>,
                          from: u32,
                          to: u32,
                          count: u32,
                          done: u32| {
        simple(c, |m, s| poll(m, s, from, to, count, done))
    });
    wasi!("proc_exit", |_: Call<'_>, code: u32| -> Result<(), Error> {
        Err(Error::new(ProcExit(code)))
    });
    wasi!("proc_raise", |_: Call<'_>, _: i32| -> Result<i32, Error> {
        Err(Error::new(ProcExit(134)))
    });

    wasi!("fd_read", |c: Call<'_>,
                      fd: i32,
                      at: u32,
                      count: u32,
                      moved: u32| {
        transfer(c, (fd, at, count, moved), None, false)
    });
    wasi!("fd_write", |c: Call<'_>,
                       fd: i32,
                       at: u32,
                       count: u32,
                       moved: u32| {
        transfer(c, (fd, at, count, moved), None, true)
    });
    wasi!("fd_pread", |c: Call<'_>,
                       fd: i32,
                       at: u32,
                       count: u32,
                       offset: u64,
                       moved: u32| {
        transfer(c, (fd, at, count, moved), Some(offset), false)
    });
    wasi!("fd_pwrite", |c: Call<'_>,
                        fd: i32,
                        at: u32,
                        count: u32,
                        offset: u64,
                        moved: u32| {
        transfer(c, (fd, at, count, moved), Some(offset), true)
    });
    wasi!("fd_close", |c: Call<'_>, fd: i32| simple(c, |_, s| {
        s.handle(fd)?;
        s.handles[fd as usize] = None;
        Ok(())
    }));
    wasi!("fd_seek", |c: Call<'_>,
                      fd: i32,
                      by: i64,
                      whence: i32,
                      to: u32| simple(
        c,
        |m, s| {
            let from = match whence {
                0 => SeekFrom::Start(u64::try_from(by).map_err(|_| Fail::Errno(EINVAL))?),
                1 => SeekFrom::Current(by),
                2 => SeekFrom::End(by),
                _ => return errno(EINVAL),
            };
            let at = s.file(fd)?.seek(from)?;
            put(m, to, &at.to_le_bytes())
        }
    ));
    wasi!("fd_tell", |c: Call<'_>, fd: i32, to: u32| {
        simple(c, |m, s| {
            put(m, to, &s.file(fd)?.stream_position()?.to_le_bytes())
        })
    });
    for name in ["fd_sync", "fd_datasync"] {
        linker
            .func_wrap(WASI, name, |c: Call<'_>, fd: i32| {
                simple(c, |_, s| Ok(s.file(fd)?.sync_all()?))
            })
            .map_err(|err| anyhow::anyhow!("{err:#}"))?;
    }
    wasi!("fd_fdstat_get", |c: Call<'_>, fd: i32, to: u32| simple(
        c,
        |m, s| {
            let (kind, flags, write) = match s.handle(fd)? {
                Handle::Folder(folder) => (DIRECTORY, 0, folder.write),
                Handle::File { append, .. } => (REGULAR_FILE, u8::from(*append), true),
                _ => (CHARACTER_DEVICE, 0, true),
            };
            // Seeking, or saying where one is, makes no sense on a stream.
            let mut rights = match kind {
                CHARACTER_DEVICE => !(1i64 << 2 | 1 << 5),
                _ => !0,
            };
            if !write {
                rights &= !RIGHT_WRITE;
            }
            let mut stat = [0; 24];
            (stat[0], stat[2]) = (kind, flags);
            stat[8..16].copy_from_slice(&rights.to_le_bytes());
            stat[16..].copy_from_slice(&rights.to_le_bytes());
            put(m, to, &stat)
        }
    ));
    wasi!("fd_fdstat_set_flags", |c: Call<'_>, fd: i32, flags: i32| {
        simple(c, |_, s| {
            const NONBLOCK: i32 = 4;
            s.handle(fd)?;
            // Nothing here ever has to be tried again, so not blocking is no promise broken.
            if flags & !NONBLOCK == 0 {
                Ok(())
            } else {
                errno(ENOTSUP)
            }
        })
    });
    wasi!(
        "fd_fdstat_set_rights",
        |c: Call<'_>, fd: i32, _: i64, _: i64| { simple(c, |_, s| s.handle(fd).map(|_| ())) }
    );
    wasi!("fd_filestat_get", |c: Call<'_>, fd: i32, to: u32| simple(
        c,
        |m, s| {
            let stat = match s.handle(fd)? {
                Handle::File { file, .. } => filestat(&file.metadata()?),
                Handle::Folder(folder) => filestat(&fs::symlink_metadata(&folder.path)?),
                _ => {
                    let mut stat = [0; 64];
                    stat[16] = CHARACTER_DEVICE;
                    stat
                }
            };
            put(m, to, &stat)
        }
    ));
    wasi!("fd_filestat_set_size", |c: Call<'_>, fd: i32, size: u64| {
        simple(c, |_, s| {
            if size > MAX_FILE_BYTES {
                return errno(EFBIG);
            }
            Ok(s.file(fd)?.set_len(size)?)
        })
    });
    wasi!("fd_readdir", |mut c: Call<'_>,
                         fd: i32,
                         to: u32,
                         len: u32,
                         from: u64,
                         used: u32| {
        let paid = charge(&mut c, CALL_FUEL + u64::from(len));
        finish(paid.and_then(|()| {
            with(&mut c, |m, s| {
                let to = range(m, to, len)?;
                let n = list(s, fd, &mut m[to], from)?;
                put(m, used, &(n as u32).to_le_bytes())
            })
        }))
    });
    wasi!("fd_prestat_get", |c: Call<'_>, fd: i32, to: u32| simple(
        c,
        |m, s| {
            match s.handle(fd)? {
                Handle::Folder(Folder {
                    given_as: Some(name),
                    ..
                }) => {
                    let mut stat = [0; 8];
                    stat[4..].copy_from_slice(&(name.len() as u32).to_le_bytes());
                    put(m, to, &stat)
                }
                _ => errno(EBADF),
            }
        }
    ));
    wasi!(
        "fd_prestat_dir_name",
        |c: Call<'_>, fd: i32, to: u32, len: u32| simple(c, |m, s| {
            match s.handle(fd)? {
                Handle::Folder(Folder {
                    given_as: Some(name),
                    ..
                }) if name.len() <= len as usize => put(m, to, name.as_bytes()),
                _ => errno(EBADF),
            }
        })
    );

    wasi!("path_open", |c: Call<'_>,
                        fd: i32,
                        _: i32,
                        name: u32,
                        len: u32,
                        how: i32,
                        rights: i64,
                        _: i64,
                        flags: i32,
                        to: u32| simple(
        c,
        |m, s| {
            range(m, to, 4)?;
            let name = get_name(m, name, len)?;
            put(
                m,
                to,
                &open(s, fd, &name, how, rights, flags)?.to_le_bytes(),
            )
        }
    ));
    wasi!(
        "path_filestat_get",
        |c: Call<'_>, fd: i32, _: i32, name: u32, len: u32, to: u32| simple(c, |m, s| {
            let name = get_name(m, name, len)?;
            let (path, _) = s.locate(fd, &name)?;
            put(m, to, &filestat(&fs::symlink_metadata(path)?))
        })
    );
    wasi!(
        "path_create_directory",
        |c: Call<'_>, fd: i32, name: u32, len: u32| simple(c, |m, s| {
            let name = get_name(m, name, len)?;
            let (path, write) = s.locate(fd, &name)?;
            // Programs make sure of a folder by making it, and go on when it is there already.
            if path.is_dir() {
                return errno(EEXIST);
            }
            if !write {
                return errno(EROFS);
            }
            Ok(fs::create_dir(path)?)
        })
    );
    wasi!(
        "path_remove_directory",
        |c: Call<'_>, fd: i32, name: u32, len: u32| simple(c, |m, s| {
            let name = get_name(m, name, len)?;
            Ok(fs::remove_dir(s.locate_to_change(fd, &name)?)?)
        })
    );
    wasi!(
        "path_unlink_file",
        |c: Call<'_>, fd: i32, name: u32, len: u32| simple(c, |m, s| {
            let name = get_name(m, name, len)?;
            Ok(fs::remove_file(s.locate_to_change(fd, &name)?)?)
        })
    );
    wasi!("path_rename", |c: Call<'_>,
                          fd: i32,
                          name: u32,
                          len: u32,
                          to_fd: i32,
                          to: u32,
                          to_len: u32| simple(
        c,
        |m, s| {
            let from = s.locate_to_change(fd, &get_name(m, name, len)?)?;
            let to = s.locate_to_change(to_fd, &get_name(m, to, to_len)?)?;
            Ok(fs::rename(from, to)?)
        }
    ));

    // Links, times and descriptor juggling: no plugin needs them. Hints may be ignored.
    wasi!("fd_advise", |_: Call<'_>,
                        _: i32,
                        _: i64,
                        _: i64,
                        _: i32| 0);
    wasi!("fd_allocate", |_: Call<'_>, _: i32, _: i64, _: i64| ENOTSUP);
    wasi!("fd_renumber", |_: Call<'_>, _: i32, _: i32| ENOTSUP);
    wasi!(
        "fd_filestat_set_times",
        |_: Call<'_>, _: i32, _: i64, _: i64, _: i32| ENOTSUP
    );
    wasi!(
        "path_filestat_set_times",
        |_: Call<'_>, _: i32, _: i32, _: i32, _: i32, _: i64, _: i64, _: i32| ENOTSUP
    );
    wasi!("path_link", |_: Call<'_>,
                        _: i32,
                        _: i32,
                        _: i32,
                        _: i32,
                        _: i32,
                        _: i32,
                        _: i32| ENOTSUP);
    wasi!("path_symlink", |_: Call<'_>,
                           _: i32,
                           _: i32,
                           _: i32,
                           _: i32,
                           _: i32| ENOTSUP);
    wasi!("path_readlink", |_: Call<'_>,
                            _: i32,
                            _: i32,
                            _: i32,
                            _: i32,
                            _: i32,
                            _: i32| EINVAL);

    // No network. Go imports these whether or not the program uses them.
    wasi!("sock_accept", |_: Call<'_>, _: i32, _: i32, _: i32| {
        ENOTCAPABLE
    });
    wasi!("sock_recv", |_: Call<'_>,
                        _: i32,
                        _: i32,
                        _: i32,
                        _: i32,
                        _: i32,
                        _: i32| ENOTCAPABLE);
    wasi!("sock_send", |_: Call<'_>,
                        _: i32,
                        _: i32,
                        _: i32,
                        _: i32,
                        _: i32| ENOTCAPABLE);
    wasi!("sock_shutdown", |_: Call<'_>, _: i32, _: i32| ENOTCAPABLE);
    Ok(())
}
