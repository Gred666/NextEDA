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
            println!("nexteda-eda-jlceda {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        [] | ["mcp"] => {
            let cli = env::var_os("NEXTEDA_EDA_CLI").map(PathBuf::from);
            nexteda_eda_jlceda::serve_stdio(cli)
        }
        ["mcp", "--cli", path] => nexteda_eda_jlceda::serve_stdio(Some(PathBuf::from(path))),
        _ => bail!("usage: nexteda-eda-jlceda [--version | mcp [--cli <path>]]"),
    }
}
