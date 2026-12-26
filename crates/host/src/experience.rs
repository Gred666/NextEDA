//! The local experience library (#371): parts proven on real boards and preferences the user
//! stated, shared by every project of this machine. Design and schema: `docs/经验库.md`.
//!
//! The rules live in the database (CHECK constraints, unique indexes, triggers), so no caller can
//! grant a level without its evidence, edit evidence afterwards or delete a part record.
//! Every write is planned (text for the person plus a digest) and then committed against that
//! digest; the MCP layer puts the human confirmation between the two.

mod entry;
mod meaning;
mod pack;
mod schema;
mod search;
mod values;

use crate::workspace::HeldLock;
pub use entry::{
    BoardEvidence, DatasheetEvidence, Entries, MeasurementEvidence, PartEntry, PreferenceEntry,
    ProblemEvidence, Query, Revocation, Scope,
};
use entry::{
    MAX_TEXT_CHARS, check_text, evidence_digest, key, level_label, part_keys, part_lines,
    validate_entries,
};
pub use meaning::{Meaning, Model, Unused, delete_vectors};
pub use pack::PACK_ID;
use schema::{MIGRATIONS, backup, dump, migrate, user_version};
use search::{count_exact_hits, fuse_ranks, index, index_body, log_miss, prepare_query, unindex};
use values::compare_conditions;

use crate::confirm::{ConfirmationPrompt, RECHECK_NOTE, escape_for_prompt};
use anyhow::{Context, Result, anyhow, bail, ensure};
use nexteda_plugin_sdk::canonical_sha256;
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};
use serde_json::{Map, Value, json};
use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;
use std::fs;
use std::io::Write as _;
use std::ops::{Deref, DerefMut};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// The open library and this process's turn at it; fields drop in this order.
struct Library {
    conn: Connection,
    _lock: HeldLock,
}

impl Deref for Library {
    type Target = Connection;
    fn deref(&self) -> &Connection {
        &self.conn
    }
}

impl DerefMut for Library {
    fn deref_mut(&mut self) -> &mut Connection {
        &mut self.conn
    }
}

/// Other hosts (desktop, external agents) write the same file; wait for them instead of failing.
const BUSY_TIMEOUT: Duration = Duration::from_secs(10);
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

pub use crate::data_dir::default_data_dir;

/// The library of one user, as seen from one project.
pub struct ExperienceStore {
    dir: PathBuf,
    project: String,
}

impl ExperienceStore {
    /// `project_root` is canonical; `project` preferences are keyed by it.
    pub fn new(data_dir: &Path, project_root: &Path) -> Result<Self> {
        ensure!(
            data_dir.is_absolute(),
            "the experience data directory must be absolute: {}",
            data_dir.display()
        );
        let dir = data_dir.join("experience");
        let project_root = fs::canonicalize(project_root)?;
        // The library must never travel with a project or land in its Git history.
        let existing = dir.ancestors().find(|p| p.exists()).unwrap_or(&dir);
        let canonical = fs::canonicalize(existing)
            .with_context(|| format!("resolve {}", existing.display()))?;
        let resolved = canonical.join(dir.strip_prefix(existing)?);
        ensure!(
            !resolved.starts_with(&project_root),
            "the experience data directory {} is inside the project",
            data_dir.display()
        );
        Ok(Self {
            dir,
            project: crate::workspace::display_path(&project_root),
        })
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

    /// Every failure names the file and leaves it untouched: the library is never rebuilt.
    fn open(&self) -> Result<Library> {
        fs::create_dir_all(&self.dir).with_context(|| format!("create {}", self.dir.display()))?;
        // SQLite's busy wait polls with growing pauses, so a host that keeps writing can starve
        // another past any timeout. The operating system's lock queues them.
        let lock_path = self.dir.join("experience.lock");
        let lock = fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&lock_path)
            .and_then(|file| file.lock().map(|()| file))
            .with_context(|| format!("lock {}", lock_path.display()))?;
        let path = self.db_path();
        let existed = self.marker_path().exists();
        ensure!(
            !existed || path.exists(),
            self.missing_message("is missing")
        );
        let opened = (|| -> Result<Connection> {
            let mut conn = Connection::open(&path)?;
            conn.busy_timeout(BUSY_TIMEOUT)?;
            conn.pragma_update(None, "foreign_keys", true)?;
            // Reads every page; a few milliseconds for a library of thousands of records.
            let health: String = conn.query_row("PRAGMA quick_check(1)", [], |r| r.get(0))?;
            ensure!(health == "ok", "integrity check failed: {health}");
            ensure!(
                !existed || user_version(&conn)? > 0,
                "{}",
                self.missing_message("was emptied")
            );
            migrate(&mut conn, MIGRATIONS, &self.dir)?;
            Ok(conn)
        })();
        let conn = opened.with_context(|| {
            format!(
                "experience library {} cannot be used and was left untouched (backups made by export are in {})",
                path.display(),
                self.exports_dir().display()
            )
        })?;
        if !existed {
            fs::write(self.marker_path(), b"")?;
        }
        Ok(Library {
            conn,
            _lock: HeldLock(lock),
        })
    }

    fn missing_message(&self, what: &str) -> String {
        format!(
            "the experience library {} {what}; it is not recreated over lost data. Restore a copy from {}, or delete {} to start a new one",
            self.db_path().display(),
            self.exports_dir().display(),
            self.marker_path().display()
        )
    }

    fn exists(&self) -> bool {
        self.db_path().exists() || self.marker_path().exists()
    }

    /// What of `query` to ask the meaning plugin: nothing without words or without a library, nor
    /// for part and purchase numbers alone, which are found by their letters or not at all.
    pub fn question(&self, query: &Query) -> Option<String> {
        let text = query.query.as_deref()?.trim();
        let only_numbers = text
            .split_whitespace()
            .all(|word| word.is_ascii() && word.contains(|c: char| c.is_ascii_digit()));
        (self.exists() && !only_numbers && prepare_query(text).is_some())
            .then(|| text.chars().take(MAX_TEXT_CHARS).collect())
    }

    /// The texts of the library that `model` has no vector for. Vectors of texts the library no
    /// longer holds, such as a deleted preference, are deleted on the way.
    pub fn texts_to_embed(&self, model: &Model) -> Result<Vec<String>> {
        if !self.exists() {
            return Ok(Vec::new());
        }
        // In this order: every vector read stands for a text that is in the library or was deleted.
        let vectors = meaning::load(&self.dir, model, meaning::FILL_WAIT)?;
        let entries = {
            let conn = self.open()?;
            let mut entries = meaning::records(&conn)?;
            entries.extend(meaning::preferences(&conn)?);
            entries
        };
        let (missing, stale) = meaning::compare(entries, vectors);
        if !stale.is_empty() {
            meaning::delete(&self.dir, model, &stale)?;
        }
        Ok(missing)
    }

    pub fn save_vectors(
        &self,
        model: &Model,
        texts: &[String],
        vectors: &[Vec<f32>],
    ) -> Result<()> {
        meaning::save(&self.dir, model, texts, vectors)
    }

    /// Search (or list, without a query). Never creates the library; a query whose words find
    /// nothing is logged locally so a later decision about search has real misses to look at.
    pub fn query(&self, query: &Query) -> Result<Value> {
        Ok(self.query_with(query, Meaning::Off)?.0)
    }

    /// [`Self::query`] with what the meaning plugin said. Also tells whether some record or
    /// preference still needs its vector.
    pub fn query_with(&self, query: &Query, meaning: Meaning) -> Result<(Value, bool)> {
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
        if !self.exists() {
            let empty = json!({ "parts": [], "preferences": [], "note": "the library is empty" });
            return Ok((empty, false));
        }
        // Read before the library is opened: nothing here may make other hosts wait.
        let mut meaning_search = None;
        let asked = match meaning {
            Meaning::Off => None,
            Meaning::Unused(why) => {
                meaning_search = Some(why.label());
                None
            }
            Meaning::Question { model, vector } => {
                match meaning::load(&self.dir, &model, meaning::QUESTION_WAIT) {
                    Ok(vectors) => Some((vectors, vector)),
                    Err(err) => {
                        eprintln!("nexteda-host warning: {err:#}");
                        meaning_search = Some(Unused::Failed.label());
                        None
                    }
                }
            }
        };
        let mut conn = self.open()?;
        let tx = conn.transaction()?;
        let mut missing = false;
        let (mut near_parts, mut near_preferences) = (Vec::new(), Vec::new());
        if let Some((vectors, question)) = &asked {
            let records = meaning::records(&tx)?;
            let counted = records
                .iter()
                .filter(|r| query.include_revoked || !r.revoked);
            near_parts = meaning::nearest(counted, vectors, question, &mut missing);
            let preferences = meaning::preferences(&tx)?;
            let visible = preferences.iter().filter(|p| {
                query.all_projects || p.project.as_ref().is_none_or(|p| *p == self.project)
            });
            near_preferences = meaning::nearest(visible, vectors, question, &mut missing);
            meaning_search = Some(if missing { "partial" } else { "used" });
        }
        let (parts, more_parts) =
            self.find_parts(&tx, text, near_parts, limit, query.include_revoked)?;
        let (preferences, more_preferences) =
            self.find_preferences(&tx, text, near_preferences, limit, query.all_projects)?;
        tx.finish()?;
        let mut items = parts.iter().chain(&preferences);
        let by_words = items.any(|item| item["match"] != "meaning");
        let mut result = json!({ "parts": parts, "preferences": preferences });
        if more_parts || more_preferences {
            result["truncated"] = json!(true);
        }
        if let Some(how) = meaning_search {
            result["meaningSearch"] = json!(how);
        }
        if let Some(text) = text
            && !by_words
        {
            log_miss(&conn, text)?;
            if parts.is_empty() && preferences.is_empty() {
                result["note"] = json!(
                    "nothing matched; try other wording (synonym, part number without suffix) before concluding there is no experience"
                );
            }
        }
        Ok((result, missing))
    }

    fn find_parts(
        &self,
        conn: &Connection,
        text: Option<&str>,
        near: Vec<i64>,
        limit: usize,
        include_revoked: bool,
    ) -> Result<(Vec<Value>, bool)> {
        let mut by_words = HashSet::new();
        let ids: Vec<i64> = match text {
            Some(text) => {
                let Some(prepared) = prepare_query(text) else {
                    return Ok((Vec::new(), false));
                };
                let rows: Vec<(i64, String, String)> = conn
                    .prepare(
                        "SELECT search.ref, search.body, p.mpn
                         FROM search JOIN parts p ON p.id = search.ref
                         WHERE search MATCH ?1 AND search.kind = 'part'
                         ORDER BY bm25(search), search.ref DESC",
                    )?
                    .query_map(params![prepared.expression], |row| {
                        Ok((row.get(0)?, row.get(1)?, row.get(2)?))
                    })?
                    .collect::<rusqlite::Result<_>>()?;
                if rows.is_empty() && near.is_empty() {
                    return Ok((Vec::new(), false));
                }
                let mut channel_hits: HashMap<i64, usize> = HashMap::new();
                if !prepared.model_tokens.is_empty() {
                    let mut stmt = conn.prepare("SELECT part_id FROM channels WHERE code = ?1")?;
                    for tok in &prepared.model_tokens {
                        let code = tok.to_ascii_uppercase();
                        for part_id in stmt.query_map([code], |r| r.get::<_, i64>(0))? {
                            *channel_hits.entry(part_id?).or_default() += 1;
                        }
                    }
                }
                let mut fts_ranked = Vec::with_capacity(rows.len());
                let mut exact_hits = HashMap::with_capacity(rows.len());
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
                by_words.extend(fts_ranked.iter().copied());
                let near = meaning::capped(near, &by_words);
                fuse_ranks(&fts_ranked, &exact_hits, Some(&near))
            }
            None => conn
                .prepare("SELECT ref FROM search WHERE kind = 'part' ORDER BY ref DESC")?
                .query_map([], |row| row.get(0))?
                .collect::<rusqlite::Result<_>>()?,
        };
        let mut found = Vec::new();
        for id in ids {
            if let Some(mut item) = part_json(conn, id, include_revoked, text)? {
                if text.is_some() && !by_words.contains(&id) {
                    item["match"] = json!("meaning");
                }
                if found.len() == limit {
                    return Ok((found, true));
                }
                found.push(item);
            }
        }
        Ok((found, false))
    }

    fn find_preferences(
        &self,
        conn: &Connection,
        text: Option<&str>,
        near: Vec<i64>,
        limit: usize,
        all_projects: bool,
    ) -> Result<(Vec<Value>, bool)> {
        let mut by_words = HashSet::new();
        let ids: Vec<i64> = match text {
            Some(text) => {
                let Some(prepared) = prepare_query(text) else {
                    return Ok((Vec::new(), false));
                };
                let ranked: Vec<i64> = conn
                    .prepare(
                        "SELECT ref FROM search WHERE search MATCH ?1 AND kind = 'preference'
                         ORDER BY bm25(search), ref DESC",
                    )?
                    .query_map(params![prepared.expression], |row| row.get(0))?
                    .collect::<rusqlite::Result<_>>()?;
                by_words.extend(ranked.iter().copied());
                let near = meaning::capped(near, &by_words);
                fuse_ranks(&ranked, &HashMap::new(), Some(&near))
            }
            None => conn
                .prepare("SELECT ref FROM search WHERE kind = 'preference' ORDER BY ref DESC")?
                .query_map([], |row| row.get(0))?
                .collect::<rusqlite::Result<_>>()?,
        };
        let mut found = Vec::new();
        for id in ids {
            if let Some(mut item) = self.preference_json(conn, id, all_projects)? {
                if text.is_some() && !by_words.contains(&id) {
                    item["match"] = json!("meaning");
                }
                if found.len() == limit {
                    return Ok((found, true));
                }
                found.push(item);
            }
        }
        Ok((found, false))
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
            "NextEDA 宿主请求确认：写入本机经验库。以后所有项目的选型都会参考，请逐条核对是不是事实。"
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
        Ok(ConfirmationPrompt {
            digest,
            message,
            card: None,
        })
    }

    /// Write exactly the approved entries, all or nothing.
    pub fn commit_record(
        &self,
        entries: &Entries,
        approved: &str,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Value> {
        validate_entries(entries)?;
        let mut library = self.open()?;
        self.write_entries(&mut library, entries, approved, cancelled)
    }

    fn write_entries(
        &self,
        conn: &mut Connection,
        entries: &Entries,
        approved: &str,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Value> {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        ensure!(
            self.record_prompt(&tx, entries)?.digest == approved,
            "not written: the library changed since the confirmation; call again"
        );
        ensure!(!cancelled(), "not written: the request was cancelled");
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
        Ok(json!({ "recordIds": records, "preferenceIds": preferences }))
    }

    pub fn plan_revoke(&self, revocation: &Revocation) -> Result<ConfirmationPrompt> {
        let conn = self.open()?;
        revoke_prompt(&conn, revocation)
    }

    pub fn commit_revoke(
        &self,
        revocation: &Revocation,
        approved: &str,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Value> {
        let mut conn = self.open()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        ensure!(
            revoke_prompt(&tx, revocation)?.digest == approved,
            "not written: the library changed since the confirmation; call again"
        );
        ensure!(!cancelled(), "not written: the request was cancelled");
        let now = now_ms();
        for id in &revocation.record_ids {
            tx.execute(
                "UPDATE records SET revoked_at_ms = ?2, revoked_reason = ?3 WHERE id = ?1",
                params![id, now, revocation.reason],
            )?;
        }
        for id in &revocation.preference_ids {
            delete_preference(&tx, *id)?;
        }
        tx.commit()?;
        Ok(json!({
            "revokedRecordIds": revocation.record_ids,
            "deletedPreferenceIds": revocation.preference_ids,
        }))
    }

    /// A consistent database copy (`VACUUM INTO`) plus the same content as readable JSON, both
    /// inside the library's own directory: the caller never chooses a path.
    pub fn export(&self) -> Result<Value> {
        ensure!(
            self.db_path().exists() || self.marker_path().exists(),
            "the library is empty; nothing to export"
        );
        let conn = self.open()?;
        let exports = self.exports_dir();
        fs::create_dir_all(&exports)?;
        let stem = format!("experience-{}-{}", now_ms(), std::process::id());
        let db = exports.join(format!("{stem}.db"));
        let json_path = exports.join(format!("{stem}.json"));
        let written = (|| -> Result<()> {
            backup(&conn, &db)?;
            // Dump the copy, so both files describe the same moment.
            let dump = dump(&Connection::open(&db)?)?;
            let mut file = fs::File::create_new(&json_path)?;
            file.write_all(&serde_json::to_vec_pretty(&dump)?)?;
            file.sync_all()?;
            Ok(())
        })();
        if let Err(err) = written {
            // Half a backup must not look like one.
            let _ = fs::remove_file(&db);
            let _ = fs::remove_file(&json_path);
            return Err(err.context(format!("export to {}", exports.display())));
        }
        Ok(json!({
            "database": crate::workspace::display_path(&db),
            "json": crate::workspace::display_path(&json_path),
        }))
    }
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
    let mut message = String::from("NextEDA 宿主请求确认：从本机经验库撤下下面的内容。\n");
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
    Ok(ConfirmationPrompt {
        digest,
        message,
        card: None,
    })
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or_default()
}

#[cfg(test)]
mod tests;
