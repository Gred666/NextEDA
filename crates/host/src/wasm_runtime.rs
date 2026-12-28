//! Zero-I/O WASI Preview 1 runtime for `kind: "wasm"` plugins (`#579`).
//!
//! Uses `wasmi` (pure-Rust WebAssembly interpreter, MIT/Apache-2.0, zero JIT/RWX pages) with:
//! - Deterministic CPU fuel cap (`Config::consume_fuel(true)`), stopping infinite loops cleanly.
//! - Linear memory & table cap (`StoreLimitsBuilder`), preventing memory bombs.
//! - Strictly stdio-only `wasi_snapshot_preview1` surface (`fd_read(0)`, `fd_write(1|2)`,
//!   `clock_time_get`, `random_get`, `args/environ = empty`, `proc_exit`): zero host filesystem
//!   preopens (`path_open` returns `ENOTCAPABLE`), zero network sockets (not linked), zero child
//!   processes, and zero host environment variables across Windows, macOS, and Linux.

use anyhow::{Context, Result, anyhow, bail, ensure};
use std::fmt;
use std::fs;
use std::io::{self, Read, Write};
use std::path::Path;
use std::time::{Instant, SystemTime, UNIX_EPOCH};
use wasmi::errors::HostError;
use wasmi::{
    AsContextMut, Caller, Config, Engine, Error as WasmiError, Linker, Memory, Module, Store,
    StoreLimits, StoreLimitsBuilder, TrapCode,
};

pub const DEFAULT_WASM_FUEL: u64 = 500_000_000;
pub const DEFAULT_MAX_MEMORY_BYTES: usize = 128 * 1024 * 1024;
pub const MAX_WASM_MODULE_BYTES: u64 = 16 * 1024 * 1024;
const MAX_IOVS: usize = 256;
const IO_CHUNK_BYTES: usize = 64 * 1024;

// WASI Preview 1 errno constants.
const ESUCCESS: i32 = 0;
const EBADF: i32 = 8;
const EFAULT: i32 = 21;
const EINVAL: i32 = 28;
const EIO: i32 = 29;
const ENOTCAPABLE: i32 = 76;
const FILETYPE_CHARACTER_DEVICE: u8 = 2;

#[derive(Debug, Clone, Copy)]
pub struct WasmConfig {
    pub fuel: u64,
    pub max_memory_bytes: usize,
}

impl Default for WasmConfig {
    fn default() -> Self {
        Self {
            fuel: DEFAULT_WASM_FUEL,
            max_memory_bytes: DEFAULT_MAX_MEMORY_BYTES,
        }
    }
}

#[derive(Debug)]
struct ProcExit(u32);

impl fmt::Display for ProcExit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "proc_exit({})", self.0)
    }
}

impl std::error::Error for ProcExit {}
impl HostError for ProcExit {}

struct WasiState {
    stdin: Box<dyn Read + Send>,
    stdout: Box<dyn Write + Send>,
    stderr: Box<dyn Write + Send>,
    started: Instant,
    fuel_per_request: u64,
    limits: StoreLimits,
}

fn memory_of(caller: &mut Caller<'_, WasiState>) -> Result<Memory, i32> {
    caller
        .get_export("memory")
        .and_then(|e| e.into_memory())
        .ok_or(EFAULT)
}

fn read_u32(mem: &Memory, caller: &Caller<'_, WasiState>, ptr: i32) -> Result<u32, i32> {
    let off = usize::try_from(ptr).map_err(|_| EFAULT)?;
    let mut buf = [0u8; 4];
    mem.read(caller, off, &mut buf).map_err(|_| EFAULT)?;
    Ok(u32::from_le_bytes(buf))
}

fn write_u32(
    mem: &Memory,
    caller: &mut Caller<'_, WasiState>,
    ptr: i32,
    val: u32,
) -> Result<(), i32> {
    let off = usize::try_from(ptr).map_err(|_| EFAULT)?;
    mem.write(caller, off, &val.to_le_bytes())
        .map_err(|_| EFAULT)
}

fn write_u64(
    mem: &Memory,
    caller: &mut Caller<'_, WasiState>,
    ptr: i32,
    val: u64,
) -> Result<(), i32> {
    let off = usize::try_from(ptr).map_err(|_| EFAULT)?;
    mem.write(caller, off, &val.to_le_bytes())
        .map_err(|_| EFAULT)
}

fn link_minimal_wasi(linker: &mut Linker<WasiState>) -> Result<()> {
    const NS: &str = "wasi_snapshot_preview1";

    linker.func_wrap(
        NS,
        "fd_read",
        |mut caller: Caller<'_, WasiState>,
         fd: i32,
         iovs_ptr: i32,
         iovs_len: i32,
         nread_ptr: i32|
         -> i32 {
            if fd != 0 {
                return EBADF;
            }
            let Ok(mem) = memory_of(&mut caller) else {
                return EFAULT;
            };
            let Ok(count) = usize::try_from(iovs_len) else {
                return EINVAL;
            };
            if count > MAX_IOVS {
                return EINVAL;
            }
            let mut total: u32 = 0;
            for i in 0..count {
                let offset = match i32::try_from(i).ok().and_then(|n| n.checked_mul(8)) {
                    Some(v) => v,
                    None => return EFAULT,
                };
                let entry = match iovs_ptr.checked_add(offset) {
                    Some(v) => v,
                    None => return EFAULT,
                };
                let (Ok(buf_ptr), Ok(buf_len)) = (
                    read_u32(&mem, &caller, entry),
                    read_u32(&mem, &caller, entry + 4),
                ) else {
                    return EFAULT;
                };
                if buf_len == 0 {
                    continue;
                }
                let start = buf_ptr as usize;
                let mem_len = mem.data(&caller).len();
                let cap = (buf_len as usize).min(IO_CHUNK_BYTES);
                if start.checked_add(cap).is_none_or(|end| end > mem_len) {
                    return EFAULT;
                }
                let mut tmp = vec![0u8; cap];
                let n = loop {
                    match caller.data_mut().stdin.read(&mut tmp) {
                        Ok(n) => break n,
                        Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                        Err(_) => return EIO,
                    }
                };
                if n == 0 {
                    break;
                }
                if mem.write(&mut caller, start, &tmp[..n]).is_err() {
                    return EFAULT;
                }
                if tmp[..n].contains(&b'\n') {
                    // Refresh CPU fuel once per newline-framed JSON-RPC request from the host,
                    // keeping long-lived MCP sessions healthy while capping any single request.
                    let budget = caller.data().fuel_per_request;
                    let _ = caller.as_context_mut().set_fuel(budget);
                }
                total = total.saturating_add(n as u32);
                // Stop after the first filled read so interactive JSON-RPC lines return
                // immediately instead of blocking for more iovecs.
                break;
            }
            match write_u32(&mem, &mut caller, nread_ptr, total) {
                Ok(()) => ESUCCESS,
                Err(code) => code,
            }
        },
    )?;

    linker.func_wrap(
        NS,
        "fd_write",
        |mut caller: Caller<'_, WasiState>,
         fd: i32,
         iovs_ptr: i32,
         iovs_len: i32,
         nwritten_ptr: i32|
         -> i32 {
            if fd != 1 && fd != 2 {
                return EBADF;
            }
            let Ok(mem) = memory_of(&mut caller) else {
                return EFAULT;
            };
            let Ok(count) = usize::try_from(iovs_len) else {
                return EINVAL;
            };
            if count > MAX_IOVS {
                return EINVAL;
            }
            let mut total: u32 = 0;
            for i in 0..count {
                let offset = match i32::try_from(i).ok().and_then(|n| n.checked_mul(8)) {
                    Some(v) => v,
                    None => return EFAULT,
                };
                let entry = match iovs_ptr.checked_add(offset) {
                    Some(v) => v,
                    None => return EFAULT,
                };
                let (Ok(buf_ptr), Ok(buf_len)) = (
                    read_u32(&mem, &caller, entry),
                    read_u32(&mem, &caller, entry + 4),
                ) else {
                    return EFAULT;
                };
                if buf_len == 0 {
                    continue;
                }
                let start = buf_ptr as usize;
                let len = buf_len as usize;
                let mem_len = mem.data(&caller).len();
                if start.checked_add(len).is_none_or(|end| end > mem_len) {
                    return EFAULT;
                }
                let mut chunk = vec![0u8; len.min(IO_CHUNK_BYTES)];
                let mut pos = 0;
                while pos < len {
                    let take = (len - pos).min(chunk.len());
                    if mem.read(&caller, start + pos, &mut chunk[..take]).is_err() {
                        return EFAULT;
                    }
                    let target: &mut dyn Write = if fd == 1 {
                        &mut *caller.data_mut().stdout
                    } else {
                        &mut *caller.data_mut().stderr
                    };
                    if target.write_all(&chunk[..take]).is_err() {
                        return EIO;
                    }
                    pos += take;
                }
                let target: &mut dyn Write = if fd == 1 {
                    &mut *caller.data_mut().stdout
                } else {
                    &mut *caller.data_mut().stderr
                };
                if target.flush().is_err() {
                    return EIO;
                }
                total = total.saturating_add(buf_len);
            }
            match write_u32(&mem, &mut caller, nwritten_ptr, total) {
                Ok(()) => ESUCCESS,
                Err(code) => code,
            }
        },
    )?;

    linker.func_wrap(
        NS,
        "fd_close",
        |_caller: Caller<'_, WasiState>, fd: i32| -> i32 {
            if (0..=2).contains(&fd) {
                ESUCCESS
            } else {
                EBADF
            }
        },
    )?;

    linker.func_wrap(
        NS,
        "fd_fdstat_get",
        |mut caller: Caller<'_, WasiState>, fd: i32, stat_ptr: i32| -> i32 {
            if !(0..=2).contains(&fd) {
                return EBADF;
            }
            let Ok(mem) = memory_of(&mut caller) else {
                return EFAULT;
            };
            let mut buf = [0u8; 24];
            buf[0] = FILETYPE_CHARACTER_DEVICE;
            let Ok(off) = usize::try_from(stat_ptr) else {
                return EFAULT;
            };
            match mem.write(&mut caller, off, &buf) {
                Ok(()) => ESUCCESS,
                Err(_) => EFAULT,
            }
        },
    )?;

    linker.func_wrap(
        NS,
        "fd_seek",
        |_caller: Caller<'_, WasiState>, _fd: i32, _off: i64, _whence: i32, _new: i32| -> i32 {
            EBADF
        },
    )?;

    // Zero preopened host directories: host filesystem is unaddressable.
    linker.func_wrap(
        NS,
        "fd_prestat_get",
        |_caller: Caller<'_, WasiState>, _fd: i32, _buf: i32| -> i32 { EBADF },
    )?;
    linker.func_wrap(
        NS,
        "fd_prestat_dir_name",
        |_caller: Caller<'_, WasiState>, _fd: i32, _path: i32, _len: i32| -> i32 { EBADF },
    )?;
    linker.func_wrap(
        NS,
        "path_open",
        |_caller: Caller<'_, WasiState>,
         _fd: i32,
         _dirflags: i32,
         _path: i32,
         _path_len: i32,
         _oflags: i32,
         _rights_base: i64,
         _rights_inh: i64,
         _fdflags: i32,
         _opened_fd: i32|
         -> i32 { ENOTCAPABLE },
    )?;

    // Zero arguments and zero environment variables (never leaks host env).
    linker.func_wrap(
        NS,
        "args_sizes_get",
        |mut caller: Caller<'_, WasiState>, argc_ptr: i32, buf_size_ptr: i32| -> i32 {
            let Ok(mem) = memory_of(&mut caller) else {
                return EFAULT;
            };
            if write_u32(&mem, &mut caller, argc_ptr, 0).is_err()
                || write_u32(&mem, &mut caller, buf_size_ptr, 0).is_err()
            {
                return EFAULT;
            }
            ESUCCESS
        },
    )?;
    linker.func_wrap(
        NS,
        "args_get",
        |_caller: Caller<'_, WasiState>, _argv: i32, _buf: i32| -> i32 { ESUCCESS },
    )?;
    linker.func_wrap(
        NS,
        "environ_sizes_get",
        |mut caller: Caller<'_, WasiState>, count_ptr: i32, buf_size_ptr: i32| -> i32 {
            let Ok(mem) = memory_of(&mut caller) else {
                return EFAULT;
            };
            if write_u32(&mem, &mut caller, count_ptr, 0).is_err()
                || write_u32(&mem, &mut caller, buf_size_ptr, 0).is_err()
            {
                return EFAULT;
            }
            ESUCCESS
        },
    )?;
    linker.func_wrap(
        NS,
        "environ_get",
        |_caller: Caller<'_, WasiState>, _env: i32, _buf: i32| -> i32 { ESUCCESS },
    )?;

    linker.func_wrap(
        NS,
        "clock_time_get",
        |mut caller: Caller<'_, WasiState>, clock_id: i32, _precision: i64, time_ptr: i32| -> i32 {
            let nanos: u64 = match clock_id {
                0 => SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map_or(0, |d| d.as_nanos() as u64),
                1 => caller.data().started.elapsed().as_nanos() as u64,
                _ => return EINVAL,
            };
            let Ok(mem) = memory_of(&mut caller) else {
                return EFAULT;
            };
            match write_u64(&mem, &mut caller, time_ptr, nanos) {
                Ok(()) => ESUCCESS,
                Err(code) => code,
            }
        },
    )?;

    linker.func_wrap(
        NS,
        "random_get",
        |mut caller: Caller<'_, WasiState>, buf_ptr: i32, buf_len: i32| -> i32 {
            let Ok(mem) = memory_of(&mut caller) else {
                return EFAULT;
            };
            let (Ok(off), Ok(len)) = (usize::try_from(buf_ptr), usize::try_from(buf_len)) else {
                return EINVAL;
            };
            if len > 1024 * 1024 {
                return EINVAL;
            }
            let mem_len = mem.data(&caller).len();
            if off.checked_add(len).is_none_or(|end| end > mem_len) {
                return EFAULT;
            }
            let mut bytes = vec![0u8; len];
            if getrandom::fill(&mut bytes).is_err() {
                return EIO;
            }
            match mem.write(&mut caller, off, &bytes) {
                Ok(()) => ESUCCESS,
                Err(_) => EFAULT,
            }
        },
    )?;

    linker.func_wrap(NS, "sched_yield", |_caller: Caller<'_, WasiState>| -> i32 {
        ESUCCESS
    })?;

    linker.func_wrap(
        NS,
        "proc_exit",
        |_caller: Caller<'_, WasiState>, code: i32| -> Result<(), WasmiError> {
            Err(WasmiError::host(ProcExit(code as u32)))
        },
    )?;

    Ok(())
}

/// Run a compiled `.wasm` module with explicit I/O streams, fuel budget, and linear memory cap.
pub fn run_wasi_with_io<R, W1, W2>(
    wasm_bytes: &[u8],
    config: WasmConfig,
    stdin: R,
    stdout: W1,
    stderr: W2,
) -> Result<u32>
where
    R: Read + Send + 'static,
    W1: Write + Send + 'static,
    W2: Write + Send + 'static,
{
    ensure!(
        (wasm_bytes.len() as u64) <= MAX_WASM_MODULE_BYTES,
        "WASM module exceeds {} MiB limit",
        MAX_WASM_MODULE_BYTES / (1024 * 1024)
    );
    let mut engine_cfg = Config::default();
    engine_cfg.consume_fuel(true);
    let engine = Engine::new(&engine_cfg);
    let module = Module::new(&engine, wasm_bytes).context("parse and validate WASM module")?;

    let limits = StoreLimitsBuilder::new()
        .memory_size(config.max_memory_bytes)
        .instances(1)
        .memories(1)
        .tables(4)
        .build();
    let state = WasiState {
        stdin: Box::new(stdin),
        stdout: Box::new(stdout),
        stderr: Box::new(stderr),
        started: Instant::now(),
        fuel_per_request: config.fuel,
        limits,
    };
    let mut store = Store::new(&engine, state);
    store.limiter(|s| &mut s.limits);
    store
        .set_fuel(config.fuel)
        .context("set WASM CPU fuel budget")?;

    let mut linker = <Linker<WasiState>>::new(&engine);
    link_minimal_wasi(&mut linker)?;

    let instance = linker
        .instantiate_and_start(&mut store, &module)
        .map_err(classify_wasmi_error)?;
    let start = instance
        .get_typed_func::<(), ()>(&store, "_start")
        .context("WASI module must export `_start`")?;
    match start.call(&mut store, ()) {
        Ok(()) => Ok(0),
        Err(err) => {
            if let Some(exit) = err.downcast_ref::<ProcExit>() {
                return Ok(exit.0);
            }
            Err(classify_wasmi_error(err))
        }
    }
}

fn classify_wasmi_error(err: WasmiError) -> anyhow::Error {
    if let Some(TrapCode::OutOfFuel) = err.as_trap_code() {
        return anyhow!("WASM plugin exhausted CPU fuel limit");
    }
    anyhow!("WASM plugin failed: {err}")
}

/// Run a `.wasm` file on this process's real stdin/stdout/stderr.
pub fn run_wasi_stdio(wasm_path: &Path, config: WasmConfig) -> Result<u32> {
    let meta =
        fs::symlink_metadata(wasm_path).with_context(|| format!("stat {}", wasm_path.display()))?;
    ensure!(
        !crate::workspace::is_link_or_reparse(&meta) && meta.is_file(),
        "WASM entry must be a regular file: {}",
        wasm_path.display()
    );
    ensure!(
        meta.len() <= MAX_WASM_MODULE_BYTES,
        "WASM module exceeds {} MiB limit",
        MAX_WASM_MODULE_BYTES / (1024 * 1024)
    );
    let bytes = fs::read(wasm_path).with_context(|| format!("read {}", wasm_path.display()))?;
    run_wasi_with_io(&bytes, config, io::stdin(), io::stdout(), io::stderr())
}

/// `nexteda-host wasm-exec <module.wasm> [--fuel <n>] [--max-memory-mb <n>]`
pub fn exec(args: &[&str]) -> Result<u32> {
    let wasm_path = args
        .first()
        .copied()
        .filter(|a| !a.starts_with("--"))
        .ok_or_else(|| {
            anyhow!(
                "usage: nexteda-host wasm-exec <module.wasm> [--fuel <n>] [--max-memory-mb <n>]"
            )
        })?;
    let mut cfg = WasmConfig::default();
    let mut i = 1;
    while i < args.len() {
        match args[i] {
            "--fuel" => {
                let raw = args
                    .get(i + 1)
                    .copied()
                    .ok_or_else(|| anyhow!("--fuel requires a positive integer"))?;
                cfg.fuel = raw
                    .parse::<u64>()
                    .ok()
                    .filter(|v| *v > 0)
                    .ok_or_else(|| anyhow!("--fuel must be a positive integer"))?;
                i += 2;
            }
            "--max-memory-mb" => {
                let raw = args
                    .get(i + 1)
                    .copied()
                    .ok_or_else(|| anyhow!("--max-memory-mb requires a positive integer"))?;
                let mb = raw
                    .parse::<usize>()
                    .ok()
                    .filter(|v| (1..=512).contains(v))
                    .ok_or_else(|| anyhow!("--max-memory-mb must be 1..=512"))?;
                cfg.max_memory_bytes = mb * 1024 * 1024;
                i += 2;
            }
            other => bail!("unknown wasm-exec flag {other:?}"),
        }
    }
    run_wasi_stdio(Path::new(wasm_path), cfg)
}
