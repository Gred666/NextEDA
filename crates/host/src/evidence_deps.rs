//! What a conclusion rests on besides whole files (`dependsOn`, #357).
//!
//! The host itself looks after four kinds: numbered requirement and decision paragraphs in
//! `project.md` / `decisions.md`, datasheets by content hash, and prototype test points (which a
//! design change never expires). Any other `kind:name` is the tool's own label for a part of the
//! design. The host does not know what it means (#588): it only tells which of a tool's findings a
//! conclusion is about, and the conclusion goes stale with the whole files it is bound to.

use anyhow::{Result, bail, ensure};
use nexteda_plugin_sdk::hex_sha256;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

const REQUIREMENT: &str = "req";
const DECISION: &str = "decision";
const DATASHEET: &str = "datasheet";
const UNIT: &str = "unit";
/// Stands in a record for a datasheet that was in the cache, not in the project.
const CACHED: &str = "cache";

/// The largest requirement or decision document the host reads for paragraphs.
const MAX_DOC_BYTES: u64 = 4 * 1024 * 1024;
const MAX_KEY_LEN: usize = 200;
const MAX_KIND_LEN: usize = 32;
pub const MAX_DEPENDS_ON: usize = 256;
const MAX_TITLE_CHARS: usize = 120;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Paragraph {
    fingerprint: String,
    /// Its first line, for people.
    pub(crate) title: String,
}

/// Number → paragraph (`None` when the number appears more than once).
type Paragraphs = BTreeMap<String, Option<Paragraph>>;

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

/// Split a `kind:name` key; reject malformed ones.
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
        bail!("dependsOn key {key:?} must look like kind:name, for example req:R-3");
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
        label => ensure!(
            (1..=MAX_KIND_LEN).contains(&label.len())
                && label
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"-_".contains(&b)),
            "dependsOn key {key:?}: the part before the colon is a short lowercase word"
        ),
    }
    Ok((kind, name))
}

/// Whether the key is a tool's own label, which means nothing to the host.
pub(crate) fn is_label(key: &str) -> bool {
    parse_object_key(key)
        .is_ok_and(|(kind, _)| !matches!(kind, REQUIREMENT | DECISION | DATASHEET | UNIT))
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
/// The fingerprint is of the paragraph with all whitespace and the leading marker
/// removed, so reflowing a line or turning a list item into a paragraph changes nothing. A number
/// that appears twice maps to `None`: which paragraph is meant cannot be told.
fn numbered_paragraphs(text: &str, prefix: char) -> Paragraphs {
    let mut out: Paragraphs = BTreeMap::new();
    struct Open {
        number: String,
        title: String,
        body: String,
        /// Of the numbered line; 0 when it is not a heading.
        level: usize,
    }
    let mut current: Option<Open> = None;
    let mut close = |current: &mut Option<Open>| {
        if let Some(open) = current.take() {
            let paragraph = Paragraph {
                fingerprint: hex_sha256(open.body.as_bytes()),
                title: open.title,
            };
            out.entry(open.number)
                .and_modify(|seen| *seen = None)
                .or_insert(Some(paragraph));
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
            if let Some(open) = current.as_mut() {
                open.body.push_str(&squash(line));
            }
            continue;
        }
        if let Some(opened) = fence_marker(trimmed) {
            fence = Some(opened);
            if let Some(open) = current.as_mut() {
                open.body.push_str(&squash(line));
            }
            continue;
        }
        if let Some((number, rest)) = numbered_line(trimmed, prefix) {
            close(&mut current);
            current = Some(Open {
                number,
                title: rest.trim().chars().take(MAX_TITLE_CHARS).collect(),
                body: squash(rest),
                level: heading_level(trimmed),
            });
        } else if let Some(level) = Some(heading_level(trimmed)).filter(|l| *l > 0) {
            match current.as_mut() {
                Some(open) if open.level > 0 && level > open.level => {
                    open.body.push_str(&squash(line));
                }
                _ => close(&mut current),
            }
        } else if let Some(open) = current.as_mut() {
            open.body.push_str(&squash(line));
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

/// Where each project file's content is read from: the project, or a work copy laid over it.
pub(crate) type RootOf<'r> = dyn Fn(&str) -> &'r Path + 'r;

/// The numbered documents of one tree, each read at most once however many records name it.
pub(crate) struct Docs<'r> {
    root_of: &'r RootOf<'r>,
    read: BTreeMap<&'static str, Result<Option<Paragraphs>, String>>,
}

impl<'r> Docs<'r> {
    pub(crate) fn new(root_of: &'r RootOf<'r>) -> Self {
        Self {
            root_of,
            read: BTreeMap::new(),
        }
    }

    /// `None`: there is no such file.
    fn paragraphs(&mut self, doc: &NumberedDoc) -> Result<Option<&Paragraphs>, String> {
        let root = (self.root_of)(doc.file);
        let read = self.read.entry(doc.kind).or_insert_with(|| {
            read_doc(root, doc.file)
                .map(|text| text.map(|t| numbered_paragraphs(&t, doc.prefix)))
                .map_err(|err| format!("{err:#}"))
        });
        read.as_ref().map(Option::as_ref).map_err(Clone::clone)
    }

    /// The numbered requirements in `project.md`; empty when it has none or cannot be read.
    pub(crate) fn requirements(&mut self) -> Vec<(String, Option<Paragraph>)> {
        let read = self.paragraphs(&REQUIREMENTS).ok().flatten();
        let all = read.into_iter().flatten();
        let mut all: Vec<_> = all.map(|(n, p)| (n.clone(), p.clone())).collect();
        // R-2 before R-10.
        all.sort_by_key(|(n, _)| (n.len(), n.clone()));
        all
    }
}

/// What the host's own objects look like now: key → fingerprint. `cached` are the datasheets in the
/// cache. Fails when an object the caller named cannot be found, so a typo is caught when the
/// conclusion is recorded.
pub(crate) fn bind_objects(
    docs: &mut Docs<'_>,
    depends_on: &[String],
    current_fp: &BTreeMap<String, String>,
    cached: &BTreeSet<String>,
) -> Result<BTreeMap<String, String>> {
    let mut bound = BTreeMap::new();
    for key in depends_on {
        let (kind, name) = parse_object_key(key)?;
        if let Some(doc) = numbered_doc(kind) {
            let paragraphs = docs.paragraphs(doc).map_err(anyhow::Error::msg)?;
            let Some(paragraphs) = paragraphs else {
                bail!(
                    "dependsOn {key}: {} does not exist; bind the file with `files` instead",
                    doc.file
                );
            };
            match paragraphs.get(name) {
                Some(Some(paragraph)) => {
                    bound.insert(key.clone(), paragraph.fingerprint.clone());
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

/// The outcome of comparing a record's objects with the project as it is now.
#[derive(Debug, Default)]
pub(crate) struct ObjectCheck {
    /// One line per object that changed or can no longer be compared.
    pub(crate) stale_reasons: Vec<String>,
    /// Whether the evidence names a prototype test point.
    pub(crate) names_unit: bool,
    /// Whether nothing but the bound files, or the whole project, tells when it is outdated.
    pub(crate) whole_files: bool,
}

pub(crate) fn check_objects(
    docs: &mut Docs<'_>,
    depends_on: &[String],
    bound: &BTreeMap<String, String>,
    current_fp: &BTreeMap<String, String>,
) -> ObjectCheck {
    let mut check = ObjectCheck {
        whole_files: depends_on.is_empty(),
        ..ObjectCheck::default()
    };
    let mut say = |reason: String| {
        // Once per document, however many of its numbers the evidence cites.
        if !check.stale_reasons.contains(&reason) {
            check.stale_reasons.push(reason);
        }
    };
    for key in depends_on {
        let Ok((kind, name)) = parse_object_key(key) else {
            say(format!("{key} is not a valid dependsOn key"));
            continue;
        };
        if let Some(doc) = numbered_doc(kind) {
            let paragraphs = match docs.paragraphs(doc) {
                Ok(Some(paragraphs)) => paragraphs,
                Ok(None) => {
                    say(format!("{} removed", doc.file));
                    continue;
                }
                Err(err) => {
                    say(format!("cannot compare {key}: {err}"));
                    continue;
                }
            };
            match paragraphs.get(name) {
                None => say(format!("{} [{name}] removed from {}", doc.noun, doc.file)),
                Some(None) => say(format!(
                    "{} [{name}] now appears more than once in {}",
                    doc.noun, doc.file
                )),
                Some(Some(now)) if Some(&now.fingerprint) != bound.get(key) => {
                    say(format!("{} [{name}] changed in {}", doc.noun, doc.file));
                }
                Some(Some(_)) => {}
            }
        } else if kind == DATASHEET {
            // One that was only ever in the cache cannot have been replaced in the project.
            if bound.get(key).is_none_or(|b| b != CACHED)
                && !current_fp.values().any(|fp| fp == name)
            {
                say(format!(
                    "datasheet {} is no longer in the project",
                    &name[..12]
                ));
            }
        } else if kind == UNIT {
            check.names_unit = true;
        } else {
            check.whole_files = true;
        }
    }
    check
}

/// The bound files the host's own objects speak for, so that a change elsewhere in them does not
/// matter: `project.md` for requirements, `decisions.md` for decisions, a datasheet's own file
/// (bound with the same hash). A prototype test point speaks for every bound file: a design change
/// never expires a reading, it only marks it `fromEarlierDesign`.
pub(crate) fn files_spoken_for(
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
        let read = numbered_paragraphs(text, 'R');
        read.get(n).cloned().flatten().map(|p| p.fingerprint)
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
            "loop-gain:buck1",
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
            "Part:R5",
            "a part:R5",
            ":R5",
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
