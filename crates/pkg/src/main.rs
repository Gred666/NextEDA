use anyhow::{Result, bail};
use nexteda_host::plugin_launch::ALLOW_UNCONTAINED_PYTHON_ENV;
use nexteda_host::user_plugins::load_folder;
use nexteda_pkg::trust::PINNED_ROOTS;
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
        ["pack-zip"] => nexteda_pkg::bundle_zip::pack_zip_from_stdin(),
        ["plugin-check", source] => check_plugin(source),
        ["market-check", market] => check_market(market, None),
        ["market-check", market, "--root-pubkey", root] => check_market(market, Some(root)),
        ["fetch-check", raw_url] => fetch_check(raw_url),
        [
            "fetch-https",
            "--url",
            raw_url,
            "--max-bytes",
            max_bytes,
            "--timeout-secs",
            timeout_secs,
        ] => fetch_https(raw_url, max_bytes, timeout_secs),
        ["web-call", scope] => nexteda_pkg::web_call::serve_stdio(scope),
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
        ["plugin", "seed", dir] => seed_plugins(&PathBuf::from(dir), None),
        ["plugin", "seed", dir, "--plugins", folder] => {
            seed_plugins(&PathBuf::from(dir), Some(PathBuf::from(folder)))
        }
        ["plugin", "collect", out] => collect_plugins(None, &PathBuf::from(out)),
        ["plugin", "collect", out, "--market", from] => {
            collect_plugins(Some(from), &PathBuf::from(out))
        }
        ["plugin", "test", dir] => test_plugin(&PathBuf::from(dir), 60),
        ["plugin", "test", dir, "--timeout-secs", secs] => {
            let secs = secs.parse().ok().filter(|s| *s > 0);
            let secs = secs.ok_or_else(|| anyhow::anyhow!("--timeout-secs 要一个正整数"))?;
            test_plugin(&PathBuf::from(dir), secs)
        }
        ["plugin", rest @ ..] if let Some(done) = nexteda_pkg::endorsement::cli::run(rest) => done,
        _ => bail!(
            "usage: nexteda-pkg --version | plugin test <dir> [--timeout-secs <n>] | market-check <folder|file|https url> [--root-pubkey <hex>] | market-refresh | plugin seed <seed-cache-dir> [--plugins <dir>] | plugin collect <new-seed-cache-dir> [--market <folder|file|https url>] | fetch-check <url> | fetch-https --url <url> --max-bytes <n> --timeout-secs <n> | web-call <scope> | plugin import <agent-plugin-dir> <new-dir> | plugin-check <folder|zip|https url> | plugin-manager [--plugins <dir>] | {}",
            nexteda_pkg::endorsement::cli::USAGE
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
fn manage_plugins(folder: Option<PathBuf>) -> Result<()> {
    nexteda_pkg::plugin_manager::serve_stdio(
        folder,
        user_data_dir()?,
        nexteda_host::DEFAULT_REVIEW_TIMEOUT,
    )
}

/// Install what the application's installer brought along, and print what became of each package.
fn seed_plugins(seed_dir: &std::path::Path, folder: Option<PathBuf>) -> Result<()> {
    let data_dir = user_data_dir()?;
    let (beside, _) = folder.as_deref().map(load_folder).unwrap_or_default();
    let installer = nexteda_pkg::plugin_install::Installer {
        data_dir: &data_dir,
        beside: &beside,
        cancelled: &|| false,
        allow_this_computer: false,
        pinned_roots: PINNED_ROOTS,
        official: &nexteda_pkg::market::official(),
    };
    let report = nexteda_pkg::seed_cache::seed(&installer, seed_dir)?;
    println!("{}", serde_json::to_string_pretty(&report)?);
    if !report.failed.is_empty() {
        bail!("{} package(s) were not installed", report.failed.len());
    }
    Ok(())
}

/// For whoever builds an installer: what it brings along, out of NextEDA's own market or a copy of
/// it, and print what that is.
fn collect_plugins(market: Option<&str>, out: &std::path::Path) -> Result<()> {
    let data_dir = tempfile::tempdir()?;
    let official = nexteda_pkg::market::official();
    let installer = nexteda_pkg::plugin_install::Installer {
        data_dir: data_dir.path(),
        beside: &[],
        cancelled: &|| false,
        allow_this_computer: false,
        pinned_roots: PINNED_ROOTS,
        official: &official,
    };
    let from = market.or(official.first().map(String::as_str));
    let from =
        from.ok_or_else(|| anyhow::anyhow!("--market is needed: there is no official one"))?;
    let collected = nexteda_pkg::seed_cache::collect(&installer, from, out)?;
    println!("{}", serde_json::to_string_pretty(&collected)?);
    Ok(())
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
        beside: &[],
        cancelled: &|| false,
        allow_this_computer: false,
        pinned_roots: PINNED_ROOTS,
        official: &nexteda_pkg::market::official(),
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
/// Given the root key, the market has to be signed, and every endorsement in it has to hold.
fn check_market(location: &str, root: Option<&str>) -> Result<()> {
    use nexteda_pkg::market::Market;
    // Its own empty directory: checking a market must not be held against what this person's
    // program has seen of it, nor change that.
    let data_dir = tempfile::tempdir()?;
    let installer = nexteda_pkg::plugin_install::Installer {
        data_dir: data_dir.path(),
        beside: &[],
        cancelled: &|| false,
        allow_this_computer: false,
        pinned_roots: root.as_slice(),
        official: &[],
    };
    let market = Market::load(&installer, location).map_err(|p| anyhow::anyhow!("{p}"))?;
    match root {
        Some(_) if !market.signed => bail!("the market is not signed"),
        Some(_) => eprintln!("signed"),
        None => eprintln!("signatures not checked: no --root-pubkey"),
    }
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
            .and_then(|staged| listable(&runtime, &staged))
            .and_then(|license| match market.endorsement_problem(&entry.id) {
                Some(why) if root.is_some() => Err(format!("背书不对：{why}")),
                _ => Ok(license),
            });
        match checked {
            Ok(license) => println!(
                "ok\t{}\t{}\t{license}\t{}",
                entry.id,
                entry.version,
                market.endorsement(&entry.id).badge
            ),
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
    // The market lists what strangers wrote. Node limits its plugins itself; nothing limits Python.
    if nexteda_pkg::plugin_test::runs_python(&staged.inspected.manifest)
        && std::env::var_os(ALLOW_UNCONTAINED_PYTHON_ENV).as_deref() != Some("1".as_ref())
    {
        return Err(format!(
            "自检没跑：Python 插件在这里关不住，运行它等于让它用你的账号做任何事。先看代码；要在用完就扔、没有密钥的机器上跑，设 {ALLOW_UNCONTAINED_PYTHON_ENV}=1"
        ));
    }
    let report = runtime.block_on(nexteda_pkg::plugin_test::test_plugin(
        &staged.dir(),
        Duration::from_secs(60),
    ));
    match report.failed() {
        true => Err(format!("自检没过\n{report}")),
        false => Ok(staged.inspected.manifest.license.trim().to_owned()),
    }
}

/// Validate a URL against the SSRF/public-HTTPS policy and print JSON `{url, host}` on stdout.
fn fetch_check(raw_url: &str) -> Result<()> {
    let checked = nexteda_pkg::net_fetch::NetFetcher::new().check_url_summary(raw_url)?;
    println!("{}", serde_json::to_string(&checked)?);
    Ok(())
}

/// Stream a public HTTPS URL body to stdout under strict SSRF, size, and timeout limits.
fn fetch_https(raw_url: &str, max_bytes: &str, timeout_secs: &str) -> Result<()> {
    use nexteda_pkg::net_fetch::{MAX_ALLOWED_BYTES, MAX_ALLOWED_TIMEOUT_SECS, NetFetcher};

    let max_bytes: u64 = max_bytes
        .parse()
        .ok()
        .filter(|n| *n > 0 && *n <= MAX_ALLOWED_BYTES)
        .ok_or_else(|| anyhow::anyhow!("--max-bytes must be between 1 and {MAX_ALLOWED_BYTES}"))?;
    let timeout_secs: u64 = timeout_secs
        .parse()
        .ok()
        .filter(|n| *n > 0 && *n <= MAX_ALLOWED_TIMEOUT_SECS)
        .ok_or_else(|| {
            anyhow::anyhow!("--timeout-secs must be between 1 and {MAX_ALLOWED_TIMEOUT_SECS}")
        })?;
    let fetcher = NetFetcher::new()
        .with_max_bytes(max_bytes)
        .with_timeout(Duration::from_secs(timeout_secs));
    let url = fetcher.check_url(raw_url)?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let mut stdout = std::io::stdout().lock();
    runtime.block_on(fetcher.fetch_into(&url, &mut stdout))?;
    Ok(())
}
