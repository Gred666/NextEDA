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
        ["guard-exec", rest @ ..] => std::process::exit(guard_exec(rest)),
        // Internal: how an installed plugin is started (see `sandbox`).
        #[cfg(windows)]
        ["sandbox-exec", rest @ ..] => {
            std::process::exit(nexteda_host::sandbox::exec(rest)? as i32)
        }
        ["credentials", rest @ ..] => std::process::exit(nexteda_host::credentials::run_cli(rest)?),
        ["plugin-check", source] => check_plugin(source),
        ["market-check", rest @ ..] => check_market(rest),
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
        ["plugin", "keygen", out] => plugin_keygen(&PathBuf::from(out)),
        ["plugin", "sign-roots", rest @ ..] => plugin_sign_roots(rest),
        ["plugin", "sign-index", rest @ ..] => plugin_sign_index(rest),
        ["plugin", "sign-endorsement", rest @ ..] => plugin_sign_endorsement(rest),
        ["plugin", "verify-endorsement", rest @ ..] => plugin_verify_endorsement(rest),
        _ => bail!(
            "usage: nexteda-host --version | plugins <dir> | mcp --project <dir> [--plugins <dir>] [--readonly] [--review-timeout-secs <n>] [--plugin-call-timeout-secs <n>] | plugin test <dir> [--timeout-secs <n>] | plugin keygen <key-file> | plugin sign-roots <body.json> --key <key> --out <roots.json> | plugin sign-index <marketplace.json> --key <key> [--out <file>] | plugin sign-endorsement <dir> --role <role> --key <key> [--out <file>] | plugin verify-endorsement <dir> --endorsement <file> --roots <roots.json> --root-pubkey <hex> | market-check <folder|file|https url> [--root-pubkey <hex>] | plugin import <agent-plugin-dir> <new-dir> | plugin-check <folder|zip|https url> | plugin-manager [--plugins <dir>] | credentials set|sample|status|remove jlcpcb-openapi"
        ),
    }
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

/// Generate a new Ed25519 keypair, saving the private seed (refusing overwrite) and printing the pubkey.
fn plugin_keygen(out: &std::path::Path) -> Result<()> {
    let kp = nexteda_host::endorsement::generate_keypair()?;
    nexteda_host::endorsement::write_seed_file(out, kp.seed_hex())?;
    println!("{}", kp.pubkey_hex);
    Ok(())
}

fn parse_named_flags<'a>(
    args: &[&'a str],
    allowed: &[&str],
) -> Result<std::collections::BTreeMap<&'a str, &'a str>> {
    let mut out = std::collections::BTreeMap::new();
    let mut i = 0;
    while i < args.len() {
        let flag = args[i];
        if !allowed.contains(&flag) {
            bail!("unknown flag {flag:?}");
        }
        let val = args
            .get(i + 1)
            .copied()
            .filter(|v| !v.starts_with("--"))
            .ok_or_else(|| anyhow::anyhow!("flag {flag} requires a value"))?;
        if out.insert(flag, val).is_some() {
            bail!("duplicate flag {flag}");
        }
        i += 2;
    }
    Ok(out)
}

fn plugin_sign_roots(args: &[&str]) -> Result<()> {
    let usage = "usage: nexteda-host plugin sign-roots <body.json> --key <key> --out <roots.json>";
    let body_path = args
        .first()
        .copied()
        .filter(|a| !a.starts_with("--"))
        .ok_or_else(|| anyhow::anyhow!(usage))?;
    let flags = parse_named_flags(&args[1..], &["--key", "--out"])?;
    let key_path = flags
        .get("--key")
        .copied()
        .ok_or_else(|| anyhow::anyhow!("sign-roots requires --key <key-file>"))?;
    let out_path = flags
        .get("--out")
        .copied()
        .ok_or_else(|| anyhow::anyhow!("sign-roots requires --out <trust-roots.json>"))?;
    let raw = std::fs::read_to_string(body_path)?;
    let body: nexteda_plugin_sdk::endorsement::TrustRootsDocument = serde_json::from_str(&raw)?;
    let seed = nexteda_host::endorsement::read_seed_file(std::path::Path::new(key_path))?;
    let signed = nexteda_host::endorsement::sign_trust_roots(body, &seed)?;
    std::fs::write(out_path, serde_json::to_string_pretty(&signed)? + "\n")?;
    println!("signed trust-roots v{} -> {out_path}", signed.body.version);
    Ok(())
}

fn plugin_sign_index(args: &[&str]) -> Result<()> {
    let usage =
        "usage: nexteda-host plugin sign-index <marketplace.json> --key <key> [--out <file>]";
    let index_path = args
        .first()
        .copied()
        .filter(|a| !a.starts_with("--"))
        .ok_or_else(|| anyhow::anyhow!(usage))?;
    let flags = parse_named_flags(&args[1..], &["--key", "--out"])?;
    let key_path = flags
        .get("--key")
        .copied()
        .ok_or_else(|| anyhow::anyhow!("sign-index requires --key <key-file>"))?;
    let raw = std::fs::read_to_string(index_path)?;
    let mut value: serde_json::Value = serde_json::from_str(&raw)?;
    let obj = value
        .as_object_mut()
        .ok_or_else(|| anyhow::anyhow!("marketplace index must be a JSON object"))?;
    if obj.get("schemaVersion").and_then(|v| v.as_u64()) != Some(3) {
        bail!("sign-index requires schemaVersion 3");
    }
    obj.remove("pubkey");
    obj.remove("sig");
    let seed = nexteda_host::endorsement::read_seed_file(std::path::Path::new(key_path))?;
    let pubkey = nexteda_host::endorsement::pubkey_hex_from_seed(&seed)?;
    let sig = nexteda_host::endorsement::sign_domain_value(
        nexteda_plugin_sdk::endorsement::MARKET_INDEX_DOMAIN,
        &value,
        &seed,
    )?;
    if let Some(obj) = value.as_object_mut() {
        obj.insert("pubkey".into(), serde_json::Value::String(pubkey));
        obj.insert("sig".into(), serde_json::Value::String(sig));
    }
    let text = serde_json::to_string_pretty(&value)? + "\n";
    if let Some(out) = flags.get("--out").copied() {
        std::fs::write(out, &text)?;
    } else {
        print!("{text}");
    }
    Ok(())
}

fn plugin_sign_endorsement(args: &[&str]) -> Result<()> {
    let usage = "usage: nexteda-host plugin sign-endorsement <dir> --role <role> --key <key> [--published <rfc3339>] [--out <file>]";
    let dir = args
        .first()
        .copied()
        .filter(|a| !a.starts_with("--"))
        .ok_or_else(|| anyhow::anyhow!(usage))?;
    let flags = parse_named_flags(&args[1..], &["--role", "--key", "--published", "--out"])?;
    let role = flags
        .get("--role")
        .copied()
        .ok_or_else(|| anyhow::anyhow!("sign-endorsement requires --role <role>"))?;
    let key_path = flags
        .get("--key")
        .copied()
        .ok_or_else(|| anyhow::anyhow!("sign-endorsement requires --key <key-file>"))?;
    let published = flags.get("--published").map(|s| (*s).to_owned());
    let (id, version, digest) =
        nexteda_host::endorsement::plugin_package_identity(std::path::Path::new(dir))?;
    let seed = nexteda_host::endorsement::read_seed_file(std::path::Path::new(key_path))?;
    let signed = nexteda_host::endorsement::sign_endorsement(
        nexteda_plugin_sdk::endorsement::EndorsementClaim {
            id,
            version,
            digest,
            role: role.to_owned(),
            published,
        },
        &seed,
    )?;
    let text = serde_json::to_string_pretty(&signed)? + "\n";
    if let Some(out) = flags.get("--out").copied() {
        std::fs::write(out, &text)?;
    } else {
        print!("{text}");
    }
    Ok(())
}

fn plugin_verify_endorsement(args: &[&str]) -> Result<()> {
    let usage = "usage: nexteda-host plugin verify-endorsement <dir> --endorsement <file> --roots <roots.json> --root-pubkey <hex>";
    let dir = args
        .first()
        .copied()
        .filter(|a| !a.starts_with("--"))
        .ok_or_else(|| anyhow::anyhow!(usage))?;
    let flags = parse_named_flags(&args[1..], &["--endorsement", "--roots", "--root-pubkey"])?;
    let endorsement_path = flags
        .get("--endorsement")
        .copied()
        .ok_or_else(|| anyhow::anyhow!("verify-endorsement requires --endorsement <file>"))?;
    let roots_path = flags
        .get("--roots")
        .copied()
        .ok_or_else(|| anyhow::anyhow!("verify-endorsement requires --roots <roots.json>"))?;
    let root_pubkey = flags
        .get("--root-pubkey")
        .copied()
        .ok_or_else(|| anyhow::anyhow!("verify-endorsement requires --root-pubkey <hex>"))?;
    let roots: nexteda_plugin_sdk::endorsement::SignedTrustRoots =
        serde_json::from_str(&std::fs::read_to_string(roots_path)?)?;
    let endorsement: nexteda_plugin_sdk::endorsement::SignedEndorsement =
        serde_json::from_str(&std::fs::read_to_string(endorsement_path)?)?;
    let doc = nexteda_host::endorsement::verify_trust_roots(
        &roots,
        &[root_pubkey],
        1,
        nexteda_host::market::now_ms(),
    )?;
    let (id, version, digest) =
        nexteda_host::endorsement::plugin_package_identity(std::path::Path::new(dir))?;
    let verified = nexteda_host::endorsement::verify_plugin_endorsement(
        doc,
        &endorsement,
        &id,
        &version,
        &digest,
    )?;
    println!("{}", serde_json::to_string_pretty(&verified)?);
    Ok(())
}

/// Conformance check for plugin authors; exits non-zero when a check fails.
fn test_plugin(dir: &std::path::Path, timeout_secs: u64) -> Result<()> {
    let runtime = tokio::runtime::Runtime::new()?;
    let report = runtime.block_on(nexteda_host::plugin_test::test_plugin(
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
fn check_market(args: &[&str]) -> Result<()> {
    use nexteda_host::market::Market;
    let location = args
        .first()
        .copied()
        .filter(|a| !a.starts_with("--"))
        .ok_or_else(|| {
            anyhow::anyhow!(
                "usage: nexteda-host market-check <folder|file|https url> [--root-pubkey <hex>]"
            )
        })?;
    let flags = parse_named_flags(&args[1..], &["--root-pubkey"])?;
    let roots: Vec<&str> = flags.get("--root-pubkey").copied().into_iter().collect();
    // Its own empty directory: checking a market must not be held against what this person's
    // program has seen of it, nor change that.
    let data_dir = tempfile::tempdir()?;
    let installer = nexteda_host::plugin_install::Installer {
        data_dir: data_dir.path(),
        builtins: &[],
        cancelled: &|| false,
        allow_local_git: false,
    };
    let market = Market::load_with_roots(&installer, location, &roots)
        .map_err(|p| anyhow::anyhow!("{p}"))?;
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
            Ok(license) => {
                let badge = market.endorsement(&entry.id).badge;
                println!("ok\t{}\t{}\t{license}\t[{badge}]", entry.id, entry.version);
            }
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

/// What listing asks beyond installing: the self-check an author runs. Returns the licence for the
/// reviewer to see; closed-source plugins may be listed.
fn listable(
    runtime: &tokio::runtime::Runtime,
    staged: &nexteda_host::plugin_install::Staged,
) -> std::result::Result<String, String> {
    let report = runtime.block_on(nexteda_host::plugin_test::test_plugin(
        &staged.dir(),
        Duration::from_secs(60),
    ));
    match report.failed() {
        true => Err(format!("自检没过\n{report}")),
        false => Ok(staged.inspected.manifest.license.trim().to_owned()),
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
