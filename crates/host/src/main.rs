use anyhow::{Result, bail};
use std::env;
use std::io::{BufRead, IsTerminal};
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
        ["guard-exec", rest @ ..] => std::process::exit(guard_exec(rest)),
        // Internal: how an installed plugin is started (see `sandbox`).
        #[cfg(windows)]
        ["sandbox-exec", rest @ ..] => {
            std::process::exit(nexteda_host::sandbox::exec(rest)? as i32)
        }
        ["credentials", action, id] => run_credentials(action, id),
        ["plugin-check", source] => check_plugin(source),
        ["market-check", market] => check_market(market),
        ["plugin-manager"] => manage_plugins(None),
        ["plugin-manager", "--plugins", dir] => manage_plugins(Some(PathBuf::from(dir))),
        ["plugin", "import", source, out] => {
            let done = nexteda_host::plugin_import::import_agent_plugin(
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
            "usage: nexteda-host --version | plugins <dir> | mcp --project <dir> [--plugins <dir>] [--readonly] [--review-timeout-secs <n>] [--plugin-call-timeout-secs <n>] | plugin test <dir> [--timeout-secs <n>] | market-check <folder|file|https url> | plugin import <agent-plugin-dir> <new-dir> | plugin-check <folder|zip|https url> | plugin-manager [--plugins <dir>] | credentials set|sample|status|remove jlcpcb-openapi"
        ),
    }
}

/// Manage a service key. Keys are read from the terminal or stdin, never from the command line,
/// and are never printed.
fn run_credentials(action: &str, id: &str) -> Result<()> {
    use nexteda_host::credentials::{ApiKey, Credential, Credentials};
    let credentials = Credentials::open_default()?;
    match action {
        "set" => {
            let key = ApiKey {
                app_id: read_secret("AppID")?,
                access_key: read_secret("AccessKey")?,
                secret_key: read_secret("SecretKey")?,
            };
            credentials.set_key(id, &key)?;
            println!("{id}: key saved in the system credential store");
        }
        "sample" => {
            credentials.use_sample(id)?;
            println!("{id}: sample mode; results are recorded samples, not live data");
        }
        "status" => match credentials.load(id) {
            Credential::Live(_) => println!("{id}: a key is saved"),
            Credential::Sample => println!("{id}: sample mode"),
            Credential::None { reason } => println!("{id}: not configured: {reason}"),
        },
        "remove" => {
            if credentials.remove(id)? {
                println!("{id}: removed");
            } else {
                println!("{id}: nothing to remove");
            }
        }
        _ => bail!("usage: nexteda-host credentials set|sample|status|remove jlcpcb-openapi"),
    }
    Ok(())
}

/// One line, without echo on a terminal.
fn read_secret(name: &str) -> Result<String> {
    let line = if std::io::stdin().is_terminal() {
        rpassword::prompt_password(format!("{name}: "))?
    } else {
        let mut line = String::new();
        std::io::stdin().lock().read_line(&mut line)?;
        line
    };
    Ok(line.trim().to_owned())
}

/// For the long-running servers: also says where older data was left.
fn user_data_dir() -> Result<PathBuf> {
    let dir = nexteda_host::data_dir::default_data_dir()?;
    if let Some(note) = nexteda_host::data_dir::left_behind(&dir) {
        eprintln!("nexteda-host warning: {note}");
    }
    Ok(dir)
}

/// The MCP server the application (never the model) installs plugins through.
fn manage_plugins(builtin_dir: Option<PathBuf>) -> Result<()> {
    nexteda_host::plugin_manager::serve_stdio(
        builtin_dir,
        user_data_dir()?,
        nexteda_host::DEFAULT_REVIEW_TIMEOUT,
    )
}

/// Where the host keeps track of its plugin containers.
fn container_records() -> Result<PathBuf> {
    Ok(user_data_dir()?.join("plugins").join("containers"))
}

/// Conformance check for plugin authors; exits non-zero when a check fails.
fn test_plugin(dir: &std::path::Path, timeout_secs: u64) -> Result<()> {
    let runtime = tokio::runtime::Runtime::new()?;
    let report = runtime.block_on(nexteda_host::plugin_test::test_plugin(
        dir,
        Duration::from_secs(timeout_secs),
        &container_records()?,
    ));
    println!("{report}");
    if report.failed() {
        std::process::exit(1);
    }
    Ok(())
}

/// Fetch and check a plugin the way installing would, then throw the copy away. Installs nothing.
fn check_plugin(source: &str) -> Result<()> {
    let data_dir = nexteda_host::experience::default_data_dir()?;
    let installer = nexteda_host::plugin_install::Installer {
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
    use nexteda_host::market::Market;
    // Its own empty directory: checking a market must not be held against what this person's
    // program has seen of it, nor change that.
    let data_dir = tempfile::tempdir()?;
    let installer = nexteda_host::plugin_install::Installer {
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
        if let Some(taken) = market.withdrawal(&entry.id, &entry.version) {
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

/// Run the command in `NEXTEDA_GUARD_COMMAND` for the assistant, unable to touch the project's
/// records or private data. Exit code 125 with a `nexteda-guard:` line: it did not start.
fn guard_exec(args: &[&str]) -> i32 {
    match run_guarded(args) {
        Ok(code) => code,
        Err(error) => {
            eprintln!("nexteda-guard: {error:#}");
            125
        }
    }
}

#[cfg(windows)]
fn run_guarded(args: &[&str]) -> Result<i32> {
    let mut project = None;
    let mut private = Vec::new();
    let mut read_only = Vec::new();
    let mut keys_in = Vec::new();
    let mut rest = args.iter();
    while let Some(&flag) = rest.next() {
        let value = rest.next().map(PathBuf::from);
        match (flag, value) {
            ("--project", Some(dir)) => project = Some(dir),
            ("--private", Some(dir)) => private.push(dir),
            ("--read-only", Some(dir)) => read_only.push(dir),
            ("--protect-pid", Some(pid)) => keys_in.push(pid.display().to_string().parse()?),
            _ => bail!(
                "usage: nexteda-host guard-exec --project <dir> [--private <dir>]... [--read-only <dir>]... [--protect-pid <pid>]..."
            ),
        }
    }
    // A variable, not an argument: the shell must get the text exactly as written.
    let command = env::var("NEXTEDA_GUARD_COMMAND")?;
    // SAFETY: no other thread exists yet.
    unsafe { env::remove_var("NEXTEDA_GUARD_COMMAND") };
    // Git's default TLS needs credentials the restricted identity does not get. Added after
    // whatever the caller configured the same way.
    let count: usize = env::var("GIT_CONFIG_COUNT")
        .ok()
        .and_then(|n| n.parse().ok())
        .unwrap_or(0);
    // SAFETY: as above.
    unsafe {
        env::set_var(format!("GIT_CONFIG_KEY_{count}"), "http.sslBackend");
        env::set_var(format!("GIT_CONFIG_VALUE_{count}"), "openssl");
        env::set_var("GIT_CONFIG_COUNT", (count + 1).to_string());
    }
    // Processes holding keys: the host itself and those the caller names. None may stay open.
    keys_in.push(std::process::id());
    nexteda_host::guard::protect_processes(&keys_in)?;
    let guard = nexteda_host::guard::Guard {
        project: project.ok_or_else(|| anyhow::anyhow!("guard-exec requires --project"))?,
        data_dir: nexteda_host::data_dir::default_data_dir()?,
        private,
        read_only,
    };
    Ok(guard.run(&command)? as i32)
}

#[cfg(not(windows))]
fn run_guarded(_args: &[&str]) -> Result<i32> {
    bail!("command protection exists on Windows only")
}

/// What listing asks beyond installing: a licence, and the self-check an author runs. Returns
/// the licence.
fn listable(
    runtime: &tokio::runtime::Runtime,
    staged: &nexteda_host::plugin_install::Staged,
) -> std::result::Result<String, String> {
    let license = staged.inspected.manifest.license.trim();
    // Each says there is none: `plugin import` writes NOASSERTION when the source named none,
    // UNLICENSED is npm's word for all rights reserved.
    let none = ["", "NOASSERTION", "NONE", "UNLICENSED"];
    if none.iter().any(|word| license.eq_ignore_ascii_case(word)) {
        return Err("清单的 license 没写开源许可".to_owned());
    }
    let records = container_records().map_err(|err| format!("{err:#}"))?;
    let report = runtime.block_on(nexteda_host::plugin_test::test_plugin(
        &staged.dir(),
        Duration::from_secs(60),
        &records,
    ));
    match report.failed() {
        true => Err(format!("自检没过\n{report}")),
        false => Ok(license.to_owned()),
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
    let data_dir = user_data_dir()?;
    // What a market has withdrawn since the last time takes effect as the project opens; the
    // session does not wait for it, and follows the record as soon as it is written.
    let markets = data_dir.clone();
    std::thread::spawn(move || nexteda_host::market::refresh(&markets));
    nexteda_host::serve_stdio(
        &project,
        plugins.as_deref(),
        &data_dir,
        readonly,
        review_timeout,
        plugin_call_timeout,
    )
}
