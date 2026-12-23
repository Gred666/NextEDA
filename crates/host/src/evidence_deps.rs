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
//! reads the board; until a plugin provides their fingerprints they always fall back.

use anyhow::{Result, bail, ensure};
use nexteda_plugin_sdk::hex_sha256;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

/// Kinds the host resolves itself.
const REQUIREMENT: &str = "req";
const DECISION: &str = "decision";
const DATASHEET: &str = "datasheet";
const UNIT: &str = "unit";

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
    // (number, body, heading level of the numbered line; 0 when it is not a heading)
    let mut current: Option<(String, String, usize)> = None;
    let mut close = |current: &mut Option<(String, String, usize)>| {
        if let Some((number, body, _)) = current.take() {
            out.entry(number)
                .and_modify(|seen| *seen = None)
                .or_insert_with(|| Some(hex_sha256(body.as_bytes())));
        }
    };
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
            if let Some((_, body, _)) = current.as_mut() {
                body.push_str(&squash(line));
            }
            continue;
        }
        if let Some(open) = fence_marker(trimmed) {
            fence = Some(open);
            if let Some((_, body, _)) = current.as_mut() {
                body.push_str(&squash(line));
            }
            continue;
        }
        if let Some((number, rest)) = numbered_line(trimmed, prefix) {
            close(&mut current);
            current = Some((number, squash(rest), heading_level(trimmed)));
        } else if let Some(level) = Some(heading_level(trimmed)).filter(|l| *l > 0) {
            match current.as_mut() {
                Some((_, body, own)) if *own > 0 && level > *own => body.push_str(&squash(line)),
                _ => close(&mut current),
            }
        } else if let Some((_, body, _)) = current.as_mut() {
            body.push_str(&squash(line));
        }
    }
    close(&mut current);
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

/// What the evidence's host-resolved objects look like now: key → fingerprint. Circuit objects are
/// left out (the caller falls back for them). Fails when an object the caller named cannot be
/// found, so a typo is caught at record time instead of being silently judged by whole files.
pub fn bind_objects(
    root: &Path,
    depends_on: &[String],
    current_fp: &BTreeMap<String, String>,
) -> Result<BTreeMap<String, String>> {
    let mut bound = BTreeMap::new();
    let mut docs: BTreeMap<&str, Paragraphs> = BTreeMap::new();
    for key in depends_on {
        let (kind, name) = parse_object_key(key)?;
        if let Some(doc) = numbered_doc(kind) {
            if !docs.contains_key(kind) {
                let Some(text) = read_doc(root, doc.file)? else {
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
            ensure!(
                current_fp.values().any(|fp| fp == name),
                "dependsOn {key}: no project file has this SHA-256"
            );
            bound.insert(key.clone(), name.to_owned());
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
}

pub fn check_objects(
    root: &Path,
    depends_on: &[String],
    bound: &BTreeMap<String, String>,
    current_fp: &BTreeMap<String, String>,
) -> ObjectCheck {
    let mut check = ObjectCheck::default();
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
            if !current_fp.values().any(|fp| fp == name) {
                check.stale_reasons.push(format!(
                    "datasheet {} is no longer in the project",
                    &name[..12]
                ));
            }
        } else if kind == UNIT {
            check.names_unit = true;
        } else {
            check.fallback.push(format!(
                "{key}: no plugin provides fingerprints for {kind} objects yet"
            ));
        }
    }
    check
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
