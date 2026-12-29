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
            println!("nexteda-pkg {}", nexteda_pkg::VERSION);
            Ok(())
        }
        ["plugin-check", source] => check_plugin(source),
        ["market-check", market] => check_market(market),
        ["market-refresh"] => {
            let data_dir = nexteda_host::data_dir::default_data_dir()?;
            nexteda_pkg::market::refresh(&data_dir);
            Ok(())
        }
        ["plugin-manager"] => manage_plugins(None),
        ["plugin-manager", "--plugins", dir] => manage_plugins(Some(PathBuf::from(dir))),
        ["plugin", "import", source, out] => {
            let done = nexteda_pkg::plugin_import::import_agent_plugin(
                &PathBuf::from(source),
                &PathBuf::from(out),
            )?;
            println!(
                "已转换：{} {}",
                done.manifest["id"], done.manifest["version"]
            );
            for note in done.notes {
                println!("注意：{note}");
            }
            Ok(())
        }
        ["plugin", "test", dir] => test_plugin(&PathBuf::from(dir), 60),
        ["plugin", "test", dir, "--timeout-secs", secs] => {
            let secs = secs.parse().ok().filter(|s| *s > 0);
            let secs = secs.ok_or_else(|| anyhow::anyhow!("--timeout-secs 要一个正整数"))?;
            test_plugin(&PathBuf::from(dir), secs)
        }
        _ => bail!(
            "usage: nexteda-pkg --version | plugin test <dir> [--timeout-secs <n>] | market-check <folder|file|https url> | market-refresh | plugin import <agent-plugin-dir> <new-dir> | plugin-check <folder|zip|https url> | plugin-manager [--plugins <dir>]"
        ),
    }
}

/// For the long-running plugin manager: also says where older data was left.
fn user_data_dir() -> Result<PathBuf> {
    let dir = nexteda_host::data_dir::default_data_dir()?;
    if let Some(note) = nexteda_host::data_dir::left_behind(&dir) {
        eprintln!("nexteda-pkg warning: {note}");
    }
    Ok(dir)
}

/// The MCP server the application (never the model) installs plugins through.
fn manage_plugins(builtin_dir: Option<PathBuf>) -> Result<()> {
    nexteda_pkg::plugin_manager::serve_stdio(
        builtin_dir,
        user_data_dir()?,
        nexteda_host::DEFAULT_REVIEW_TIMEOUT,
    )
}

/// Conformance check for plugin authors; exits non-zero when a check fails.
fn test_plugin(dir: &std::path::Path, timeout_secs: u64) -> Result<()> {
    let runtime = tokio::runtime::Runtime::new()?;
    let report = runtime.block_on(nexteda_pkg::plugin_test::test_plugin(
        dir,
        Duration::from_secs(timeout_secs),
    ));
    println!("{report}");
    if report.failed() {
        std::process::exit(1);
    }
    Ok(())
}

/// Fetch and check a plugin the way installing would, then throw the copy away. Installs nothing.
fn check_plugin(source: &str) -> Result<()> {
    let data_dir = nexteda_host::data_dir::default_data_dir()?;
    let installer = nexteda_pkg::plugin_install::Installer {
        data_dir: &data_dir,
        builtins: &[],
        cancelled: &|| false,
        allow_local_git: false,
    };
    match installer.stage(source) {
        Ok(staged) => {
            let found = &staged.inspected;
            println!(
                "{}",
                serde_json::json!({ "manifest": found.manifest, "digest": found.digest, "source": staged.source, "unusedFiles": staged.unused_files })
            );
            Ok(())
        }
        Err(problem) => bail!("{problem}"),
    }
}

/// What a market's maintainer and its CI run: every entry must be what it says. Installs nothing.
fn check_market(location: &str) -> Result<()> {
    use nexteda_pkg::market::Market;
    // Its own empty directory: checking a market must not be held against what this person's
    // program has seen of it, nor change that.
    let data_dir = tempfile::tempdir()?;
    let installer = nexteda_pkg::plugin_install::Installer {
        data_dir: data_dir.path(),
        builtins: &[],
        cancelled: &|| false,
        allow_local_git: false,
    };
    let market = Market::load(&installer, location).map_err(|p| anyhow::anyhow!("{p}"))?;
    let runtime = tokio::runtime::Runtime::new()?;
    let mut failed = 0;
    for entry in &market.entries {
        // A version can stay listed until there is a fixed one; nobody can install it.
        if let Some(taken) = market.withdrawal(entry) {
            println!(
                "withdrawn\t{}\t{}\t{}",
                entry.id, entry.version, taken.reason
            );
            continue;
        }
        let checked = market
            .stage(&installer, &entry.id)
            .map_err(|p| p.to_string())
            .and_then(|staged| listable(&runtime, &staged));
        match checked {
            Ok(license) => println!("ok\t{}\t{}\t{license}", entry.id, entry.version),
            Err(problem) => {
                failed += 1;
                println!("FAIL\t{}\t{problem}", entry.id);
            }
        }
    }
    if failed > 0 {
        bail!("{failed} of {} entries failed", market.entries.len());
    }
    Ok(())
}

/// What listing asks beyond installing: the self-check an author runs. Returns the licence for the
/// reviewer to see; closed-source plugins may be listed.
fn listable(
    runtime: &tokio::runtime::Runtime,
    staged: &nexteda_pkg::plugin_install::Staged,
) -> std::result::Result<String, String> {
    let report = runtime.block_on(nexteda_pkg::plugin_test::test_plugin(
        &staged.dir(),
        Duration::from_secs(60),
    ));
    match report.failed() {
        true => Err(format!("自检没过\n{report}")),
        false => Ok(staged.inspected.manifest.license.trim().to_owned()),
    }
}
