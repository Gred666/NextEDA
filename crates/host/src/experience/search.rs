//! Keyword search: two-character Chinese words plus part numbers in FTS5, ranked by bm25.

use anyhow::Result;
use rusqlite::{Connection, params};

use super::{MAX_TEXT_CHARS, now_ms};

pub(super) const MAX_MISSES_KEPT: i64 = 500;

pub(super) fn index(conn: &Connection, kind: &str, id: i64, text: &str) -> Result<()> {
    unindex(conn, kind, id)?;
    conn.execute(
        "INSERT INTO search (body, kind, ref) VALUES (?1, ?2, ?3)",
        params![segment(text).join(" "), kind, id],
    )?;
    Ok(())
}

pub(super) fn unindex(conn: &Connection, kind: &str, id: i64) -> Result<()> {
    conn.execute(
        "DELETE FROM search WHERE kind = ?1 AND ref = ?2",
        params![kind, id],
    )?;
    Ok(())
}

fn is_cjk(c: char) -> bool {
    matches!(c, '\u{3400}'..='\u{4DBF}' | '\u{4E00}'..='\u{9FFF}' | '\u{F900}'..='\u{FAFF}')
}

/// Words for FTS5: letter/digit runs as they are, Chinese runs as overlapping two-character words
/// (the built-in tokenizers cannot find words like 电阻).
pub(super) fn segment(text: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut run = Vec::new();
    let mut chinese = false;
    let mut flush = |run: &mut Vec<char>, chinese: bool| {
        if chinese && run.len() > 1 {
            words.extend(run.windows(2).map(|w| w.iter().collect()));
        } else if !run.is_empty() {
            words.push(run.iter().collect());
        }
        run.clear();
    };
    for c in text.chars().flat_map(char::to_lowercase) {
        if !c.is_alphanumeric() {
            flush(&mut run, chinese);
            continue;
        }
        if is_cjk(c) != chinese {
            flush(&mut run, chinese);
            chinese = is_cjk(c);
        }
        run.push(c);
    }
    flush(&mut run, chinese);
    words
}

/// Any of the words, as prefixes (so `TPS54331` finds `TPS54331DR`), ranked by bm25.
pub(super) fn match_expression(query: &str) -> Option<String> {
    let mut words = segment(query);
    // Single letters and digits (the "3" of "3.3 V") would match almost everything.
    let single = |w: &String| w.len() == 1;
    if !words.iter().all(single) {
        words.retain(|w| !single(w));
    }
    let terms: Vec<String> = words.iter().map(|w| format!("\"{w}\"*")).collect();
    (!terms.is_empty()).then(|| terms.join(" OR "))
}

pub(super) fn log_miss(conn: &Connection, query: &str) -> Result<()> {
    let query: String = query.chars().take(MAX_TEXT_CHARS).collect();
    conn.execute(
        "INSERT INTO misses (query, at_ms) VALUES (?1, ?2)",
        params![query, now_ms()],
    )?;
    conn.execute(
        "DELETE FROM misses WHERE id <= (SELECT max(id) FROM misses) - ?1",
        [MAX_MISSES_KEPT],
    )?;
    Ok(())
}
