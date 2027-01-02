//! Semantic vector storage, bounded incremental backfill, and cosine recall for `experience.db`
//! (schema v3, #620).
//!
//! Vectors are strictly keyed by `(model_sha256, dim, text_sha256)`: switching or upgrading the
//! optional model pack automatically invalidates old vectors so vectors from different models are
//! never compared. Revoked records are deleted on revocation and excluded from recall.

use crate::embed::{ModelIdentity, TextEmbedder, sha256_hex};
use crate::store::now_ms;
use anyhow::{Result, ensure};
use rusqlite::{Connection, params};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

/// Top nearest parts/preferences fed into reciprocal-rank fusion (measured in `docs/经验库.md`).
pub(super) const NEAREST: usize = 30;
/// Cap on semantic-only candidates (those that FTS5 did not match) to prevent flooding misses.
pub(super) const MEANING_ONLY: usize = 3;
/// Explicit notice attached to semantic-only results so callers never mistake them for exact hits.
pub(super) const SEMANTIC_NOTE: &str = "仅语义相近，未精确匹配型号或数值，须人工核对";

/// Bounded time and item budget for synchronous incremental embedding backfill (no background
/// threads exist inside single-threaded WASI preview 1).
#[derive(Debug, Clone, Copy)]
pub struct BackfillBudget {
    pub max_items: usize,
    pub max_duration: Duration,
}

impl BackfillBudget {
    pub const fn query_default() -> Self {
        Self {
            max_items: 8,
            max_duration: Duration::from_millis(1_500),
        }
    }

    pub const fn write_default() -> Self {
        Self {
            max_items: super::MAX_ENTRIES,
            max_duration: Duration::from_millis(3_000),
        }
    }

    pub const fn unlimited() -> Self {
        Self {
            max_items: usize::MAX,
            max_duration: Duration::from_secs(3_600),
        }
    }
}

/// Optional semantic search input supplied by the caller (`tools.rs` or tests).
pub enum SemanticInput<'a> {
    /// Model pack is not installed.
    Absent,
    /// Model pack is loaded and ready to embed queries and backfill vectors.
    Ready {
        embedder: &'a dyn TextEmbedder,
        budget: BackfillBudget,
    },
    /// Model pack is installed but failed validation/loading; fall back cleanly to FTS5.
    Failed(&'a str),
}

struct RecordEntry {
    record_id: i64,
    text: String,
    text_sha256: String,
}

struct PreferenceEntry {
    id: i64,
    text: String,
    text_sha256: String,
}

pub(super) struct RecallOutput {
    pub(super) near_parts: Vec<i64>,
    pub(super) near_preferences: Vec<i64>,
    pub(super) covered: usize,
    pub(super) total: usize,
    pub(super) wrote_embeddings: bool,
    pub(super) model_sha256: String,
}

pub(super) fn delete_embedding(conn: &Connection, kind: &str, ref_id: i64) -> Result<()> {
    conn.execute(
        "DELETE FROM embeddings WHERE kind = ?1 AND ref_id = ?2",
        params![kind, ref_id],
    )?;
    Ok(())
}

pub(super) fn encode_vec(vec: &[f32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(vec.len() * 4);
    for &v in vec {
        out.extend_from_slice(&v.to_le_bytes());
    }
    out
}

/// Zero-allocation dot product directly over little-endian `f32` bytes stored in SQLite,
/// rejecting truncated blobs and any non-finite component (`NaN`/`Inf`).
///
/// Precondition: every element of `query_vec` is finite (enforced by [`embed_query_checked`]).
/// Under IEEE-754 arithmetic, any `NaN` or `±Inf` in `blob` produces `NaN` or `±Inf` when
/// multiplied by any finite `q` (including `0.0 * ±Inf = NaN`), and adding finite numbers or
/// opposite infinities can never restore finiteness, so checking `sum.is_finite()` at the end is
/// mathematically equivalent to per-element checks while allowing SIMD vectorization.
fn dot_le_f32(query_vec: &[f32], blob: &[u8]) -> Option<f32> {
    if blob.len() != query_vec.len().checked_mul(4)? {
        return None;
    }
    let mut sum = 0.0f32;
    for (&q, chunk) in query_vec.iter().zip(blob.chunks_exact(4)) {
        let v = f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
        sum += q * v;
    }
    sum.is_finite().then_some(sum)
}

/// Zero-allocation comparison between `Sha256::digest(bytes)` and a 64-char lowercase hex string.
fn sha256_matches_hex(bytes: &[u8], expected_hex: &str) -> bool {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    if expected_hex.len() != 64 {
        return false;
    }
    let digest = Sha256::digest(bytes);
    let hex = expected_hex.as_bytes();
    for (i, &b) in digest.iter().enumerate() {
        if hex[i * 2] != HEX[(b >> 4) as usize] || hex[i * 2 + 1] != HEX[(b & 0x0f) as usize] {
            return false;
        }
    }
    true
}

fn record_entries_by_ids(conn: &Connection, ids: &[i64]) -> Result<Vec<RecordEntry>> {
    let mut out = Vec::with_capacity(ids.len());
    let mut stmt = conn.prepare(
        "SELECT r.id, concat_ws(' ', p.manufacturer, p.mpn, p.package, r.conditions,
           r.symptom, r.cause, r.measurement, nullif(r.voltage, '—'), nullif(r.load, '—'),
           nullif(r.temperature, '—'))
         FROM records r JOIN parts p ON p.id = r.part_id
         WHERE r.id = ?1 AND r.revoked_at_ms IS NULL",
    )?;
    for &id in ids {
        let mut rows = stmt.query([id])?;
        if let Some(row) = rows.next()? {
            let text: String = row.get(1)?;
            let text_sha256 = sha256_hex(text.as_bytes());
            out.push(RecordEntry {
                record_id: row.get(0)?,
                text,
                text_sha256,
            });
        }
    }
    Ok(out)
}

fn preference_entries_by_ids(conn: &Connection, ids: &[i64]) -> Result<Vec<PreferenceEntry>> {
    let mut out = Vec::with_capacity(ids.len());
    let mut stmt =
        conn.prepare("SELECT id, concat_ws(' ', statement, quote) FROM preferences WHERE id = ?1")?;
    for &id in ids {
        let mut rows = stmt.query([id])?;
        if let Some(row) = rows.next()? {
            let text: String = row.get(1)?;
            let text_sha256 = sha256_hex(text.as_bytes());
            out.push(PreferenceEntry {
                id: row.get(0)?,
                text,
                text_sha256,
            });
        }
    }
    Ok(out)
}

/// Fast O(log N) check on `embeddings_model_idx` for vectors from any previous model; only when
/// stale rows exist does it execute a `DELETE` so steady-state queries pay near-zero overhead.
fn purge_stale_model_embeddings(conn: &Connection, identity: &ModelIdentity) -> Result<bool> {
    let has_other_model: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM embeddings WHERE model_sha256 < ?1 LIMIT 1)
             OR EXISTS(SELECT 1 FROM embeddings WHERE model_sha256 > ?1 LIMIT 1)",
        [&identity.sha256],
        |r| r.get(0),
    )?;
    if !has_other_model {
        return Ok(false);
    }
    let deleted = conn.execute(
        "DELETE FROM embeddings WHERE model_sha256 <> ?1 OR dim <> ?2",
        params![identity.sha256, identity.dim as i64],
    )?;
    Ok(deleted > 0)
}

/// Embed newly inserted records/preferences within `budget` right after a write commits.
/// Returns `true` if any embeddings were written to `conn`.
pub(super) fn embed_new_entries(
    conn: &mut Connection,
    embedder: &dyn TextEmbedder,
    record_ids: &[i64],
    preference_ids: &[i64],
    budget: BackfillBudget,
) -> Result<bool> {
    if budget.max_items == 0 || (record_ids.is_empty() && preference_ids.is_empty()) {
        return Ok(false);
    }
    let identity = embedder.identity();
    let records = record_entries_by_ids(conn, record_ids)?;
    let prefs = preference_entries_by_ids(conn, preference_ids)?;
    let started = Instant::now();
    let mut pending: Vec<(&str, i64, String, Vec<u8>)> = Vec::new();

    for rec in &records {
        if pending.len() >= budget.max_items
            || (!pending.is_empty() && started.elapsed() >= budget.max_duration)
        {
            break;
        }
        let vec = embed_passage_checked(embedder, &rec.text, identity.dim)?;
        pending.push((
            "record",
            rec.record_id,
            rec.text_sha256.clone(),
            encode_vec(&vec),
        ));
    }
    for pref in &prefs {
        if pending.len() >= budget.max_items
            || (!pending.is_empty() && started.elapsed() >= budget.max_duration)
        {
            break;
        }
        let vec = embed_passage_checked(embedder, &pref.text, identity.dim)?;
        pending.push((
            "preference",
            pref.id,
            pref.text_sha256.clone(),
            encode_vec(&vec),
        ));
    }
    if pending.is_empty() {
        return Ok(false);
    }
    upsert_embeddings(conn, identity, &pending)?;
    Ok(true)
}

/// Perform bounded incremental backfill and streaming single-pass cosine recall for a text query.
pub(super) fn recall(
    conn: &mut Connection,
    embedder: &dyn TextEmbedder,
    query_text: &str,
    project: &str,
    all_projects: bool,
    budget: BackfillBudget,
) -> Result<RecallOutput> {
    let identity = embedder.identity();
    let expected_bytes = (identity.dim * 4) as i64;

    let live_records: i64 = conn.query_row(
        "SELECT count(*) FROM records WHERE revoked_at_ms IS NULL",
        [],
        |r| r.get(0),
    )?;
    let visible_prefs: i64 = if all_projects {
        conn.query_row("SELECT count(*) FROM preferences", [], |r| r.get(0))?
    } else {
        conn.query_row(
            "SELECT count(*) FROM preferences WHERE project IS NULL OR project = ?1",
            [project],
            |r| r.get(0),
        )?
    };
    let total = (live_records + visible_prefs) as usize;
    if total == 0 {
        let purged = if budget.max_items > 0 {
            purge_stale_model_embeddings(conn, identity)?
        } else {
            false
        };
        return Ok(RecallOutput {
            near_parts: Vec::new(),
            near_preferences: Vec::new(),
            covered: 0,
            total: 0,
            wrote_embeddings: purged,
            model_sha256: identity.sha256.clone(),
        });
    }

    // Embed the query FIRST so a failing query embedder never wastes passage inference or mutates
    // the database.
    let query_vec = embed_query_checked(embedder, query_text, identity.dim)?;

    let purged_stale = if budget.max_items > 0 {
        purge_stale_model_embeddings(conn, identity)?
    } else {
        false
    };

    // Single-pass streaming scan over live records with zero-copy blob scoring; only records
    // actually missing a valid cached vector (up to `budget.max_items`) allocate text for backfill.
    let mut best_parts: HashMap<i64, f32> = HashMap::new();
    let mut covered_records = 0usize;
    let mut records_to_backfill: Vec<(i64, i64, String)> = Vec::new();
    {
        let mut stmt = conn.prepare(
            "SELECT r.id, r.part_id, e.text_sha256, e.vec,
               concat_ws(' ', p.manufacturer, p.mpn, p.package, r.conditions,
                 r.symptom, r.cause, r.measurement, nullif(r.voltage, '—'),
                 nullif(r.load, '—'), nullif(r.temperature, '—'))
             FROM records r
             JOIN parts p ON p.id = r.part_id
             LEFT JOIN embeddings e
               ON e.kind = 'record' AND e.ref_id = r.id
              AND e.model_sha256 = ?1 AND e.dim = ?2 AND length(e.vec) = ?3
             WHERE r.revoked_at_ms IS NULL
             ORDER BY r.id DESC",
        )?;
        let mut rows = stmt.query(params![
            identity.sha256,
            identity.dim as i64,
            expected_bytes
        ])?;
        while let Some(row) = rows.next()? {
            let record_id: i64 = row.get(0)?;
            let part_id: i64 = row.get(1)?;
            let text = row.get_ref(4)?.as_str()?;
            let sim = match (
                row.get_ref(2)?.as_str_or_null()?,
                row.get_ref(3)?.as_blob_or_null()?,
            ) {
                (Some(cached_sha), Some(blob))
                    if sha256_matches_hex(text.as_bytes(), cached_sha) =>
                {
                    dot_le_f32(&query_vec, blob)
                }
                _ => None,
            };
            if let Some(sim) = sim {
                covered_records += 1;
                let slot = best_parts.entry(part_id).or_insert(sim);
                *slot = slot.max(sim);
            } else if records_to_backfill.len() < budget.max_items {
                records_to_backfill.push((record_id, part_id, text.to_owned()));
            }
        }
    }

    let pref_backfill_cap = budget.max_items.saturating_sub(records_to_backfill.len());
    let mut ranked_prefs: Vec<(i64, f32)> = Vec::new();
    let mut covered_prefs = 0usize;
    let mut prefs_to_backfill: Vec<(i64, String)> = Vec::new();
    {
        let mut stmt = if all_projects {
            conn.prepare(
                "SELECT p.id, e.text_sha256, e.vec, concat_ws(' ', p.statement, p.quote)
                 FROM preferences p
                 LEFT JOIN embeddings e
                   ON e.kind = 'preference' AND e.ref_id = p.id
                  AND e.model_sha256 = ?1 AND e.dim = ?2 AND length(e.vec) = ?3
                 ORDER BY p.id DESC",
            )?
        } else {
            conn.prepare(
                "SELECT p.id, e.text_sha256, e.vec, concat_ws(' ', p.statement, p.quote)
                 FROM preferences p
                 LEFT JOIN embeddings e
                   ON e.kind = 'preference' AND e.ref_id = p.id
                  AND e.model_sha256 = ?1 AND e.dim = ?2 AND length(e.vec) = ?3
                 WHERE p.project IS NULL OR p.project = ?4
                 ORDER BY p.id DESC",
            )?
        };
        let mut rows = if all_projects {
            stmt.query(params![
                identity.sha256,
                identity.dim as i64,
                expected_bytes
            ])?
        } else {
            stmt.query(params![
                identity.sha256,
                identity.dim as i64,
                expected_bytes,
                project
            ])?
        };
        while let Some(row) = rows.next()? {
            let pref_id: i64 = row.get(0)?;
            let text = row.get_ref(3)?.as_str()?;
            let sim = match (
                row.get_ref(1)?.as_str_or_null()?,
                row.get_ref(2)?.as_blob_or_null()?,
            ) {
                (Some(cached_sha), Some(blob))
                    if sha256_matches_hex(text.as_bytes(), cached_sha) =>
                {
                    dot_le_f32(&query_vec, blob)
                }
                _ => None,
            };
            if let Some(sim) = sim {
                covered_prefs += 1;
                ranked_prefs.push((pref_id, sim));
            } else if prefs_to_backfill.len() < pref_backfill_cap {
                prefs_to_backfill.push((pref_id, text.to_owned()));
            }
        }
    }

    // Backfill only the bounded missing items (newest records first, then preferences).
    let started = Instant::now();
    let mut pending: Vec<(&str, i64, String, Vec<u8>)> = Vec::new();
    for (record_id, part_id, text) in &records_to_backfill {
        if pending.len() >= budget.max_items
            || (!pending.is_empty() && started.elapsed() >= budget.max_duration)
        {
            break;
        }
        let vec = embed_passage_checked(embedder, text, identity.dim)?;
        let sim = dot(&query_vec, &vec);
        covered_records += 1;
        let slot = best_parts.entry(*part_id).or_insert(sim);
        *slot = slot.max(sim);
        pending.push((
            "record",
            *record_id,
            sha256_hex(text.as_bytes()),
            encode_vec(&vec),
        ));
    }
    for (pref_id, text) in &prefs_to_backfill {
        if pending.len() >= budget.max_items
            || (!pending.is_empty() && started.elapsed() >= budget.max_duration)
        {
            break;
        }
        let vec = embed_passage_checked(embedder, text, identity.dim)?;
        let sim = dot(&query_vec, &vec);
        covered_prefs += 1;
        ranked_prefs.push((*pref_id, sim));
        pending.push((
            "preference",
            *pref_id,
            sha256_hex(text.as_bytes()),
            encode_vec(&vec),
        ));
    }

    let wrote_embeddings = if !pending.is_empty() {
        upsert_embeddings(conn, identity, &pending)?;
        true
    } else {
        purged_stale
    };

    let mut ranked_parts: Vec<(i64, f32)> = best_parts.into_iter().collect();
    ranked_parts.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| b.0.cmp(&a.0)));
    let near_parts = ranked_parts
        .into_iter()
        .take(NEAREST)
        .map(|(id, _)| id)
        .collect();

    ranked_prefs.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| b.0.cmp(&a.0)));
    let near_preferences = ranked_prefs
        .into_iter()
        .take(NEAREST)
        .map(|(id, _)| id)
        .collect();

    Ok(RecallOutput {
        near_parts,
        near_preferences,
        covered: covered_records + covered_prefs,
        total,
        wrote_embeddings,
        model_sha256: identity.sha256.clone(),
    })
}

/// Keep every candidate already matched by words, plus at most [`MEANING_ONLY`] semantic-only hits.
pub(super) fn capped(mut nearest: Vec<i64>, by_words: &HashSet<i64>) -> Vec<i64> {
    let mut room = MEANING_ONLY;
    nearest.retain(|id| {
        by_words.contains(id) || {
            let fits = room > 0;
            room = room.saturating_sub(1);
            fits
        }
    });
    nearest
}

fn dot(a: &[f32], b: &[f32]) -> f32 {
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}

fn embed_query_checked(embedder: &dyn TextEmbedder, text: &str, dim: usize) -> Result<Vec<f32>> {
    let vec = embedder.embed_query(text)?;
    ensure!(
        vec.len() == dim && vec.iter().all(|v| v.is_finite()),
        "query embedding shape or values invalid (got len {}, expected {dim})",
        vec.len()
    );
    Ok(vec)
}

fn embed_passage_checked(embedder: &dyn TextEmbedder, text: &str, dim: usize) -> Result<Vec<f32>> {
    let vec = embedder.embed_passage(text)?;
    ensure!(
        vec.len() == dim && vec.iter().all(|v| v.is_finite()),
        "passage embedding shape or values invalid (got len {}, expected {dim})",
        vec.len()
    );
    Ok(vec)
}

fn upsert_embeddings(
    conn: &mut Connection,
    identity: &ModelIdentity,
    rows: &[(&str, i64, String, Vec<u8>)],
) -> Result<()> {
    let now = now_ms();
    let tx = conn.transaction()?;
    {
        let mut stmt = tx.prepare(
            "INSERT OR REPLACE INTO embeddings
               (kind, ref_id, model_sha256, dim, text_sha256, vec, updated_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        )?;
        for (kind, ref_id, text_sha256, blob) in rows {
            stmt.execute(params![
                kind,
                ref_id,
                identity.sha256,
                identity.dim as i64,
                text_sha256,
                blob,
                now
            ])?;
        }
    }
    tx.commit()?;
    Ok(())
}
