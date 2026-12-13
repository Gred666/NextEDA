use anyhow::{Result, bail};
use std::env;
use std::path::PathBuf;

fn main() -> Result<()> {
    let args: Vec<String> = env::args().skip(1).collect();
    match args
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .as_slice()
    {
        ["--version"] | ["-V"] => {
            println!("nexteda-host {}", nexteda_host::VERSION);
            Ok(())
        }
        ["plugins", dir] => {
            let loaded = nexteda_host::load_plugins(&PathBuf::from(dir))?;
            for plugin in loaded {
                println!(
                    "{}\t{:?}\t{}\t{}",
                    plugin.manifest.id,
                    plugin.manifest.kind,
                    plugin.manifest.version,
                    plugin.manifest.signature.status
                );
            }
            Ok(())
        }
        _ => bail!("usage: nexteda-host --version | nexteda-host plugins <dir>"),
    }
}
