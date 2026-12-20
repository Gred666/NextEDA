//! Safe discovery of external `ngspice` binary, strictly excluding relative PATH entries,
//! current working directory, and project directories to prevent binary hijacking.

use crate::runner::execute_child_with_timeout;
use crate::security::is_link_or_reparse;
use anyhow::Result;
use nexteda_plugin_sdk::EvidenceSource;
use serde::{Deserialize, Serialize};
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiscoverySource {
    Bundled,
    ProgramFiles,
    Path,
    Missing,
}

#[derive(Debug, Clone)]
pub struct DiscoveredNgspice {
    pub path: PathBuf,
    pub source: DiscoverySource,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProbeReport {
    pub found: bool,
    pub source: DiscoverySource,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub binary_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    pub klu_enabled: bool,
    pub evidence_source: EvidenceSource,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_kind: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

/// Discover `ngspice` strictly by priority:
/// 1. `<exe_dir>/ngspice/bin/ngspice_con.exe` (Windows) / `<exe_dir>/ngspice/bin/ngspice` (Unix)
/// 2. Windows `%PROGRAMFILES%\Spice64\bin\ngspice_con.exe` and `%LOCALAPPDATA%\Programs\ngspice\bin\ngspice_con.exe`
/// 3. Absolute `PATH` entries (skipping relative entries and anything inside `cwd` or `excluded_roots`).
pub fn discover_ngspice(excluded_roots: &[&Path]) -> Option<DiscoveredNgspice> {
    let exe_dir = env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf));
    let cwd = env::current_dir().ok();
    let path_var = env::var_os("PATH");
    let program_files = env::var_os("PROGRAMFILES").map(PathBuf::from);
    let local_app_data = env::var_os("LOCALAPPDATA").map(PathBuf::from);

    let mut all_excluded: Vec<PathBuf> = excluded_roots
        .iter()
        .filter_map(|p| p.canonicalize().ok())
        .collect();
    if let Some(c) = cwd.and_then(|p| p.canonicalize().ok()) {
        all_excluded.push(c);
    }

    discover_ngspice_with_env(
        exe_dir.as_deref(),
        program_files.as_deref(),
        local_app_data.as_deref(),
        path_var.as_deref(),
        &all_excluded,
    )
}

pub fn discover_ngspice_with_env(
    exe_dir: Option<&Path>,
    program_files: Option<&Path>,
    local_app_data: Option<&Path>,
    path_var: Option<&std::ffi::OsStr>,
    excluded_canon_roots: &[PathBuf],
) -> Option<DiscoveredNgspice> {
    // 1. Bundled alongside host/plugin binary (reject symlink/junction at ngspice/ or ngspice/bin/)
    if let Some(dir) = exe_dir {
        let ngspice_dir = dir.join("ngspice");
        let bin_dir = ngspice_dir.join("bin");
        let bundled = if cfg!(windows) {
            bin_dir.join("ngspice_con.exe")
        } else {
            bin_dir.join("ngspice")
        };
        let dirs_plain = fs::symlink_metadata(&ngspice_dir)
            .is_ok_and(|m| !is_link_or_reparse(&m) && m.is_dir())
            && fs::symlink_metadata(&bin_dir).is_ok_and(|m| !is_link_or_reparse(&m) && m.is_dir());
        if dirs_plain && is_valid_executable(&bundled, false) {
            return Some(DiscoveredNgspice {
                path: bundled,
                source: DiscoverySource::Bundled,
            });
        }
    }

    // 2. Standard Windows install locations
    if cfg!(windows) {
        let candidates = [
            program_files.map(|p| p.join("Spice64").join("bin").join("ngspice_con.exe")),
            local_app_data.map(|p| {
                p.join("Programs")
                    .join("ngspice")
                    .join("bin")
                    .join("ngspice_con.exe")
            }),
        ];
        for cand in candidates.into_iter().flatten() {
            if is_valid_executable(&cand, false) {
                return Some(DiscoveredNgspice {
                    path: cand,
                    source: DiscoverySource::ProgramFiles,
                });
            }
        }
    }

    // 3. Absolute PATH entries, explicitly excluding relative entries, cwd, and project roots
    if let Some(raw_path) = path_var {
        let names: &[&str] = if cfg!(windows) {
            &["ngspice_con.exe", "ngspice.exe"]
        } else {
            &["ngspice"]
        };
        for entry in env::split_paths(raw_path) {
            if entry.as_os_str().is_empty() || !entry.is_absolute() {
                continue;
            }
            if let Ok(canon_entry) = entry.canonicalize()
                && excluded_canon_roots
                    .iter()
                    .any(|ex| canon_entry.starts_with(ex))
            {
                continue;
            }
            for name in names {
                let candidate = entry.join(name);
                if !is_valid_executable(&candidate, true) {
                    continue;
                }
                let Ok(canon_cand) = candidate.canonicalize() else {
                    continue;
                };
                if excluded_canon_roots
                    .iter()
                    .any(|ex| canon_cand.starts_with(ex))
                {
                    continue;
                }
                return Some(DiscoveredNgspice {
                    path: candidate,
                    source: DiscoverySource::Path,
                });
            }
        }
    }

    None
}

fn is_valid_executable(path: &Path, allow_system_symlink: bool) -> bool {
    let meta = if allow_system_symlink {
        let Ok(m) = fs::metadata(path) else {
            return false;
        };
        m
    } else {
        let Ok(m) = fs::symlink_metadata(path) else {
            return false;
        };
        if is_link_or_reparse(&m) {
            return false;
        }
        m
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        (meta.permissions().mode() & 0o111) != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

/// Probe the discovered `ngspice` binary (`--version`) without writing any files.
pub fn probe_ngspice(excluded_roots: &[&Path]) -> ProbeReport {
    probe_ngspice_with_override(excluded_roots, None)
}

/// Probe `ngspice` (using an optional explicit binary override for testing) without writing files.
pub fn probe_ngspice_with_override(
    excluded_roots: &[&Path],
    binary_override: Option<&Path>,
) -> ProbeReport {
    let found = if let Some(over) = binary_override {
        DiscoveredNgspice {
            path: over.to_path_buf(),
            source: DiscoverySource::Path,
        }
    } else {
        match discover_ngspice(excluded_roots) {
            Some(d) => d,
            None => {
                return ProbeReport {
                    found: false,
                    source: DiscoverySource::Missing,
                    binary_path: None,
                    version: None,
                    klu_enabled: false,
                    evidence_source: EvidenceSource::Unverified,
                    error_kind: Some("ngspice_not_found".to_owned()),
                    message: Some(
                        "ngspice executable not found in bundled directory, standard install directories, or safe absolute PATH entries".to_owned(),
                    ),
                };
            }
        }
    };

    match run_version_probe(&found.path, Duration::from_secs(5)) {
        Ok((version, klu)) => ProbeReport {
            found: true,
            source: found.source,
            binary_path: Some(found.path.to_string_lossy().replace('\\', "/")),
            version: Some(version),
            klu_enabled: klu,
            evidence_source: EvidenceSource::Tool,
            error_kind: None,
            message: None,
        },
        Err(err) => ProbeReport {
            found: false,
            source: found.source,
            binary_path: Some(found.path.to_string_lossy().replace('\\', "/")),
            version: None,
            klu_enabled: false,
            evidence_source: EvidenceSource::Unverified,
            error_kind: Some("ngspice_probe_failed".to_owned()),
            message: Some(format!("{err:#}")),
        },
    }
}

fn run_version_probe(binary: &Path, timeout: Duration) -> Result<(String, bool)> {
    let cwd = binary
        .parent()
        .filter(|p| p.is_dir())
        .map(Path::to_path_buf)
        .unwrap_or_else(env::temp_dir);
    let outcome = execute_child_with_timeout(binary, &["-n", "--version"], &cwd, timeout)?;
    if outcome.timed_out {
        anyhow::bail!("ngspice --version timed out after {}s", timeout.as_secs());
    }
    if outcome.exit_code != Some(0) {
        anyhow::bail!(
            "ngspice --version exited with {:?}: {}",
            outcome.exit_code,
            outcome.stderr_text.trim()
        );
    }
    let combined = format!("{}\n{}", outcome.log_text, outcome.stderr_text);
    let version = parse_ngspice_version(&combined).ok_or_else(|| {
        anyhow::anyhow!("binary did not emit a recognizable ngspice version banner")
    })?;
    let klu = combined.to_ascii_lowercase().contains("klu");
    Ok((version, klu))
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
