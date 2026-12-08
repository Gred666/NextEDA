use std::{env, ffi::OsStr, process::ExitCode};

fn main() -> ExitCode {
    if env::args_os().skip(1).eq([OsStr::new("--version")]) {
        println!("nexteda-core {}", env!("CARGO_PKG_VERSION"));
        ExitCode::SUCCESS
    } else {
        eprintln!("Usage: nexteda-core --version");
        ExitCode::from(2)
    }
}
