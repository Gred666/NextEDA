//! A program for the tests of `nexteda-run`: does what its first argument says.

use std::io::Write;
use std::process::Command;
use std::time::Duration;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let minute = Duration::from_secs(60);
    match args.first().map(String::as_str) {
        Some("say") => {
            println!("{}", args[1..].join("|"));
            eprintln!("{}", std::env::current_dir().unwrap().display());
            std::process::exit(3);
        }
        Some("env") => {
            for (key, value) in std::env::vars() {
                println!("{key}={value}");
            }
        }
        Some("bytes") => {
            let mut out = std::io::stdout().lock();
            out.write_all(&vec![0xff; args[1].parse().unwrap()])
                .unwrap();
        }
        Some("wait") => std::thread::sleep(minute),
        // Starts another one that says it lives; ends itself at once or not.
        Some("leave" | "keep") => {
            let me = std::env::current_exe().unwrap();
            // Left behind on purpose.
            drop(Command::new(me).args(["beat", &args[1]]).spawn().unwrap());
            println!("started");
            if args[0] == "keep" {
                std::thread::sleep(minute);
            }
        }
        Some("beat") => {
            let stop = std::path::Path::new(&args[1]).with_extension("stop");
            let began = std::time::Instant::now();
            while began.elapsed() < minute && !stop.exists() {
                let mut beats = std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(&args[1])
                    .unwrap();
                beats.write_all(b".").unwrap();
                std::thread::sleep(Duration::from_millis(20));
            }
        }
        _ => {}
    }
}
