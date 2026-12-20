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

    let mut in_control = false;
    for (idx, raw_line) in netlist.lines().enumerate() {
        let line_no = idx + 1;
        let trimmed = raw_line.trim();
        if trimmed.is_empty() {
            continue;
        }
        // A file whose first line is `*ng_script` is run by ngspice as a control script, so every
        // later line is a command even outside `.control`. Reject the marker on any line.
        if trimmed.to_ascii_lowercase().starts_with("*ng_script") {
            return Err(SecurityError::new(
                SecurityErrorKind::CommandInjection,
                format!("line {line_no}: '*ng_script' turns the file into a control script"),
            )
            .into());
        }
        // Standard SPICE comment line (`*`) or `.control` comment (`*`, `//`, `$ <comment>`)
        if trimmed.starts_with('*') {
            continue;
        }
        if in_control && (trimmed.starts_with("//") || trimmed == "$" || trimmed.starts_with("$ "))
        {
            continue;
        }

        let directive_end = trimmed
            .find(|c: char| c.is_ascii_whitespace() || c == ';' || c == '*')
            .unwrap_or(trimmed.len());
        let directive_lower = trimmed[..directive_end].to_ascii_lowercase();

        // ngspice may open or close a control block on a prefix match (`.controls`); refuse any
        // spelling other than the exact keywords so this checker and ngspice cannot disagree.
        if (directive_lower.starts_with(".control") && directive_lower != ".control")
            || (directive_lower.starts_with(".endc") && directive_lower != ".endc")
        {
            return Err(SecurityError::new(
                SecurityErrorKind::CommandInjection,
                format!("line {line_no}: ambiguous control-block keyword {directive_lower:?}"),
            )
            .into());
        }
        if directive_lower == ".control" {
            in_control = true;
            if let Some(semi_pos) = trimmed[directive_end..].find(';') {
                let tail = trimmed[directive_end + semi_pos + 1..].trim();
                if !tail.is_empty() {
                    check_control_line(tail, line_no)?;
                }
            }
            continue;
        }
        if directive_lower == ".endc" {
            in_control = false;
            continue;
        }

        if !in_control {
            // Check `.include` / `.inc` / `.lib` directives
            if matches!(directive_lower.as_str(), ".include" | ".inc" | ".lib") {
                let target = extract_first_path_arg(trimmed, directive_end).ok_or_else(|| {
                    SecurityError::new(
                        SecurityErrorKind::PathTraversal,
                        format!("line {line_no}: empty {directive_lower} path"),
                    )
                })?;
                validate_include_target(target, &approved_canon, &run_canon, line_no)?;
                continue;
            }

            // Check XSPICE `filesource` / `file=...` external file reads outside `.control`
            check_external_file_params(trimmed, &approved_canon, &run_canon, line_no)?;

            // Block bare shell escape `!` statements even outside `.control`
            for stmt in split_control_statements(trimmed) {
                let s = stmt.trim();
                if s.starts_with('!') {
                    return Err(SecurityError::new(
                        SecurityErrorKind::CommandInjection,
                        format!("line {line_no}: forbidden shell escape '!' command: {s:?}"),
                    )
                    .into());
                }
            }
            continue;
        }

        check_control_line(trimmed, line_no)?;
    }

    Ok(())
}

fn check_control_line(trimmed: &str, line_no: usize) -> Result<()> {
    // Reject backtick command substitution (`cp_bquote`) anywhere inside `.control`
    if trimmed.contains('`') {
        return Err(SecurityError::new(
            SecurityErrorKind::CommandInjection,
            format!("line {line_no}: forbidden backtick command substitution in .control"),
        )
        .into());
    }

    for stmt in split_control_statements(trimmed) {
        let s = stmt.trim();
        if s.is_empty()
            || s.starts_with('*')
            || s.starts_with("//")
            || s == "$"
            || s.starts_with("$ ")
        {
            continue;
        }
        if s.starts_with('!') {
            return Err(SecurityError::new(
                SecurityErrorKind::CommandInjection,
                format!("line {line_no}: forbidden shell escape '!' command: {s:?}"),
            )
            .into());
        }

        let tokens = parse_control_tokens(s);
        let Some(first) = tokens.first() else {
            continue;
        };
        if first.raw.starts_with('$') {
            return Err(SecurityError::new(
                SecurityErrorKind::CommandInjection,
                format!(
                    "line {line_no}: variable-expanded command invocation {:?} is forbidden in .control",
                    first.raw
                ),
            )
            .into());
        }
        if first.raw.starts_with('\\') {
            return Err(SecurityError::new(
                SecurityErrorKind::CommandInjection,
                format!(
                    "line {line_no}: backslash-escaped command invocation {:?} is forbidden in .control",
                    first.raw
                ),
            )
            .into());
        }

        let cmd_full = first.unquoted.trim_start_matches('\\').to_ascii_lowercase();
        // ngspice runs any command written as `pre_<command>` before parsing the circuit, so
        // `pre_shell` is `shell`: judge the command without the prefix.
        let cmd = cmd_full
            .strip_prefix("pre_")
            .unwrap_or(&cmd_full)
            .to_owned();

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
            "xgraph",
            "plot",
            "codeload",
            "codemodel",
            "osdi",
            "pre_osdi",
            "devload",
            "alias",
            "circbyline",
            "mc_source",
            "exec",
            "sharedsync",
            // `source` runs a file as a new netlist or script whose content was never checked
            // here (it can be written first with `echo ... > file` inside the run directory).
            "source",
            // Snapshot and matrix dumps read or write files that the run-dir check never sees.
            "snsave",
            "snload",
            "mdump",
            "mrdump",
        ];
        if FORBIDDEN_CMDS.contains(&cmd.as_str()) {
            return Err(SecurityError::new(
                SecurityErrorKind::CommandInjection,
                format!("line {line_no}: forbidden .control command {cmd:?}"),
            )
            .into());
        }

        if cmd == "altermod"
            && tokens
                .iter()
                .any(|t| t.unquoted.eq_ignore_ascii_case("file"))
        {
            return Err(SecurityError::new(
                SecurityErrorKind::PathTraversal,
                format!(
                    "line {line_no}: 'altermod ... file' reads a model file outside the checks"
                ),
            )
            .into());
        }

        if matches!(
            cmd.as_str(),
            "load" | "wrdata" | "write" | "wrnodev" | "wrs2p" | "write_s2p"
        ) {
            let target = tokens.get(1).map(|t| t.unquoted.as_str()).unwrap_or("");
            validate_run_relative_target(target, &cmd, line_no)?;
        }

        if matches!(cmd.as_str(), "set" | "setcs") {
            check_set_variables(&tokens[1..], line_no)?;
        }

        // Validate ALL shell redirections (`>` / `>>`) outside quotes and parentheses
        if !matches!(cmd.as_str(), "let" | "if" | "while" | "dowhile" | "meas") {
            check_redirections(s, line_no)?;
        }
    }
    Ok(())
}

struct ControlToken {
    raw: String,
    unquoted: String,
}

fn parse_control_tokens(s: &str) -> Vec<ControlToken> {
    let mut tokens = Vec::new();
    let bytes = s.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        // Stop at inline `$ ` comment inside `.control`
        if bytes[i] == b'$' && i + 1 < bytes.len() && bytes[i + 1].is_ascii_whitespace() {
            break;
        }
        let start = i;
        let mut unquoted = String::new();
        let mut quote: Option<u8> = None;
        while i < bytes.len() {
            let b = bytes[i];
            if let Some(q) = quote {
                if b == q {
                    quote = None;
                    i += 1;
                } else {
                    let ch = s[i..].chars().next().unwrap();
                    unquoted.push(ch);
                    i += ch.len_utf8();
                }
            } else if b == b'"' || b == b'\'' {
                quote = Some(b);
                i += 1;
            } else if b.is_ascii_whitespace() {
                break;
            } else {
                // Advance full UTF-8 char
                let ch = s[i..].chars().next().unwrap();
                unquoted.push(ch);
                i += ch.len_utf8();
            }
        }
        tokens.push(ControlToken {
            raw: s[start..i].to_owned(),
            unquoted,
        });
    }
    tokens
}

fn check_set_variables(args: &[ControlToken], line_no: usize) -> Result<()> {
    const FORBIDDEN_VARS: &[&str] = &[
        "sourcepath",
        "editor",
        "program",
        "osdi_enabled",
        "spice_scripts",
        "spice_exec_dir",
        "spice_lib_dir",
        "ngspice_input_dir",
        "ngspice_meas_dir",
        "outputdir",
    ];
    let mut i = 0usize;
    while i < args.len() {
        let tok = &args[i].unquoted;
        let (var_raw, val_opt) = if let Some((k, v)) = tok.split_once('=') {
            (k, Some(v))
        } else if args.get(i + 1).is_some_and(|t| t.unquoted == "=") {
            let val = args.get(i + 2).map(|t| t.unquoted.as_str());
            i += 2;
            (tok.as_str(), val)
        } else {
            (tok.as_str(), None)
        };
        let var = var_raw.trim().to_ascii_lowercase();
        if FORBIDDEN_VARS.contains(&var.as_str()) {
            return Err(SecurityError::new(
                SecurityErrorKind::CommandInjection,
                format!("line {line_no}: modifying ngspice variable {var:?} is forbidden"),
            )
            .into());
        }
        if var == "rawfile" {
            let target = val_opt.map(strip_quotes).unwrap_or("");
            validate_run_relative_target(target, "set rawfile", line_no)?;
        }
        i += 1;
    }
    Ok(())
}

fn check_redirections(s: &str, line_no: usize) -> Result<()> {
    let bytes = s.as_bytes();
    let mut i = 0usize;
    let mut in_single = false;
    let mut in_double = false;
    let mut paren_depth = 0usize;

    while i < bytes.len() {
        let b = bytes[i];
        match b {
            b'\'' if !in_double => {
                in_single = !in_single;
                i += 1;
            }
            b'"' if !in_single => {
                in_double = !in_double;
                i += 1;
            }
            b'(' if !in_single && !in_double => {
                paren_depth += 1;
                i += 1;
            }
            b')' if !in_single && !in_double => {
                paren_depth = paren_depth.saturating_sub(1);
                i += 1;
            }
            b'>' if !in_single && !in_double && paren_depth == 0 => {
                i += 1;
                if i < bytes.len() && bytes[i] == b'>' {
                    i += 1;
                }
                while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                    i += 1;
                }
                let rest = &s[i..];
                let parsed = parse_control_tokens(rest);
                let target = parsed.first().map(|t| t.unquoted.as_str()).unwrap_or("");
                validate_run_relative_target(target, "redirect", line_no)?;
            }
            _ => {
                i += 1;
            }
        }
    }
    Ok(())
}

fn check_external_file_params(
    line: &str,
    approved_canon: &BTreeSet<PathBuf>,
    run_canon: &Path,
    line_no: usize,
) -> Result<()> {
    let lower = line.to_ascii_lowercase();
    let mut search_from = 0usize;
    while let Some(rel_pos) = lower[search_from..].find("file") {
        let pos = search_from + rel_pos;
        search_from = pos + 4;
        // Require word boundary before `file`
        if pos > 0 {
            let prev = lower.as_bytes()[pos - 1];
            // `_` is not a boundary: XSPICE also reads `input_file=` (d_source) and `state_file=`.
            if prev.is_ascii_alphanumeric() {
                continue;
            }
        }
        let after_file = &line[pos + 4..];
        let trimmed_after = after_file.trim_start();
        let Some(after_eq) = trimmed_after.strip_prefix('=') else {
            continue;
        };
        let rest = after_eq.trim_start();
        let target = if let Some(after_q) = rest.strip_prefix('"') {
            after_q.split('"').next().unwrap_or("")
        } else if let Some(after_q) = rest.strip_prefix('\'') {
            after_q.split('\'').next().unwrap_or("")
        } else {
            rest.split(|c: char| c.is_ascii_whitespace() || c == ')' || c == ',')
                .next()
                .unwrap_or("")
        };
        if target.is_empty() {
            return Err(SecurityError::new(
                SecurityErrorKind::PathTraversal,
                format!("line {line_no}: empty file= path"),
            )
            .into());
        }
        validate_include_target(target, approved_canon, run_canon, line_no)?;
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

fn extract_first_path_arg(line: &str, directive_end: usize) -> Option<&str> {
    let rest = line[directive_end..].trim();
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
    // ngspice expands `$var`, `~` and glob characters in file names before opening them, so a
    // name is only trusted when it is plain: letters, digits, `.`, `_`, `-` and `/`.
    if !is_plain_file_name(target)
        || p.is_absolute()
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

fn is_plain_file_name(target: &str) -> bool {
    target
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '/'))
}

fn validate_include_target(
    target: &str,
    approved_canon: &BTreeSet<PathBuf>,
    run_canon: &Path,
    line_no: usize,
) -> Result<()> {
    // ngspice expands a leading `~` to the home directory in `.include`/`.lib`.
    if target.contains("..") || target.starts_with('~') {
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
        && is_plain_file_name(target)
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
