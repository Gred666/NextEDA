//! Object-level evidence dependencies (#357).
//!
//! A piece of evidence can name the objects it rests on (`dependsOn`), next to or instead of whole
//! files. At record time the host stores what each object looked like; at list time it compares
//! again and expires only the evidence whose objects changed. Whenever an object cannot be
//! resolved, the evidence falls back to the whole-file check, so a change is never missed for want
//! of a fingerprint.
//!
//! The host resolves four kinds itself: numbered requirement and decision paragraphs in
//! `project.md` / `decisions.md`, datasheets by content hash, and prototype test points (which a
//! design change never expires). Circuit objects (parts, nets, tracks …) need the EDA adapter that
//! reads the board: a plugin that declares `objectFingerprints` fingerprints them in the bound files
//! it understands. Without such a plugin, or for a file no plugin reads, they fall back.

use anyhow::{Result, bail, ensure};
use nexteda_plugin_sdk::{ObjectFingerprintResponse, hex_sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

/// Kinds the host resolves itself.
const REQUIREMENT: &str = "req";
const DECISION: &str = "decision";
const DATASHEET: &str = "datasheet";
const UNIT: &str = "unit";
/// Stands in a record for a datasheet that was in the cache, not in the project.
const CACHED: &str = "cache";

/// Circuit-object kinds. Only an EDA adapter can fingerprint them; until one does, evidence naming
/// them is judged by whole files.
pub const CIRCUIT_KINDS: &[&str] = &[
    "part",
    "placement",
    "net",
    "via",
    "vias",
    "tracks",
    "pour",
    "silk",
    "rule",
    "stackup",
];

/// The largest requirement or decision document the host reads for paragraphs.
const MAX_DOC_BYTES: u64 = 4 * 1024 * 1024;
const MAX_KEY_LEN: usize = 200;
pub const MAX_DEPENDS_ON: usize = 256;

/// Number → paragraph fingerprint (`None` when the number appears more than once).
type Paragraphs = BTreeMap<String, Option<String>>;

/// Where a numbered paragraph kind lives and what its numbers look like.
struct NumberedDoc {
    kind: &'static str,
    file: &'static str,
    prefix: char,
    noun: &'static str,
}

const REQUIREMENTS: NumberedDoc = NumberedDoc {
    kind: REQUIREMENT,
    file: "project.md",
    prefix: 'R',
    noun: "requirement",
};
const DECISIONS: NumberedDoc = NumberedDoc {
    kind: DECISION,
    file: "decisions.md",
    prefix: 'D',
    noun: "decision",
};

fn numbered_doc(kind: &str) -> Option<&'static NumberedDoc> {
    match kind {
        REQUIREMENT => Some(&REQUIREMENTS),
        DECISION => Some(&DECISIONS),
        _ => None,
    }
}

/// The key under which the numbers present at record time are stored, so a number added later
/// expires everything that rests on that document (a new requirement can change any conclusion).
fn roster_key(doc: &NumberedDoc) -> String {
    format!("{}:*", doc.kind)
}

/// Split a `kind:name` key; reject unknown kinds and malformed names.
pub fn parse_object_key(key: &str) -> Result<(&str, &str)> {
    ensure!(
        key.len() <= MAX_KEY_LEN,
        "dependsOn key is longer than {MAX_KEY_LEN} bytes: {key:?}"
    );
    ensure!(
        !key.chars().any(char::is_control),
        "dependsOn key contains a control character: {key:?}"
    );
    let Some((kind, name)) = key.split_once(':') else {
        bail!("dependsOn key {key:?} must look like kind:name, for example req:R-3 or part:R5");
    };
    ensure!(
        !name.trim().is_empty() && name.trim() == name,
        "dependsOn key {key:?} has an empty or padded name"
    );
    match kind {
        REQUIREMENT | DECISION => {
            let doc = numbered_doc(kind).expect("numbered kind");
            ensure!(
                is_number(name, doc.prefix),
                "dependsOn key {key:?}: a {} number looks like {}-3",
                doc.noun,
                doc.prefix
            );
        }
        DATASHEET => ensure!(
            name.len() == 64
                && name
                    .bytes()
                    .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()),
            "dependsOn key {key:?}: a datasheet is named by its file's SHA-256 (64 lowercase hex)"
        ),
        UNIT => ensure!(
            name.split_once(':')
                .is_some_and(|(unit, point)| !unit.is_empty() && !point.is_empty()),
            "dependsOn key {key:?}: a test point looks like unit:<prototype>:<test point>"
        ),
        other if CIRCUIT_KINDS.contains(&other) => {}
        other => bail!(
            "dependsOn key {key:?}: unknown kind {other:?} (known: req, decision, datasheet, unit, {})",
            CIRCUIT_KINDS.join(", ")
        ),
    }
    Ok((kind, name))
}

fn is_number(name: &str, prefix: char) -> bool {
    let mut chars = name.chars();
    chars.next() == Some(prefix)
        && chars.next() == Some('-')
        && !chars.as_str().is_empty()
        && chars.as_str().bytes().all(|b| b.is_ascii_digit())
}

/// Validate and de-duplicate the keys, keeping the caller's order.
pub fn normalize_depends_on(keys: &[String]) -> Result<Vec<String>> {
    ensure!(
        keys.len() <= MAX_DEPENDS_ON,
        "dependsOn lists {} keys; at most {MAX_DEPENDS_ON}",
        keys.len()
    );
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for key in keys {
        parse_object_key(key)?;
        if seen.insert(key.clone()) {
            out.push(key.clone());
        }
    }
    Ok(out)
}

/// A numbered paragraph: a line that starts with `[R-3]` (optionally after a list, heading or
/// ordered-list marker) and runs to the next numbered line or heading. Blank lines do not end it:
/// a requirement often goes on after one (its own sub-list), and leaving that out would miss real
/// changes. A paragraph that starts with a numbered heading also takes in the sub-headings under it,
/// up to the next heading at its own level or above. Text before the first number is in no
/// paragraph.
///
/// Returns number → fingerprint of the paragraph with all whitespace and the leading marker
/// removed, so reflowing a line or turning a list item into a paragraph changes nothing. A number
/// that appears twice maps to `None`: which paragraph is meant cannot be told.
fn numbered_paragraphs(text: &str, prefix: char) -> Paragraphs {
    let mut out: Paragraphs = BTreeMap::new();
    for (number, lines) in numbered_lines(text, prefix) {
        let body: String = lines.into_iter().map(squash).collect();
        out.entry(number)
            .and_modify(|seen| *seen = None)
            .or_insert_with(|| Some(hex_sha256(body.as_bytes())));
    }
    out
}

/// The same paragraphs to show, in the order of the document: number and text.
pub(crate) fn numbered_texts(text: &str, prefix: char) -> Vec<(String, String)> {
    let shown = |lines: Vec<&str>| -> String {
        let lines = lines.into_iter().map(str::trim).filter(|l| !l.is_empty());
        lines.collect::<Vec<_>>().join("\n")
    };
    (numbered_lines(text, prefix).into_iter())
        .map(|(number, lines)| (number, shown(lines)))
        .collect()
}

/// Number → the lines of its paragraph; of the numbered line only what follows the number.
fn numbered_lines(text: &str, prefix: char) -> Vec<(String, Vec<&str>)> {
    let mut out: Vec<(String, Vec<&str>)> = Vec::new();
    // Heading level of the numbered line whose paragraph is open; 0 when it is not a heading.
    let mut open: Option<usize> = None;
    // Inside a fenced code block (``` or ~~~) nothing is a number or a heading: a `# comment` in
    // a code sample must not end the requirement it belongs to.
    let mut fence: Option<(u8, usize)> = None;
    for line in text.lines() {
        let trimmed = line.trim_start();
        if let Some((ch, len)) = fence {
            if fence_marker(trimmed).is_some_and(|(c, l)| c == ch && l >= len)
                && trimmed.trim_start_matches(char::from(ch)).trim().is_empty()
            {
                fence = None;
            }
        } else if let Some(opening) = fence_marker(trimmed) {
            fence = Some(opening);
        } else if let Some((number, rest)) = numbered_line(trimmed, prefix) {
            out.push((number, vec![rest]));
            open = Some(heading_level(trimmed));
            continue;
        } else {
            let level = heading_level(trimmed);
            if level > 0 && !open.is_some_and(|own| own > 0 && level > own) {
                open = None;
            }
        }
        if open.is_some()
            && let Some((_, lines)) = out.last_mut()
        {
            lines.push(line);
        }
    }
    out
}

/// A code fence opener or closer: three or more backticks or tildes → (char, run length).
fn fence_marker(line: &str) -> Option<(u8, usize)> {
    let ch = *line.as_bytes().first()?;
    if ch != b'`' && ch != b'~' {
        return None;
    }
    let len = line.bytes().take_while(|b| *b == ch).count();
    (len >= 3).then_some((ch, len))
}

/// `[R-3] …`, `- [R-3] …`, `## [R-3] …` or `2. [R-3] …` → ("R-3", text after the marker and number).
fn numbered_line(line: &str, prefix: char) -> Option<(String, &str)> {
    let rest = strip_marker(line);
    let inner = rest.strip_prefix('[')?;
    let end = inner.find(']')?;
    let number = &inner[..end];
    is_number(number, prefix).then(|| (number.to_owned(), &inner[end + 1..]))
}

fn strip_marker(line: &str) -> &str {
    for marker in ["- ", "* ", "+ "] {
        if let Some(rest) = line.strip_prefix(marker) {
            return rest.trim_start();
        }
    }
    let hashes = line.bytes().take_while(|b| *b == b'#').count();
    if hashes > 0 && line[hashes..].starts_with(' ') {
        return line[hashes..].trim_start();
    }
    let digits = line.bytes().take_while(u8::is_ascii_digit).count();
    if digits > 0 && line[digits..].starts_with(". ") {
        return line[digits + 2..].trim_start();
    }
    line
}

/// `## …` → 2; 0 when the line is not an ATX heading.
fn heading_level(line: &str) -> usize {
    let hashes = line.bytes().take_while(|b| *b == b'#').count();
    if (1..=6).contains(&hashes) && line[hashes..].starts_with([' ', '\t']) {
        hashes
    } else {
        0
    }
}

fn squash(text: &str) -> String {
    text.chars().filter(|c| !c.is_whitespace()).collect()
}

/// The text of a root-level document, or `None` when it is absent. Links and oversized files are
/// refused: the host never follows a link out of the project.
fn read_doc(root: &Path, file: &str) -> Result<Option<String>> {
    let path = root.join(file);
    let meta = match fs::symlink_metadata(&path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(err.into()),
    };
    ensure!(
        meta.file_type().is_file(),
        "{file} is not a regular file (links are not followed)"
    );
    ensure!(
        meta.len() <= MAX_DOC_BYTES,
        "{file} is larger than {MAX_DOC_BYTES} bytes"
    );
    Ok(Some(
        String::from_utf8_lossy(&fs::read(&path)?).into_owned(),
    ))
}

/// Fingerprints circuit objects in project files: the host's view of the plugins that declare
/// `objectFingerprints`. Called from blocking code (workspace operations run on the blocking pool).
pub trait ObjectFingerprinter: Send + Sync {
    /// Whether some plugin reads this project-relative file.
    fn handles(&self, file: &str) -> bool;
    /// Which build of the plugin that reads `file` answers: a new build may fingerprint the same
    /// content differently, so cached answers are kept per version.
    fn version(&self, _file: &str) -> String {
        String::new()
    }
    /// The plugin's answer for `objects` in `file`.
    fn fingerprint(
        &self,
        root: &Path,
        file: &str,
        objects: &[String],
    ) -> Result<ObjectFingerprintResponse>;
}

/// The session's fingerprinter, if any, behind the cache that keeps its answers across calls; a
/// slot so workspaces stay `Debug` and `Clone`.
#[derive(Clone, Default)]
pub struct FingerprinterSlot {
    cache: Option<std::sync::Arc<crate::fingerprint_cache::FingerprintCache>>,
    /// How long a listing or a record called directly waits for the plugin before judging by whole
    /// files. The MCP server waits outside the workspace lock itself and sets zero.
    wait: std::time::Duration,
}

impl FingerprinterSlot {
    /// Long enough for one board read through an EDA plugin.
    pub const DEFAULT_WAIT: std::time::Duration = std::time::Duration::from_secs(90);

    pub fn new(oracle: std::sync::Arc<dyn ObjectFingerprinter>) -> Self {
        Self::from_cache(
            crate::fingerprint_cache::FingerprintCache::new(oracle),
            Self::DEFAULT_WAIT,
        )
    }

    pub fn from_cache(
        cache: std::sync::Arc<crate::fingerprint_cache::FingerprintCache>,
        wait: std::time::Duration,
    ) -> Self {
        Self {
            cache: Some(cache),
            wait,
        }
    }

    pub fn cache(&self) -> Option<&std::sync::Arc<crate::fingerprint_cache::FingerprintCache>> {
        self.cache.as_ref()
    }

    pub fn wait(&self) -> std::time::Duration {
        self.wait
    }
}

impl std::fmt::Debug for FingerprinterSlot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(if self.cache.is_some() {
            "FingerprinterSlot(set)"
        } else {
            "FingerprinterSlot(none)"
        })
    }
}

/// Serves every record of one evidence listing from one plugin call per file. Without it a listing
/// asks the plugin once for every record bound to a changed board, and the board stays changed
/// until the evidence is recorded again, so each listing repeats them all. The first request for a
/// file asks for every circuit key any record of the listing names; later requests are answered
/// from that reply, failures included.
pub struct FingerprintMemo<'a> {
    inner: &'a dyn ObjectFingerprinter,
    keys: Vec<String>,
    answers: std::sync::Mutex<BTreeMap<String, Result<ObjectFingerprintResponse, String>>>,
}

impl<'a> FingerprintMemo<'a> {
    pub fn new<'k>(
        inner: &'a dyn ObjectFingerprinter,
        depends_on: impl IntoIterator<Item = &'k [String]>,
    ) -> Self {
        let keys: BTreeSet<String> = depends_on
            .into_iter()
            .flatten()
            .filter(|k| is_circuit_key(k))
            .cloned()
            .collect();
        Self {
            inner,
            keys: keys.into_iter().collect(),
            answers: Default::default(),
        }
    }
}

impl ObjectFingerprinter for FingerprintMemo<'_> {
    fn handles(&self, file: &str) -> bool {
        self.inner.handles(file)
    }

    fn fingerprint(
        &self,
        root: &Path,
        file: &str,
        objects: &[String],
    ) -> Result<ObjectFingerprintResponse> {
        let mut answers = self
            .answers
            .lock()
            .map_err(|_| anyhow::anyhow!("fingerprint memo poisoned"))?;
        if !answers.contains_key(file) {
            let mut wanted: BTreeSet<String> = self.keys.iter().cloned().collect();
            wanted.extend(objects.iter().cloned());
            let wanted: Vec<String> = wanted.into_iter().collect();
            let answer = self
                .inner
                .fingerprint(root, file, &wanted)
                .map_err(|err| format!("{err:#}"));
            answers.insert(file.to_owned(), answer);
        }
        match &answers[file] {
            Err(err) => Err(anyhow::anyhow!("{err}")),
            Ok(all) => Ok(ObjectFingerprintResponse {
                objects: all
                    .objects
                    .iter()
                    .filter(|(k, _)| objects.contains(k))
                    .map(|(k, v)| (k.clone(), v.clone()))
                    .collect(),
                unknown: all
                    .unknown
                    .iter()
                    .filter(|(k, _)| objects.contains(k))
                    .map(|(k, v)| (k.clone(), v.clone()))
                    .collect(),
            }),
        }
    }
}

fn is_circuit_key(key: &str) -> bool {
    parse_object_key(key).is_ok_and(|(kind, _)| CIRCUIT_KINDS.contains(&kind))
}

/// The files of `bound_files` a plugin reads, sorted.
fn plugin_files<'a>(
    bound_files: &'a BTreeMap<String, String>,
    oracle: &dyn ObjectFingerprinter,
) -> Vec<&'a str> {
    bound_files
        .keys()
        .map(String::as_str)
        .filter(|f| oracle.handles(f))
        .collect()
}

/// Ask the plugin once per file for every circuit key; key → combined fingerprint over all the
/// files, or the reason one file could not give it.
/// Where each project file's content is read from: the project, or a work copy laid over it.
pub(crate) type RootOf<'a, 'r> = dyn Fn(&str) -> &'r Path + 'a;

fn circuit_fingerprints<'r>(
    root_of: &RootOf<'_, 'r>,
    files: &[&str],
    keys: &[&str],
    oracle: &dyn ObjectFingerprinter,
) -> BTreeMap<String, Result<String, String>> {
    let owned: Vec<String> = keys.iter().map(|k| (*k).to_owned()).collect();
    let answers: Vec<(&str, Result<ObjectFingerprintResponse, String>)> = files
        .iter()
        .map(|f| {
            (
                *f,
                oracle
                    .fingerprint(root_of(f), f, &owned)
                    .map_err(|err| format!("{err:#}")),
            )
        })
        .collect();
    let mut out = BTreeMap::new();
    for key in keys {
        let mut lines = String::new();
        let mut failure = None;
        for (file, answer) in &answers {
            let part = match answer {
                Err(err) => Err(format!("{file}: {err}")),
                Ok(resp) => match (resp.objects.get(*key), resp.unknown.get(*key)) {
                    (Some(fp), None) if is_hex_sha256(fp) => Ok(fp.clone()),
                    (Some(_), None) => Err(format!("{file}: not a SHA-256 fingerprint")),
                    (_, Some(reason)) => Err(format!("{file}: {reason}")),
                    (None, None) => Err(format!("{file}: the plugin did not answer")),
                },
            };
            match part {
                Ok(fp) => lines.push_str(&format!("{file}\0{fp}\n")),
                Err(err) => {
                    failure = Some(err);
                    break;
                }
            }
        }
        out.insert(
            (*key).to_owned(),
            match failure {
                Some(err) => Err(err),
                None => Ok(hex_sha256(lines.as_bytes())),
            },
        );
    }
    out
}

fn is_hex_sha256(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

/// What the evidence's host-resolved objects look like now: key → fingerprint. Circuit objects are
/// left out (the caller falls back for them). `cached` are the datasheets in the cache. Fails when an object the caller named cannot be
/// found, so a typo is caught at record time instead of being silently judged by whole files.
pub(crate) fn bind_objects<'r>(
    root_of: &RootOf<'_, 'r>,
    depends_on: &[String],
    current_fp: &BTreeMap<String, String>,
    bound_files: &BTreeMap<String, String>,
    cached: &BTreeSet<String>,
    oracle: Option<&dyn ObjectFingerprinter>,
) -> Result<BTreeMap<String, String>> {
    let mut bound = BTreeMap::new();
    // Circuit objects: whatever the plugins can fingerprint now. One they cannot is left unbound
    // and judged by whole files later; recording never fails for it.
    let circuit: Vec<&str> = depends_on
        .iter()
        .map(String::as_str)
        .filter(|k| is_circuit_key(k))
        .collect();
    if let Some(oracle) = oracle
        && !circuit.is_empty()
    {
        let files = plugin_files(bound_files, oracle);
        if !files.is_empty() {
            for (key, fp) in circuit_fingerprints(root_of, &files, &circuit, oracle) {
                if let Ok(fp) = fp {
                    bound.insert(key, fp);
                }
            }
        }
    }
    let mut docs: BTreeMap<&str, Paragraphs> = BTreeMap::new();
    for key in depends_on {
        let (kind, name) = parse_object_key(key)?;
        if let Some(doc) = numbered_doc(kind) {
            if !docs.contains_key(kind) {
                let Some(text) = read_doc(root_of(doc.file), doc.file)? else {
                    bail!(
                        "dependsOn {key}: {} does not exist; bind the file with `files` instead",
                        doc.file
                    );
                };
                docs.insert(kind, numbered_paragraphs(&text, doc.prefix));
            }
            let paragraphs = &docs[kind];
            match paragraphs.get(name) {
                Some(Some(fp)) => {
                    bound.insert(key.clone(), fp.clone());
                }
                Some(None) => bail!(
                    "dependsOn {key}: [{name}] appears more than once in {}",
                    doc.file
                ),
                None => bail!(
                    "dependsOn {key}: {} has no paragraph starting with [{name}]; number the paragraph or bind {} with `files`",
                    doc.file,
                    doc.file
                ),
            }
            bound.insert(roster_key(doc), roster(paragraphs));
        } else if kind == DATASHEET {
            let in_project = current_fp.values().any(|fp| fp == name);
            ensure!(
                in_project || cached.contains(name),
                "dependsOn {key}: this datasheet is neither in the project nor in the datasheet cache; bring it in with datasheet_import or datasheet_fetch"
            );
            let place = if in_project { name } else { CACHED };
            bound.insert(key.clone(), place.to_owned());
        } else if kind == UNIT {
            bound.insert(key.clone(), String::new());
        }
    }
    Ok(bound)
}

fn roster(paragraphs: &Paragraphs) -> String {
    paragraphs.keys().cloned().collect::<Vec<_>>().join(",")
}

/// The outcome of comparing a record's objects with the project as it is now.
#[derive(Debug, Default)]
pub struct ObjectCheck {
    /// Why the evidence is stale, one line per changed object.
    pub stale_reasons: Vec<String>,
    /// Why some objects could not be compared; when non-empty the caller judges by whole files.
    pub fallback: Vec<String>,
    /// Whether the evidence names a prototype test point.
    pub names_unit: bool,
    /// Bound files whose circuit objects a plugin compared (only meaningful without fallback).
    pub plugin_files: BTreeSet<String>,
}

pub fn check_objects(
    root: &Path,
    depends_on: &[String],
    bound: &BTreeMap<String, String>,
    bound_files: &BTreeMap<String, String>,
    current_fp: &BTreeMap<String, String>,
    oracle: Option<&dyn ObjectFingerprinter>,
) -> ObjectCheck {
    let mut check = ObjectCheck::default();
    check_circuit(
        &mut check,
        root,
        depends_on,
        bound,
        bound_files,
        current_fp,
        oracle,
    );
    let mut docs: BTreeMap<&str, Result<Option<Paragraphs>, String>> = BTreeMap::new();
    let mut rostered = BTreeSet::new();
    for key in depends_on {
        let Ok((kind, name)) = parse_object_key(key) else {
            check.fallback.push(format!("{key}: not a valid key"));
            continue;
        };
        if let Some(doc) = numbered_doc(kind) {
            let paragraphs = docs.entry(kind).or_insert_with(|| {
                read_doc(root, doc.file)
                    .map(|text| text.map(|t| numbered_paragraphs(&t, doc.prefix)))
                    .map_err(|err| format!("{err:#}"))
            });
            let paragraphs = match paragraphs {
                Ok(Some(p)) => p,
                Ok(None) => {
                    // Once per document, however many of its numbers the evidence cites.
                    let reason = format!("{} removed", doc.file);
                    if !check.stale_reasons.contains(&reason) {
                        check.stale_reasons.push(reason);
                    }
                    continue;
                }
                Err(err) => {
                    check.fallback.push(format!("{key}: {err}"));
                    continue;
                }
            };
            let Some(then) = bound.get(key) else {
                check
                    .fallback
                    .push(format!("{key}: no fingerprint was recorded"));
                continue;
            };
            match paragraphs.get(name) {
                None => check
                    .stale_reasons
                    .push(format!("{} [{name}] removed from {}", doc.noun, doc.file)),
                Some(None) => check.stale_reasons.push(format!(
                    "{} [{name}] now appears more than once in {}",
                    doc.noun, doc.file
                )),
                Some(Some(now)) if now != then => check
                    .stale_reasons
                    .push(format!("{} [{name}] changed in {}", doc.noun, doc.file)),
                Some(Some(_)) => {}
            }
            if rostered.insert(kind)
                && let Some(then) = bound.get(&roster_key(doc))
            {
                let before: BTreeSet<&str> = then.split(',').filter(|s| !s.is_empty()).collect();
                let added: Vec<&str> = paragraphs
                    .keys()
                    .map(String::as_str)
                    .filter(|n| !before.contains(n))
                    .collect();
                if !added.is_empty() {
                    check.stale_reasons.push(format!(
                        "new {} added to {}: {}",
                        doc.noun,
                        doc.file,
                        added.join(", ")
                    ));
                }
            }
        } else if kind == DATASHEET {
            // One that was only ever in the cache cannot have been replaced in the project.
            if bound.get(key).is_none_or(|b| b != CACHED)
                && !current_fp.values().any(|fp| fp == name)
            {
                check.stale_reasons.push(format!(
                    "datasheet {} is no longer in the project",
                    &name[..12]
                ));
            }
        } else if kind == UNIT {
            check.names_unit = true;
        }
    }
    check
}

fn check_circuit(
    check: &mut ObjectCheck,
    root: &Path,
    depends_on: &[String],
    bound: &BTreeMap<String, String>,
    bound_files: &BTreeMap<String, String>,
    current_fp: &BTreeMap<String, String>,
    oracle: Option<&dyn ObjectFingerprinter>,
) {
    let circuit: Vec<&str> = depends_on
        .iter()
        .map(String::as_str)
        .filter(|k| is_circuit_key(k))
        .collect();
    if circuit.is_empty() {
        return;
    }
    let Some(oracle) = oracle else {
        for key in circuit {
            let kind = key.split(':').next().unwrap_or_default();
            check.fallback.push(format!(
                "{key}: no plugin fingerprints {kind} objects in this session"
            ));
        }
        return;
    };
    let files = plugin_files(bound_files, oracle);
    if files.is_empty() {
        for key in circuit {
            check.fallback.push(format!(
                "{key}: no bound file is read by a plugin that fingerprints objects"
            ));
        }
        return;
    }
    let (recorded, unrecorded): (Vec<&str>, Vec<&str>) =
        circuit.into_iter().partition(|k| bound.contains_key(*k));
    for key in unrecorded {
        check
            .fallback
            .push(format!("{key}: was not fingerprinted when recorded"));
    }
    if recorded.is_empty() {
        return;
    }
    check
        .plugin_files
        .extend(files.iter().map(|f| (*f).to_owned()));
    // Same file content, same objects: only ask the plugin when a file it reads changed.
    let changed = files
        .iter()
        .any(|f| current_fp.get(*f) != bound_files.get(*f));
    if !changed {
        return;
    }
    for (key, now) in circuit_fingerprints(&|_| root, &files, &recorded, oracle) {
        match now {
            Err(err) => check.fallback.push(format!("{key}: {err}")),
            Ok(now) if Some(&now) != bound.get(&key) => {
                check.stale_reasons.push(format!("object changed: {key}"));
            }
            Ok(_) => {}
        }
    }
}

/// Which bound files the named objects vouch for: a file change is excused only when objects that
/// live in that file were compared and found unchanged. `project.md` for requirements,
/// `decisions.md` for decisions, a datasheet's own file (bound with the same hash). A prototype
/// test point vouches for every bound file: a design change never expires a reading, it only marks
/// it `fromEarlierDesign`. Any other bound file that changed still expires the evidence.
pub fn files_vouched_for(
    depends_on: &[String],
    bound_files: &BTreeMap<String, String>,
) -> BTreeSet<String> {
    let mut files = BTreeSet::new();
    for key in depends_on {
        let Ok((kind, name)) = parse_object_key(key) else {
            continue;
        };
        if let Some(doc) = numbered_doc(kind) {
            files.insert(doc.file.to_owned());
        } else if kind == DATASHEET {
            files.extend(
                bound_files
                    .iter()
                    .filter(|(_, hash)| hash.as_str() == name)
                    .map(|(path, _)| path.clone()),
            );
        } else if kind == UNIT {
            files.extend(bound_files.keys().cloned());
        }
    }
    files
}

#[cfg(test)]
mod tests {
    use super::*;

    const DOC: &str = "# 小板\n\n## 需求\n\n- [R-1] 主控用 ESP32-C3。\n- [R-2] 传感器 SHT40，\n  测量 -20～60 °C。\n- [R-3] USB-C 5V，最大 500 mA。\n\n## 备注\n\n外壳客户自备。\n";

    fn fp(text: &str, n: &str) -> Option<String> {
        numbered_paragraphs(text, 'R').get(n).cloned().flatten()
    }

    #[test]
    fn paragraphs_ignore_layout_but_not_words() {
        let p = numbered_paragraphs(DOC, 'R');
        assert_eq!(p.keys().collect::<Vec<_>>(), ["R-1", "R-2", "R-3"]);
        // A continuation line belongs to its paragraph.
        assert_ne!(
            fp(DOC, "R-2"),
            fp(&DOC.replace("测量 -20～60", "测量 -40～85"), "R-2")
        );
        // Reflowing and dropping the list marker change nothing.
        let reflowed = DOC.replace(
            "- [R-2] 传感器 SHT40，\n  测量",
            "[R-2] 传感器\nSHT40，测量",
        );
        assert_eq!(fp(DOC, "R-2"), fp(&reflowed, "R-2"));
        assert_eq!(
            fp(DOC, "R-1"),
            fp(&DOC.replace("- [R-1]", "## [R-1]"), "R-1")
        );
        assert_eq!(
            fp(DOC, "R-1"),
            fp(&DOC.replace("- [R-1]", "3. [R-1]"), "R-1")
        );
        // Moving a paragraph keeps its fingerprint; the notes section is not part of R-3.
        let moved = DOC.replace("- [R-1] 主控用 ESP32-C3。\n", "").replace(
            "- [R-3] USB-C 5V，最大 500 mA。\n",
            "- [R-3] USB-C 5V，最大 500 mA。\n- [R-1] 主控用 ESP32-C3。\n",
        );
        assert_eq!(fp(DOC, "R-1"), fp(&moved, "R-1"));
        assert_eq!(
            fp(DOC, "R-3"),
            fp(&DOC.replace("客户自备", "我们出"), "R-3")
        );
    }

    #[test]
    fn a_heading_ends_a_paragraph_even_without_a_blank_line() {
        let tight = "- [R-1] 主控 ESP32-C3。\n## 备注\n外壳客户自备。\n";
        assert_eq!(
            fp(tight, "R-1"),
            fp(&tight.replace("客户自备", "我们出"), "R-1")
        );
    }

    #[test]
    fn what_follows_a_number_after_a_blank_line_still_belongs_to_it() {
        // A requirement often goes on after a blank line: its own sub-list, or the body under a
        // numbered heading. Leaving that out would miss real changes (宁可多标，不可漏标).
        let list = "## 需求\n\n- [R-3] 输出 5 V，要求如下：\n\n  - 纹波小于 50 mV\n  - 效率高于 90%\n\n- [R-4] 双层板。\n";
        assert_ne!(fp(list, "R-3"), fp(&list.replace("50 mV", "100 mV"), "R-3"));
        assert_eq!(fp(list, "R-4"), fp(&list.replace("50 mV", "100 mV"), "R-4"));
        let heading = "## [R-1] 电源\n\n输入 12 V。\n\n### 保护\n\n反接保护。\n\n## [R-2] 尺寸\n\n40 mm。\n\n# 附录\n\n无关。\n";
        // The body and the sub-heading under a numbered heading are part of it …
        assert_ne!(
            fp(heading, "R-1"),
            fp(&heading.replace("12 V", "24 V"), "R-1")
        );
        assert_ne!(
            fp(heading, "R-1"),
            fp(&heading.replace("反接保护", "无"), "R-1")
        );
        // … up to the next heading at its own level or above.
        assert_eq!(
            fp(heading, "R-1"),
            fp(&heading.replace("40 mm", "50 mm"), "R-1")
        );
        assert_eq!(
            fp(heading, "R-2"),
            fp(&heading.replace("无关", "有关"), "R-2")
        );
    }

    #[test]
    fn a_hash_comment_in_a_code_block_does_not_end_a_requirement() {
        let doc = "- [R-3] 上电时序：\n\n  ```sh\n  # 先上 3V3\n  enable 3v3\n  ```\n\n  延时 10 ms。\n\n- [R-4] 双层板。\n";
        // Text after the code block still belongs to R-3 …
        assert_ne!(fp(doc, "R-3"), fp(&doc.replace("10 ms", "20 ms"), "R-3"));
        // … and so does the code itself.
        assert_ne!(
            fp(doc, "R-3"),
            fp(&doc.replace("enable 3v3", "enable 5v"), "R-3")
        );
        assert_eq!(fp(doc, "R-4"), fp(&doc.replace("10 ms", "20 ms"), "R-4"));
        // A number inside a code block is not a paragraph.
        let sample = "```\n[R-9] 示例\n```\n";
        assert!(numbered_paragraphs(sample, 'R').is_empty());
    }

    #[test]
    fn a_repeated_number_is_ambiguous() {
        let doubled = format!("{DOC}\n- [R-3] 另一段。\n");
        assert_eq!(numbered_paragraphs(&doubled, 'R').get("R-3"), Some(&None));
    }

    #[test]
    fn only_bracketed_numbers_of_the_right_prefix_count() {
        let p = numbered_paragraphs("[R3] a\n\n[D-1] b\n\nR-4 c\n\n- [R-04x] d\n", 'R');
        assert!(p.is_empty(), "{p:?}");
        assert_eq!(numbered_paragraphs("[D-1] b\n", 'D').len(), 1);
    }

    #[test]
    fn keys_are_checked() {
        for good in [
            "req:R-3",
            "decision:D-12",
            "part:R5",
            "net:3V3",
            "rule:clearance",
            "stackup:board",
            "unit:P1:TP3",
            &format!("datasheet:{}", "a".repeat(64)),
        ] {
            parse_object_key(good).unwrap_or_else(|e| panic!("{good}: {e:#}"));
        }
        for bad in [
            "R5",
            "req:3",
            "req:D-1",
            "decision:R-1",
            "datasheet:ABC",
            "unit:P1",
            "colour:red",
            "part:",
            "part: R5",
            "part:R\n5",
        ] {
            assert!(parse_object_key(bad).is_err(), "{bad:?} must be refused");
        }
        let doubled = normalize_depends_on(&["part:R5".into(), "part:R5".into()]).unwrap();
        assert_eq!(doubled, ["part:R5"]);
        let many: Vec<String> = (0..=MAX_DEPENDS_ON).map(|i| format!("part:R{i}")).collect();
        assert!(normalize_depends_on(&many).is_err());
    }
}
