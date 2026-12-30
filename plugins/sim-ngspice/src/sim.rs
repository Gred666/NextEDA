//! ngspice, which the host runs in the call's run directory (`nexteda_plugin_sdk::programs`).

use anyhow::{Context, Result};
use nexteda_plugin_sdk::EvidenceSource;
use nexteda_plugin_sdk::programs::{ProgramEnd, ProgramWant};
use serde::Serialize;
use std::fmt;
use std::fs::{self, File};
use std::io::Read;
use std::path::Path;

/// Its name in the manifest's `programs`.
const PROGRAM: &str = "ngspice";
const PROBE_TIMEOUT_SECS: u64 = 10;
const MAX_LOG_READ_BYTES: u64 = 16 * 1024 * 1024;

/// The host ran nothing; ngspice is not on this computer, for one. In its words, for the user.
#[derive(Debug)]
pub struct NotRun(pub String);

impl fmt::Display for NotRun {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for NotRun {}

pub struct Sim<'a> {
    pub run_dir: &'a Path,
    /// Asks the host to run a program there.
    pub host: &'a mut dyn FnMut(&ProgramWant) -> Result<ProgramEnd, String>,
    /// What has been written to the run directory.
    pub files: Vec<String>,
}

/// How one simulation ended.
pub struct Batch {
    pub end: ProgramEnd,
    pub log: String,
}

impl Sim<'_> {
    pub fn write(&mut self, name: &str, bytes: &[u8]) -> Result<()> {
        let path = self.run_dir.join(name);
        fs::write(&path, bytes).with_context(|| format!("write {}", path.display()))?;
        self.files.push(name.to_owned());
        Ok(())
    }

    /// `result.json`, which the report lists itself.
    pub fn write_result(&mut self, report: &impl Serialize) -> Result<()> {
        let path = self.run_dir.join("result.json");
        fs::write(&path, serde_json::to_vec_pretty(report)?).context("write result.json")
    }

    /// The start of a file that ngspice may have written, as text.
    pub fn read(&self, name: &str, max_bytes: u64) -> Option<String> {
        let mut bytes = Vec::new();
        let file = File::open(self.run_dir.join(name)).ok()?;
        file.take(max_bytes).read_to_end(&mut bytes).ok()?;
        Some(String::from_utf8_lossy(&bytes).into_owned())
    }

    /// A file ngspice wrote for us alone; it is large, and what matters of it is kept elsewhere.
    pub fn take(&self, name: &str, max_bytes: u64) -> Option<String> {
        let text = self.read(name, max_bytes)?;
        let _ = fs::remove_file(self.run_dir.join(name));
        Some(text)
    }

    /// Simulates `netlist`, which has been checked, as the file `input`; `log` is left beside it.
    pub fn batch(&mut self, input: &str, log: &str, netlist: &str, secs: u64) -> Result<Batch> {
        self.write(input, netlist.as_bytes())?;
        let end = self.run(&["-b", "-n", "-o", log, input], secs)?;
        let text = match self.read(log, MAX_LOG_READ_BYTES) {
            Some(text) => {
                self.files.push(log.to_owned());
                text
            }
            None => {
                let said = format!("{}\n{}", end.stdout, end.stderr);
                self.write(log, said.as_bytes())?;
                said
            }
        };
        Ok(Batch { end, log: text })
    }

    fn run(&mut self, args: &[&str], secs: u64) -> Result<ProgramEnd> {
        let want = ProgramWant {
            program: PROGRAM.to_owned(),
            args: args.iter().map(|arg| (*arg).to_owned()).collect(),
            timeout_secs: Some(secs),
        };
        Ok((self.host)(&want).map_err(NotRun)?)
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProbeReport {
    pub found: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    pub klu_enabled: bool,
    pub evidence_source: EvidenceSource,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_kind: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

/// Whether there is an ngspice that works, and which.
pub fn probe(sim: &mut Sim) -> ProbeReport {
    let mut report = ProbeReport {
        found: false,
        path: None,
        version: None,
        klu_enabled: false,
        evidence_source: EvidenceSource::Unverified,
        error_kind: Some("ngspice_probe_failed"),
        message: None,
    };
    let end = match sim.run(&["-n", "--version"], PROBE_TIMEOUT_SECS) {
        Ok(end) => end,
        Err(why) => {
            report.error_kind = Some("ngspice_not_run");
            report.message = Some(format!("{why:#}"));
            return report;
        }
    };
    let said = format!("{}\n{}", end.stdout, end.stderr);
    report.path = Some(end.path);
    report.version = parse_ngspice_version(&said);
    if end.exit_code == Some(0) && report.version.is_some() {
        report.found = true;
        report.klu_enabled = said.to_ascii_lowercase().contains("klu");
        report.evidence_source = EvidenceSource::Tool;
        report.error_kind = None;
    } else {
        let code = end.exit_code;
        report.version = None;
        report.message = Some(match end.timed_out {
            true => format!("ngspice --version did not end within {PROBE_TIMEOUT_SECS} s"),
            false => format!("ngspice --version exited with {code:?}: {}", said.trim()),
        });
    }
    report
}

pub fn parse_ngspice_version(banner: &str) -> Option<String> {
    for line in banner.lines() {
        let trimmed = line.trim().trim_start_matches('*').trim();
        let lower = trimmed.to_ascii_lowercase();
        if let Some(pos) = lower.find("ngspice-") {
            let slice = trimmed[pos..].trim();
            let token = slice
                .split(|c: char| c.is_whitespace() || c == ':' || c == ',')
                .next()
                .unwrap_or(slice)
                .trim();
            if token.len() > "ngspice-".len()
                && token["ngspice-".len()..]
                    .chars()
                    .next()
                    .is_some_and(|c| c.is_ascii_digit())
            {
                return Some(token.to_owned());
            }
        }
        // Linux/source builds output: `ngspice compiled from ngspice revision 42`
        if let Some(pos) = lower.find("ngspice revision ") {
            let rest = trimmed[pos + "ngspice revision ".len()..].trim();
            let rev = rest
                .split(|c: char| c.is_whitespace() || c == ':' || c == ',')
                .next()
                .unwrap_or("")
                .trim();
            if rev.chars().next().is_some_and(|c| c.is_ascii_digit()) {
                return Some(format!("ngspice-{rev}"));
            }
        }
    }
    None
}
