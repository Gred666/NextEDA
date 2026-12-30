use anyhow::{Result, bail};
use nexteda_cred::{Answer, Credentials};
use std::collections::BTreeMap;
use std::env;
use std::io::{BufRead, IsTerminal};

/// Keys are read from the terminal or standard input, never from the command line, and only `get`,
/// which `nexteda-pkg` reads through a pipe, ever prints one.
const USAGE: &str = "usage: nexteda-cred --version | set <plugin> <purpose> <name>... | status|get <plugin> <purpose> | has|remove <plugin>";

fn main() -> Result<()> {
    let args: Vec<String> = env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match args.as_slice() {
        ["--version"] | ["-V"] => println!("nexteda-cred {}", nexteda_cred::VERSION),
        // `nexteda-host credentials` has said what they are for.
        ["set", plugin, purpose, names @ ..] if !names.is_empty() => {
            let credentials = Credentials::open()?;
            let mut entries = BTreeMap::new();
            for name in names {
                entries.insert((*name).to_owned(), read_secret(name)?);
            }
            credentials.set(plugin, purpose, entries)?;
            println!("{plugin}：存进系统凭据库了");
        }
        ["status", plugin, purpose] => println!(
            "{plugin}：{}",
            match Credentials::open()?.get(plugin, purpose)? {
                Answer::Live { .. } => "录入过了",
                Answer::None => "还没有录入",
                Answer::Changed => "录入过的不会再用：插件换了来源、网站或密钥的用法，要重新录入",
            }
        ),
        ["get", plugin, purpose] => {
            let answer = Credentials::open()?.get(plugin, purpose)?;
            println!("{}", serde_json::to_string(&answer)?);
        }
        ["has", plugin] => println!("{}", Credentials::open()?.has(plugin)?),
        ["remove", plugin] => match Credentials::open()?.remove(plugin)? {
            true => println!("{plugin}：录入的删掉了"),
            false => println!("{plugin}：没有录入过"),
        },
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
