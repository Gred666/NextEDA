use anyhow::{Result, bail, ensure};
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
            println!("nexteda-eda-jlceda {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        [] | ["mcp"] => {
            let cli = env::var_os("NEXTEDA_EDA_CLI")
                .filter(|v| !v.is_empty())
                .map(PathBuf::from);
            nexteda_eda_jlceda::serve_stdio(cli)
        }
        ["mcp", "--cli", path] => {
            ensure!(!path.trim().is_empty(), "--cli path cannot be empty");
            nexteda_eda_jlceda::serve_stdio(Some(PathBuf::from(path)))
        }
        ["self-test", rest @ ..] => {
            let (mut cli, mut seed) = (
                env::var_os("NEXTEDA_EDA_CLI")
                    .filter(|v| !v.is_empty())
                    .map(PathBuf::from),
                None,
            );
            let mut fresh = false;
            let mut rest = rest.iter();
            while let Some(flag) = rest.next() {
                if *flag == "--fresh" {
                    fresh = true;
                    continue;
                }
                let value = rest.next().map(PathBuf::from);
                match (*flag, value) {
                    ("--cli", Some(path)) => cli = Some(path),
                    ("--seed", Some(path)) => seed = Some(path),
                    _ => bail!(
                        "usage: nexteda-eda-jlceda self-test [--cli <path>] [--seed <manifest.eprj3>] [--fresh]"
                    ),
                }
            }
            if !nexteda_eda_jlceda::selftest::run(cli, seed.as_deref(), fresh)? {
                std::process::exit(1);
            }
            Ok(())
        }
        _ => bail!(
            "usage: nexteda-eda-jlceda [--version | mcp [--cli <path>] | self-test [--cli <path>] [--seed <manifest.eprj3>] [--fresh]]"
        ),
    }
}
