use anyhow::{Result, bail};
use std::env;
use std::path::PathBuf;
use std::time::Duration;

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
        ["mcp", rest @ ..] => run_mcp(rest),
        _ => bail!(
            "usage: nexteda-host --version | plugins <dir> | mcp --project <dir> [--plugins <dir>] [--readonly] [--review-timeout-secs <n>] [--plugin-call-timeout-secs <n>]"
        ),
    }
}

fn run_mcp(args: &[&str]) -> Result<()> {
    let mut project: Option<PathBuf> = None;
    let mut plugins: Option<PathBuf> = None;
    let mut readonly = false;
    let mut review_timeout = nexteda_host::DEFAULT_REVIEW_TIMEOUT;
    let mut plugin_call_timeout = nexteda_host::DEFAULT_PLUGIN_CALL_TIMEOUT;
    let mut idx = 0;
    while idx < args.len() {
        match args[idx] {
            "--project" => {
                idx += 1;
                let value = args
                    .get(idx)
                    .ok_or_else(|| anyhow::anyhow!("--project requires a directory path"))?;
                project = Some(PathBuf::from(value));
            }
            "--plugins" => {
                idx += 1;
                let value = args
                    .get(idx)
                    .ok_or_else(|| anyhow::anyhow!("--plugins requires a directory path"))?;
                plugins = Some(PathBuf::from(value));
            }
            "--readonly" => readonly = true,
            flag @ ("--review-timeout-secs" | "--plugin-call-timeout-secs") => {
                idx += 1;
                let secs: u64 = args
                    .get(idx)
                    .and_then(|v| v.parse().ok())
                    .filter(|secs| *secs > 0)
                    .ok_or_else(|| {
                        anyhow::anyhow!("{flag} requires a positive number of seconds")
                    })?;
                if flag == "--review-timeout-secs" {
                    review_timeout = Duration::from_secs(secs);
                } else {
                    plugin_call_timeout = Duration::from_secs(secs);
                }
            }
            flag => bail!("unknown mcp flag {flag:?}"),
        }
        idx += 1;
    }
    let project = project.ok_or_else(|| anyhow::anyhow!("mcp requires --project <dir>"))?;
    nexteda_host::serve_stdio(
        &project,
        plugins.as_deref(),
        readonly,
        review_timeout,
        plugin_call_timeout,
    )
}
