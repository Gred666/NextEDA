//! Static SPICE security pre-checks (command injection, path traversal, encrypted vendor models),
//! safe regular-file loading, and strict host `run-dir` validation.

use crate::MAX_INPUT_FILE_BYTES;
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeSet;
use std::fmt;
use std::fs::{self, File, Metadata};
use std::io::Read;
use std::path::{Component, Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SecurityErrorKind {
    CommandInjection,
    PathTraversal,
    EncryptedVendorModel,
    UnsafeFile,
}

#[derive(Debug, Clone)]
pub struct SecurityError {
    pub kind: SecurityErrorKind,
    pub message: String,
}

impl SecurityError {
    pub fn new(kind: SecurityErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }
}

impl fmt::Display for SecurityError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?}: {}", self.kind, self.message)
    }
}

impl std::error::Error for SecurityError {}

/// Detect symbolic links and Windows reparse points (directory junctions, mount points).
pub fn is_link_or_reparse(meta: &Metadata) -> bool {
    if meta.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
        (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// Ensure no existing ancestor path component is a symlink or Windows junction/reparse point.
pub fn ensure_ancestors_not_redirected(path: &Path) -> Result<()> {
    for comp in path.components() {
        ensure!(
            !matches!(comp, Component::ParentDir),
            "parent directory traversal ('..') is rejected: {}",
            path.display()
        );
    }
    let mut current = PathBuf::new();
    for comp in path.components() {
        current.push(comp);
        if matches!(comp, Component::Prefix(_) | Component::RootDir) {
            continue;
        }
        if let Ok(meta) = fs::symlink_metadata(&current) {
            ensure!(
                !is_link_or_reparse(&meta),
                "symlink or reparse point rejected at {}",
                current.display()
            );
        }
    }
    Ok(())
}

/// Validate host-assigned `_meta["io.nexteda/runDir"]`: must be an existing, empty, plain absolute dir.
pub fn validate_run_dir(meta_val: Option<&Value>) -> Result<PathBuf> {
    let raw = meta_val
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .context("missing host run directory (_meta \"io.nexteda/runDir\")")?;
    let path = Path::new(raw);
    ensure!(
        path.is_absolute(),
        "host run directory must be absolute: {raw}"
    );
    ensure_ancestors_not_redirected(path)?;
    let meta = fs::symlink_metadata(path)
        .with_context(|| format!("host run directory not found: {raw}"))?;
    ensure!(
        !is_link_or_reparse(&meta) && meta.is_dir(),
        "host run directory is not a plain directory (links/junctions rejected): {raw}"
    );
    ensure!(
        fs::read_dir(path)?.next().is_none(),
        "host run directory must be empty before writing: {raw}"
    );
    path.canonicalize()
        .with_context(|| format!("canonicalize host run directory: {raw}"))
}

/// Safely write bytes to a relative path strictly inside `run_dir`.
pub fn write_run_file(run_dir: &Path, rel_path: &str, bytes: &[u8]) -> Result<String> {
    validate_safe_rel_path(rel_path)?;
    let full = run_dir.join(rel_path);
    if let Some(parent) = full.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("create parent dir for {}", full.display()))?;
    }
    fs::write(&full, bytes).with_context(|| format!("write run artifact {}", full.display()))?;
    Ok(rel_path.to_owned())
}

pub fn validate_safe_rel_path(rel_path: &str) -> Result<()> {
    ensure!(
        !rel_path.is_empty()
            && !rel_path.starts_with('/')
            && !rel_path.contains('\\')
            && !rel_path.contains(':'),
        "invalid relative output path: {rel_path:?}"
    );
    for comp in Path::new(rel_path).components() {
        match comp {
            Component::Normal(_) => {}
            _ => bail!("unsafe path component in {rel_path:?}"),
        }
    }
    Ok(())
}

/// Read a local SPICE/netlist/model file safely (regular file, no symlinks, capped at 10 MiB).
pub fn read_safe_text_file(path: &Path) -> Result<(PathBuf, String)> {
    ensure_ancestors_not_redirected(path)?;
    let meta = fs::symlink_metadata(path)
        .with_context(|| format!("input file not accessible: {}", path.display()))?;
    if is_link_or_reparse(&meta) || !meta.is_file() {
        return Err(SecurityError::new(
            SecurityErrorKind::UnsafeFile,
            format!("input path is not a regular file: {}", path.display()),
        )
        .into());
    }
    ensure!(
        meta.len() <= MAX_INPUT_FILE_BYTES,
        "input file {} exceeds {} byte limit",
        path.display(),
        MAX_INPUT_FILE_BYTES
    );
    let file = File::open(path).with_context(|| format!("open input file: {}", path.display()))?;
    ensure!(
        file.metadata()?.is_file(),
        "input path ceased to be a regular file: {}",
        path.display()
    );
    let mut bytes = Vec::with_capacity(meta.len().min(MAX_INPUT_FILE_BYTES) as usize);
    file.take(MAX_INPUT_FILE_BYTES + 1)
        .read_to_end(&mut bytes)
        .with_context(|| format!("read input file: {}", path.display()))?;
    ensure!(
        (bytes.len() as u64) <= MAX_INPUT_FILE_BYTES,
        "input file exceeded {} byte limit while reading",
        MAX_INPUT_FILE_BYTES
    );
    let canon = path.canonicalize()?;
    let text = String::from_utf8_lossy(&bytes).into_owned();
    Ok((canon, text))
}

/// Detect proprietary/encrypted vendor SPICE models (TI PSpice, HSPICE `.prot`, Cadence).
pub fn check_encrypted_content(content: &str, label: &str) -> Result<()> {
    for (idx, line) in content.lines().enumerate() {
        let trimmed = line.trim();
        let upper = trimmed.to_ascii_uppercase();
        if upper.contains("*BEGIN_ENCRYPT")
            || upper.contains("$CDNENCSTART")
            || upper.contains("**ENCRYPTED")
            || upper == ".PROT"
            || upper.starts_with(".PROT ")
            || upper.starts_with(".PROTECT")
        {
            return Err(SecurityError::new(
                SecurityErrorKind::EncryptedVendorModel,
                format!(
                    "encrypted vendor SPICE model marker detected in {label} at line {}: {trimmed:?}; ngspice cannot decrypt proprietary models (use an unencrypted model or behavioral tier)",
                    idx + 1
                ),
            )
            .into());
        }
    }
    Ok(())
}

/// Static SPICE security pre-check blocking command injection, unsafe `.control` commands,
/// encrypted vendor models, and path traversal in `.include`/`.lib`/`wrdata`/`write`/`source`.
pub fn check_spice_security(
    netlist: &str,
    approved_model_paths: &[PathBuf],
    run_dir: &Path,
) -> Result<()> {
    check_encrypted_content(netlist, "netlist")?;

    let approved_canon: BTreeSet<PathBuf> = approved_model_paths
        .iter()
        .filter_map(|p| p.canonicalize().ok())
        .collect();
    let run_canon = run_dir
        .canonicalize()
        .unwrap_or_else(|_| run_dir.to_path_buf());

    // Collapse SPICE continuation lines (`+`) for directive inspection while tracking original lines.
    let mut in_control = false;
    for (idx, raw_line) in netlist.lines().enumerate() {
        let line_no = idx + 1;
        let trimmed = raw_line.trim();
        if trimmed.is_empty() {
            continue;
        }
        // Standard SPICE comment line outside `.control`
        if !in_control && trimmed.starts_with('*') {
            continue;
        }
        // Inside `.control`, `*` is also a comment in ngspice
        if in_control && trimmed.starts_with('*') {
            continue;
        }

        let lower = trimmed.to_ascii_lowercase();
        if lower == ".control" || lower.starts_with(".control ") {
            in_control = true;
            continue;
        }
        if lower == ".endc" || lower.starts_with(".endc ") {
            in_control = false;
            continue;
        }

        // Check `.include` / `.lib` anywhere
        if lower.starts_with(".include") || lower.starts_with(".lib") {
            let target = extract_first_path_arg(trimmed).ok_or_else(|| {
                SecurityError::new(
                    SecurityErrorKind::PathTraversal,
                    format!("line {line_no}: empty .include/.lib path"),
                )
            })?;
            validate_include_target(target, &approved_canon, &run_canon, line_no)?;
            continue;
        }

        // Block shell escape `!` anywhere (including inline `;` separated statements in `.control`)
        for stmt in split_control_statements(trimmed) {
            let s = stmt.trim();
            if s.is_empty() {
                continue;
            }
            if s.starts_with('!') {
                return Err(SecurityError::new(
                    SecurityErrorKind::CommandInjection,
                    format!("line {line_no}: forbidden shell escape '!' command: {s:?}"),
                )
                .into());
            }
            let mut parts = s.split_whitespace();
            let Some(cmd_raw) = parts.next() else {
                continue;
            };
            let cmd = cmd_raw.to_ascii_lowercase();

            if in_control {
                const FORBIDDEN_CMDS: &[&str] = &[
                    "shell",
                    "system",
                    "sysinfo",
                    "cd",
                    "rusage",
                    "edit",
                    "aspice",
                    "rspice",
                    "bug",
                    "gnuplot",
                    "hardcopy",
                    "codeload",
                    "codemodel",
                    "osdi",
                    "pre_osdi",
                ];
                if FORBIDDEN_CMDS.contains(&cmd.as_str()) {
                    return Err(SecurityError::new(
                        SecurityErrorKind::CommandInjection,
                        format!("line {line_no}: forbidden .control command {cmd:?}"),
                    )
                    .into());
                }
                if cmd == "source" {
                    let target = parts.next().map(strip_quotes).unwrap_or("");
                    validate_run_relative_target(target, "source", line_no)?;
                }
                if matches!(cmd.as_str(), "wrdata" | "write" | "wrnodev") {
                    let target = parts.next().map(strip_quotes).unwrap_or("");
                    validate_run_relative_target(target, &cmd, line_no)?;
                }
                // Block stdout shell redirection (`>` or `>>`) targeting outside run_dir
                if let Some(pos) = s.find('>') {
                    let after = s[pos..].trim_start_matches('>').trim();
                    let target = after
                        .split_whitespace()
                        .next()
                        .map(strip_quotes)
                        .unwrap_or("");
                    validate_run_relative_target(target, "redirect", line_no)?;
                }
            }
        }
    }

    Ok(())
}

fn split_control_statements(line: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut start = 0usize;
    let mut in_single = false;
    let mut in_double = false;
    for (i, ch) in line.char_indices() {
        match ch {
            '\'' if !in_double => in_single = !in_single,
            '"' if !in_single => in_double = !in_double,
            ';' if !in_single && !in_double => {
                parts.push(&line[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    parts.push(&line[start..]);
    parts
}

fn strip_quotes(s: &str) -> &str {
    s.trim().trim_matches('"').trim_matches('\'')
}

fn extract_first_path_arg(line: &str) -> Option<&str> {
    let mut iter = line.split_whitespace();
    let _directive = iter.next()?;
    let rest = line[_directive.len()..].trim();
    if rest.is_empty() {
        return None;
    }
    if let Some(after_q) = rest.strip_prefix('"') {
        return after_q.split('"').next().filter(|s| !s.is_empty());
    }
    if let Some(after_q) = rest.strip_prefix('\'') {
        return after_q.split('\'').next().filter(|s| !s.is_empty());
    }
    rest.split_whitespace().next().filter(|s| !s.is_empty())
}

fn validate_run_relative_target(target: &str, cmd: &str, line_no: usize) -> Result<()> {
    if target.is_empty() {
        return Err(SecurityError::new(
            SecurityErrorKind::PathTraversal,
            format!("line {line_no}: {cmd} missing output/source path"),
        )
        .into());
    }
    let p = Path::new(target);
    if p.is_absolute()
        || target.contains("..")
        || target.contains(':')
        || target.starts_with('/')
        || target.starts_with('\\')
    {
        return Err(SecurityError::new(
            SecurityErrorKind::PathTraversal,
            format!(
                "line {line_no}: {cmd} target {target:?} must stay strictly inside the host run directory"
            ),
        )
        .into());
    }
    for comp in p.components() {
        if !matches!(comp, Component::Normal(_)) {
            return Err(SecurityError::new(
                SecurityErrorKind::PathTraversal,
                format!("line {line_no}: unsafe path component in {cmd} target {target:?}"),
            )
            .into());
        }
    }
    Ok(())
}

fn validate_include_target(
    target: &str,
    approved_canon: &BTreeSet<PathBuf>,
    run_canon: &Path,
    line_no: usize,
) -> Result<()> {
    if target.contains("..") {
        return Err(SecurityError::new(
            SecurityErrorKind::PathTraversal,
            format!("line {line_no}: .include/.lib path traversal rejected: {target:?}"),
        )
        .into());
    }
    let candidate = Path::new(target);
    let resolved = if candidate.is_absolute() {
        candidate.to_path_buf()
    } else {
        run_canon.join(candidate)
    };
    if let Ok(canon) = resolved.canonicalize() {
        if canon.starts_with(run_canon) || approved_canon.contains(&canon) {
            return Ok(());
        }
    } else if !candidate.is_absolute()
        && candidate
            .components()
            .all(|c| matches!(c, Component::Normal(_)))
    {
        // Relative file that will be created inside run_dir (e.g. generated model file)
        return Ok(());
    }
    Err(SecurityError::new(
        SecurityErrorKind::PathTraversal,
        format!(
            "line {line_no}: .include/.lib target {target:?} is outside approved modelPaths and run directory"
        ),
    )
    .into())
}
