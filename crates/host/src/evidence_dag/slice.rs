//! Generic zero-IR document slicers producing [`SliceManifest`] trees (#588).
//!
//! Splits numbered Markdown documents (`project.md` `[R-x]`, `decisions.md` `[D-x]`) into
//! independent content-addressed slice hashes plus a deterministic collection Merkle root:
//! - Editing `[R-3]` changes ONLY `R-3` and `root_sha256` (never invalidating `[R-1]`/`[R-2]`).
//! - Appending `[R-21]` changes ONLY `root_sha256` and creates a new unverified `R-21` node
//!   visible in the Requirements Traceability Matrix (RTM), instead of nuking all existing
//!   `R-1..R-20` claims like the legacy `roster_key = "req:*"` did.
//! - Each file is parsed **once per sync** into the DAG frontier, completely eliminating the
//!   $O(N \times |\text{project.md}|)$ loop in legacy `evidence_deps.rs`.

use anyhow::Result;
use nexteda_plugin_sdk::{SliceManifest, hex_sha256};
use std::collections::BTreeMap;

pub const MARKDOWN_SLICER_ID: &str = "host.markdown-numbered.v1";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlicedDocument {
    pub manifest: SliceManifest,
    /// `item_id` -> short excerpt (first line, trimmed, <= 160 chars) for RTM/UI display.
    pub excerpts: BTreeMap<String, String>,
    /// Any item IDs that appeared more than once (mapped to an explicit ambiguity marker hash).
    pub duplicates: Vec<String>,
}

/// Extract numbered sections (`[R-3]`, `[D-2]`) from Markdown into a [`SliceManifest`].
pub fn slice_numbered_markdown(
    source_slot: &str,
    source_sha256: &str,
    text: &str,
    prefix: char,
) -> Result<SlicedDocument> {
    let mut raw_slices: BTreeMap<String, Option<(String, String)>> = BTreeMap::new();
    let mut current: Option<(String, String, String, usize)> = None;

    let mut close = |current: &mut Option<(String, String, String, usize)>| {
        if let Some((number, body, excerpt, _)) = current.take() {
            raw_slices
                .entry(number)
                .and_modify(|seen| *seen = None)
                .or_insert_with(|| Some((hex_sha256(body.as_bytes()), excerpt)));
        }
    };

    let mut fence: Option<(u8, usize)> = None;
    for line in text.lines() {
        let trimmed = line.trim_start();
        if let Some((ch, len)) = fence {
            if fence_marker(trimmed).is_some_and(|(c, l)| c == ch && l >= len)
                && trimmed.trim_start_matches(char::from(ch)).trim().is_empty()
            {
                fence = None;
            }
            if let Some((_, body, _, _)) = current.as_mut() {
                body.push_str(&squash(line));
            }
            continue;
        }
        if let Some(open) = fence_marker(trimmed) {
            fence = Some(open);
            if let Some((_, body, _, _)) = current.as_mut() {
                body.push_str(&squash(line));
            }
            continue;
        }
        if let Some((number, rest)) = numbered_line(trimmed, prefix) {
            close(&mut current);
            let excerpt: String = rest.trim().chars().take(160).collect();
            current = Some((number, squash(rest), excerpt, heading_level(trimmed)));
        } else if let Some(level) = Some(heading_level(trimmed)).filter(|l| *l > 0) {
            match current.as_mut() {
                Some((_, body, _, own)) if *own > 0 && level > *own => {
                    body.push_str(&squash(line));
                }
                _ => close(&mut current),
            }
        } else if let Some((_, body, _, _)) = current.as_mut() {
            body.push_str(&squash(line));
        }
    }
    close(&mut current);

    let mut slices = BTreeMap::new();
    let mut excerpts = BTreeMap::new();
    let mut duplicates = Vec::new();
    for (id, entry) in raw_slices {
        match entry {
            Some((digest, excerpt)) => {
                slices.insert(id.clone(), digest);
                excerpts.insert(id, excerpt);
            }
            None => {
                duplicates.push(id.clone());
                // Distinct deterministic digest for a duplicate ID so any claim pinned to its
                // earlier unambiguous content goes stale immediately.
                let dup_digest = hex_sha256(format!("duplicate:{source_slot}:{id}").as_bytes());
                slices.insert(id, dup_digest);
            }
        }
    }

    let manifest = SliceManifest::build(source_slot, source_sha256, MARKDOWN_SLICER_ID, slices)?;
    Ok(SlicedDocument {
        manifest,
        excerpts,
        duplicates,
    })
}

fn is_number(name: &str, prefix: char) -> bool {
    let mut chars = name.chars();
    chars.next() == Some(prefix)
        && chars.next() == Some('-')
        && !chars.as_str().is_empty()
        && chars.as_str().bytes().all(|b| b.is_ascii_digit())
}

fn fence_marker(line: &str) -> Option<(u8, usize)> {
    let ch = *line.as_bytes().first()?;
    if ch != b'`' && ch != b'~' {
        return None;
    }
    let len = line.bytes().take_while(|b| *b == ch).count();
    (len >= 3).then_some((ch, len))
}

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adding_new_requirement_keeps_existing_slices_intact_but_updates_root() {
        let doc1 = "# Spec\n- [R-1] 3.3V rail ripple < 30 mV\n- [R-2] USB-C 5.1k CC pull-downs\n";
        let doc2 = format!("{doc1}- [R-21] Enclosure matte black\n");
        let s1 =
            slice_numbered_markdown("project.md", &hex_sha256(doc1.as_bytes()), doc1, 'R').unwrap();
        let s2 = slice_numbered_markdown("project.md", &hex_sha256(doc2.as_bytes()), &doc2, 'R')
            .unwrap();

        assert_eq!(s1.manifest.slices["R-1"], s2.manifest.slices["R-1"]);
        assert_eq!(s1.manifest.slices["R-2"], s2.manifest.slices["R-2"]);
        assert!(s2.manifest.slices.contains_key("R-21"));
        assert_ne!(s1.manifest.root_sha256, s2.manifest.root_sha256);
    }

    #[test]
    fn code_fence_ignores_fake_numbers_and_duplicate_id_changes_digest() {
        let doc = "## [R-1] Power\n```txt\n# comment\n[R-99] not a req\n```\nstill R-1\n";
        let sliced =
            slice_numbered_markdown("project.md", &hex_sha256(doc.as_bytes()), doc, 'R').unwrap();
        assert_eq!(sliced.manifest.slices.len(), 1);
        assert!(sliced.manifest.slices.contains_key("R-1"));
        assert!(sliced.duplicates.is_empty());

        let dup = "- [R-1] first\n- [R-1] second\n";
        let d =
            slice_numbered_markdown("project.md", &hex_sha256(dup.as_bytes()), dup, 'R').unwrap();
        assert_eq!(d.duplicates, vec!["R-1"]);
        assert_ne!(d.manifest.slices["R-1"], sliced.manifest.slices["R-1"]);
    }
}
