//! The local experience library (#371): parts proven on real boards and preferences the user
//! stated, shared by every project of this machine. Design and schema: `docs/经验库.md`.
//!
//! The rules live in the database (CHECK constraints, unique indexes, triggers), so no caller can
//! grant a level without its evidence, edit evidence afterwards or delete a part record.
//! Every write is planned (text for the person plus a digest) and then committed against that
//! digest; `tools` puts the human confirmation between the two.
//!
//! The database is worked on in memory and its file replaced whole, by renaming: what is in the
//! folder is always a complete library. The host lets one call at a time into the folder, but not
//! while the person is being asked.

mod entry;
mod pack;
mod schema;
mod search;
pub(crate) mod semantic;
mod values;

use crate::embed::TextEmbedder;
use crate::prompt::{ConfirmationPrompt, RECHECK_NOTE, display_path, escape_for_prompt};
pub use entry::{
    BoardEvidence, DatasheetEvidence, Entries, MeasurementEvidence, PartEntry, PreferenceEntry,
    ProblemEvidence, Query, Revocation, Scope,
};
use entry::{
    MAX_TEXT_CHARS, check_text, evidence_digest, key, level_label, part_keys, part_lines,
    validate_entries,
};
pub use pack::PACK_ID;
use schema::{MIGRATIONS, dump, migrate, user_version};
use search::{count_exact_hits, fuse_ranks, index, index_body, log_miss, prepare_query, unindex};
pub use semantic::{BackfillBudget, SemanticInput};
use semantic::{SEMANTIC_NOTE, capped, delete_embedding, embed_new_entries};
use values::compare_conditions;

use anyhow::{Context, Result, anyhow, bail, ensure};
use nexteda_plugin_sdk::canonical_sha256;
use rusqlite::{Connection, MAIN_DB, OptionalExtension, Transaction, params};
use serde_json::{Map, Value, json};
use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;
use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// A whole board is confirmed at once, and every entry is shown to the person.
pub const MAX_ENTRIES: usize = 100;
pub const DEFAULT_QUERY_LIMIT: usize = 10;
pub const MAX_QUERY_LIMIT: usize = 50;

const EVIDENCE_COLUMNS: [(&str, &str); 12] = [
    ("datasheet_document", "datasheetDocument"),
    ("datasheet_pages", "datasheetPages"),
    ("board_version", "boardVersion"),
    ("samples", "samples"),
    ("measurement", "measurement"),
    ("voltage", "voltage"),
    ("load", "load"),
    ("temperature", "temperature"),
    ("symptom", "symptom"),
    ("cause", "cause"),
    ("project", "project"),
    ("revoked_reason", "revokedReason"),
];

/// The library of one user, as seen from one project.
pub struct ExperienceStore {
    dir: PathBuf,
    project: String,
}

impl ExperienceStore {
    /// `dir` is the folder that the host keeps for the plugin; `project` is the canonical project
    /// root as the host writes it, by which the preferences of one project are kept apart.
    pub fn new(dir: &Path, project: &str) -> Self {
        Self {
            dir: dir.to_path_buf(),
            project: project.to_owned(),
        }
    }

    pub fn exports_dir(&self) -> PathBuf {
        self.dir.join("exports")
    }

    pub fn db_path(&self) -> PathBuf {
        self.dir.join("experience.db")
    }

    /// Written once the library exists, so a deleted or emptied file is reported, not recreated.
    fn marker_path(&self) -> PathBuf {
        self.dir.join("experience.created")
    }

    /// True when no library has been created yet (neither `experience.db` nor its marker exists).
    pub fn is_empty(&self) -> bool {
        !self.db_path().exists() && !self.marker_path().exists()
    }

    /// A copy in memory, empty for a library that does not exist yet. Every failure names the file
    /// and leaves it untouched: the library is never rebuilt.
    fn open(&self) -> Result<Connection> {
        let path = self.db_path();
        let existed = self.marker_path().exists();
        ensure!(
            !existed || path.exists(),
            self.missing_message("is missing")
        );
        let opened = (|| -> Result<Connection> {
            let bytes = if path.exists() {
                fs::read(&path)?
            } else {
                Vec::new()
            };
            let mut conn = Connection::open_in_memory()?;
            if !bytes.is_empty() {
                conn.deserialize_read_exact(MAIN_DB, &bytes[..], bytes.len(), false)?;
            }
            conn.pragma_update(None, "foreign_keys", true)?;
            // Reads every page.
            let health: String = conn.query_row("PRAGMA quick_check(1)", [], |r| r.get(0))?;
            ensure!(health == "ok", "integrity check failed: {health}");
            ensure!(
                !existed || user_version(&conn)? > 0,
                "{}",
                self.missing_message("was emptied")
            );
            let upgraded = migrate(&mut conn, MIGRATIONS, |from| {
                let copy = self.dir.join(format!("experience-v{from}-{}.db", now_ms()));
                write_new(&copy, &bytes)
                    .with_context(|| format!("back up to {} before upgrading", copy.display()))
            })?;
            if upgraded && !bytes.is_empty() {
                self.save(&mut conn)?;
            }
            Ok(conn)
        })();
        opened.with_context(|| {
            format!(
                "experience library {} cannot be used and was left untouched (backups made by export are in {})",
                path.display(),
                self.exports_dir().display()
            )
        })
    }

    /// Puts what is in memory in place of the file: all of it, or nothing.
    fn save(&self, conn: &mut Connection) -> Result<()> {
        fs::create_dir_all(&self.dir).with_context(|| format!("create {}", self.dir.display()))?;
        let part = self.dir.join("experience.db.part");
        // What a killed call left behind.
        let _ = fs::remove_file(&part);
        write_new(&part, &conn.serialize(MAIN_DB)?)
            .and_then(|()| Ok(fs::rename(&part, self.db_path())?))
            .with_context(|| format!("not written: {}", self.db_path().display()))?;
        if !self.marker_path().exists() {
            fs::write(self.marker_path(), b"")?;
        }
        Ok(())
    }

    fn missing_message(&self, what: &str) -> String {
        format!(
            "the experience library {} {what}; it is not recreated over lost data. Restore a copy from {}, or delete {} to start a new one",
            self.db_path().display(),
            self.exports_dir().display(),
            self.marker_path().display()
        )
    }

    /// Search (or list, without a query). Never creates the library; an empty result for a query
    /// is logged locally so a later decision about semantic search has real misses to look at.
    pub fn query(&self, query: &Query) -> Result<Value> {
        self.query_with_semantic(query, SemanticInput::Absent)
    }

    /// Search with optional local semantic retrieval and bounded incremental backfill (#620).
    /// When `semantic` is [`SemanticInput::Absent`] or fails, returns the exact FTS5 + value
    /// normalization results and reports semantic status honestly.
    pub fn query_with_semantic(&self, query: &Query, semantic: SemanticInput<'_>) -> Result<Value> {
        let limit = query.limit.unwrap_or(DEFAULT_QUERY_LIMIT);
        ensure!(
            (1..=MAX_QUERY_LIMIT).contains(&limit),
            "limit must be between 1 and {MAX_QUERY_LIMIT}"
        );
        let text = query
            .query
            .as_deref()
            .map(str::trim)
            .filter(|q| !q.is_empty());
        if !self.db_path().exists() && !self.marker_path().exists() {
            return Ok(json!({ "parts": [], "preferences": [], "note": "the library is empty" }));
        }
        let mut conn = self.open()?;
        let mut dirty = false;
        let mut near_parts: Option<Vec<i64>> = None;
        let mut near_preferences: Option<Vec<i64>> = None;
        let mut semantic_status: Option<Value> = None;

        if let Some(qtext) = text {
            match semantic {
                SemanticInput::Absent => {
                    semantic_status = Some(json!({
                        "status": "unavailable",
                        "reason": "model pack not installed",
                    }));
                }
                SemanticInput::Failed(reason) => {
                    semantic_status = Some(json!({
                        "status": "failed",
                        "reason": reason,
                    }));
                }
                SemanticInput::Ready { embedder, budget } => {
                    match semantic::recall(
                        &mut conn,
                        embedder,
                        qtext,
                        &self.project,
                        query.all_projects,
                        budget,
                    ) {
                        Ok(out) => {
                            if out.wrote_embeddings {
                                dirty = true;
                            }
                            let status = if out.covered == out.total {
                                "used"
                            } else {
                                "partial"
                            };
                            semantic_status = Some(json!({
                                "status": status,
                                "covered": out.covered,
                                "total": out.total,
                                "modelSha256": out.model_sha256,
                            }));
                            near_parts = Some(out.near_parts);
                            near_preferences = Some(out.near_preferences);
                        }
                        Err(err) => {
                            semantic_status = Some(json!({
                                "status": "failed",
                                "reason": format!("{err:#}"),
                            }));
                        }
                    }
                }
            }
        }

        let (parts, more_parts, parts_had_words, parts_returned_words) =
            self.find_parts(&conn, text, near_parts, limit, query.include_revoked)?;
        let (preferences, more_preferences, prefs_had_words, prefs_returned_words) =
            self.find_preferences(&conn, text, near_preferences, limit, query.all_projects)?;
        let mut result = json!({ "parts": parts, "preferences": preferences });
        if more_parts || more_preferences {
            result["truncated"] = json!(true);
        }
        if let Some(status) = semantic_status {
            result["semantic"] = status;
        }
        if let Some(text) = text {
            if !parts_had_words && !prefs_had_words {
                log_miss(&conn, text)?;
                dirty = true;
            }
            if !parts_returned_words && !prefs_returned_words {
                if parts.is_empty() && preferences.is_empty() {
                    result["note"] = json!(
                        "nothing matched; try other wording (synonym, part number without suffix) before concluding there is no experience"
                    );
                } else {
                    result["note"] = json!(
                        "only semantic matches found (no exact keyword or value match); verify part numbers and conditions carefully"
                    );
                }
            }
        }
        if dirty {
            // Read-only query must not fail if persisting cached embeddings or miss logs fails
            // (e.g. read-only data directory or temporary disk pressure).
            let _ = self.save(&mut conn);
        }
        Ok(result)
    }

    fn find_parts(
        &self,
        conn: &Connection,
        text: Option<&str>,
        near: Option<Vec<i64>>,
        limit: usize,
        include_revoked: bool,
    ) -> Result<(Vec<Value>, bool, bool, bool)> {
        let mut by_words = HashSet::new();
        let ids: Vec<i64> = match text {
            Some(text) => {
                let mut fts_ranked = Vec::new();
                let mut exact_hits = HashMap::new();
                if let Some(prepared) = prepare_query(text) {
                    // Exclude parts with no live records when `include_revoked` is false so dead
                    // entries never occupy top FTS5 ranks and depress live RRF scores.
                    let sql = if include_revoked {
                        "SELECT search.ref, search.body, p.mpn
                         FROM search JOIN parts p ON p.id = search.ref
                         WHERE search MATCH ?1 AND search.kind = 'part'
                         ORDER BY bm25(search), search.ref DESC"
                    } else {
                        "SELECT search.ref, search.body, p.mpn
                         FROM search JOIN parts p ON p.id = search.ref
                         WHERE search MATCH ?1 AND search.kind = 'part'
                           AND EXISTS (SELECT 1 FROM records r WHERE r.part_id = p.id AND r.revoked_at_ms IS NULL)
                         ORDER BY bm25(search), search.ref DESC"
                    };
                    let rows: Vec<(i64, String, String)> = conn
                        .prepare(sql)?
                        .query_map(params![prepared.expression], |row| {
                            Ok((row.get(0)?, row.get(1)?, row.get(2)?))
                        })?
                        .collect::<rusqlite::Result<_>>()?;
                    if !rows.is_empty() {
                        let mut channel_hits: HashMap<i64, usize> = HashMap::new();
                        if !prepared.model_tokens.is_empty() {
                            let mut stmt =
                                conn.prepare("SELECT part_id FROM channels WHERE code = ?1")?;
                            for tok in &prepared.model_tokens {
                                let code = tok.to_ascii_uppercase();
                                for part_id in stmt.query_map([code], |r| r.get::<_, i64>(0))? {
                                    *channel_hits.entry(part_id?).or_default() += 1;
                                }
                            }
                        }
                        fts_ranked.reserve(rows.len());
                        exact_hits.reserve(rows.len());
                        for (id, body, mpn) in rows {
                            fts_ranked.push(id);
                            let hits = count_exact_hits(
                                &prepared,
                                &body,
                                &mpn,
                                channel_hits.get(&id).copied().unwrap_or(0),
                            );
                            if hits > 0 {
                                exact_hits.insert(id, hits);
                            }
                        }
                    }
                }
                by_words.extend(fts_ranked.iter().copied());
                let capped_near = near.map(|n| capped(n, &by_words));
                if fts_ranked.is_empty() && capped_near.as_ref().is_none_or(Vec::is_empty) {
                    return Ok((Vec::new(), false, false, false));
                }
                fuse_ranks(&fts_ranked, &exact_hits, capped_near.as_deref())
            }
            None => conn
                .prepare("SELECT ref FROM search WHERE kind = 'part' ORDER BY ref DESC")?
                .query_map([], |row| row.get(0))?
                .collect::<rusqlite::Result<_>>()?,
        };
        let had_word_match = !by_words.is_empty();
        let mut found = Vec::new();
        let mut any_returned_by_words = false;
        for id in ids {
            if let Some(mut item) = part_json(conn, id, include_revoked, text)? {
                if found.len() == limit {
                    return Ok((found, true, had_word_match, any_returned_by_words));
                }
                if text.is_some() {
                    if by_words.contains(&id) {
                        any_returned_by_words = true;
                    } else {
                        item["matchKind"] = json!("semantic");
                        item["semanticNote"] = json!(SEMANTIC_NOTE);
                    }
                }
                found.push(item);
            }
        }
        Ok((found, false, had_word_match, any_returned_by_words))
    }

    fn find_preferences(
        &self,
        conn: &Connection,
        text: Option<&str>,
        near: Option<Vec<i64>>,
        limit: usize,
        all_projects: bool,
    ) -> Result<(Vec<Value>, bool, bool, bool)> {
        let mut by_words = HashSet::new();
        let ids: Vec<i64> = match text {
            Some(text) => {
                let ranked: Vec<i64> = if let Some(prepared) = prepare_query(text) {
                    // Exclude other projects' private preferences when `all_projects` is false so
                    // hidden rows never occupy top FTS5 ranks and depress current-project matches.
                    if all_projects {
                        conn.prepare(
                            "SELECT search.ref FROM search
                             JOIN preferences pr ON pr.id = search.ref
                             WHERE search MATCH ?1 AND search.kind = 'preference'
                             ORDER BY bm25(search), search.ref DESC",
                        )?
                        .query_map(params![prepared.expression], |row| row.get(0))?
                        .collect::<rusqlite::Result<_>>()?
                    } else {
                        conn.prepare(
                            "SELECT search.ref FROM search
                             JOIN preferences pr ON pr.id = search.ref
                             WHERE search MATCH ?1 AND search.kind = 'preference'
                               AND (pr.project IS NULL OR pr.project = ?2)
                             ORDER BY bm25(search), search.ref DESC",
                        )?
                        .query_map(params![prepared.expression, self.project], |row| row.get(0))?
                        .collect::<rusqlite::Result<_>>()?
                    }
                } else {
                    Vec::new()
                };
                by_words.extend(ranked.iter().copied());
                let capped_near = near.map(|n| capped(n, &by_words));
                if ranked.is_empty() && capped_near.as_ref().is_none_or(Vec::is_empty) {
                    return Ok((Vec::new(), false, false, false));
                }
                fuse_ranks(&ranked, &HashMap::new(), capped_near.as_deref())
            }
            None => conn
                .prepare("SELECT ref FROM search WHERE kind = 'preference' ORDER BY ref DESC")?
                .query_map([], |row| row.get(0))?
                .collect::<rusqlite::Result<_>>()?,
        };
        let had_word_match = !by_words.is_empty();
        let mut found = Vec::new();
        let mut any_returned_by_words = false;
        for id in ids {
            if let Some(mut item) = self.preference_json(conn, id, all_projects)? {
                if found.len() == limit {
                    return Ok((found, true, had_word_match, any_returned_by_words));
                }
                if text.is_some() {
                    if by_words.contains(&id) {
                        any_returned_by_words = true;
                    } else {
                        item["matchKind"] = json!("semantic");
                        item["semanticNote"] = json!(SEMANTIC_NOTE);
                    }
                }
                found.push(item);
            }
        }
        Ok((found, false, had_word_match, any_returned_by_words))
    }

    fn preference_json(
        &self,
        conn: &Connection,
        id: i64,
        all_projects: bool,
    ) -> Result<Option<Value>> {
        let row = conn
            .query_row(
                "SELECT statement, quote, said_on, scope, project FROM preferences WHERE id = ?1",
                [id],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, Option<String>>(4)?,
                    ))
                },
            )
            .optional()?;
        let Some((statement, quote, date, scope, project)) = row else {
            return Ok(None);
        };
        if !all_projects && project.as_ref().is_some_and(|p| *p != self.project) {
            return Ok(None);
        }
        let mut value = json!({
            "id": id, "statement": statement, "quote": quote, "date": date, "scope": scope,
        });
        if let Some(project) = project {
            value["project"] = json!(project);
        }
        Ok(Some(value))
    }

    /// Text the person approves for new entries, with the digest the write must still match.
    pub fn plan_record(&self, entries: &Entries) -> Result<ConfirmationPrompt> {
        validate_entries(entries)?;
        let conn = self.open()?;
        self.record_prompt(&conn, entries)
    }

    fn record_prompt(&self, conn: &Connection, entries: &Entries) -> Result<ConfirmationPrompt> {
        let mut message = String::new();
        let _ = writeln!(
            message,
            "写入本机经验库。以后所有项目的选型都会参考，请逐条核对是不是事实。"
        );
        let mut number = 0;
        let mut affected = Vec::new();
        for part in &entries.parts {
            number += 1;
            let level = part.level()?;
            if let Some(part_id) = find_part(conn, part)? {
                let live: Option<i64> = conn
                    .query_row(
                        "SELECT id FROM records WHERE part_id = ?1 AND evidence_digest = ?2
                         AND revoked_at_ms IS NULL",
                        params![part_id, evidence_digest(part)?],
                        |r| r.get(0),
                    )
                    .optional()?;
                if let Some(id) = live {
                    bail!(
                        "{}: the same evidence is already recorded as record {id}",
                        part.mpn
                    );
                }
            }
            let lcsc = part
                .lcsc
                .as_deref()
                .map(|c| format!("，购买编号 {}", escape_for_prompt(c)))
                .unwrap_or_default();
            let _ = writeln!(
                message,
                "{number}. 器件 {} {}，封装 {}{lcsc} → 等级：{}",
                escape_for_prompt(&part.manufacturer),
                escape_for_prompt(&part.mpn),
                escape_for_prompt(&part.package),
                level_label(level)
            );
            for (label, value) in part_lines(part) {
                let _ = writeln!(message, "   {label}：{}", escape_for_prompt(&value));
            }
            if level == "problem"
                && let Some(part_id) = find_part(conn, part)?
            {
                let others = live_proofs(conn, part_id)?;
                if !others.is_empty() {
                    let _ = writeln!(
                        message,
                        "   该器件仍然有效的记录：{}。如果这次故障让它们不再成立，请另行作废。",
                        others.join("、")
                    );
                    affected.extend(others);
                }
            }
        }
        let mut replaced = Vec::new();
        for preference in &entries.preferences {
            number += 1;
            let scope = match preference.scope {
                Scope::All => "所有项目",
                Scope::Project => "仅本项目",
            };
            let _ = writeln!(
                message,
                "{number}. 偏好（{scope}）：{}\n   你的原话（{}）：{}",
                escape_for_prompt(&preference.statement),
                escape_for_prompt(&preference.date),
                escape_for_prompt(&preference.quote)
            );
            if let Some(id) = preference.replaces {
                let old = preference_statement(conn, id)?;
                let _ = writeln!(message, "   替换原偏好 {id}：{}", escape_for_prompt(&old));
                replaced.push(old);
            }
        }
        message.push_str(RECHECK_NOTE);
        let digest = canonical_sha256(&json!({
            "operation": "experience_record",
            "project": self.project,
            "parts": entries.parts,
            "preferences": entries.preferences,
            "replaced": replaced,
            "stillValid": affected,
        }))?;
        Ok(ConfirmationPrompt { digest, message })
    }

    /// Write exactly the approved entries, all or nothing.
    pub fn commit_record(&self, entries: &Entries, approved: &str) -> Result<Value> {
        self.commit_record_with_embedder(entries, approved, None, BackfillBudget::write_default())
    }

    /// Write approved entries and opportunistically embed newly added items within `budget`.
    /// Embedding failures never abort or roll back an approved write.
    pub fn commit_record_with_embedder(
        &self,
        entries: &Entries,
        approved: &str,
        embedder: Option<&dyn TextEmbedder>,
        budget: BackfillBudget,
    ) -> Result<Value> {
        self.commit_record_with_lazy_embedder(entries, approved, || embedder, budget)
    }

    /// Write approved entries to disk FIRST, then lazily resolve the optional embedder to compute
    /// vectors for the newly committed entries on a best-effort basis.
    pub(crate) fn commit_record_with_lazy_embedder<'a, F>(
        &self,
        entries: &Entries,
        approved: &str,
        resolve_embedder: F,
        budget: BackfillBudget,
    ) -> Result<Value>
    where
        F: FnOnce() -> Option<&'a dyn TextEmbedder>,
    {
        validate_entries(entries)?;
        let mut conn = self.open()?;
        let (result, record_ids, pref_ids) = self.write_entries(&mut conn, entries, approved)?;
        if let Some(embedder) = resolve_embedder()
            && let Ok(true) = embed_new_entries(&mut conn, embedder, &record_ids, &pref_ids, budget)
        {
            // Best-effort save of cached vectors; the committed records are already safely on disk.
            let _ = self.save(&mut conn);
        }
        Ok(result)
    }

    fn write_entries(
        &self,
        conn: &mut Connection,
        entries: &Entries,
        approved: &str,
    ) -> Result<(Value, Vec<i64>, Vec<i64>)> {
        let tx = conn.transaction()?;
        ensure!(
            self.record_prompt(&tx, entries)?.digest == approved,
            "not written: the library changed since the confirmation; call again"
        );
        let now = now_ms();
        let mut records = Vec::new();
        for part in &entries.parts {
            records.push(insert_record(&tx, part, &self.project, now)?);
        }
        let mut preferences = Vec::new();
        for preference in &entries.preferences {
            if let Some(id) = preference.replaces {
                delete_preference(&tx, id)?;
            }
            let (scope, project) = match preference.scope {
                Scope::All => ("all", None),
                Scope::Project => ("project", Some(self.project.as_str())),
            };
            tx.execute(
                "INSERT INTO preferences (statement, quote, said_on, scope, project, created_at_ms)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![
                    preference.statement,
                    preference.quote,
                    preference.date,
                    scope,
                    project,
                    now
                ],
            )?;
            let id = tx.last_insert_rowid();
            index(
                &tx,
                "preference",
                id,
                &format!("{} {}", preference.statement, preference.quote),
            )?;
            preferences.push(id);
        }
        tx.commit()?;
        self.save(conn)?;
        Ok((
            json!({ "recordIds": &records, "preferenceIds": &preferences }),
            records,
            preferences,
        ))
    }

    pub fn plan_revoke(&self, revocation: &Revocation) -> Result<ConfirmationPrompt> {
        let conn = self.open()?;
        revoke_prompt(&conn, revocation)
    }

    pub fn commit_revoke(&self, revocation: &Revocation, approved: &str) -> Result<Value> {
        let mut conn = self.open()?;
        let tx = conn.transaction()?;
        ensure!(
            revoke_prompt(&tx, revocation)?.digest == approved,
            "not written: the library changed since the confirmation; call again"
        );
        let now = now_ms();
        for id in &revocation.record_ids {
            tx.execute(
                "UPDATE records SET revoked_at_ms = ?2, revoked_reason = ?3 WHERE id = ?1",
                params![id, now, revocation.reason],
            )?;
            delete_embedding(&tx, "record", *id)?;
        }
        for id in &revocation.preference_ids {
            delete_preference(&tx, *id)?;
        }
        tx.commit()?;
        self.save(&mut conn)?;
        Ok(json!({
            "revokedRecordIds": revocation.record_ids,
            "deletedPreferenceIds": revocation.preference_ids,
        }))
    }

    /// A copy of the database plus the same content as readable JSON, both inside the library's own
    /// directory: the caller never chooses a path.
    pub fn export(&self) -> Result<Value> {
        ensure!(
            self.db_path().exists() || self.marker_path().exists(),
            "the library is empty; nothing to export"
        );
        let mut conn = self.open()?;
        let exports = self.exports_dir();
        fs::create_dir_all(&exports)?;
        let stem = format!("experience-{}", now_ms());
        let db = exports.join(format!("{stem}.db"));
        let json_path = exports.join(format!("{stem}.json"));
        let written = write_new(&db, &conn.serialize(MAIN_DB)?)
            .and_then(|()| write_new(&json_path, &serde_json::to_vec_pretty(&dump(&conn)?)?));
        if let Err(err) = written {
            // Half a backup must not look like one.
            let _ = fs::remove_file(&db);
            let _ = fs::remove_file(&json_path);
            return Err(err.context(format!("export to {}", exports.display())));
        }
        Ok(json!({
            "database": display_path(&db),
            "json": display_path(&json_path),
        }))
    }
}

/// A file that is not there yet, on the disk when this returns.
fn write_new(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut file = fs::File::create_new(path)?;
    file.write_all(bytes)?;
    Ok(file.sync_all()?)
}

fn find_part(conn: &Connection, part: &PartEntry) -> Result<Option<i64>> {
    let [manufacturer, mpn, package] = part_keys(part);
    Ok(conn
        .query_row(
            "SELECT id FROM parts WHERE manufacturer_key = ?1 AND mpn_key = ?2 AND package_key = ?3",
            params![manufacturer, mpn, package],
            |r| r.get(0),
        )
        .optional()?)
}

fn live_proofs(conn: &Connection, part_id: i64) -> Result<Vec<String>> {
    Ok(conn
        .prepare(
            "SELECT id, level FROM records
             WHERE part_id = ?1 AND revoked_at_ms IS NULL AND level <> 'problem' ORDER BY id",
        )?
        .query_map([part_id], |r| {
            Ok(format!(
                "{}（{}）",
                r.get::<_, i64>(0)?,
                level_label(&r.get::<_, String>(1)?)
            ))
        })?
        .collect::<rusqlite::Result<_>>()?)
}

fn insert_record(tx: &Transaction, part: &PartEntry, project: &str, now: i64) -> Result<i64> {
    let part_id = match find_part(tx, part)? {
        Some(id) => id,
        None => {
            let [manufacturer_key, mpn_key, package_key] = part_keys(part);
            tx.execute(
                "INSERT INTO parts (manufacturer, mpn, package, manufacturer_key, mpn_key, package_key)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![
                    part.manufacturer.trim(),
                    part.mpn.trim(),
                    part.package.trim(),
                    manufacturer_key,
                    mpn_key,
                    package_key
                ],
            )?;
            tx.last_insert_rowid()
        }
    };
    if let Some(code) = &part.lcsc {
        tx.execute(
            "INSERT OR IGNORE INTO channels (part_id, code) VALUES (?1, ?2)",
            params![part_id, key(code)],
        )?;
    }
    let (datasheet, board, measurement, problem) = (
        part.datasheet.as_ref(),
        part.board.as_ref(),
        part.measurement.as_ref(),
        part.problem.as_ref(),
    );
    tx.execute(
        "INSERT INTO records (part_id, level, conditions, datasheet_document, datasheet_pages,
           pinout_checked, footprint_checked, board_version, samples, measurement, voltage, load,
           temperature, symptom, cause, project, created_at_ms, evidence_digest)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18)",
        params![
            part_id,
            part.level()?,
            part.conditions,
            datasheet.map(|d| &d.document),
            datasheet.map(|d| &d.pages),
            datasheet.map(|d| d.pinout_checked),
            datasheet.map(|d| d.footprint_checked),
            board.map(|b| &b.version),
            board.map(|b| &b.samples),
            measurement.map(|m| &m.record),
            measurement.map(|m| &m.voltage),
            measurement.map(|m| &m.load),
            measurement.map(|m| &m.temperature),
            problem.map(|p| &p.symptom),
            problem.map(|p| &p.cause),
            project,
            now,
            evidence_digest(part)?,
        ],
    )?;
    let record_id = tx.last_insert_rowid();
    reindex_part(tx, part_id)?;
    Ok(record_id)
}

fn reindex_part(conn: &Connection, part_id: i64) -> Result<()> {
    let text: String = conn.query_row(
        "SELECT concat_ws(char(10), p.manufacturer, p.mpn, p.package,
           (SELECT group_concat(code, char(10)) FROM channels WHERE part_id = p.id),
           (SELECT group_concat(
              concat_ws(' ', conditions, symptom, cause, measurement,
                nullif(voltage, '—'), nullif(load, '—'), nullif(temperature, '—')),
              char(10))
            FROM records WHERE part_id = p.id))
         FROM parts p WHERE p.id = ?1",
        [part_id],
        |r| r.get(0),
    )?;
    index(conn, "part", part_id, &text)
}

/// Rebuild the entire FTS5 `search` table in linear time (used by v1 -> v2 upgrade).
pub(super) fn rebuild_search_index(conn: &Connection) -> Result<()> {
    conn.execute("DELETE FROM search", [])?;

    let mut part_texts: HashMap<i64, String> = HashMap::new();
    let mut part_ids: Vec<i64> = Vec::new();
    {
        let mut stmt =
            conn.prepare("SELECT id, manufacturer, mpn, package FROM parts ORDER BY id")?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            let id: i64 = row.get(0)?;
            let mfr: String = row.get(1)?;
            let mpn: String = row.get(2)?;
            let pkg: String = row.get(3)?;
            part_ids.push(id);
            part_texts.insert(id, format!("{mfr}\n{mpn}\n{pkg}"));
        }
    }
    {
        let mut stmt = conn.prepare("SELECT part_id, code FROM channels ORDER BY part_id, code")?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            let part_id: i64 = row.get(0)?;
            let code: String = row.get(1)?;
            if let Some(buf) = part_texts.get_mut(&part_id) {
                buf.push('\n');
                buf.push_str(&code);
            }
        }
    }
    {
        let mut stmt = conn.prepare(
            "SELECT part_id, concat_ws(' ', conditions, symptom, cause, measurement,
               nullif(voltage, '—'), nullif(load, '—'), nullif(temperature, '—'))
             FROM records ORDER BY id",
        )?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            let part_id: i64 = row.get(0)?;
            let line: String = row.get(1)?;
            if let Some(buf) = part_texts.get_mut(&part_id) {
                buf.push('\n');
                buf.push_str(&line);
            }
        }
    }

    let mut insert = conn.prepare("INSERT INTO search (body, kind, ref) VALUES (?1, ?2, ?3)")?;
    for id in part_ids {
        if let Some(text) = part_texts.remove(&id) {
            insert.execute(params![index_body(&text), "part", id])?;
        }
    }
    {
        let mut stmt = conn.prepare("SELECT id, statement, quote FROM preferences ORDER BY id")?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            let id: i64 = row.get(0)?;
            let statement: String = row.get(1)?;
            let quote: String = row.get(2)?;
            let body = index_body(&format!("{statement} {quote}"));
            insert.execute(params![body, "preference", id])?;
        }
    }
    Ok(())
}

/// A part with its live records, problems first. `None` when everything about it was revoked.
fn part_json(
    conn: &Connection,
    id: i64,
    include_revoked: bool,
    query_text: Option<&str>,
) -> Result<Option<Value>> {
    let (manufacturer, mpn, package): (String, String, String) = conn.query_row(
        "SELECT manufacturer, mpn, package FROM parts WHERE id = ?1",
        [id],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    let columns: Vec<&str> = EVIDENCE_COLUMNS.iter().map(|(column, _)| *column).collect();
    let records: Vec<Value> = conn
        .prepare(&format!(
            "SELECT id, level, conditions, created_at_ms, revoked_at_ms, pinout_checked,
               footprint_checked, {} FROM records
             WHERE part_id = ?1 AND (?2 OR revoked_at_ms IS NULL)
             ORDER BY level <> 'problem', id DESC",
            columns.join(", ")
        ))?
        .query_map(params![id, include_revoked], |row| {
            let mut record = Map::new();
            let conditions: String = row.get(2)?;
            record.insert("id".into(), json!(row.get::<_, i64>(0)?));
            record.insert("level".into(), json!(row.get::<_, String>(1)?));
            record.insert("conditions".into(), json!(&conditions));
            record.insert("recordedAtMs".into(), json!(row.get::<_, i64>(3)?));
            if let Some(at) = row.get::<_, Option<i64>>(4)? {
                record.insert("revokedAtMs".into(), json!(at));
            }
            for (i, name) in [(5, "pinoutChecked"), (6, "footprintChecked")] {
                if let Some(checked) = row.get::<_, Option<bool>>(i)? {
                    record.insert(name.into(), json!(checked));
                }
            }
            let mut voltage: Option<String> = None;
            let mut load: Option<String> = None;
            let mut temperature: Option<String> = None;
            for (i, (_, name)) in EVIDENCE_COLUMNS.iter().enumerate() {
                if let Some(text) = row.get::<_, Option<String>>(7 + i)? {
                    match *name {
                        "voltage" => voltage = Some(text.clone()),
                        "load" => load = Some(text.clone()),
                        "temperature" => temperature = Some(text.clone()),
                        _ => {}
                    }
                    record.insert((*name).into(), json!(text));
                }
            }
            if let Some(q) = query_text {
                let warnings = compare_conditions(
                    q,
                    &package,
                    &conditions,
                    voltage.as_deref(),
                    load.as_deref(),
                    temperature.as_deref(),
                );
                if !warnings.is_empty() {
                    record.insert("conditionWarnings".into(), json!(warnings));
                }
            }
            Ok(Value::Object(record))
        })?
        .collect::<rusqlite::Result<_>>()?;
    if records.is_empty() {
        return Ok(None);
    }
    let channels: Vec<String> = conn
        .prepare("SELECT code FROM channels WHERE part_id = ?1 ORDER BY code")?
        .query_map([id], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    Ok(Some(json!({
        "manufacturer": manufacturer,
        "mpn": mpn,
        "package": package,
        "lcsc": channels,
        "records": records,
    })))
}

fn preference_statement(conn: &Connection, id: i64) -> Result<String> {
    conn.query_row(
        "SELECT statement FROM preferences WHERE id = ?1",
        [id],
        |r| r.get(0),
    )
    .optional()?
    .ok_or_else(|| anyhow!("no preference {id}"))
}

fn delete_preference(conn: &Connection, id: i64) -> Result<()> {
    conn.execute("DELETE FROM preferences WHERE id = ?1", [id])?;
    delete_embedding(conn, "preference", id)?;
    unindex(conn, "preference", id)
}

fn revoke_prompt(conn: &Connection, revocation: &Revocation) -> Result<ConfirmationPrompt> {
    let Revocation {
        record_ids,
        preference_ids,
        reason,
    } = revocation;
    let count = record_ids.len() + preference_ids.len();
    ensure!(count > 0, "give recordIds or preferenceIds");
    ensure!(
        count <= MAX_ENTRIES,
        "at most {MAX_ENTRIES} ids per confirmation"
    );
    for ids in [record_ids, preference_ids] {
        let mut unique = ids.clone();
        unique.sort_unstable();
        unique.dedup();
        ensure!(unique.len() == ids.len(), "an id is listed twice");
    }
    let mut message = String::from("从本机经验库撤下下面的内容。\n");
    let mut targets = Vec::new();
    if !record_ids.is_empty() {
        let reason = reason
            .as_deref()
            .context("revoking records needs a reason")?;
        check_text("reason", reason)?;
        let _ = writeln!(
            message,
            "作废器件记录（保留但不再给模型看），原因：{}",
            escape_for_prompt(reason)
        );
    }
    for id in record_ids {
        let (mpn, level, conditions) = conn
            .query_row(
                "SELECT p.mpn, r.level, r.conditions FROM records r JOIN parts p ON p.id = r.part_id
                 WHERE r.id = ?1 AND r.revoked_at_ms IS NULL",
                [id],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                    ))
                },
            )
            .optional()?
            .ok_or_else(|| anyhow!("no live record {id}"))?;
        let _ = writeln!(
            message,
            "  记录 {id}：{}，{}，条件：{}",
            escape_for_prompt(&mpn),
            level_label(&level),
            escape_for_prompt(&conditions)
        );
        targets.push(json!([id, mpn, level, conditions]));
    }
    for id in preference_ids {
        let statement = preference_statement(conn, *id)?;
        let _ = writeln!(
            message,
            "  删除偏好 {id}（删掉后不可恢复）：{}",
            escape_for_prompt(&statement)
        );
        targets.push(json!([id, statement]));
    }
    message.push_str(RECHECK_NOTE);
    let digest = canonical_sha256(&json!({
        "operation": "experience_revoke",
        "recordIds": record_ids,
        "preferenceIds": preference_ids,
        "reason": reason,
        "targets": targets,
    }))?;
    Ok(ConfirmationPrompt { digest, message })
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or_default()
}

#[cfg(test)]
mod tests;
