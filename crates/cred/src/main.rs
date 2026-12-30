use anyhow::{Result, bail};
use nexteda_cred::{ApiKey, Credential, Credentials, LoginAnswer};
use std::collections::BTreeMap;
use std::env;
use std::io::{BufRead, IsTerminal};

fn main() -> Result<()> {
    let args: Vec<String> = env::args().skip(1).collect();
    match args
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .as_slice()
    {
        ["--version"] | ["-V"] => {
            println!("nexteda-cred {}", nexteda_cred::VERSION);
            Ok(())
        }
        ["login", "remove", plugin] => {
            match Credentials::open()?.remove_login(plugin)? {
                true => println!("{plugin}：录入的删掉了"),
                false => println!("{plugin}：没有录入过"),
            }
            Ok(())
        }
        ["login", action, plugin, purpose, names @ ..] => login(action, plugin, purpose, names),
        [action, id] => run(action, id),
        _ => bail!(USAGE),
    }
}

const USAGE: &str = "usage: nexteda-cred --version | set|sample|status|remove|get jlcpcb-openapi | login set <plugin> <purpose> <name>... | login status|get <plugin> <purpose> | login remove <plugin>";

/// What a plugin's site wants from its user. `nexteda-host credentials` has said what it is for.
fn login(action: &str, plugin: &str, purpose: &str, names: &[&str]) -> Result<()> {
    let credentials = Credentials::open()?;
    match (action, names) {
        ("set", [_, ..]) => {
            let mut entries = BTreeMap::new();
            for name in names {
                entries.insert((*name).to_owned(), read_secret(name)?);
            }
            credentials.set_login(plugin, purpose, entries)?;
            println!("{plugin}：存进系统凭据库了");
        }
        ("status", []) => println!(
            "{plugin}：{}",
            match credentials.login(plugin, purpose)? {
                LoginAnswer::Live { .. } => "录入过了",
                LoginAnswer::None => "还没有录入",
                LoginAnswer::Changed =>
                    "录入过的不会再用：插件换了来源、网站或密钥的用法，要重新录入",
            }
        ),
        ("get", []) => {
            let answer = credentials.login(plugin, purpose)?;
            println!("{}", serde_json::to_string(&answer)?);
        }
        _ => bail!(USAGE),
    }
    Ok(())
}

/// Manage or fetch a service key. Keys are read from the terminal or stdin, never from the command
/// line, and only `get`, which `nexteda-host` reads through a pipe, ever prints one.
fn run(action: &str, id: &str) -> Result<()> {
    let credentials = Credentials::open()?;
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
        "get" => {
            let payload = credentials.load(id).meta();
            println!("{}", serde_json::to_string(&payload)?);
        }
        _ => bail!(USAGE),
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
