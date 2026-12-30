//! Shared low-level filesystem containment and path utilities used by both the sandbox crate
//! and the engineering host.

use anyhow::{Context, Result, ensure};
use std::fs::{self, File};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

#[cfg(windows)]
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;

/// Format a path cleanly for cross-platform MCP JSON output, stripping Windows `\\?\` verbatim prefixes.
pub fn display_path(path: &Path) -> String {
    let raw = path.to_string_lossy();
    #[cfg(windows)]
    if let Some(unc) = raw.strip_prefix(r"\\?\UNC\") {
        return format!("//{}", unc.replace('\\', "/"));
    }
    #[cfg(windows)]
    let raw = raw.strip_prefix(r"\\?\").unwrap_or(&raw);
    raw.replace('\\', "/")
}

/// True if `meta` (from `symlink_metadata`) is a symbolic link or Windows reparse point/junction.
pub fn is_link_or_reparse(meta: &fs::Metadata) -> bool {
    if meta.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
            return true;
        }
    }
    false
}

/// `<unix ms, 13 digits>-<8 random hex>`: unique without coordination between hosts sharing a
/// readonly cache, and sorts by creation time, which the host relies on to keep the newest runs.
pub fn new_run_id() -> Result<String> {
    let mut random = [0u8; 4];
    getrandom::fill(&mut random).map_err(|e| anyhow::anyhow!("draw run id: {e}"))?;
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .context("system clock is before 1970")?
        .as_millis();
    Ok(format!("{millis:013}-{:08x}", u32::from_be_bytes(random)))
}

/// Create `path` if missing and verify it is a real directory (not a symlink or reparse point).
pub fn ensure_real_dir(path: &Path) -> Result<()> {
    match fs::symlink_metadata(path) {
        Ok(_) => ensure_existing_real_dir(path),
        Err(err) if err.kind() == ErrorKind::NotFound => fs::create_dir_all(path)
            .with_context(|| format!("create {}", path.display()))
            .and_then(|()| ensure_existing_real_dir(path)),
        Err(err) => Err(err).with_context(|| format!("inspect {}", path.display())),
    }
}

/// Verify an existing path is a real directory (not a symlink or reparse point).
pub fn ensure_existing_real_dir(path: &Path) -> Result<()> {
    let meta = fs::symlink_metadata(path)?;
    ensure!(
        !is_link_or_reparse(&meta) && meta.is_dir(),
        "refusing to use symlinked or non-directory run path {}",
        path.display()
    );
    Ok(())
}

/// `<runs_root>/<slug>/`, created if missing; refuses a link or junction at either level, since a
/// Node plugin is granted write access to this directory.
pub fn plugin_runs_dir(runs_root: &Path, slug: &str) -> Result<PathBuf> {
    ensure_real_dir(runs_root)?;
    let plugin_runs = runs_root.join(slug);
    ensure_real_dir(&plugin_runs)?;
    Ok(plugin_runs)
}

/// Open `path` for reading and confirm, on the open handle, that it really is the regular file at
/// `expected` (a path free of links under a canonical root). Checking the path first and reading
/// it afterwards would follow a link a plugin swaps in between the two.
pub fn open_contained(path: &Path, expected: &Path) -> Result<File> {
    #[cfg(any(test, feature = "test-hooks"))]
    test_hooks::before_open();
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::custom_flags(&mut options, libc::O_NOFOLLOW);
    let file = options.open(path)?;
    let real = final_path(&file).context("resolve the opened file")?;
    ensure!(
        same_path(&real, expected),
        "refusing to follow a link or reparse point: opened {} instead of {}",
        display_path(&real),
        display_path(expected)
    );
    ensure!(
        file.metadata()?.is_file(),
        "{} is not a regular file",
        display_path(expected)
    );
    Ok(file)
}

/// Windows and macOS file systems are case-insensitive by default; the handle reports the case on disk.
pub fn same_path(a: &Path, b: &Path) -> bool {
    if cfg!(any(windows, target_vendor = "apple")) {
        a.to_string_lossy()
            .eq_ignore_ascii_case(&b.to_string_lossy())
    } else {
        a == b
    }
}

#[cfg(windows)]
fn final_path(file: &File) -> std::io::Result<PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_NAME_NORMALIZED, GetFinalPathNameByHandleW, VOLUME_NAME_DOS,
    };
    let mut buf = vec![0u16; 512];
    loop {
        // SAFETY: `buf` holds `buf.len()` u16s and the handle stays open for the call.
        let n = unsafe {
            GetFinalPathNameByHandleW(
                file.as_raw_handle(),
                buf.as_mut_ptr(),
                buf.len() as u32,
                FILE_NAME_NORMALIZED | VOLUME_NAME_DOS,
            )
        } as usize;
        if n == 0 {
            return Err(std::io::Error::last_os_error());
        }
        if n < buf.len() {
            return Ok(PathBuf::from(std::ffi::OsString::from_wide(&buf[..n])));
        }
        buf.resize(n + 1, 0);
    }
}

#[cfg(any(target_os = "linux", target_os = "android"))]
fn final_path(file: &File) -> std::io::Result<PathBuf> {
    use std::os::fd::AsRawFd;
    fs::read_link(format!("/proc/self/fd/{}", file.as_raw_fd()))
}

#[cfg(target_vendor = "apple")]
fn final_path(file: &File) -> std::io::Result<PathBuf> {
    use std::os::fd::AsRawFd;
    use std::os::unix::ffi::OsStrExt;
    let mut buf = vec![0u8; libc::PATH_MAX as usize];
    // SAFETY: F_GETPATH writes a NUL-terminated path of at most PATH_MAX bytes into `buf`.
    if unsafe { libc::fcntl(file.as_raw_fd(), libc::F_GETPATH, buf.as_mut_ptr()) } == -1 {
        return Err(std::io::Error::last_os_error());
    }
    let len = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    Ok(PathBuf::from(std::ffi::OsStr::from_bytes(&buf[..len])))
}

#[cfg(not(any(
    windows,
    target_os = "linux",
    target_os = "android",
    target_vendor = "apple"
)))]
fn final_path(_file: &File) -> std::io::Result<PathBuf> {
    Err(std::io::Error::new(
        ErrorKind::Unsupported,
        "cannot verify an open file's path on this platform",
    ))
}

/// Lets a test act in the window between a path check and the open in [`open_contained`].
#[cfg(any(test, feature = "test-hooks"))]
pub mod test_hooks {
    use std::cell::RefCell;

    type Hook = Box<dyn FnMut()>;

    thread_local! {
        static BEFORE_OPEN: RefCell<Option<Hook>> = const { RefCell::new(None) };
    }

    /// Run `hook` before every open on this thread, or stop doing so.
    pub fn set_before_open(hook: Option<Hook>) {
        BEFORE_OPEN.with(|slot| *slot.borrow_mut() = hook);
    }

    pub(super) fn before_open() {
        BEFORE_OPEN.with(|slot| {
            if let Some(hook) = slot.borrow_mut().as_mut() {
                hook()
            }
        });
    }
}
