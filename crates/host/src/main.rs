use anyhow::{Result, bail, ensure};
use std::env;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::Duration;

fn main() -> Result<()> {
    // Handle `sandbox-exec` before UTF-8 arg conversion on Linux so arbitrary OS paths work.
    #[cfg(target_os = "linux")]
    if env::args_os().nth(1).is_some_and(|a| a == "sandbox-exec") {
        let rest: Vec<std::ffi::OsString> = env::args_os().skip(2).collect();
        std::process::exit(nexteda_host::sandbox::exec(&rest)? as i32);
    }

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
            let (loaded, problems) = nexteda_host::user_plugins::load_folder(&PathBuf::from(dir));
            for plugin in loaded {
                println!(
                    "{}\t{:?}\t{}",
                    plugin.manifest.id, plugin.manifest.kind, plugin.manifest.version
                );
            }
            for problem in &problems {
                eprintln!("{problem}");
            }
            ensure!(problems.is_empty(), "{} did not load", problems.len());
            Ok(())
        }
        ["mcp", rest @ ..] => run_mcp(rest),
        ["guard-exec", rest @ ..] => std::process::exit(guard_exec(rest)),
        // Internal: how a plugin is started (see `sandbox`).
        #[cfg(windows)]
        ["sandbox-exec", rest @ ..] => {
            std::process::exit(nexteda_host::sandbox::exec(rest)? as i32)
        }
        ["credentials", rest @ ..] => std::process::exit(nexteda_host::credentials::run_cli(rest)?),
        ["plugin-check", _]
        | ["market-check", _]
        | ["plugin-manager"]
        | ["plugin-manager", "--plugins", _]
        | ["plugin", "import", _, _]
        | ["plugin", "test", _]
        | ["plugin", "test", _, "--timeout-secs", _] => std::process::exit(forward_pkg(&args)?),
        _ => bail!(
            "usage: nexteda-host --version | plugins <dir> | mcp --project <dir> [--plugins <dir>] [--readonly] [--review-timeout-secs <n>] [--plugin-call-timeout-secs <n>] [--plugin-idle-secs <n>] [--eager-plugins] | plugin test <dir> [--timeout-secs <n>] | market-check <folder|file|https url> | plugin import <agent-plugin-dir> <new-dir> | plugin-check <folder|zip|https url> | plugin-manager [--plugins <dir>] | credentials set|status <plugin id> [--plugins <dir>] | credentials remove <plugin id>"
        ),
    }
}

/// Forward package/market/conformance subcommands directly to `nexteda-pkg`.
fn forward_pkg(args: &[String]) -> Result<i32> {
    let exe = nexteda_host::pkg_helper::pkg_exe()?;
    let mut cmd = Command::new(&exe);
    cmd.args(args)
        .stdin(Stdio::inherit())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        let err = cmd.exec();
        Err(anyhow::Error::new(err).context(format!("exec package helper {}", exe.display())))
    }
    #[cfg(not(unix))]
    {
        use anyhow::Context;
        let status = cmd
            .status()
            .with_context(|| format!("start package helper {}", exe.display()))?;
        Ok(status.code().unwrap_or(1))
    }
}

/// What `nexteda-pkg` does in the background as a project opens: install what the installer brought
/// along (`seed-cache/` beside the programs), then look at the markets the person added again.
/// The session does not wait for it, and follows the records as soon as they are written.
fn spawn_plugin_upkeep(data_dir: &std::path::Path, plugins: Option<&std::path::Path>) {
    let Ok(exe) = nexteda_host::pkg_helper::pkg_exe() else {
        return;
    };
    let jobs = nexteda_host::pkg_helper::upkeep(&exe, data_dir, plugins);
    if jobs.is_empty() {
        return;
    }
    let data_dir = data_dir.to_path_buf();
    std::thread::spawn(move || {
        for args in jobs {
            let mut cmd = Command::new(&exe);
            cmd.args(args)
                .env("NEXTEDA_DATA_DIR", &data_dir)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::inherit());
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                const CREATE_NO_WINDOW: u32 = 0x0800_0000;
                cmd.creation_flags(CREATE_NO_WINDOW);
            }
            if let Ok(mut child) = cmd.spawn() {
                let _ = child.wait();
            }
        }
    });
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

fn run_mcp(args: &[&str]) -> Result<()> {
    nexteda_sandbox::keep_own_streams();
    #[cfg(target_os = "linux")]
    nexteda_host::sandbox::protect_host_dumpable();
    let mut project: Option<PathBuf> = None;
    let mut plugins: Option<PathBuf> = None;
    let mut readonly = false;
    let mut review_timeout = nexteda_host::DEFAULT_REVIEW_TIMEOUT;
    let mut plugin_options = nexteda_host::PluginRuntimeOptions::default();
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
            "--eager-plugins" => plugin_options.eager_start = true,
            "--plugin-idle-secs" => {
                idx += 1;
                let secs: u64 = args.get(idx).and_then(|v| v.parse().ok()).ok_or_else(|| {
                    anyhow::anyhow!("--plugin-idle-secs requires a non-negative integer")
                })?;
                plugin_options.idle_timeout = (secs > 0).then(|| Duration::from_secs(secs));
            }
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
                    plugin_options.call_timeout = Duration::from_secs(secs);
                }
            }
            flag => bail!("unknown mcp flag {flag:?}"),
        }
        idx += 1;
    }
    let project = project.ok_or_else(|| anyhow::anyhow!("mcp requires --project <dir>"))?;
    let data_dir = nexteda_host::data_dir::default_data_dir()?;
    spawn_plugin_upkeep(&data_dir, plugins.as_deref());
    nexteda_host::serve_stdio(
        &project,
        plugins.as_deref(),
        &data_dir,
        readonly,
        review_timeout,
        plugin_options,
    )
}
