//! Keyword search: two-character Chinese words, normalized physical values, and model IDs in
//! FTS5, reranked with reciprocal-rank fusion + exact-hit priority, and fused with the ranking
//! by vectors when a plugin makes them (see `meaning`).

use anyhow::Result;
use rusqlite::{Connection, params};
use std::collections::{HashMap, HashSet};

use super::values::{
    ExtractedValue, extract_collapsed_ids, extract_model_tokens, extract_values, normalize_mpn,
};
use super::{MAX_TEXT_CHARS, now_ms};

pub(super) const MAX_MISSES_KEPT: i64 = 500;
const RRF_K: f64 = 60.0;
const EXACT_HIT_BONUS: f64 = 0.004;
const VECTOR_WEIGHT: f64 = 0.5;

pub(super) fn index(conn: &Connection, kind: &str, id: i64, text: &str) -> Result<()> {
    unindex(conn, kind, id)?;
    conn.execute(
        "INSERT INTO search (body, kind, ref) VALUES (?1, ?2, ?3)",
        params![index_body(text), kind, id],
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

/// Mask matched physical-value spans with spaces before word segmentation so raw lowercased text
/// like `1MΩ`/`1mΩ` or `3.3 V`/`3.3 kΩ` never collides in FTS5 after normalization.
fn mask_spans(text: &str, values: &[ExtractedValue]) -> String {
    if values.is_empty() {
        return text.to_owned();
    }
    let mut masked = String::with_capacity(text.len());
    let mut cursor = 0;
    for v in values {
        if v.start >= cursor && v.end <= text.len() {
            masked.push_str(&text[cursor..v.start]);
            masked.push(' ');
            cursor = v.end;
        }
    }
    masked.push_str(&text[cursor..]);
    masked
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

/// Build the FTS5 document body using the same value normalizer and ID collapser as queries.
pub(super) fn index_body(text: &str) -> String {
    let values = extract_values(text);
    let masked = mask_spans(text, &values);
    let mut tokens = segment(&masked);
    let mut seen: HashSet<String> = tokens.iter().cloned().collect();

    for id in extract_collapsed_ids(&masked) {
        if seen.insert(id.clone()) {
            tokens.push(id);
        }
    }
    for v in values {
        if seen.insert(v.token.clone()) {
            tokens.push(v.token);
        }
    }
    tokens.join(" ")
}

/// Parsed query signals shared between FTS5 matching and exact-hit reranking.
pub(super) struct PreparedQuery {
    pub(super) expression: String,
    pub(super) value_tokens: Vec<String>,
    pub(super) model_tokens: Vec<String>,
}

/// Build an FTS5 MATCH expression and exact-match keys from the query using the same normalizer
/// as [`index_body`]. Canonical value tokens are matched verbatim (no `*` prefix wildcard).
pub(super) fn prepare_query(query: &str) -> Option<PreparedQuery> {
    let values = extract_values(query);
    let spans: Vec<(usize, usize)> = values.iter().map(|v| (v.start, v.end)).collect();
    let masked = mask_spans(query, &values);

    let mut value_tokens = Vec::new();
    let mut seen_vals = HashSet::new();
    for v in values {
        if seen_vals.insert(v.token.clone()) {
            value_tokens.push(v.token);
        }
    }

    let model_tokens = extract_model_tokens(query, &spans);
    let collapsed_ids = extract_collapsed_ids(&masked);

    let mut words = segment(&masked);
    // Single letters and digits (the "3" of "3.3 V") would match almost everything when alongside
    // real words or normalized value tokens.
    let single = |w: &String| w.len() == 1;
    if !value_tokens.is_empty() || !collapsed_ids.is_empty() || !words.iter().all(single) {
        words.retain(|w| !single(w));
    }

    let mut terms = Vec::new();
    let mut seen_terms = HashSet::new();
    for v in &value_tokens {
        let term = format!("\"{v}\"");
        if seen_terms.insert(term.clone()) {
            terms.push(term);
        }
    }
    for id in &collapsed_ids {
        let term = format!("\"{id}\"*");
        if seen_terms.insert(term.clone()) {
            terms.push(term);
        }
    }
    for w in &words {
        let term = format!("\"{w}\"*");
        if seen_terms.insert(term.clone()) {
            terms.push(term);
        }
    }

    (!terms.is_empty()).then(|| PreparedQuery {
        expression: terms.join(" OR "),
        value_tokens,
        model_tokens,
    })
}

/// Count exact canonical value hits and exact/prefix MPN/channel hits for a candidate part.
pub(super) fn count_exact_hits(
    prepared: &PreparedQuery,
    indexed_body: &str,
    part_mpn: &str,
    channel_hits: usize,
) -> usize {
    let mut hits = channel_hits;
    for tok in &prepared.value_tokens {
        if indexed_body.split(' ').any(|w| w == tok.as_str()) {
            hits += 1;
        }
    }
    if !prepared.model_tokens.is_empty() {
        let norm_mpn = normalize_mpn(part_mpn);
        let lower_mpn = part_mpn.to_ascii_lowercase();
        for tok in &prepared.model_tokens {
            let mpn_hit = (!norm_mpn.is_empty()
                && (norm_mpn == *tok || norm_mpn.starts_with(tok.as_str())))
                || lower_mpn.starts_with(tok.as_str());
            if mpn_hit {
                hits += 1;
            }
        }
    }
    hits
}

/// Reciprocal-rank fusion of the FTS5 ranking, exact value/model hits and, with a meaning
/// plugin, the ranking by vectors.
///
/// Score: `1 / (60 + fts_rank) + 0.004 * exact_hits + 0.5 / (60 + vector_rank)` (1-based ranks).
pub(crate) fn fuse_ranks(
    fts_ranked: &[i64],
    exact_hits: &HashMap<i64, usize>,
    vector_ranked: Option<&[i64]>,
) -> Vec<i64> {
    let mut entries: HashMap<i64, (f64, usize, usize)> = HashMap::with_capacity(fts_ranked.len());
    for (idx, &id) in fts_ranked.iter().enumerate() {
        let rrf = 1.0 / (RRF_K + (idx + 1) as f64);
        let bonus = EXACT_HIT_BONUS * exact_hits.get(&id).copied().unwrap_or(0) as f64;
        entries.insert(id, (rrf + bonus, idx, usize::MAX));
    }
    if let Some(vec_ids) = vector_ranked {
        for (idx, &id) in vec_ids.iter().enumerate() {
            let v_rrf = VECTOR_WEIGHT / (RRF_K + (idx + 1) as f64);
            entries
                .entry(id)
                .and_modify(|e| {
                    e.0 += v_rrf;
                    e.2 = idx;
                })
                .or_insert_with(|| {
                    let bonus = EXACT_HIT_BONUS * exact_hits.get(&id).copied().unwrap_or(0) as f64;
                    (v_rrf + bonus, usize::MAX, idx)
                });
        }
    }

    let mut ranked: Vec<(i64, f64, usize, usize)> = entries
        .into_iter()
        .map(|(id, (score, fts_pos, vec_pos))| (id, score, fts_pos, vec_pos))
        .collect();
    ranked.sort_by(|a, b| {
        b.1.total_cmp(&a.1)
            .then_with(|| a.2.cmp(&b.2))
            .then_with(|| a.3.cmp(&b.3))
            .then_with(|| b.0.cmp(&a.0))
    });
    ranked.into_iter().map(|(id, _, _, _)| id).collect()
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
