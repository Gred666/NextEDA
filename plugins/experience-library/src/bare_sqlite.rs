//! What SQLite asks of an operating system, for a build that has none (`SQLITE_OS_OTHER`): only
//! the time and random numbers. The library is read and written by `store`, not by SQLite.

use rusqlite::ffi;
use std::ffi::{c_char, c_int};
use std::hash::{BuildHasher, RandomState};
use std::time::{SystemTime, UNIX_EPOCH};

/// 1970 in the milliseconds of the Julian day, which SQLite counts in.
const UNIX_EPOCH_JULIAN_MS: i64 = 210_866_760_000_000;

/// Called by SQLite before its first use.
#[unsafe(no_mangle)]
extern "C" fn sqlite3_os_init() -> c_int {
    // SAFETY: a struct of numbers, pointers and optional functions, where all zeros means none.
    let system: &mut ffi::sqlite3_vfs = Box::leak(Box::new(unsafe { std::mem::zeroed() }));
    system.iVersion = 2;
    system.szOsFile = size_of::<ffi::sqlite3_file>() as c_int;
    system.mxPathname = 64;
    system.zName = c"none".as_ptr();
    system.xOpen = Some(no_files);
    system.xRandomness = Some(random);
    system.xCurrentTimeInt64 = Some(now);
    // SAFETY: registered for as long as the program runs.
    unsafe { ffi::sqlite3_vfs_register(system, 1) }
}

#[unsafe(no_mangle)]
extern "C" fn sqlite3_os_end() -> c_int {
    ffi::SQLITE_OK
}

unsafe extern "C" fn no_files(
    _: *mut ffi::sqlite3_vfs,
    _: *const c_char,
    _: *mut ffi::sqlite3_file,
    _: c_int,
    _: *mut c_int,
) -> c_int {
    ffi::SQLITE_CANTOPEN
}

unsafe extern "C" fn random(_: *mut ffi::sqlite3_vfs, len: c_int, to: *mut c_char) -> c_int {
    let state = RandomState::new();
    for at in 0..len as usize {
        // SAFETY: SQLite gives room for `len` bytes.
        unsafe { *to.add(at) = state.hash_one(at) as c_char };
    }
    len
}

unsafe extern "C" fn now(_: *mut ffi::sqlite3_vfs, to: *mut ffi::sqlite3_int64) -> c_int {
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    // SAFETY: SQLite gives a place for the answer.
    unsafe { *to = UNIX_EPOCH_JULIAN_MS + now.map_or(0, |d| d.as_millis() as i64) };
    ffi::SQLITE_OK
}
