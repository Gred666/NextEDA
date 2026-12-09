mod stdio;

use std::{env, ffi::OsStr, io, process::ExitCode};

fn main() -> ExitCode {
    let mut args = env::args_os().skip(1);
    match args.next() {
        None => match stdio::serve(io::stdin().lock(), io::stdout().lock()) {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) if error.kind() == io::ErrorKind::BrokenPipe => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("核心 stdio 连接失败：{error}");
                ExitCode::FAILURE
            }
        },
        Some(arg) if arg == OsStr::new("--version") && args.next().is_none() => {
            println!("nexteda-core {}", env!("CARGO_PKG_VERSION"));
            ExitCode::SUCCESS
        }
        Some(_) => {
            eprintln!("Usage: nexteda-core [--version]");
            ExitCode::from(2)
        }
    }
}
