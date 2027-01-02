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

pub(super) struct RecordEntry {
    pub(super) record_id: i64,
    pub(super) part_id: i64,
    pub(super) text: String,
    pub(super) text_sha256: String,
}

pub(super) struct PreferenceEntry {
    pub(super) id: i64,
    pub(super) text: String,
    pub(super) text_sha256: String,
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

pub(super) fn decode_vec(blob: &[u8], expected_dim: usize) -> Option<Vec<f32>> {
    if blob.len() != expected_dim.checked_mul(4)? {
        return None;
    }
    let mut out = Vec::with_capacity(expected_dim);
    for chunk in blob.chunks_exact(4) {
        let v = f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
        if !v.is_finite() {
            return None;
        }
        out.push(v);
    }
    Some(out)
}

fn live_record_entries(conn: &Connection) -> Result<Vec<RecordEntry>> {
    let mut stmt = conn.prepare(
        "SELECT r.id, r.part_id, concat_ws(' ', p.manufacturer, p.mpn, p.package, r.conditions,
           r.symptom, r.cause, r.measurement, nullif(r.voltage, '—'), nullif(r.load, '—'),
           nullif(r.temperature, '—'))
         FROM records r JOIN parts p ON p.id = r.part_id
         WHERE r.revoked_at_ms IS NULL
         ORDER BY r.id DESC",
    )?;
    let rows = stmt
        .query_map([], |row| {
            let record_id: i64 = row.get(0)?;
            let part_id: i64 = row.get(1)?;
            let text: String = row.get(2)?;
            let text_sha256 = sha256_hex(text.as_bytes());
            Ok(RecordEntry {
                record_id,
                part_id,
                text,
                text_sha256,
            })
        })?
        .collect::<rusqlite::Result<_>>()?;
    Ok(rows)
}

fn record_entries_by_ids(conn: &Connection, ids: &[i64]) -> Result<Vec<RecordEntry>> {
    let mut out = Vec::with_capacity(ids.len());
    let mut stmt = conn.prepare(
        "SELECT r.id, r.part_id, concat_ws(' ', p.manufacturer, p.mpn, p.package, r.conditions,
           r.symptom, r.cause, r.measurement, nullif(r.voltage, '—'), nullif(r.load, '—'),
           nullif(r.temperature, '—'))
         FROM records r JOIN parts p ON p.id = r.part_id
         WHERE r.id = ?1 AND r.revoked_at_ms IS NULL",
    )?;
    for &id in ids {
        let mut rows = stmt.query([id])?;
        if let Some(row) = rows.next()? {
            let text: String = row.get(2)?;
            let text_sha256 = sha256_hex(text.as_bytes());
            out.push(RecordEntry {
                record_id: row.get(0)?,
                part_id: row.get(1)?,
                text,
                text_sha256,
            });
        }
    }
    Ok(out)
}

fn visible_preference_entries(
    conn: &Connection,
    project: &str,
    all_projects: bool,
) -> Result<Vec<PreferenceEntry>> {
    let mut stmt = conn.prepare(
        "SELECT id, concat_ws(' ', statement, quote), project
         FROM preferences
         ORDER BY id DESC",
    )?;
    let mut out = Vec::new();
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        let proj: Option<String> = row.get(2)?;
        if !all_projects && proj.as_deref().is_some_and(|p| p != project) {
            continue;
        }
        let text: String = row.get(1)?;
        let text_sha256 = sha256_hex(text.as_bytes());
        out.push(PreferenceEntry {
            id: row.get(0)?,
            text,
            text_sha256,
        });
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

/// Load only vectors that match `(kind, model_sha256, dim)` and decode cleanly as finite `f32`s.
fn load_cached_vectors(
    conn: &Connection,
    kind: &str,
    identity: &ModelIdentity,
) -> Result<HashMap<i64, (String, Vec<f32>)>> {
    let expected_bytes = (identity.dim * 4) as i64;
    let mut stmt = conn.prepare(
        "SELECT ref_id, text_sha256, vec
         FROM embeddings
         WHERE kind = ?1 AND model_sha256 = ?2 AND dim = ?3 AND length(vec) = ?4",
    )?;
    let mut map = HashMap::new();
    let mut rows = stmt.query(params![
        kind,
        identity.sha256,
        identity.dim as i64,
        expected_bytes
    ])?;
    while let Some(row) = rows.next()? {
        let ref_id: i64 = row.get(0)?;
        let text_sha256: String = row.get(1)?;
        let blob: Vec<u8> = row.get(2)?;
        if let Some(vec) = decode_vec(&blob, identity.dim) {
            map.insert(ref_id, (text_sha256, vec));
        }
    }
    Ok(map)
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

/// Perform bounded incremental backfill and semantic cosine recall for a text query.
pub(super) fn recall(
    conn: &mut Connection,
    embedder: &dyn TextEmbedder,
    query_text: &str,
    project: &str,
    all_projects: bool,
    budget: BackfillBudget,
) -> Result<RecallOutput> {
    let identity = embedder.identity();
    let records = live_record_entries(conn)?;
    let prefs = visible_preference_entries(conn, project, all_projects)?;

    let mut rec_vecs = load_cached_vectors(conn, "record", identity)?;
    let mut pref_vecs = load_cached_vectors(conn, "preference", identity)?;

    let started = Instant::now();
    let mut pending: Vec<(&str, i64, String, Vec<u8>)> = Vec::new();

    // Backfill missing or stale vectors within budget (newest entries first).
    if budget.max_items > 0 {
        for rec in &records {
            if rec_vecs
                .get(&rec.record_id)
                .is_some_and(|(sha, _)| *sha == rec.text_sha256)
            {
                continue;
            }
            if pending.len() >= budget.max_items
                || (!pending.is_empty() && started.elapsed() >= budget.max_duration)
            {
                break;
            }
            let vec = embed_passage_checked(embedder, &rec.text, identity.dim)?;
            let blob = encode_vec(&vec);
            rec_vecs.insert(rec.record_id, (rec.text_sha256.clone(), vec));
            pending.push(("record", rec.record_id, rec.text_sha256.clone(), blob));
        }
        for pref in &prefs {
            if pref_vecs
                .get(&pref.id)
                .is_some_and(|(sha, _)| *sha == pref.text_sha256)
            {
                continue;
            }
            if pending.len() >= budget.max_items
                || (!pending.is_empty() && started.elapsed() >= budget.max_duration)
            {
                break;
            }
            let vec = embed_passage_checked(embedder, &pref.text, identity.dim)?;
            let blob = encode_vec(&vec);
            pref_vecs.insert(pref.id, (pref.text_sha256.clone(), vec));
            pending.push(("preference", pref.id, pref.text_sha256.clone(), blob));
        }
    }

    let wrote_embeddings = if pending.is_empty() {
        false
    } else {
        upsert_embeddings(conn, identity, &pending)?;
        true
    };

    let query_vec = embed_query_checked(embedder, query_text, identity.dim)?;

    // Score each part by its highest-similarity live record (matching `docs/经验库.md`).
    let mut best_parts: HashMap<i64, f32> = HashMap::new();
    let mut covered_records = 0usize;
    for rec in &records {
        let Some((sha, vec)) = rec_vecs.get(&rec.record_id) else {
            continue;
        };
        if *sha != rec.text_sha256 {
            continue;
        }
        covered_records += 1;
        let sim = dot(&query_vec, vec);
        let slot = best_parts.entry(rec.part_id).or_insert(sim);
        *slot = slot.max(sim);
    }
    let mut ranked_parts: Vec<(i64, f32)> = best_parts.into_iter().collect();
    ranked_parts.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| b.0.cmp(&a.0)));
    let near_parts = ranked_parts
        .into_iter()
        .take(NEAREST)
        .map(|(id, _)| id)
        .collect();

    let mut ranked_prefs: Vec<(i64, f32)> = Vec::new();
    let mut covered_prefs = 0usize;
    for pref in &prefs {
        let Some((sha, vec)) = pref_vecs.get(&pref.id) else {
            continue;
        };
        if *sha != pref.text_sha256 {
            continue;
        }
        covered_prefs += 1;
        ranked_prefs.push((pref.id, dot(&query_vec, vec)));
    }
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
        total: records.len() + prefs.len(),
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
