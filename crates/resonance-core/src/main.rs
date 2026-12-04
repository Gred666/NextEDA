use std::{env, ffi::OsStr, process::ExitCode};

fn main() -> ExitCode {
    if env::args_os().skip(1).eq([OsStr::new("--version")]) {
        println!("resonance-core {}", env!("CARGO_PKG_VERSION"));
        ExitCode::SUCCESS
    } else {
        eprintln!("Usage: resonance-core --version");
        ExitCode::from(2)
    }
}
