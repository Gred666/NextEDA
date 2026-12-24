use anyhow::{Result, bail};
use std::env;

fn main() -> Result<()> {
    let args: Vec<String> = env::args().skip(1).collect();
    match args
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .as_slice()
    {
        ["--version"] | ["-V"] => {
            println!("nexteda-supply-jlcpcb {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        [] | ["mcp"] => nexteda_supply_jlcpcb::serve_stdio(),
        _ => bail!("usage: nexteda-supply-jlcpcb [--version | mcp]"),
    }
}
