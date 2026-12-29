use anyhow::{Result, bail};
use nexteda_cred::{ApiKey, Credential, Credentials};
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
        [action, id] => run(action, id),
        _ => bail!("usage: nexteda-cred --version | set|sample|status|remove|get jlcpcb-openapi"),
    }
}

/// Manage or fetch a service key. Keys are read from the terminal or stdin, never from command
/// line arguments, and only `get` (the machine helper protocol for `nexteda-host`) writes JSON
/// to stdout.
fn run(action: &str, id: &str) -> Result<()> {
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
        "get" => {
            let payload = credentials.load(id).meta();
            println!("{}", serde_json::to_string(&payload)?);
        }
        _ => bail!("usage: nexteda-cred --version | set|sample|status|remove|get jlcpcb-openapi"),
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
