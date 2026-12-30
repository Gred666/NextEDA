//! Static checks of what is given to ngspice (commands, files outside the run directory, encrypted
//! vendor models). ngspice runs as the user, and a netlist or model may come from anybody.

use crate::MAX_INPUT_FILE_BYTES;
use anyhow::{Context, Result, ensure};
use serde::Serialize;
use std::fmt;
use std::fs::File;
use std::io::Read;
use std::ops::Range;
use std::path::{Component, Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum SecurityErrorKind {
    #[serde(rename = "spice_command_injection")]
    CommandInjection,
    #[serde(rename = "spice_path_traversal")]
    PathTraversal,
    #[serde(rename = "encrypted_vendor_model")]
    EncryptedVendorModel,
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
        f.write_str(&self.message)
    }
}

impl std::error::Error for SecurityError {}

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

/// A local netlist or model as text, at most 10 MiB. One that is not UTF-8 is read as Latin-1, as
/// older vendor models are.
pub fn read_text(path: &Path) -> Result<String> {
    let mut bytes = Vec::new();
    let file = File::open(path).with_context(|| format!("open {}", path.display()))?;
    file.take(MAX_INPUT_FILE_BYTES + 1)
        .read_to_end(&mut bytes)
        .with_context(|| format!("read {}", path.display()))?;
    ensure!(
        bytes.len() as u64 <= MAX_INPUT_FILE_BYTES,
        "{} is larger than {MAX_INPUT_FILE_BYTES} bytes",
        path.display()
    );
    Ok(String::from_utf8(bytes)
        .unwrap_or_else(|e| e.into_bytes().into_iter().map(char::from).collect()))
}

/// The model files a call names. ngspice gets what was checked, as copies in the run directory;
/// an `.include` that names one of them, wherever it says the file is, is pointed at the copy.
#[derive(Default)]
pub struct Models(Vec<Model>);

struct Model {
    /// The last part of its path, in lower case.
    named: String,
    copy: String,
    text: String,
}

/// The last part of a path as a netlist from any system writes it.
fn file_name(path: &str) -> String {
    let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
    name.to_ascii_lowercase()
}

impl Models {
    /// Reads and checks them all; they may include each other.
    pub fn read(paths: &[PathBuf]) -> Result<Self> {
        let mut models = Vec::<Model>::new();
        for path in paths {
            let named = file_name(&path.to_string_lossy());
            ensure!(
                !models.iter().any(|m| m.named == named),
                "two models are called {named}: an .include would not say which one it means"
            );
            let plain = |c: char| match c {
                'a'..='z' | '0'..='9' | '.' | '_' | '-' => c,
                _ => '_',
            };
            models.push(Model {
                copy: format!(
                    "model_{}_{}",
                    models.len() + 1,
                    named.chars().map(plain).collect::<String>()
                ),
                text: read_text(path)?,
                named,
            });
        }
        let mut models = Self(models);
        let checked: Result<Vec<String>> = (models.0.iter())
            .map(|model| models.check(&model.text, &model.named))
            .collect();
        for (model, text) in models.0.iter_mut().zip(checked?) {
            model.text = text;
        }
        Ok(models)
    }

    /// What to write to the run directory: file names and contents.
    pub fn files(&self) -> impl Iterator<Item = (&str, &str)> {
        self.0.iter().map(|m| (m.copy.as_str(), m.text.as_str()))
    }

    fn copy_of(&self, target: &str) -> Option<&str> {
        let named = file_name(target);
        let model = self.0.iter().find(|model| model.named == named)?;
        Some(&model.copy)
    }

    /// `text` as ngspice may have it: every file it reads is one of the copies. Refused when it
    /// runs commands, writes outside the run directory or is encrypted.
    pub fn check(&self, text: &str, label: &str) -> Result<String> {
        check_encrypted_content(text, label)?;
        let mut checked = String::with_capacity(text.len());
        let mut in_control = false;
        for (i, line) in text.split_inclusive('\n').enumerate() {
            let mut from = 0;
            for target in check_line(line, i + 1, &mut in_control)? {
                let Some(copy) = self.copy_of(&line[target.clone()]) else {
                    return Err(SecurityError::new(
                        SecurityErrorKind::PathTraversal,
                        format!(
                            "{label}, line {}: reads {:?}, which is not one of the given model files; add its path to modelPaths",
                            i + 1,
                            &line[target]
                        ),
                    )
                    .into());
                };
                checked.push_str(&line[from..target.start]);
                checked.push_str(copy);
                from = target.end;
            }
            checked.push_str(&line[from..]);
        }
        Ok(checked)
    }
}

/// One line of a netlist or model, inside `.control` or not. Answers where it names files that
/// ngspice would read.
fn check_line(line: &str, line_no: usize, in_control: &mut bool) -> Result<Vec<Range<usize>>> {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return Ok(Vec::new());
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
        return Ok(Vec::new());
    }
    if *in_control && (trimmed.starts_with("//") || trimmed == "$" || trimmed.starts_with("$ ")) {
        return Ok(Vec::new());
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
        *in_control = true;
        if let Some(semi_pos) = trimmed[directive_end..].find(';') {
            let tail = trimmed[directive_end + semi_pos + 1..].trim();
            if !tail.is_empty() {
                check_control_line(tail, line_no)?;
            }
        }
        return Ok(Vec::new());
    }
    if directive_lower == ".endc" {
        *in_control = false;
        return Ok(Vec::new());
    }

    if !*in_control {
        let mut targets = file_params(line);
        if matches!(directive_lower.as_str(), ".include" | ".inc" | ".lib") {
            let after = line.len() - line.trim_start().len() + directive_end;
            let target = first_path(line, after).ok_or_else(|| {
                SecurityError::new(
                    SecurityErrorKind::PathTraversal,
                    format!("line {line_no}: empty {directive_lower} path"),
                )
            })?;
            // `.lib <section>` alone on a line begins a section inside a library.
            let section = directive_lower == ".lib"
                && line[target.end..].trim().is_empty()
                && is_plain_file_name(&line[target.clone()])
                && !line[target.clone()].contains(['.', '/']);
            targets = if section { Vec::new() } else { vec![target] };
        }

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
        return Ok(targets);
    }

    check_control_line(trimmed, line_no)?;
    Ok(Vec::new())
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

/// Where `file=` of an XSPICE model (`filesource`, `d_source`) and its likes name a file.
fn file_params(line: &str) -> Vec<Range<usize>> {
    let lower = line.to_ascii_lowercase();
    let mut found = Vec::new();
    let mut from = 0;
    while let Some(at) = lower[from..].find("file") {
        let at = from + at;
        from = at + 4;
        // `_` is not a boundary: XSPICE also reads `input_file=` (d_source) and `state_file=`.
        if at > 0 && lower.as_bytes()[at - 1].is_ascii_alphanumeric() {
            continue;
        }
        let rest = line[from..].trim_start();
        let Some(rest) = rest.strip_prefix('=') else {
            continue;
        };
        let value = line.len() - rest.len();
        found.push(path_at(line, value, |c| {
            c.is_ascii_whitespace() || c == ')' || c == ','
        }));
    }
    found
}

/// The path that begins at `from`, without its quotes.
fn path_at(line: &str, from: usize, ends: impl Fn(char) -> bool) -> Range<usize> {
    let rest = line[from..].trim_start();
    let start = line.len() - rest.len();
    let quoted = rest.chars().next().filter(|c| matches!(c, '"' | '\''));
    match quoted {
        Some(quote) => {
            let inside = &rest[1..];
            let end = inside.find(quote).unwrap_or(inside.trim_end().len());
            start + 1..start + 1 + end
        }
        None => start..start + rest.find(ends).unwrap_or(rest.len()),
    }
}

fn first_path(line: &str, from: usize) -> Option<Range<usize>> {
    let path = path_at(line, from, |c| c.is_ascii_whitespace());
    (!path.is_empty()).then_some(path)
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
