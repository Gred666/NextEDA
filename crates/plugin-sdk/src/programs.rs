//! Programs on the user's computer for plugins (#579). No plugin starts one itself. During a tool
//! call it may ask the host to run one its manifest names, in the call's run directory. The host
//! passes that on to `nexteda-run`, which finds the program, runs it and ends it with the call,
//! together with whatever it started; one that the manifest says leaves something running starts in
//! its own folder, and only it is ended.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;

/// The request a plugin sends the host: `{ "call": <token>, "program": "ngspice", "args": […] }`
/// and `timeoutSecs`. Answered with a [`ProgramEnd`].
pub const RUN_METHOD: &str = "io.nexteda/run";
/// The `_meta` key of a tool call that carries its token, `{ "call": <token> }`.
pub const PROGRAMS_META_KEY: &str = "io.nexteda/programs";

/// More than a person reads on a card.
const MAX_PROGRAMS: usize = 3;
const MAX_COMMANDS: usize = 5;

/// What a manifest calls each program, and the commands it may go by, best first.
pub type Programs = BTreeMap<String, Vec<String>>;

/// What is wrong with a manifest's `programs`, for the plugin's author.
pub fn programs_problem(programs: &Programs) -> Option<&'static str> {
    if programs.len() > MAX_PROGRAMS {
        return Some("最多 3 个程序");
    }
    let name = |name: &str, extra: &[u8]| {
        (1..=64).contains(&name.len())
            && name.starts_with(|c: char| c.is_ascii_alphanumeric())
            && (name.bytes()).all(|b| b.is_ascii_alphanumeric() || extra.contains(&b))
    };
    if !programs
        .keys()
        .all(|n| name(n, b"-") && *n == n.to_ascii_lowercase())
    {
        return Some("程序的名字用小写字母、数字和 -，如 ngspice");
    }
    let whole = |commands: &Vec<String>| {
        (1..=MAX_COMMANDS).contains(&commands.len())
            && commands.iter().all(|c| {
                name(c, b"-_.+") && !c.ends_with('.') && !c.to_ascii_lowercase().ends_with(".exe")
            })
    };
    (!programs.values().all(whole)).then_some(
        "每个程序写 1 到 5 个命令名，不带路径、.exe 和参数，如 [\"ngspice_con\", \"ngspice\"]",
    )
}

/// What `nexteda-run` is told when it starts, on its command line.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProgramScope {
    pub programs: Programs,
    /// What these start goes on after the call.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub leaves_running: Vec<String>,
    /// Where the user said a program is. It is looked for nowhere else then.
    #[serde(default)]
    pub at: BTreeMap<String, PathBuf>,
    /// Where NextEDA's installer puts programs it brings along: `<name>/bin/<command>`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shipped: Option<PathBuf>,
    /// None from in here is run: a project may come from anybody.
    #[serde(default)]
    pub not_in: Vec<PathBuf>,
}

/// What a plugin asks for.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProgramWant {
    pub program: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_secs: Option<u64>,
}

/// How a program ended, as the plugin gets it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProgramEnd {
    /// `None` when it was ended, by the time limit or otherwise.
    pub exit_code: Option<i32>,
    pub timed_out: bool,
    pub duration_ms: u64,
    /// The start of what it said; bytes that are not UTF-8 are replaced.
    pub stdout: String,
    pub stderr: String,
    /// Some of it was left out.
    #[serde(default)]
    pub cut: bool,
    /// The program that ran.
    pub path: String,
}

/// One program run for a plugin's call, or refused.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProgramRun {
    pub program: String,
    pub args: Vec<String>,
    /// Of the program file. `None` when nothing was started.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub timed_out: bool,
    pub duration_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::{Programs, programs_problem};
    use serde_json::{Value, json};

    fn problem(programs: Value) -> Option<&'static str> {
        programs_problem(&serde_json::from_value::<Programs>(programs).unwrap())
    }

    #[test]
    fn a_manifest_names_programs_and_no_paths() {
        assert_eq!(problem(json!({})), None);
        let good = json!({ "ngspice": ["ngspice_con", "ngspice"], "lc-pro": ["lceda-pro", "g++"] });
        assert_eq!(problem(good), None);
        for bad in [
            json!({ "ngspice": [] }),
            json!({ "Ngspice": ["ngspice"] }),
            json!({ "": ["ngspice"] }),
            json!({ "../x": ["ngspice"] }),
            json!({ "x": ["bin/ngspice"] }),
            json!({ "x": ["..\\ngspice"] }),
            json!({ "x": ["C:ngspice"] }),
            json!({ "x": ["ngspice.EXE"] }),
            json!({ "x": ["ngspice."] }),
            json!({ "x": [".."] }),
            json!({ "x": ["ngspice -b"] }),
            json!({ "x": ["a", "b", "c", "d", "e", "f"] }),
            json!({ "a": ["a"], "b": ["b"], "c": ["c"], "d": ["d"] }),
        ] {
            assert!(problem(bad.clone()).is_some(), "{bad}");
        }
    }
}
