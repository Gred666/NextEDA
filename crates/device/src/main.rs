//! `nexteda-device <address>`: speaks with one bench instrument for one tool call of one plugin
//! (`nexteda_plugin_sdk::instrument`), from the call's run directory. The host starts it with the
//! address the project's workbench gives, passes the plugin's requests in as lines and closes its
//! input when the call is over, which hangs up.

use anyhow::{Context, Result};
use nexteda_device::Session;
use nexteda_plugin_sdk::ask::{Ask, AskLine};
use nexteda_plugin_sdk::instrument::DeviceUse;
use serde_json::json;
use std::io::{BufRead, Write};
use std::path::Path;
use std::sync::atomic::Ordering;
use std::sync::mpsc;

fn main() -> Result<()> {
    let first = std::env::args().nth(1);
    if first.as_deref() == Some("--version") {
        println!("nexteda-device {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }
    let device = first.context("usage: nexteda-device <address>, in the call's run directory")?;
    let mut session = Session::new(&device, Path::new("."));
    let (over, (lines, asks)) = (session.over.clone(), mpsc::channel());
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines().map_while(Result::ok) {
            if lines.send(line).is_err() {
                return;
            }
        }
        over.store(true, Ordering::Relaxed);
    });
    let mut told = None;
    for line in asks {
        let Ask { id, want } = serde_json::from_str(&line)?;
        let answer = session.answer(want);
        // Once it is known whether there is a connection: this may be ended before the call is.
        let error = session.used().error;
        if told.as_ref() != Some(&error) {
            entry(&session.used());
            told = Some(error);
        }
        tell(&match answer {
            Ok(got) => AskLine::Answer {
                id,
                answer: json!(got),
            },
            Err(why) => AskLine::Refused { id, why },
        });
    }
    entry(&session.end());
    Ok(())
}

fn entry(used: &DeviceUse) {
    tell(&AskLine::Entry {
        n: 0,
        entry: json!(used),
    });
}

/// Nobody is left to tell when this fails: the host has gone.
fn tell(line: &AskLine) {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{}", json!(line));
    let _ = out.flush();
}
