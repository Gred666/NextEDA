//! Linux process plugin sandbox (#616 Phase 1): Landlock LSM + unified seccomp-bpf via `libc`.
//!
//! Zero external binaries and zero extra Rust crates beyond `libc` (keeping `nexteda-host` at its
//! existing dependency count). Fails closed on kernels without Landlock (< 5.13 or LSM disabled).
//!
//! Threat model & invariants (see `docs/Unix系统沙箱方案.md` §4.1):
//! - **Filesystem (Landlock ABI v1–v6+)**: strict allowlist. Grants read+exec only on the target
//!   interpreter binary itself, standard shared-library trees, and any plugin runtime library dir;
//!   never grants `/bin` or `/usr/bin`. Grants read-only on the plugin dir, staged inputs, packs,
//!   and minimal OS runtime files (`/etc/ld.so.cache`, `/etc/ssl/openssl.cnf`, timezone, `/dev/urandom`,
//!   `/proc/self`, CPU topology). Grants read+write only on `runs/<slug>`, `plugin-data/<slug>`,
//!   workcopy copies, and `/dev/null`. `<data_dir>/evidence-ed25519.key` and `.nexteda/dag/` are
//!   unreachable (`EACCES`).
//! - **Network & syscalls (single unified seccomp-bpf filter)**:
//!   - Validates `AUDIT_ARCH` (`x86_64` / `aarch64`) and rejects x86_64 x32 ABI (`nr >= 0x4000_0000`).
//!   - Denies `socket` unconditionally (`EPERM`), blocking IPv4/IPv6 TCP/UDP, raw, Netlink, Vsock,
//!     and pathname Unix sockets (D-Bus, ssh-agent, Docker); allows `socketpair` (unnamed intra-process).
//!     Also denies `connect`/`bind`/`listen`/`accept`/`accept4` in depth.
//!   - Denies new processes & session escapes (`fork`, `vfork`, `setsid`, `clone` without `CLONE_THREAD`,
//!     `clone3 -> ENOSYS` so glibc/Node/Python fall back to `clone(CLONE_THREAD)`).
//!   - Denies metadata mutations on arbitrary paths Landlock does not mediate (`chmod`, `fchmodat`,
//!     `fchmodat2`, `chown*`, `utime*`, `*xattr`). Allows `fchmod(fd, mode)` without setuid/setgid
//!     bits so standard copy helpers (Node `fs.copyFileSync` / libuv, Rust `std::fs::copy`) work in
//!     writable run directories; files outside the Landlock allowlist remain unreachable because
//!     Landlock blocks opening them and Linux rejects `fchmod` on `O_PATH` descriptors (`EBADF`).
//!     Residual limit: a same-UID plugin can still `fchmod` files it may open `O_RDONLY` (its own
//!     plugin directory or ephemeral staged inputs), though it cannot alter their content or set
//!     setuid/setgid bits.
//!   - Denies keyring, ptrace, cross-process VM, bpf, io_uring, pidfd, namespaces/mounts, and
//!     terminal injection (`ioctl` `TIOCSTI` / `TIOCLINUX`).
//!   - Closes inherited file descriptors >= 3 (`close_range` + `/proc/self/fd` fallback) before `execve`.
//!   - On Landlock ABI < 3 (no `TRUNCATE` right), blocks `truncate`/`ftruncate`/`openat(O_TRUNC)`/
//!     `open(O_TRUNC)`/`creat` and returns `ENOSYS` for `openat2`.
//!   - On Landlock ABI < 6 (no `SCOPE_SIGNAL`), restricts `kill`/`tgkill` to `self_pid` and denies
//!     `tkill`/`rt_sigqueueinfo`/`rt_tgsigqueueinfo`.

use anyhow::{Context, Result, bail, ensure};
use std::ffi::{CString, OsString};
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;

const LANDLOCK_CREATE_RULESET_VERSION: u32 = 1 << 0;
const LANDLOCK_RULE_PATH_BENEATH: u32 = 1;

const ACCESS_FS_EXECUTE: u64 = 1 << 0;
const ACCESS_FS_WRITE_FILE: u64 = 1 << 1;
const ACCESS_FS_READ_FILE: u64 = 1 << 2;
const ACCESS_FS_READ_DIR: u64 = 1 << 3;
const ACCESS_FS_REMOVE_DIR: u64 = 1 << 4;
const ACCESS_FS_REMOVE_FILE: u64 = 1 << 5;
const ACCESS_FS_MAKE_CHAR: u64 = 1 << 6;
const ACCESS_FS_MAKE_DIR: u64 = 1 << 7;
const ACCESS_FS_MAKE_REG: u64 = 1 << 8;
const ACCESS_FS_MAKE_SOCK: u64 = 1 << 9;
const ACCESS_FS_MAKE_FIFO: u64 = 1 << 10;
const ACCESS_FS_MAKE_BLOCK: u64 = 1 << 11;
const ACCESS_FS_MAKE_SYM: u64 = 1 << 12;
const ACCESS_FS_REFER: u64 = 1 << 13;
const ACCESS_FS_TRUNCATE: u64 = 1 << 14;
const ACCESS_FS_IOCTL_DEV: u64 = 1 << 15;

const ACCESS_NET_BIND_TCP: u64 = 1 << 0;
const ACCESS_NET_CONNECT_TCP: u64 = 1 << 1;

const SCOPE_ABSTRACT_UNIX_SOCKET: u64 = 1 << 0;
const SCOPE_SIGNAL: u64 = 1 << 1;

/// Landlock rejects directory-only access bits with `EINVAL` when applied to a regular file or device.
const FILE_ONLY_MASK: u64 = ACCESS_FS_EXECUTE
    | ACCESS_FS_WRITE_FILE
    | ACCESS_FS_READ_FILE
    | ACCESS_FS_TRUNCATE
    | ACCESS_FS_IOCTL_DEV;

/// Universal Linux syscall numbers on both `x86_64` and `aarch64` (defined here so older `libc`
/// target modules that omit them still build cleanly).
const SYS_CLOSE_RANGE: libc::c_long = 436;
const SYS_FCHMODAT2: i64 = 452;
const SYS_PIDFD_GETFD: i64 = 438;
const CLOSE_RANGE_CLOEXEC: u32 = 1 << 2;

const TIOCLINUX: u32 = 0x541C;
const FCHMOD_FORBIDDEN_MODE_BITS: u32 = libc::S_ISUID | libc::S_ISGID;

/// Namespace flags that `clone` must never carry even if `CLONE_THREAD` is also set.
const CLONE_NEW_MASK: u32 = (libc::CLONE_NEWNS
    | libc::CLONE_NEWCGROUP
    | libc::CLONE_NEWUTS
    | libc::CLONE_NEWIPC
    | libc::CLONE_NEWUSER
    | libc::CLONE_NEWPID
    | libc::CLONE_NEWNET
    | 0x0000_0080) as u32; // CLONE_NEWTIME

#[repr(C)]
struct LandlockRulesetAttr {
    handled_access_fs: u64,
    handled_access_net: u64,
    scoped: u64,
}

#[repr(C, packed)]
struct LandlockPathBeneathAttr {
    allowed_access: u64,
    parent_fd: i32,
}

// Linux UAPI `struct landlock_path_beneath_attr` is packed to 12 bytes on every architecture.
const _: () = assert!(std::mem::size_of::<LandlockPathBeneathAttr>() == 12);
const _: () = assert!(std::mem::size_of::<LandlockRulesetAttr>() == 24);

/// Query the running kernel's Landlock ABI version (1..=N), or an error if unsupported/disabled.
pub fn query_landlock_abi() -> io::Result<i32> {
    // SAFETY: `LANDLOCK_CREATE_RULESET_VERSION` takes a NULL attr pointer and size 0.
    let rc = unsafe {
        libc::syscall(
            libc::SYS_landlock_create_ruleset,
            std::ptr::null::<LandlockRulesetAttr>(),
            0usize,
            LANDLOCK_CREATE_RULESET_VERSION,
        )
    };
    if rc < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(rc as i32)
    }
}

/// Confirm this Linux kernel supports Landlock (5.13+ with Landlock LSM enabled) and return its ABI.
pub fn available() -> Result<i32> {
    #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
    bail!("这台 Linux 设备的 CPU 架构尚未支持系统沙箱（仅支持 x86_64 与 aarch64）");

    match query_landlock_abi() {
        Ok(abi) if abi >= 1 => Ok(abi),
        Ok(abi) => bail!(
            "这台电脑的 Linux Landlock ABI 版本无效（{abi}），装来的插件不在容器外运行。需要内核 5.13 及以上并启用 Landlock LSM"
        ),
        Err(err) => bail!(
            "这台电脑不支持 Linux Landlock 系统沙箱（{err}），装来的插件不在容器外运行。需要内核 5.13 及以上并在启动参数中启用 Landlock LSM"
        ),
    }
}

/// Mark the host process non-dumpable so non-root processes (including sandboxed plugins) cannot
/// read `/proc/<host_pid>/environ` or `/proc/<host_pid>/mem`.
pub fn protect_host_dumpable() {
    // SAFETY: plain prctl on the calling process; failure is non-fatal on exotic kernels.
    unsafe {
        libc::prctl(libc::PR_SET_DUMPABLE, 0, 0, 0, 0);
    }
}

fn handled_fs_mask(abi: i32) -> u64 {
    let mut mask = ACCESS_FS_EXECUTE
        | ACCESS_FS_WRITE_FILE
        | ACCESS_FS_READ_FILE
        | ACCESS_FS_READ_DIR
        | ACCESS_FS_REMOVE_DIR
        | ACCESS_FS_REMOVE_FILE
        | ACCESS_FS_MAKE_CHAR
        | ACCESS_FS_MAKE_DIR
        | ACCESS_FS_MAKE_REG
        | ACCESS_FS_MAKE_SOCK
        | ACCESS_FS_MAKE_FIFO
        | ACCESS_FS_MAKE_BLOCK
        | ACCESS_FS_MAKE_SYM;
    if abi >= 2 {
        mask |= ACCESS_FS_REFER;
    }
    if abi >= 3 {
        mask |= ACCESS_FS_TRUNCATE;
    }
    if abi >= 5 {
        mask |= ACCESS_FS_IOCTL_DEV;
    }
    mask
}

/// Standard read+exec shared-library directories across Debian/Ubuntu/Fedora/Arch.
/// Never includes `/bin` or `/usr/bin`.
const SYSTEM_RX_PATHS: &[&str] = &[
    "/usr/lib",
    "/usr/lib64",
    "/usr/lib32",
    "/lib",
    "/lib64",
    "/usr/local/lib",
    "/usr/local/lib64",
];

/// Minimal read-only OS metadata files needed by glibc, OpenSSL (Node 26 reads
/// `/etc/ssl/openssl.cnf` on startup and exits 13 on `EACCES`), timezone/ICU, Python stdlib
/// metadata, PRNG, self procfs, and CPU count detection.
const SYSTEM_RO_PATHS: &[&str] = &[
    "/etc/ld.so.cache",
    "/etc/ld.so.conf",
    "/etc/ld.so.conf.d",
    "/etc/ssl/openssl.cnf",
    "/etc/ssl/certs",
    "/etc/pki/tls/openssl.cnf",
    "/etc/pki/tls/certs",
    "/etc/localtime",
    "/usr/share/zoneinfo",
    "/usr/share/icu",
    "/usr/share/python3",
    "/dev/urandom",
    "/dev/random",
    "/dev/zero",
    "/proc/self",
    "/proc/cpuinfo",
    "/proc/meminfo",
    "/sys/devices/system/cpu",
    "/sys/fs/cgroup",
];

const SYSTEM_RW_PATHS: &[&str] = &["/dev/null"];

fn add_landlock_path(
    ruleset_fd: i32,
    fs_mask: u64,
    path: &Path,
    mut rights: u64,
    optional: bool,
) -> Result<()> {
    let cpath = CString::new(path.as_os_str().as_bytes())
        .with_context(|| format!("path contains NUL byte: {}", path.display()))?;
    // Follow symlinks (no O_NOFOLLOW) so distro links like `/lib -> usr/lib` or
    // `/etc/ssl/openssl.cnf` open the actual target inode Landlock mediates.
    // SAFETY: NUL-terminated path with valid flags.
    let pfd = unsafe { libc::open(cpath.as_ptr(), libc::O_PATH | libc::O_CLOEXEC) };
    if pfd < 0 {
        let err = io::Error::last_os_error();
        if optional
            && matches!(
                err.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::PermissionDenied
            )
        {
            return Ok(());
        }
        return Err(err).with_context(|| format!("open {} for Landlock rule", path.display()));
    }
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    // SAFETY: valid open O_PATH descriptor and writable stat buffer.
    let st_rc = unsafe { libc::fstat(pfd, &mut st) };
    if st_rc != 0 {
        let err = io::Error::last_os_error();
        // SAFETY: descriptor opened above.
        unsafe { libc::close(pfd) };
        return Err(err).with_context(|| format!("fstat {} for Landlock rule", path.display()));
    }
    rights &= fs_mask;
    if (st.st_mode & libc::S_IFMT) != libc::S_IFDIR {
        rights &= FILE_ONLY_MASK;
    }
    if rights == 0 {
        // SAFETY: descriptor opened above.
        unsafe { libc::close(pfd) };
        return Ok(());
    }
    let rule = LandlockPathBeneathAttr {
        allowed_access: rights,
        parent_fd: pfd,
    };
    // SAFETY: valid ruleset_fd and packed attr pointing to open `pfd`.
    let rc = unsafe {
        libc::syscall(
            libc::SYS_landlock_add_rule,
            ruleset_fd,
            LANDLOCK_RULE_PATH_BENEATH,
            &rule as *const LandlockPathBeneathAttr,
            0u32,
        )
    };
    let err = if rc < 0 {
        Some(io::Error::last_os_error())
    } else {
        None
    };
    // SAFETY: descriptor opened above.
    unsafe { libc::close(pfd) };
    if let Some(err) = err {
        return Err(err).with_context(|| format!("add Landlock rule for {}", path.display()));
    }
    Ok(())
}

fn enforce_landlock(ro: &[PathBuf], rx: &[PathBuf], rw: &[PathBuf], program: &Path) -> Result<i32> {
    let abi = available()?;
    let fs_mask = handled_fs_mask(abi);
    let attr = LandlockRulesetAttr {
        handled_access_fs: fs_mask,
        handled_access_net: if abi >= 4 {
            ACCESS_NET_BIND_TCP | ACCESS_NET_CONNECT_TCP
        } else {
            0
        },
        scoped: if abi >= 6 {
            SCOPE_ABSTRACT_UNIX_SOCKET | SCOPE_SIGNAL
        } else {
            0
        },
    };
    let attr_size = if abi >= 6 {
        24usize
    } else if abi >= 4 {
        16usize
    } else {
        8usize
    };
    // SAFETY: `attr` is valid for `attr_size` bytes matching the kernel ABI.
    let fd = unsafe {
        libc::syscall(
            libc::SYS_landlock_create_ruleset,
            &attr as *const LandlockRulesetAttr,
            attr_size,
            0u32,
        )
    };
    if fd < 0 {
        return Err(io::Error::last_os_error()).context("landlock_create_ruleset");
    }
    let ruleset_fd = fd as i32;

    let ro_bits = ACCESS_FS_READ_FILE | ACCESS_FS_READ_DIR;
    let rx_bits = ro_bits | ACCESS_FS_EXECUTE;
    let rw_bits = ro_bits
        | ACCESS_FS_WRITE_FILE
        | ACCESS_FS_REMOVE_DIR
        | ACCESS_FS_REMOVE_FILE
        | ACCESS_FS_MAKE_DIR
        | ACCESS_FS_MAKE_REG
        | ACCESS_FS_MAKE_SYM
        | ACCESS_FS_REFER
        | ACCESS_FS_TRUNCATE;

    let add_all = || -> Result<()> {
        // Explicit target executable (single file, canonicalized).
        let canonical_prog = program
            .canonicalize()
            .with_context(|| format!("resolve sandbox program {}", program.display()))?;
        add_landlock_path(ruleset_fd, fs_mask, &canonical_prog, rx_bits, false)?;

        for p in SYSTEM_RX_PATHS {
            add_landlock_path(ruleset_fd, fs_mask, Path::new(p), rx_bits, true)?;
        }
        for p in SYSTEM_RO_PATHS {
            add_landlock_path(ruleset_fd, fs_mask, Path::new(p), ro_bits, true)?;
        }
        for p in SYSTEM_RW_PATHS {
            add_landlock_path(ruleset_fd, fs_mask, Path::new(p), rw_bits, true)?;
        }
        for p in ro {
            add_landlock_path(ruleset_fd, fs_mask, p, ro_bits, false)?;
        }
        for p in rx {
            add_landlock_path(ruleset_fd, fs_mask, p, rx_bits, false)?;
        }
        for p in rw {
            add_landlock_path(ruleset_fd, fs_mask, p, rw_bits, false)?;
        }

        // SAFETY: PR_SET_NO_NEW_PRIVS is required before landlock_restrict_self.
        if unsafe { libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) } != 0 {
            return Err(io::Error::last_os_error()).context("prctl(PR_SET_NO_NEW_PRIVS)");
        }
        // SAFETY: valid ruleset_fd owned by this function.
        if unsafe { libc::syscall(libc::SYS_landlock_restrict_self, ruleset_fd, 0u32) } != 0 {
            return Err(io::Error::last_os_error()).context("landlock_restrict_self");
        }
        Ok(())
    };

    let result = add_all();
    // SAFETY: always close ruleset_fd before execve or error return.
    unsafe { libc::close(ruleset_fd) };
    result?;
    Ok(abi)
}

// --- Classic BPF seccomp filter builder ---

const BPF_LD: u16 = 0x00;
const BPF_W: u16 = 0x00;
const BPF_ABS: u16 = 0x20;
const BPF_JMP: u16 = 0x05;
const BPF_JEQ: u16 = 0x10;
const BPF_JGE: u16 = 0x30;
const BPF_JSET: u16 = 0x40;
const BPF_K: u16 = 0x00;
const BPF_RET: u16 = 0x06;

const SECCOMP_RET_KILL_PROCESS: u32 = 0x8000_0000;
const SECCOMP_RET_ERRNO: u32 = 0x0005_0000;
const SECCOMP_RET_ALLOW: u32 = 0x7fff_0000;

/// Offsets inside `struct seccomp_data` on little-endian 64-bit Linux (`x86_64`, `aarch64`).
const OFF_NR: u32 = 0;
const OFF_ARCH: u32 = 4;
const OFF_ARG0_LO: u32 = 16;
const OFF_ARG0_HI: u32 = 20;
const OFF_ARG1_LO: u32 = 24;
const OFF_ARG2_LO: u32 = 32;

#[cfg(target_arch = "x86_64")]
const AUDIT_ARCH: u32 = 0xC000_003E;
#[cfg(target_arch = "aarch64")]
const AUDIT_ARCH: u32 = 0xC000_00B7;

#[cfg(target_arch = "x86_64")]
const X32_SYSCALL_BIT: u32 = 0x4000_0000;

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct SockFilter {
    code: u16,
    jt: u8,
    jf: u8,
    k: u32,
}

#[repr(C)]
struct SockFprog {
    len: u16,
    filter: *const SockFilter,
}

const fn stmt(code: u16, k: u32) -> SockFilter {
    SockFilter {
        code,
        jt: 0,
        jf: 0,
        k,
    }
}

const fn jump(code: u16, k: u32, jt: u8, jf: u8) -> SockFilter {
    SockFilter { code, jt, jf, k }
}

const fn ret_errno(errno: i32) -> u32 {
    SECCOMP_RET_ERRNO | ((errno as u32) & 0x0000_ffff)
}

/// Build the single unified seccomp-bpf filter for the detected `landlock_abi` and process `self_pid`.
pub(crate) fn build_seccomp_filter(landlock_abi: i32, self_pid: u32) -> Vec<SockFilter> {
    let eperm = ret_errno(libc::EPERM);
    let enosys = ret_errno(libc::ENOSYS);
    let mut f = Vec::with_capacity(140);

    // 1. Validate architecture strictly; wrong ABI (e.g. i386 int 0x80) kills the process.
    f.push(stmt(BPF_LD | BPF_W | BPF_ABS, OFF_ARCH));
    f.push(jump(BPF_JMP | BPF_JEQ | BPF_K, AUDIT_ARCH, 1, 0));
    f.push(stmt(BPF_RET | BPF_K, SECCOMP_RET_KILL_PROCESS));

    // 2. Load syscall number.
    f.push(stmt(BPF_LD | BPF_W | BPF_ABS, OFF_NR));

    // 3. Reject x32 ABI syscalls on x86_64 (`__X32_SYSCALL_BIT = 0x4000_0000`), which share
    //    `AUDIT_ARCH_X86_64` and would otherwise bypass syscall-number matching.
    #[cfg(target_arch = "x86_64")]
    {
        f.push(jump(BPF_JMP | BPF_JGE | BPF_K, X32_SYSCALL_BIT, 0, 1));
        f.push(stmt(BPF_RET | BPF_K, eperm));
    }

    // 4. Return ENOSYS for newer syscalls whose pointer arguments seccomp cannot inspect, so
    //    glibc/Node/Python cleanly fall back to `clone` (and `openat` on ABI < 3).
    f.push(jump(
        BPF_JMP | BPF_JEQ | BPF_K,
        libc::SYS_clone3 as u32,
        0,
        1,
    ));
    f.push(stmt(BPF_RET | BPF_K, enosys));
    if landlock_abi < 3 {
        f.push(jump(
            BPF_JMP | BPF_JEQ | BPF_K,
            libc::SYS_openat2 as u32,
            0,
            1,
        ));
        f.push(stmt(BPF_RET | BPF_K, enosys));
    }

    // 5. Unconditionally blocked syscalls -> EPERM.
    let mut deny: Vec<i64> = vec![
        // All sockets (TCP, UDP, raw, Netlink, Vsock, pathname/abstract Unix). `socketpair` stays allowed.
        libc::SYS_socket,
        libc::SYS_connect,
        libc::SYS_bind,
        libc::SYS_listen,
        libc::SYS_accept,
        libc::SYS_accept4,
        // Session & process-group escape
        libc::SYS_setsid,
        // Path-based metadata writes not mediated by Landlock (`fchmod` is filtered below so
        // `fs.copyFileSync` / `std::fs::copy` work on already-opened writable FDs without exposing
        // files outside Landlock, since `fchmod` on `O_PATH` fails with `EBADF`).
        libc::SYS_fchmodat,
        SYS_FCHMODAT2,
        libc::SYS_fchown,
        libc::SYS_fchownat,
        libc::SYS_utimensat,
        libc::SYS_setxattr,
        libc::SYS_lsetxattr,
        libc::SYS_fsetxattr,
        libc::SYS_removexattr,
        libc::SYS_lremovexattr,
        libc::SYS_fremovexattr,
        // Keyring, ptrace, cross-process memory, BPF, io_uring, pidfd, namespace/mount/handle escapes
        libc::SYS_keyctl,
        libc::SYS_add_key,
        libc::SYS_request_key,
        libc::SYS_ptrace,
        libc::SYS_process_vm_readv,
        libc::SYS_process_vm_writev,
        libc::SYS_bpf,
        libc::SYS_io_uring_setup,
        libc::SYS_io_uring_enter,
        libc::SYS_io_uring_register,
        libc::SYS_pidfd_open,
        libc::SYS_pidfd_send_signal,
        SYS_PIDFD_GETFD,
        libc::SYS_unshare,
        libc::SYS_setns,
        libc::SYS_mount,
        libc::SYS_umount2,
        libc::SYS_pivot_root,
        libc::SYS_chroot,
        libc::SYS_open_by_handle_at,
        libc::SYS_name_to_handle_at,
        libc::SYS_userfaultfd,
        libc::SYS_perf_event_open,
        libc::SYS_kexec_load,
    ];
    #[cfg(target_arch = "x86_64")]
    {
        deny.extend([
            libc::SYS_fork,
            libc::SYS_vfork,
            libc::SYS_chmod,
            libc::SYS_chown,
            libc::SYS_lchown,
            libc::SYS_utime,
            libc::SYS_utimes,
            libc::SYS_futimesat,
        ]);
    }
    if landlock_abi < 3 {
        deny.extend([libc::SYS_truncate, libc::SYS_ftruncate]);
        #[cfg(target_arch = "x86_64")]
        deny.push(libc::SYS_creat);
    }
    if landlock_abi < 6 {
        deny.extend([
            libc::SYS_tkill,
            libc::SYS_rt_sigqueueinfo,
            libc::SYS_rt_tgsigqueueinfo,
        ]);
    }
    for nr in deny {
        f.push(jump(BPF_JMP | BPF_JEQ | BPF_K, nr as u32, 0, 1));
        f.push(stmt(BPF_RET | BPF_K, eperm));
    }

    // 6. `clone(flags, ...)`: allow ONLY thread creation (`CLONE_THREAD` set and no `CLONE_NEW*`).
    //    `flags` is arg0 on both x86_64 and aarch64. Returning ALLOW/EPERM directly preserves `A = nr`
    //    along the non-matching path.
    f.push(jump(
        BPF_JMP | BPF_JEQ | BPF_K,
        libc::SYS_clone as u32,
        0,
        5,
    ));
    f.push(stmt(BPF_LD | BPF_W | BPF_ABS, OFF_ARG0_LO));
    f.push(jump(
        BPF_JMP | BPF_JSET | BPF_K,
        libc::CLONE_THREAD as u32,
        0,
        2,
    ));
    f.push(jump(BPF_JMP | BPF_JSET | BPF_K, CLONE_NEW_MASK, 1, 0));
    f.push(stmt(BPF_RET | BPF_K, SECCOMP_RET_ALLOW));
    f.push(stmt(BPF_RET | BPF_K, eperm));

    // 7. `fchmod(fd, mode)`: allow regular permission copies (`fs.copyFileSync` / libuv passes
    //    `st_mode` including `S_IFREG`), but deny setuid/setgid bits.
    f.push(jump(
        BPF_JMP | BPF_JEQ | BPF_K,
        libc::SYS_fchmod as u32,
        0,
        4,
    ));
    f.push(stmt(BPF_LD | BPF_W | BPF_ABS, OFF_ARG1_LO));
    f.push(jump(
        BPF_JMP | BPF_JSET | BPF_K,
        FCHMOD_FORBIDDEN_MODE_BITS,
        0,
        1,
    ));
    f.push(stmt(BPF_RET | BPF_K, eperm));
    f.push(stmt(BPF_RET | BPF_K, SECCOMP_RET_ALLOW));

    // 8. `ioctl(fd, request, ...)`: deny terminal input injection (`TIOCSTI`, `TIOCLINUX`).
    f.push(jump(
        BPF_JMP | BPF_JEQ | BPF_K,
        libc::SYS_ioctl as u32,
        0,
        5,
    ));
    f.push(stmt(BPF_LD | BPF_W | BPF_ABS, OFF_ARG1_LO));
    f.push(jump(BPF_JMP | BPF_JEQ | BPF_K, libc::TIOCSTI as u32, 1, 0));
    f.push(jump(BPF_JMP | BPF_JEQ | BPF_K, TIOCLINUX, 0, 1));
    f.push(stmt(BPF_RET | BPF_K, eperm));
    f.push(stmt(BPF_RET | BPF_K, SECCOMP_RET_ALLOW));

    // 8. On Landlock ABI < 3 (no `LANDLOCK_ACCESS_FS_TRUNCATE`), block `O_TRUNC` opens.
    if landlock_abi < 3 {
        f.push(jump(
            BPF_JMP | BPF_JEQ | BPF_K,
            libc::SYS_openat as u32,
            0,
            4,
        ));
        f.push(stmt(BPF_LD | BPF_W | BPF_ABS, OFF_ARG2_LO));
        f.push(jump(BPF_JMP | BPF_JSET | BPF_K, libc::O_TRUNC as u32, 0, 1));
        f.push(stmt(BPF_RET | BPF_K, eperm));
        f.push(stmt(BPF_RET | BPF_K, SECCOMP_RET_ALLOW));

        #[cfg(target_arch = "x86_64")]
        {
            f.push(jump(BPF_JMP | BPF_JEQ | BPF_K, libc::SYS_open as u32, 0, 4));
            f.push(stmt(BPF_LD | BPF_W | BPF_ABS, OFF_ARG1_LO));
            f.push(jump(BPF_JMP | BPF_JSET | BPF_K, libc::O_TRUNC as u32, 0, 1));
            f.push(stmt(BPF_RET | BPF_K, eperm));
            f.push(stmt(BPF_RET | BPF_K, SECCOMP_RET_ALLOW));
        }
    }

    // 9. On Landlock ABI < 6 (no `LANDLOCK_SCOPE_SIGNAL`), restrict `kill`/`tgkill` to `self_pid`.
    if landlock_abi < 6 {
        for sig_nr in [libc::SYS_kill, libc::SYS_tgkill] {
            f.push(jump(BPF_JMP | BPF_JEQ | BPF_K, sig_nr as u32, 0, 6));
            f.push(stmt(BPF_LD | BPF_W | BPF_ABS, OFF_ARG0_HI));
            f.push(jump(BPF_JMP | BPF_JEQ | BPF_K, 0, 0, 2));
            f.push(stmt(BPF_LD | BPF_W | BPF_ABS, OFF_ARG0_LO));
            f.push(jump(BPF_JMP | BPF_JEQ | BPF_K, self_pid, 1, 0));
            f.push(stmt(BPF_RET | BPF_K, eperm));
            f.push(stmt(BPF_RET | BPF_K, SECCOMP_RET_ALLOW));
        }
    }

    f.push(stmt(BPF_RET | BPF_K, SECCOMP_RET_ALLOW));
    f
}

fn install_seccomp(filter: &[SockFilter]) -> Result<()> {
    let len = u16::try_from(filter.len()).context("seccomp filter exceeds BPF_MAXINSNS")?;
    let prog = SockFprog {
        len,
        filter: filter.as_ptr(),
    };
    // SAFETY: PR_SET_NO_NEW_PRIVS is already set by Landlock; set again defensively.
    if unsafe { libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) } != 0 {
        return Err(io::Error::last_os_error()).context("prctl(PR_SET_NO_NEW_PRIVS)");
    }
    // SAFETY: `prog` points to the live `filter` slice for the duration of the syscall.
    if unsafe {
        libc::prctl(
            libc::PR_SET_SECCOMP,
            libc::SECCOMP_MODE_FILTER,
            &prog as *const SockFprog,
        )
    } != 0
    {
        return Err(io::Error::last_os_error()).context("prctl(PR_SET_SECCOMP)");
    }
    Ok(())
}

/// Mark every file descriptor >= 3 `FD_CLOEXEC` so nothing the host inherited from its parent
/// leaks across `execve` into the plugin.
fn close_extra_fds() -> Result<()> {
    // SAFETY: `close_range(3, u32::MAX, CLOSE_RANGE_CLOEXEC)` needs no memory pointers.
    let rc = unsafe { libc::syscall(SYS_CLOSE_RANGE, 3u32, u32::MAX, CLOSE_RANGE_CLOEXEC) };
    if rc == 0 {
        return Ok(());
    }
    let err = io::Error::last_os_error();
    if err.raw_os_error() != Some(libc::ENOSYS) && err.raw_os_error() != Some(libc::EINVAL) {
        return Err(err).context("close_range(3, MAX, CLOSE_RANGE_CLOEXEC)");
    }
    // Kernel < 5.11 fallback: scan `/proc/self/fd`.
    for entry in std::fs::read_dir("/proc/self/fd").context("read /proc/self/fd")? {
        let Ok(entry) = entry else { continue };
        if let Ok(fd) = entry.file_name().to_string_lossy().parse::<i32>()
            && fd >= 3
        {
            // SAFETY: setting FD_CLOEXEC on an open descriptor of this process.
            unsafe {
                libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC);
            }
        }
    }
    Ok(())
}

struct ExecSpec {
    ro: Vec<PathBuf>,
    rx: Vec<PathBuf>,
    rw: Vec<PathBuf>,
    program: PathBuf,
    args: Vec<OsString>,
}

fn parse_exec_args(arguments: &[OsString]) -> Result<ExecSpec> {
    const USAGE: &str = "usage: nexteda-host sandbox-exec [--ro <path>]... [--rx <path>]... [--rw <path>]... -- <program> [args]";
    let mut ro = Vec::new();
    let mut rx = Vec::new();
    let mut rw = Vec::new();
    let mut iter = arguments.iter();
    let mut saw_sep = false;
    while let Some(arg) = iter.next() {
        match arg.to_str() {
            Some("--ro") => ro.push(PathBuf::from(iter.next().context(USAGE)?)),
            Some("--rx") => rx.push(PathBuf::from(iter.next().context(USAGE)?)),
            Some("--rw") => rw.push(PathBuf::from(iter.next().context(USAGE)?)),
            Some("--") => {
                saw_sep = true;
                break;
            }
            _ => bail!("{USAGE}"),
        }
    }
    ensure!(saw_sep, "{USAGE}");
    let program = PathBuf::from(iter.next().context("sandbox-exec needs a program")?);
    let args: Vec<OsString> = iter.cloned().collect();
    Ok(ExecSpec {
        ro,
        rx,
        rw,
        program,
        args,
    })
}

/// `nexteda-host sandbox-exec [--ro <path>]... [--rx <path>]... [--rw <path>]... -- <program> [args]`:
/// closes extra FDs, locks down the process with Landlock + seccomp-bpf, and replaces itself via
/// `execve` with `<program>`.
pub fn exec(arguments: &[OsString]) -> Result<u32> {
    let spec = parse_exec_args(arguments)?;
    close_extra_fds()?;
    let abi = enforce_landlock(&spec.ro, &spec.rx, &spec.rw, &spec.program)
        .context("apply Linux Landlock sandbox")?;
    let filter = build_seccomp_filter(abi, std::process::id());
    install_seccomp(&filter).context("install Linux seccomp-bpf filter")?;
    let err = Command::new(&spec.program).args(&spec.args).exec();
    Err(anyhow::Error::new(err)
        .context(format!("exec sandboxed program {}", spec.program.display())))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Minimal classic BPF evaluator over `seccomp_data` to verify every jump offset across all
    /// Landlock ABI tiers (including ABI < 3 and ABI < 6 that newer host kernels do not emulate).
    fn eval_bpf(prog: &[SockFilter], arch: u32, nr: u32, args: [u64; 6]) -> u32 {
        let mut data = [0u8; 64];
        data[0..4].copy_from_slice(&nr.to_le_bytes());
        data[4..8].copy_from_slice(&arch.to_le_bytes());
        for (i, arg) in args.iter().enumerate() {
            let off = 16 + i * 8;
            data[off..off + 8].copy_from_slice(&arg.to_le_bytes());
        }
        let mut pc = 0usize;
        let mut acc = 0u32;
        while pc < prog.len() {
            let ins = prog[pc];
            pc += 1;
            match ins.code {
                c if c == (BPF_LD | BPF_W | BPF_ABS) => {
                    let off = ins.k as usize;
                    acc = u32::from_le_bytes(data[off..off + 4].try_into().unwrap());
                }
                c if c == (BPF_JMP | BPF_JEQ | BPF_K) => {
                    pc += if acc == ins.k { ins.jt } else { ins.jf } as usize;
                }
                c if c == (BPF_JMP | BPF_JGE | BPF_K) => {
                    pc += if acc >= ins.k { ins.jt } else { ins.jf } as usize;
                }
                c if c == (BPF_JMP | BPF_JSET | BPF_K) => {
                    pc += if (acc & ins.k) != 0 { ins.jt } else { ins.jf } as usize;
                }
                c if c == (BPF_RET | BPF_K) => return ins.k,
                other => panic!("unexpected BPF opcode {other:#x} at pc={pc}"),
            }
        }
        panic!("BPF program fell off the end without RET");
    }

    #[test]
    fn seccomp_filter_enforces_all_abi_tiers_and_jump_offsets() {
        let eperm = ret_errno(libc::EPERM);
        let enosys = ret_errno(libc::ENOSYS);
        let pid = 4242u32;

        let v7 = build_seccomp_filter(7, pid);
        let v5 = build_seccomp_filter(5, pid);
        let v2 = build_seccomp_filter(2, pid);
        assert!(v7.len() < v5.len() && v5.len() < v2.len() && v2.len() < 256);

        for f in [&v7, &v5, &v2] {
            // Wrong architecture kills process immediately.
            assert_eq!(
                eval_bpf(f, 0x4000_0003, 1, [0; 6]),
                SECCOMP_RET_KILL_PROCESS
            );
            // x32 ABI syscall bit rejected on x86_64.
            #[cfg(target_arch = "x86_64")]
            assert_eq!(
                eval_bpf(
                    f,
                    AUDIT_ARCH,
                    X32_SYSCALL_BIT | (libc::SYS_socket as u32),
                    [0; 6]
                ),
                eperm
            );
            // Basic syscalls allowed, blocked syscalls denied.
            assert_eq!(
                eval_bpf(f, AUDIT_ARCH, libc::SYS_read as u32, [0; 6]),
                SECCOMP_RET_ALLOW
            );
            assert_eq!(
                eval_bpf(f, AUDIT_ARCH, libc::SYS_socket as u32, [0; 6]),
                eperm
            );
            assert_eq!(
                eval_bpf(f, AUDIT_ARCH, libc::SYS_socketpair as u32, [0; 6]),
                SECCOMP_RET_ALLOW
            );
            assert_eq!(
                eval_bpf(f, AUDIT_ARCH, libc::SYS_clone3 as u32, [0; 6]),
                enosys
            );
            assert_eq!(
                eval_bpf(f, AUDIT_ARCH, libc::SYS_setsid as u32, [0; 6]),
                eperm
            );

            // clone: only CLONE_THREAD without CLONE_NEW* passes.
            assert_eq!(
                eval_bpf(f, AUDIT_ARCH, libc::SYS_clone as u32, [0; 6]),
                eperm
            );
            assert_eq!(
                eval_bpf(
                    f,
                    AUDIT_ARCH,
                    libc::SYS_clone as u32,
                    [libc::CLONE_THREAD as u64, 0, 0, 0, 0, 0]
                ),
                SECCOMP_RET_ALLOW
            );
            assert_eq!(
                eval_bpf(
                    f,
                    AUDIT_ARCH,
                    libc::SYS_clone as u32,
                    [
                        (libc::CLONE_THREAD | libc::CLONE_NEWUSER) as u64,
                        0,
                        0,
                        0,
                        0,
                        0
                    ]
                ),
                eperm
            );

            // fchmod: regular mode (including S_IFREG from libuv copyFileSync) allowed;
            // setuid/setgid bits and path-based fchmodat/chmod denied.
            assert_eq!(
                eval_bpf(
                    f,
                    AUDIT_ARCH,
                    libc::SYS_fchmod as u32,
                    [3, 0o100644, 0, 0, 0, 0]
                ),
                SECCOMP_RET_ALLOW
            );
            assert_eq!(
                eval_bpf(
                    f,
                    AUDIT_ARCH,
                    libc::SYS_fchmod as u32,
                    [3, 0o4755, 0, 0, 0, 0]
                ),
                eperm
            );
            assert_eq!(
                eval_bpf(
                    f,
                    AUDIT_ARCH,
                    libc::SYS_fchmod as u32,
                    [3, 0o2755, 0, 0, 0, 0]
                ),
                eperm
            );
            assert_eq!(
                eval_bpf(f, AUDIT_ARCH, libc::SYS_fchmodat as u32, [0; 6]),
                eperm
            );
            #[cfg(target_arch = "x86_64")]
            assert_eq!(
                eval_bpf(f, AUDIT_ARCH, libc::SYS_chmod as u32, [0; 6]),
                eperm
            );

            // ioctl: TIOCSTI and TIOCLINUX blocked, benign ioctl allowed.
            assert_eq!(
                eval_bpf(
                    f,
                    AUDIT_ARCH,
                    libc::SYS_ioctl as u32,
                    [0, u64::from(libc::TIOCSTI as u32), 0, 0, 0, 0]
                ),
                eperm
            );
            assert_eq!(
                eval_bpf(
                    f,
                    AUDIT_ARCH,
                    libc::SYS_ioctl as u32,
                    [0, u64::from(TIOCLINUX), 0, 0, 0, 0]
                ),
                eperm
            );
            assert_eq!(
                eval_bpf(
                    f,
                    AUDIT_ARCH,
                    libc::SYS_ioctl as u32,
                    [0, u64::from(libc::FIONREAD as u32), 0, 0, 0, 0]
                ),
                SECCOMP_RET_ALLOW
            );
        }

        // ABI < 3 blocks openat2 (ENOSYS), truncate, ftruncate, and O_TRUNC; ABI >= 3 leaves to Landlock.
        assert_eq!(
            eval_bpf(&v2, AUDIT_ARCH, libc::SYS_openat2 as u32, [0; 6]),
            enosys
        );
        assert_eq!(
            eval_bpf(&v5, AUDIT_ARCH, libc::SYS_openat2 as u32, [0; 6]),
            SECCOMP_RET_ALLOW
        );
        assert_eq!(
            eval_bpf(&v2, AUDIT_ARCH, libc::SYS_truncate as u32, [0; 6]),
            eperm
        );
        assert_eq!(
            eval_bpf(&v5, AUDIT_ARCH, libc::SYS_truncate as u32, [0; 6]),
            SECCOMP_RET_ALLOW
        );
        assert_eq!(
            eval_bpf(
                &v2,
                AUDIT_ARCH,
                libc::SYS_openat as u32,
                [0, 0, (libc::O_WRONLY | libc::O_TRUNC) as u64, 0, 0, 0]
            ),
            eperm
        );
        assert_eq!(
            eval_bpf(
                &v2,
                AUDIT_ARCH,
                libc::SYS_openat as u32,
                [0, 0, libc::O_RDONLY as u64, 0, 0, 0]
            ),
            SECCOMP_RET_ALLOW
        );

        // ABI < 6 restricts kill/tgkill to exact self_pid (hi == 0 && lo == pid).
        for nr in [libc::SYS_kill, libc::SYS_tgkill] {
            assert_eq!(
                eval_bpf(&v5, AUDIT_ARCH, nr as u32, [pid as u64, 0, 0, 0, 0, 0]),
                SECCOMP_RET_ALLOW
            );
            assert_eq!(
                eval_bpf(&v5, AUDIT_ARCH, nr as u32, [0, 9, 0, 0, 0, 0]),
                eperm
            );
            assert_eq!(
                eval_bpf(&v5, AUDIT_ARCH, nr as u32, [u64::MAX, 9, 0, 0, 0, 0]),
                eperm
            );
            assert_eq!(
                eval_bpf(&v5, AUDIT_ARCH, nr as u32, [9999, 9, 0, 0, 0, 0]),
                eperm
            );
            assert_eq!(
                eval_bpf(
                    &v5,
                    AUDIT_ARCH,
                    nr as u32,
                    [(1u64 << 32) | (pid as u64), 9, 0, 0, 0, 0]
                ),
                eperm
            );
        }
        assert_eq!(
            eval_bpf(
                &v5,
                AUDIT_ARCH,
                libc::SYS_tkill as u32,
                [pid as u64, 0, 0, 0, 0, 0]
            ),
            eperm
        );
    }

    #[test]
    fn parse_exec_args_requires_separator_and_program() {
        let s = |list: &[&str]| list.iter().map(OsString::from).collect::<Vec<_>>();
        assert!(parse_exec_args(&s(&[])).is_err());
        assert!(parse_exec_args(&s(&["--ro", "/tmp", "/bin/true"])).is_err());
        assert!(parse_exec_args(&s(&["--ro", "/tmp", "--"])).is_err());
        assert!(parse_exec_args(&s(&["--unknown", "/tmp", "--", "/bin/true"])).is_err());

        let parsed = parse_exec_args(&s(&[
            "--ro",
            "/a b",
            "--rx",
            "/c",
            "--rw",
            "/d",
            "--",
            "/usr/bin/node",
            "--version",
        ]))
        .unwrap();
        assert_eq!(parsed.ro, vec![PathBuf::from("/a b")]);
        assert_eq!(parsed.rx, vec![PathBuf::from("/c")]);
        assert_eq!(parsed.rw, vec![PathBuf::from("/d")]);
        assert_eq!(parsed.program, PathBuf::from("/usr/bin/node"));
        assert_eq!(parsed.args, vec![OsString::from("--version")]);
    }
}
