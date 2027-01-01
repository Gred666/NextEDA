//! The assistant's shell commands run as the same user with one more identity, a marker, that the
//! project's records, the application's private data and its processes refuse. So a command, or
//! anything a prompt injection makes it do, cannot forge evidence or read keys, on disk or in
//! memory. It is not a sandbox against a program written to get out (a scheduled task runs with
//! the user's whole identity). Windows only; see `docs/命令护栏.md`.
//!
//! A restricted identity gets no credentials from the system, so Windows' own TLS fails in the
//! command (and so does the loopback share, which is why it is kept).

use crate::fs_util::is_link_or_reparse;
use anyhow::{Context, Result, anyhow, bail, ensure};
use std::ffi::c_void;
use std::fs;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_ACCESS_DENIED, ERROR_INVALID_PARAMETER, FILETIME, GetLastError, HANDLE,
    HANDLE_FLAG_INHERIT, INVALID_HANDLE_VALUE, LocalFree, STILL_ACTIVE, SetHandleInformation,
    WAIT_OBJECT_0,
};
use windows_sys::Win32::Security::Authorization::{
    ConvertStringSecurityDescriptorToSecurityDescriptorW, ConvertStringSidToSidW,
    GetNamedSecurityInfoW, GetSecurityInfo, SDDL_REVISION_1, SE_FILE_OBJECT, SE_KERNEL_OBJECT,
    SetNamedSecurityInfoW, SetSecurityInfo,
};
use windows_sys::Win32::Security::{
    ACE_HEADER, ACL, AccessCheck, AddAce, CreateRestrictedToken, DACL_SECURITY_INFORMATION,
    DISABLE_MAX_PRIVILEGE, DuplicateToken, EqualSid, GENERIC_MAPPING, GROUP_SECURITY_INFORMATION,
    GetAce, GetFileSecurityW, GetSecurityDescriptorDacl, GetTokenInformation, InitializeAcl,
    OWNER_SECURITY_INFORMATION, PRIVILEGE_SET, PSECURITY_DESCRIPTOR, PSID, SID_AND_ATTRIBUTES,
    SecurityImpersonation, SetTokenInformation, TOKEN_ADJUST_DEFAULT, TOKEN_ALL_ACCESS,
    TOKEN_DEFAULT_DACL, TOKEN_GROUPS, TOKEN_QUERY, TOKEN_USER, TokenDefaultDacl, TokenGroups,
    TokenRestrictedSids, TokenUser,
};
use windows_sys::Win32::Storage::FileSystem::{
    DELETE, FILE_ALL_ACCESS, FILE_APPEND_DATA, FILE_DELETE_CHILD, FILE_FLAG_BACKUP_SEMANTICS,
    FILE_GENERIC_EXECUTE, FILE_GENERIC_READ, FILE_GENERIC_WRITE, FILE_READ_DATA, FILE_SHARE_READ,
    FILE_SHARE_WRITE, FILE_WRITE_ATTRIBUTES, FILE_WRITE_DATA, FILE_WRITE_EA, GetVolumeInformationW,
    GetVolumePathNameW, READ_CONTROL, WRITE_DAC, WRITE_OWNER,
};
use windows_sys::Win32::System::Console::{
    GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE,
};
use windows_sys::Win32::System::Diagnostics::ProcessSnapshotting::{
    PSS_CAPTURE_THREADS, PSS_THREAD_ENTRY, PSS_WALK_THREADS, PssCaptureSnapshot, PssFreeSnapshot,
    PssWalkMarkerCreate, PssWalkMarkerFree, PssWalkSnapshot,
};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::Threading::{
    CREATE_NO_WINDOW, CreateProcessAsUserW, GetCurrentProcess, GetExitCodeProcess, GetProcessTimes,
    INFINITE, OpenProcess, OpenProcessToken, OpenThread, PROCESS_INFORMATION,
    PROCESS_QUERY_INFORMATION, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_VM_READ,
    STARTF_USESTDHANDLES, STARTUPINFOW, WaitForSingleObject,
};

/// An identity no account has; only the rules written here name it.
const MARKER: &str = "S-1-5-21-2718281828-3141592653-1618033988-7001";
const NO_WRITE: u32 = FILE_WRITE_DATA
    | FILE_APPEND_DATA
    | FILE_WRITE_EA
    | FILE_WRITE_ATTRIBUTES
    | FILE_DELETE_CHILD
    | DELETE
    | WRITE_DAC
    | WRITE_OWNER;
const READ: u32 = FILE_GENERIC_READ | FILE_GENERIC_EXECUTE;
const CHANGE: u32 = READ | FILE_GENERIC_WRITE | DELETE | FILE_DELETE_CHILD;
/// Any of these on private data means it is not private.
const NO_ACCESS: u32 = FILE_READ_DATA | NO_WRITE;
const MAXIMUM_ALLOWED: u32 = 0x0200_0000;
const PERSISTENT_ACLS: u32 = 0x8;
const INHERIT_ONLY_ACE: u8 = 0x08;
const INHERITED_ACE: u8 = 0x10;

/// What a command must not touch.
pub struct Guard {
    /// The open project; its `.nexteda` becomes read-only, except each workcopy's files.
    pub project: PathBuf,
    /// The host's private data: nothing may be read, except the datasheet cache.
    pub data_dir: PathBuf,
    /// Further private folders (the application's settings and keys).
    pub private: Vec<PathBuf>,
    /// Folders the command may read and run but not change (the installed application).
    pub read_only: Vec<PathBuf>,
}

pub(crate) fn wide(text: impl AsRef<std::ffi::OsStr>) -> Vec<u16> {
    text.as_ref().encode_wide().chain([0]).collect()
}

fn os_error(what: &str, code: u32) -> anyhow::Error {
    anyhow!("{what}: {}", std::io::Error::from_raw_os_error(code as i32))
}

pub(crate) fn last(what: &str) -> anyhow::Error {
    anyhow!("{what}: {}", std::io::Error::last_os_error())
}

/// A SID parsed from text, freed on drop.
struct Sid(PSID);

impl Sid {
    fn parse(text: &str) -> Result<Sid> {
        let mut sid = null_mut();
        // SAFETY: a NUL-terminated string and a place for the pointer Windows allocates.
        if unsafe { ConvertStringSidToSidW(wide(text).as_ptr(), &mut sid) } == 0 {
            return Err(last("read a SID"));
        }
        Ok(Sid(sid))
    }
}

impl Drop for Sid {
    fn drop(&mut self) {
        // SAFETY: allocated by ConvertStringSidToSidW.
        unsafe { LocalFree(self.0) };
    }
}

/// FAT and exFAT keep no access rules, so nothing written here would hold.
pub(crate) fn ensure_keeps_rules(dir: &Path) -> Result<()> {
    let mut root = [0u16; 261];
    // SAFETY: NUL-terminated input; the output buffer's length is passed.
    if unsafe { GetVolumePathNameW(wide(dir).as_ptr(), root.as_mut_ptr(), root.len() as u32) } == 0
    {
        return Err(last("find the drive"));
    }
    let mut flags = 0;
    // SAFETY: the root just filled in; unused outputs are null with zero length.
    let ok = unsafe {
        GetVolumeInformationW(
            root.as_ptr(),
            null_mut(),
            0,
            null_mut(),
            null_mut(),
            &mut flags,
            null_mut(),
            0,
        )
    };
    if ok == 0 {
        return Err(last("read the drive's properties"));
    }
    ensure!(
        flags & PERSISTENT_ACLS != 0,
        "{} 所在的磁盘（FAT/exFAT 或某些网络盘）不支持访问权限，没法保护项目记录，也关不住装来的插件。把项目移到 NTFS 磁盘上再用",
        dir.display()
    );
    Ok(())
}

/// Entries to stand first on a folder, each as the bytes Windows stores.
pub(crate) struct Rules {
    revision: u32,
    entries: Vec<Vec<u8>>,
}

impl Rules {
    pub(crate) fn parse(sddl: &str) -> Result<Rules> {
        let mut descriptor: PSECURITY_DESCRIPTOR = null_mut();
        // SAFETY: a NUL-terminated string and a place for the pointer Windows allocates.
        let ok = unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                wide(sddl).as_ptr(),
                SDDL_REVISION_1,
                &mut descriptor,
                null_mut(),
            )
        };
        if ok == 0 {
            return Err(last("build the rules"));
        }
        let (mut here, mut acl, mut defaulted) = (0, null_mut::<ACL>(), 0);
        // SAFETY: the descriptor just built.
        let ok =
            unsafe { GetSecurityDescriptorDacl(descriptor, &mut here, &mut acl, &mut defaulted) };
        let rules = match ok {
            0 => Err(last("build the rules")),
            _ => Ok(Rules {
                // SAFETY: the DACL inside the descriptor.
                revision: u32::from(unsafe { (*acl).AclRevision }),
                entries: entries(acl),
            }),
        };
        // SAFETY: allocated by the conversion; the entries were copied out.
        unsafe { LocalFree(descriptor) };
        rules
    }

    /// The marker is refused `denied`, after keeping what `also` names. The last entry stops the
    /// owner of a file from changing its rules just for being the owner.
    fn guarded(denied: u32, also: u32) -> Result<Rules> {
        let also = match also {
            0 => String::new(),
            mask => format!("(A;OICI;0x{mask:x};;;{MARKER})"),
        };
        Rules::parse(&format!(
            "D:(D;OICI;0x{denied:x};;;{MARKER}){also}(A;OICI;FA;;;OW)"
        ))
    }
}

fn entries(acl: *const ACL) -> Vec<Vec<u8>> {
    if acl.is_null() {
        return Vec::new();
    }
    // SAFETY: `acl` is a valid ACL from the system; GetAce bounds the index.
    let count = unsafe { (*acl).AceCount };
    (0..u32::from(count))
        .filter_map(|index| {
            let mut ace: *mut c_void = null_mut();
            // SAFETY: as above; an entry is `AceSize` bytes long.
            unsafe {
                (GetAce(acl, index, &mut ace) != 0).then(|| {
                    let size = usize::from((*ace.cast::<ACE_HEADER>()).AceSize);
                    std::slice::from_raw_parts(ace.cast::<u8>(), size).to_vec()
                })
            }
        })
        .collect()
}

/// The same entry, whatever it is inherited by.
fn same(a: &[u8], b: &[u8]) -> bool {
    a[0] == b[0] && a[2..] == b[2..]
}

/// Do the entries of `rules` stand first, in order, as the folder's own?
fn present(acl: *const ACL, rules: &Rules) -> bool {
    let have = entries(acl);
    have.len() >= rules.entries.len()
        && rules.entries.iter().zip(&have).all(|(want, have)| {
            have[1] & (INHERITED_ACE | INHERIT_ONLY_ACE) == 0 && same(want, have)
        })
}

/// Call `change` with the rules `path` has now.
fn with_rules<T>(path: &Path, change: impl FnOnce(*const ACL) -> Result<T>) -> Result<T> {
    let (mut acl, mut descriptor): (*mut ACL, PSECURITY_DESCRIPTOR) = (null_mut(), null_mut());
    // SAFETY: `descriptor` owns the memory `acl` points into and is freed below.
    let code = unsafe {
        GetNamedSecurityInfoW(
            wide(path).as_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            null_mut(),
            null_mut(),
            &mut acl,
            null_mut(),
            &mut descriptor,
        )
    };
    if code != 0 {
        return Err(os_error(
            &format!("read the rules of {}", path.display()),
            code,
        ));
    }
    let result = change(acl).with_context(|| format!("protect {}", path.display()));
    // SAFETY: from GetNamedSecurityInfoW; `acl` is not used after this.
    unsafe { LocalFree(descriptor) };
    result
}

/// Put `rules` first on `dir`, unless they already are. Entries of its own stay, after them.
pub(crate) fn apply(dir: &Path, rules: &Rules) -> Result<()> {
    with_rules(dir, |acl| match present(acl, rules) {
        true => Ok(()),
        false => write(dir, acl, rules),
    })
}

/// Add `rules` to what `path` has, whether or not they look present.
fn write_rules(path: &Path, rules: &Rules) -> Result<()> {
    with_rules(path, |acl| write(path, acl, rules))
}

/// What the parent gives is added back by the system, after these.
fn write(path: &Path, old: *const ACL, rules: &Rules) -> Result<()> {
    let kept = entries(old).into_iter().filter(|have| {
        have[1] & INHERITED_ACE == 0 && !rules.entries.iter().any(|ours| same(ours, have))
    });
    let all: Vec<Vec<u8>> = rules.entries.iter().cloned().chain(kept).collect();
    let buffer = acl(rules.revision, &all)?;
    // SAFETY: the ACL just built.
    let code = unsafe {
        SetNamedSecurityInfoW(
            wide(path).as_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            null_mut(),
            null_mut(),
            buffer.as_ptr().cast(),
            null(),
        )
    };
    if code != 0 {
        return Err(os_error("write the rules", code));
    }
    Ok(())
}

/// An access list holding `entries` in the order given (SetEntriesInAclW would sort them).
fn acl(revision: u32, entries: &[Vec<u8>]) -> Result<Vec<u64>> {
    let size = size_of::<ACL>() + entries.iter().map(Vec::len).sum::<usize>();
    let mut buffer = vec![0u64; size.div_ceil(8)];
    let new = buffer.as_mut_ptr().cast::<ACL>();
    // SAFETY: the buffer holds `size` bytes, aligned; each entry is added whole.
    unsafe {
        if InitializeAcl(new, size as u32, revision) == 0 {
            return Err(last("build the rules"));
        }
        for entry in entries {
            let added = AddAce(
                new,
                revision,
                u32::MAX,
                entry.as_ptr().cast(),
                entry.len() as u32,
            );
            if added == 0 {
                return Err(last("build the rules"));
            }
        }
    }
    Ok(buffer)
}

/// A folder of ours must be a real folder: rules on a link would land somewhere else.
fn folder(dir: &Path) -> Result<PathBuf> {
    fs::create_dir_all(dir).with_context(|| format!("create {}", dir.display()))?;
    let meta = fs::symlink_metadata(dir)?;
    ensure!(
        meta.is_dir() && !is_link_or_reparse(&meta),
        "{} 是链接（或还没下载到本机的云文件夹），不能保护",
        dir.display()
    );
    Ok(fs::canonicalize(dir)?)
}

/// Files come and go while this runs. `None`: `path` is no longer there. Anything still there
/// that cannot be read stops the command.
fn unless_gone<T>(path: &Path, mut read: impl FnMut() -> std::io::Result<T>) -> Result<Option<T>> {
    let mut tries = 0;
    loop {
        let error = match read() {
            Ok(value) => return Ok(Some(value)),
            Err(error) => error,
        };
        match fs::symlink_metadata(path) {
            Err(gone) if gone.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            // Being deleted: refused until the last handle closes.
            _ if tries < 50 => std::thread::sleep(std::time::Duration::from_millis(10)),
            _ => return Err(error).with_context(|| format!("check {}", path.display())),
        }
        tries += 1;
    }
}

/// What the restricted identity would really be granted on `path`.
fn granted(token: &Handle, path: &Path, buffer: &mut Vec<u64>) -> Result<Option<u32>> {
    let found = unless_gone(path, || read_descriptor(path, buffer))?;
    found.map(|()| check(token, buffer)).transpose()
}

fn read_descriptor(path: &Path, buffer: &mut Vec<u64>) -> std::io::Result<()> {
    let name = wide(path);
    let asked = OWNER_SECURITY_INFORMATION | GROUP_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION;
    // GetFileSecurityW reads what is stored; GetNamedSecurityInfoW also works out where each
    // entry was inherited from, which takes several times as long over thousands of files.
    loop {
        let size = (buffer.len() * 8) as u32;
        let mut needed = 0;
        // SAFETY: the buffer's size is passed with it.
        let ok = unsafe {
            GetFileSecurityW(
                name.as_ptr(),
                asked,
                buffer.as_mut_ptr().cast(),
                size,
                &mut needed,
            )
        };
        if ok != 0 {
            return Ok(());
        }
        if needed <= size {
            return Err(std::io::Error::last_os_error());
        }
        buffer.resize((needed as usize).div_ceil(8), 0);
    }
}

fn check(token: &Handle, buffer: &mut [u64]) -> Result<u32> {
    let descriptor: PSECURITY_DESCRIPTOR = buffer.as_mut_ptr().cast();
    let mapping = GENERIC_MAPPING {
        GenericRead: FILE_GENERIC_READ,
        GenericWrite: FILE_GENERIC_WRITE,
        GenericExecute: FILE_GENERIC_EXECUTE,
        GenericAll: FILE_ALL_ACCESS,
    };
    let mut privileges = [0u64; 64];
    let (mut length, mut access, mut status) = (size_of_val(&privileges) as u32, 0, 0);
    // SAFETY: a descriptor with owner and group, an impersonation token and sized buffers.
    let ok = unsafe {
        AccessCheck(
            descriptor,
            token.0,
            MAXIMUM_ALLOWED,
            &mapping,
            privileges.as_mut_ptr().cast::<PRIVILEGE_SET>(),
            &mut length,
            &mut access,
            &mut status,
        )
    };
    match ok {
        0 => Err(last("check access")),
        _ => Ok(if status == 0 { 0 } else { access }),
    }
}

/// The rules on the top folder are inherited, but a file moved in from elsewhere keeps its own,
/// and an entry a file or subfolder has of its own
/// (added by hand or by another tool, or inheritance switched off) wins over them. So every
/// item is checked with the identity the command will have, and given its own rule if needed.
fn enforce(
    root: &Path,
    token: &Handle,
    forbidden: u32,
    rules: &Rules,
    deep: bool,
    skip: &dyn Fn(&Path) -> bool,
) -> Result<()> {
    // Parents come before what they hold, so fixing one is seen by the check on its children.
    let mut items = vec![(root.to_path_buf(), true)];
    let mut next = 0;
    while next < items.len() {
        let (path, is_folder) = items[next].clone();
        next += 1;
        // Shallow: the folder and what is directly in it (keys and records sit there).
        if !is_folder || (!deep && next > 1) {
            continue;
        }
        let Some(listing) = unless_gone(&path, || fs::read_dir(&path))? else {
            continue;
        };
        for entry in listing {
            let entry = entry?;
            let path = entry.path();
            if !skip(&path) {
                // Comes with the listing. A link is not followed: what it points at is not ours.
                let Some(meta) = unless_gone(&path, || entry.metadata())? else {
                    continue;
                };
                items.push((path, meta.is_dir() && !is_link_or_reparse(&meta)));
            }
        }
    }
    // Reading the rules of thousands of files is most of the cost of a command.
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get().min(8));
    let share = items.len().div_ceil(threads).max(64);
    let open = std::thread::scope(|scope| {
        let checks: Vec<_> = items
            .chunks(share)
            .map(|chunk| {
                scope.spawn(move || -> Result<Vec<&Path>> {
                    let mut buffer = vec![0u64; 256];
                    let mut open = Vec::new();
                    for (path, _) in chunk {
                        if granted(token, path, &mut buffer)?.unwrap_or(0) & forbidden != 0 {
                            open.push(path.as_path());
                        }
                    }
                    Ok(open)
                })
            })
            .collect();
        let mut open = Vec::new();
        for check in checks {
            open.extend(check.join().map_err(|_| anyhow!("access check failed"))??);
        }
        anyhow::Ok(open)
    })?;
    let mut buffer = vec![0u64; 256];
    let mut still = |path: &Path| -> Result<bool> {
        Ok(granted(token, path, &mut buffer)?.unwrap_or(0) & forbidden != 0)
    };
    for path in open {
        // Fixing a parent may have fixed this one.
        if !still(path)? {
            continue;
        }
        let written = write_rules(path, rules);
        if unless_gone(path, || fs::symlink_metadata(path))?.is_none() {
            continue;
        }
        written?;
        ensure!(!still(path)?, "{} 的权限改不严，没法保护", path.display());
    }
    Ok(())
}

impl Guard {
    /// Write the rules and confirm with `token` that they hold. The handles returned keep the
    /// protected folders from being renamed away while they are open.
    fn protect(&self, token: &Handle, deep: bool) -> Result<Vec<fs::File>> {
        let mut checker = null_mut();
        // SAFETY: a valid token and a place for the copy.
        if unsafe { DuplicateToken(token.0, SecurityImpersonation, &mut checker) } == 0 {
            return Err(last("copy the restricted identity"));
        }
        let checker = Handle(checker);
        let none = Rules::guarded(FILE_ALL_ACCESS, 0)?;
        let read_only = Rules::guarded(NO_WRITE, 0)?;
        let cached = Rules::guarded(NO_WRITE, READ)?;
        let changeable = Rules::parse(&format!("D:(A;OICI;0x{CHANGE:x};;;{MARKER})"))?;
        let project = fs::canonicalize(&self.project).context("open the project")?;
        let records = folder(&project.join(".nexteda"))?;
        ensure_keeps_rules(&records)?;
        // Denying a folder that holds the project or the user's profile would lock up both.
        let profile = std::env::var_os("USERPROFILE").and_then(|p| fs::canonicalize(p).ok());
        let private = |dir: &Path| -> Result<PathBuf> {
            let dir = folder(dir)?;
            let holds = |other: &Path| other.starts_with(&dir);
            ensure!(
                dir.parent().is_some()
                    && !holds(&project)
                    && !profile.as_deref().is_some_and(holds),
                "不能把 {} 当私有目录：它包着项目或用户目录",
                dir.display()
            );
            ensure_keeps_rules(&dir)?;
            Ok(dir)
        };
        let mut held = Vec::new();
        let data = private(&self.data_dir)?;
        let cache = data.join("datasheets");
        apply(&data, &none)?;
        let cache = folder(&cache)?;
        // Public documents the assistant may read; an entry of their own comes before the deny.
        apply(&cache, &cached)?;
        enforce(&data, &checker, NO_ACCESS, &none, deep, &|path| {
            path == cache
        })?;
        enforce(&cache, &checker, NO_WRITE, &cached, deep, &|_| false)?;
        held.push(hold(&data)?);
        for dir in &self.private {
            let dir = private(dir)?;
            apply(&dir, &none)?;
            enforce(&dir, &checker, NO_ACCESS, &none, deep, &|_| false)?;
            held.push(hold(&dir)?);
        }
        // The installed application: its own rule on the top is enough, and checking every
        // file of it would cost every command.
        for dir in &self.read_only {
            let dir = private(dir)?;
            if let Err(error) = apply(&dir, &read_only) {
                // In Program Files the command cannot change it anyway.
                let mut buffer = vec![0u64; 256];
                let open = granted(&checker, &dir, &mut buffer)?.unwrap_or(0) & NO_WRITE;
                ensure!(open == 0, error);
            }
            held.push(hold(&dir)?);
        }
        apply(&records, &read_only)?;
        // Scripts edit the files of a workcopy. Its record beside the folder stays protected.
        let workcopies = records.join("workcopy");
        let is_copy = |path: &Path| {
            path.parent() == Some(workcopies.as_path())
                && path.is_dir()
                && !path
                    .file_name()
                    .is_some_and(|n| n.to_string_lossy().starts_with('.'))
        };
        for entry in fs::read_dir(&workcopies).into_iter().flatten() {
            let path = entry?.path();
            if is_copy(&path) && !is_link_or_reparse(&fs::symlink_metadata(&path)?) {
                apply(&path, &changeable)?;
            }
        }
        enforce(&records, &checker, NO_WRITE, &read_only, deep, &is_copy)?;
        // Role and workflow files lie deeper, and people move them in by hand while the project is
        // open.
        for (dir, forbidden, rules) in [(&data, NO_ACCESS, &none), (&records, NO_WRITE, &read_only)]
        {
            for name in ["agents", "workflows"] {
                let own = dir.join(name);
                let real =
                    fs::symlink_metadata(&own).is_ok_and(|m| m.is_dir() && !is_link_or_reparse(&m));
                if !deep && real {
                    enforce(&own, &checker, forbidden, rules, true, &|_| false)?;
                }
            }
        }
        held.push(hold(&records)?);
        Ok(held)
    }

    /// Write the rules and give every item that lacks them its own: once, when the host opens a
    /// project, so that commands only need to look at the top.
    pub fn repair(&self) -> Result<()> {
        self.protect(&restricted_token()?, true).map(drop)
    }

    /// Run `command` the way Node's `shell: true` does, under the marked identity, with this
    /// process's standard handles. Returns its exit code.
    pub fn run(&self, command: &str) -> Result<u32> {
        let token = restricted_token()?;
        let _held = self.protect(&token, false)?;
        let shell = std::env::var("ComSpec").unwrap_or_else(|_| "cmd.exe".to_owned());
        let mut line = wide(format!("\"{shell}\" /d /s /c \"{command}\""));
        let mut start = STARTUPINFOW {
            cb: size_of::<STARTUPINFOW>() as u32,
            dwFlags: STARTF_USESTDHANDLES,
            ..Default::default()
        };
        // SAFETY: asks for this process's handles.
        unsafe {
            start.hStdInput = GetStdHandle(STD_INPUT_HANDLE);
            start.hStdOutput = GetStdHandle(STD_OUTPUT_HANDLE);
            start.hStdError = GetStdHandle(STD_ERROR_HANDLE);
        }
        for handle in [start.hStdInput, start.hStdOutput, start.hStdError] {
            if !handle.is_null() && handle != INVALID_HANDLE_VALUE {
                // SAFETY: a handle of this process.
                unsafe { SetHandleInformation(handle, HANDLE_FLAG_INHERIT, HANDLE_FLAG_INHERIT) };
            }
        }
        let mut process = PROCESS_INFORMATION::default();
        // SAFETY: a NUL-terminated mutable command line; environment and directory are inherited.
        let ok = unsafe {
            CreateProcessAsUserW(
                token.0,
                null(),
                line.as_mut_ptr(),
                null(),
                null(),
                1,
                CREATE_NO_WINDOW,
                null(),
                null(),
                &start,
                &mut process,
            )
        };
        if ok == 0 {
            return Err(last("start the command with a restricted identity"));
        }
        let (child, _thread) = (Handle(process.hProcess), Handle(process.hThread));
        let mut code = 0;
        // SAFETY: the process handle just returned.
        unsafe {
            if WaitForSingleObject(child.0, INFINITE) != WAIT_OBJECT_0
                || GetExitCodeProcess(child.0, &mut code) == 0
            {
                bail!("wait for the command: {}", std::io::Error::last_os_error());
            }
        }
        Ok(code)
    }
}

/// Keep the folders the rules protect from being renamed away, for as long as the host has the
/// project open: a command's leftover process could otherwise move one and put its own there
/// between two commands. Folders that do not exist are left out.
pub fn hold_open(folders: &[&Path]) -> Vec<fs::File> {
    folders.iter().filter_map(|dir| hold(dir).ok()).collect()
}

/// Open `dir` so that nobody can rename or delete it while this is held.
fn hold(dir: &Path) -> Result<fs::File> {
    fs::OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(dir)
        .with_context(|| format!("hold {}", dir.display()))
}

pub(crate) struct Handle(pub(crate) HANDLE);

// SAFETY: a kernel handle may be used from any thread.
unsafe impl Sync for Handle {}

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: owned by this value.
        unsafe { CloseHandle(self.0) };
    }
}

/// One variable-sized record of the token, kept aligned for pointers.
fn token_info(token: HANDLE, class: i32) -> Result<Vec<u64>> {
    let mut size = 0;
    // SAFETY: the first call only asks for the size.
    unsafe { GetTokenInformation(token, class, null_mut(), 0, &mut size) };
    let mut buffer = vec![0u64; (size as usize).div_ceil(8)];
    // SAFETY: the buffer holds `size` bytes.
    let ok =
        unsafe { GetTokenInformation(token, class, buffer.as_mut_ptr().cast(), size, &mut size) };
    if ok == 0 {
        return Err(last("read the process identity"));
    }
    Ok(buffer)
}

/// The current identity, restricted to itself plus the marker: access then needs a yes from
/// both checks, so a rule denying the marker refuses, and everything else works as before.
/// This process's identity, limited to what it shares with the marker: every check must pass
/// both as usual and against the user, the groups and the marker. Privileges are dropped, so an
/// elevated application hands on none that would step over the rules.
fn restricted_token() -> Result<Handle> {
    let mut own = null_mut();
    // SAFETY: a place for the handle.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_ALL_ACCESS, &mut own) } == 0 {
        return Err(last("open the process identity"));
    }
    let own = Handle(own);
    let (user, groups) = (
        token_info(own.0, TokenUser)?,
        token_info(own.0, TokenGroups)?,
    );
    let marker = Sid::parse(MARKER)?;
    let entry = |sid| SID_AND_ATTRIBUTES {
        Sid: sid,
        Attributes: 0,
    };
    // SAFETY: the buffers hold what their class says; the SIDs point into them and outlive use.
    let mut sids = unsafe {
        let user = &*user.as_ptr().cast::<TOKEN_USER>();
        let groups = &*groups.as_ptr().cast::<TOKEN_GROUPS>();
        let all = std::slice::from_raw_parts(groups.Groups.as_ptr(), groups.GroupCount as usize);
        let mut sids = vec![entry(user.User.Sid)];
        // Enabled groups only, neither deny-only (0x10) nor the integrity label (0x20).
        sids.extend(
            all.iter()
                .filter(|g| g.Attributes & 0x34 == 0x4)
                .map(|g| entry(g.Sid)),
        );
        sids
    };
    sids.push(entry(marker.0));
    let mut restricted = null_mut();
    // SAFETY: `sids` and what it points to are alive for the call.
    let ok = unsafe {
        CreateRestrictedToken(
            own.0,
            DISABLE_MAX_PRIVILEGE,
            0,
            null(),
            0,
            null(),
            sids.len() as u32,
            sids.as_ptr(),
            &mut restricted,
        )
    };
    if ok == 0 {
        return Err(last("make a restricted identity"));
    }
    let restricted = Handle(restricted);
    // A protected process passes its refusal on to new objects through this list; the command
    // must be able to open what it makes itself.
    default_rules(restricted.0, false)?;
    Ok(restricted)
}

/// What the marker is refused on a process or thread, and what being its owner still gives.
fn process_rules() -> Result<Rules> {
    Rules::parse(&format!("D:(D;;0x1fffff;;;{MARKER})(A;;0x1000;;;OW)"))
}

/// Put the refusal first in the list new objects of `token` get, or take it out. New processes
/// and threads (a plugin the host starts, a host the runtime starts again) take their rules from
/// this list, with the user as owner: without the owner entry, a command, running as the user,
/// could change their rules and then open them.
fn default_rules(token: HANDLE, refuse: bool) -> Result<()> {
    let info = token_info(token, TokenDefaultDacl)?;
    // SAFETY: the buffer holds what its class says.
    let old = unsafe { (*info.as_ptr().cast::<TOKEN_DEFAULT_DACL>()).DefaultDacl };
    let ours = process_rules()?;
    let kept = entries(old)
        .into_iter()
        .filter(|have| !ours.entries.iter().any(|e| same(e, have)));
    let all: Vec<Vec<u8>> = match refuse {
        true => ours.entries.iter().cloned().chain(kept).collect(),
        false => kept.collect(),
    };
    let buffer = acl(ours.revision, &all)?;
    let new = TOKEN_DEFAULT_DACL {
        DefaultDacl: buffer.as_ptr().cast_mut().cast(),
    };
    // SAFETY: the structure and the list it points to are alive for the call.
    let ok = unsafe {
        SetTokenInformation(
            token,
            TokenDefaultDacl,
            (&raw const new).cast(),
            size_of::<TOKEN_DEFAULT_DACL>() as u32,
        )
    };
    match ok {
        0 => Err(last("set what new objects refuse")),
        _ => Ok(()),
    }
}

/// Put the refusal first on a process or thread.
fn refuse_on(object: HANDLE) -> Result<()> {
    let ours = process_rules()?;
    let (mut old, mut descriptor): (*mut ACL, PSECURITY_DESCRIPTOR) = (null_mut(), null_mut());
    // SAFETY: `descriptor` owns the memory `old` points into and is freed below.
    let code = unsafe {
        GetSecurityInfo(
            object,
            SE_KERNEL_OBJECT,
            DACL_SECURITY_INFORMATION,
            null_mut(),
            null_mut(),
            &mut old,
            null_mut(),
            &mut descriptor,
        )
    };
    if code != 0 {
        return Err(os_error("read a process's rules", code));
    }
    let kept = entries(old)
        .into_iter()
        .filter(|have| !ours.entries.iter().any(|e| same(e, have)));
    let all: Vec<Vec<u8>> = ours.entries.iter().cloned().chain(kept).collect();
    // SAFETY: from GetSecurityInfo; the entries were copied.
    unsafe { LocalFree(descriptor) };
    let buffer = acl(ours.revision, &all)?;
    // SAFETY: the list just built.
    let code = unsafe {
        SetSecurityInfo(
            object,
            SE_KERNEL_OBJECT,
            DACL_SECURITY_INFORMATION,
            null_mut(),
            null_mut(),
            buffer.as_ptr().cast(),
            null(),
        )
    };
    match code {
        0 => Ok(()),
        _ => Err(os_error("protect a process", code)),
    }
}

/// Keep commands out of the processes that hold keys (their memory, threads and handles) and out
/// of what those started before: the application's windows and helpers, a host the runtime
/// started. Without this, locked files mean nothing, since what they protect is in these
/// processes' memory. What they start afterwards takes the refusal from their identity
/// ([`default_rules`]).
pub fn protect_processes(pids: &[u32]) -> Result<()> {
    for &pid in pids {
        let process = open_process(pid, PROTECT)
            .map_err(|code| os_error(&format!("open process {pid}"), code))?;
        protect_process(pid, &process)?;
    }
    for pid in started_by(pids, &processes()?, inspect) {
        match open_process(pid, PROTECT) {
            // A short helper (the runtime asking for the code page) may end on the way; nothing is
            // left to open then.
            Ok(process) => match protect_process(pid, &process) {
                Err(error) if running(&process) => return Err(error),
                _ => {}
            },
            // Ended since the listing, or not this user's to change (another account's, a higher
            // integrity level's): a command, which can do no more than this process, cannot open
            // it either.
            Err(ERROR_INVALID_PARAMETER | ERROR_ACCESS_DENIED) => {}
            Err(code) => return Err(os_error(&format!("open process {pid}"), code)),
        }
    }
    Ok(())
}

fn running(process: &Handle) -> bool {
    let mut code = 0;
    // SAFETY: an open process and a place for its exit code.
    unsafe { GetExitCodeProcess(process.0, &mut code) != 0 && code == STILL_ACTIVE as u32 }
}

/// What [`protect_process`] needs of a process.
const PROTECT: u32 = READ_CONTROL | WRITE_DAC | PROCESS_QUERY_INFORMATION | PROCESS_VM_READ;

fn open_process(pid: u32, access: u32) -> std::result::Result<Handle, u32> {
    // SAFETY: a plain call; the handle is closed by its wrapper.
    let process = unsafe { OpenProcess(access, 0, pid) };
    match process.is_null() {
        // SAFETY: reads this thread's last error.
        true => Err(unsafe { GetLastError() }),
        false => Ok(Handle(process)),
    }
}

fn protect_process(pid: u32, process: &Handle) -> Result<()> {
    refuse_on(process.0)?;
    // SAFETY: plain calls; every handle is closed by its wrapper.
    unsafe {
        // Threads made from now on take their rules from the token.
        let mut token = null_mut();
        if OpenProcessToken(process.0, TOKEN_QUERY | TOKEN_ADJUST_DEFAULT, &mut token) == 0 {
            return Err(last(&format!("open the identity of process {pid}")));
        }
        default_rules(Handle(token).0, true)?;
        for id in threads(process.0)? {
            let thread = OpenThread(READ_CONTROL | WRITE_DAC, 0, id);
            // Gone since the listing.
            if !thread.is_null() {
                refuse_on(Handle(thread).0)?;
            }
        }
    }
    Ok(())
}

/// The processes `roots` started, and those these started, that are still running, from the
/// `listed` (process, parent) pairs. Not the commands: they carry the marker, and must be able to
/// stop what an earlier command left behind. `inspect` is [`inspect`] but in tests.
fn started_by(
    roots: &[u32],
    listed: &[(u32, u32)],
    inspect: impl Fn(u32) -> Option<(u64, bool)>,
) -> Vec<u32> {
    let mut found = Vec::new();
    let mut parents = roots.to_vec();
    while let Some(parent) = parents.pop() {
        let Some((born, _)) = inspect(parent) else {
            continue;
        };
        for &(pid, of) in listed {
            if of != parent || roots.contains(&pid) || found.contains(&pid) {
                continue;
            }
            match inspect(pid) {
                // A process number used again: one older than its parent is not its child.
                Some((at, false)) if at >= born => {
                    found.push(pid);
                    parents.push(pid);
                }
                _ => {}
            }
        }
    }
    found
}

/// Every running process with the one that started it.
fn processes() -> Result<Vec<(u32, u32)>> {
    // SAFETY: a snapshot of processes, closed by its wrapper; the entry says its own size.
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snapshot == INVALID_HANDLE_VALUE {
            return Err(last("list processes"));
        }
        let snapshot = Handle(snapshot);
        let mut entry = PROCESSENTRY32W {
            dwSize: size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let mut all = Vec::new();
        let mut more = Process32FirstW(snapshot.0, &mut entry);
        while more != 0 {
            all.push((entry.th32ProcessID, entry.th32ParentProcessID));
            more = Process32NextW(snapshot.0, &mut entry);
        }
        ensure!(!all.is_empty(), "list processes: none listed");
        Ok(all)
    }
}

/// When the process started, and whether it is a command. `None` if it cannot be looked at.
fn inspect(pid: u32) -> Option<(u64, bool)> {
    let process = open_process(pid, PROCESS_QUERY_LIMITED_INFORMATION).ok()?;
    let (mut created, mut unused) = (FILETIME::default(), [FILETIME::default(); 3]);
    // SAFETY: an open process and places for the four times.
    let [exited, kernel, user] = &mut unused;
    if unsafe { GetProcessTimes(process.0, &mut created, exited, kernel, user) } == 0 {
        return None;
    }
    let born = (u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime);
    Some((born, carries_marker(&process).unwrap_or(false)))
}

/// Whether the process runs under a restricted identity that lists the marker.
fn carries_marker(process: &Handle) -> Result<bool> {
    let mut token = null_mut();
    // SAFETY: an open process and a place for the handle.
    if unsafe { OpenProcessToken(process.0, TOKEN_QUERY, &mut token) } == 0 {
        return Err(last("open a process's identity"));
    }
    let token = Handle(token);
    let marker = Sid::parse(MARKER)?;
    let info = token_info(token.0, TokenRestrictedSids)?;
    // SAFETY: the buffer holds what its class says.
    let found = unsafe {
        let groups = &*info.as_ptr().cast::<TOKEN_GROUPS>();
        std::slice::from_raw_parts(groups.Groups.as_ptr(), groups.GroupCount as usize)
            .iter()
            .any(|group| EqualSid(group.Sid, marker.0) != 0)
    };
    Ok(found)
}

/// The threads of one process. (A tool-help snapshot lists every thread of the computer and
/// took over 100 ms here, on every command.)
fn threads(process: HANDLE) -> Result<Vec<u32>> {
    let mut snapshot = null_mut();
    // SAFETY: a process opened for querying and a place for the snapshot.
    let code = unsafe { PssCaptureSnapshot(process, PSS_CAPTURE_THREADS, 0, &mut snapshot) };
    if code != 0 {
        return Err(os_error("list threads", code));
    }
    let mut marker = null_mut();
    // SAFETY: the default allocator and a place for the marker.
    let code = unsafe { PssWalkMarkerCreate(null(), &mut marker) };
    let mut ids = Vec::new();
    if code == 0 {
        let mut entry = PSS_THREAD_ENTRY::default();
        // SAFETY: the buffer is the entry this kind of walk fills.
        while unsafe {
            PssWalkSnapshot(
                snapshot,
                PSS_WALK_THREADS,
                marker,
                (&raw mut entry).cast(),
                size_of::<PSS_THREAD_ENTRY>() as u32,
            )
        } == 0
        {
            ids.push(entry.ThreadId);
        }
        // SAFETY: made above, freed once.
        unsafe { PssWalkMarkerFree(marker) };
    }
    // SAFETY: captured by this process, freed once.
    unsafe { PssFreeSnapshot(GetCurrentProcess(), snapshot) };
    ensure!(
        code == 0 && !ids.is_empty(),
        "list threads of a protected process"
    );
    Ok(ids)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_was_started_is_found_down_the_tree_but_not_commands_or_reused_numbers() {
        // 1 is protected (started at 100). 2 and 3 are its own, 4 is 3's. 5 is a command, and 6
        // what the command started. 7 names 1 as parent but is older: 1's number was used again.
        // 8 has ended. 9 is a second protected process.
        let listed = [
            (2, 1),
            (3, 1),
            (4, 3),
            (5, 1),
            (6, 5),
            (7, 1),
            (8, 1),
            (9, 1),
            (10, 11),
        ];
        let found = started_by(&[1, 9], &listed, |pid| match pid {
            1 | 9 => Some((100, false)),
            2..=4 | 6 => Some((200, false)),
            5 => Some((200, true)),
            7 => Some((50, false)),
            _ => None,
        });
        assert_eq!(found, [2, 3, 4]);
    }
}
