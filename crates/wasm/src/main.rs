//! `nexteda-wasm`: runs one `kind: "wasm"` plugin on this process's stdin and stdout.
//!
//! The module reaches what [`wasi`] gives it and nothing else: its stdio, a clock, random numbers,
//! the folder it lies in and those named on the command line. There is no network, no other program and nothing of
//! the environment. The host starts this program and never links the WebAssembly runtime; on Windows it
//! runs inside the same container as every installed plugin.

mod wasi;

use anyhow::{Context, Result, bail, ensure};
use std::ffi::OsString;
use std::io::Read;
use std::path::{Path, PathBuf};
use wasi::{ProcExit, State};
use wasmtime::{Config, Engine, Linker, Module, Store, Trap, WasmFeatures};

/// Computation steps and bytes moved per message from the host. The host's own limit on a call
/// normally ends a runaway first; this ends one whose host has died.
const FUEL_PER_MESSAGE: u64 = 4_000_000_000_000;
const MAX_MEMORY_BYTES: usize = 512 * 1024 * 1024;
const MAX_MODULE_BYTES: u64 = 32 * 1024 * 1024;

struct Options {
    module: PathBuf,
    /// Folders the module sees under the very path they have here, and whether it may change them.
    folders: Vec<(String, bool)>,
    fuel: u64,
}

fn parse(mut args: impl Iterator<Item = OsString>) -> Result<Options> {
    const USAGE: &str =
        "usage: nexteda-wasm <module.wasm> [--read <dir>]... [--write <dir>]... [--fuel <n>]";
    let module = args.next().context(USAGE)?.into();
    let mut options = Options {
        module,
        folders: Vec::new(),
        fuel: FUEL_PER_MESSAGE,
    };
    while let Some(flag) = args.next() {
        let value = args.next().and_then(|v| v.into_string().ok());
        let value = value.context(USAGE)?;
        match flag.to_str() {
            Some("--read") => options.folders.push((value, false)),
            Some("--write") => options.folders.push((value, true)),
            Some("--fuel") => options.fuel = value.parse().context(USAGE)?,
            _ => bail!(USAGE),
        }
    }
    Ok(options)
}

fn read_module(path: &Path) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .and_then(|f| f.take(MAX_MODULE_BYTES + 1).read_to_end(&mut bytes))
        .with_context(|| format!("read {}", path.display()))?;
    ensure!(
        bytes.len() as u64 <= MAX_MODULE_BYTES,
        "{} is larger than {} MB",
        path.display(),
        MAX_MODULE_BYTES >> 20
    );
    Ok(bytes)
}

fn run(options: &Options) -> Result<u8> {
    let mut config = Config::new();
    config.consume_fuel(true);
    config.parallel_compilation(true);
    config.wasm_simd(true);
    config.wasm_relaxed_simd(false);
    config.wasm_multi_memory(false);
    config.wasm_memory64(false);
    // The `gc` Cargo feature is disabled; also clear GC and typed function references from
    // Wasmtime's WASM3 default set so modules cannot use `rec`/`call_ref` and validation stays on
    // wasmparser's fast path.
    config.wasm_gc(false);
    config.wasm_features(WasmFeatures::FUNCTION_REFERENCES, false);
    // In-memory JIT compilation does not need ELF symbol tables (WasmBacktrace uses address maps).
    config.debug_symbols(false);
    let engine = Engine::new(&config).map_err(|err| anyhow::anyhow!("{err:#}"))?;
    let module = Module::new(&engine, read_module(&options.module)?)
        .map_err(|err| anyhow::anyhow!("{err:#}"))
        .context("load the module")?;
    let name = options.module.file_name().unwrap_or_default();
    // Its own folder, for what it brought along: a relative path leads there.
    let own = match options.module.parent() {
        Some(dir) if dir != Path::new("") => dir,
        _ => Path::new("."),
    };
    let state = State::new(
        &name.to_string_lossy(),
        own,
        &options.folders,
        options.fuel,
        MAX_MEMORY_BYTES,
    )?;
    let mut store = Store::new(&engine, state);
    store.limiter(|state| &mut state.limits);
    store
        .set_fuel(options.fuel)
        .map_err(|err| anyhow::anyhow!("{err:#}"))?;
    let mut linker = Linker::new(&engine);
    wasi::link(&mut linker)?;
    let ended = linker
        .instantiate(&mut store, &module)
        .and_then(|instance| instance.get_typed_func::<(), ()>(&mut store, "_start"))
        .and_then(|start| start.call(&mut store, ()));
    match ended {
        Ok(()) => Ok(0),
        Err(err) => {
            if let Some(exit) = err.downcast_ref::<ProcExit>() {
                Ok(exit.0.try_into().unwrap_or(1))
            } else if err.downcast_ref::<Trap>() == Some(&Trap::OutOfFuel) {
                bail!("the plugin computed too long on one message")
            } else {
                Err(anyhow::anyhow!("{err:#}")).context("the plugin crashed")
            }
        }
    }
}

fn main() -> std::process::ExitCode {
    if std::env::args_os().nth(1).is_some_and(|a| a == "--version") {
        println!("nexteda-wasm {}", env!("CARGO_PKG_VERSION"));
        return 0.into();
    }
    match parse(std::env::args_os().skip(1)).and_then(|options| run(&options)) {
        Ok(code) => code.into(),
        Err(err) => {
            eprintln!("nexteda-wasm: {err:#}");
            1.into()
        }
    }
}
