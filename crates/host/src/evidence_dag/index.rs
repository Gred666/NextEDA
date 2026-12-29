//! Rebuildable SQLite WAL materialized index for the Evidence DAG (#588).
//!
//! The immutable DSSE objects under `objects/` are the cryptographic source of truth.
//! `index.sqlite` is a purely rebuildable read/query accelerator (can be deleted at any time
//! and rebuilt by `EvidenceDag::rebuild_index()`):
//! - Each immutable node's Ed25519 signature is verified **once on ingest** (never re-hashing
//!   all historical lines on every `workspace_status` poll).
//! - Maintains materialized `is_active` flags (cleared when a verified `Supersedes` or `Waives`
//!   edge targets a Claim) so resolved failures and discarded workcopies never create zombie stale
//!   counts.
//! - Computes live staleness with true **Early Cutoff** across derived artifacts, Requirement
//!   Traceability Matrix (RTM), recursive CTE blast-radius impact, and topological recheck plans.

use crate::evidence_dag::keys::SignerTrust;
use crate::evidence_dag::model::{
    ActivityBody, BlastRadiusReport, ClaimBody, DagClaimView, DagNodePayload, DagStatus, EdgeRel,
    InTotoStatement, NodeBody, NodeKind, RtmRow, RtmStatus, TopologicalRecheckStep,
    TraceEdgeSummary, TraceNodeSummary, TraceSubgraph,
};
use anyhow::{Context, Result, ensure};
use nexteda_plugin_sdk::EvidenceSource;
use rusqlite::{Connection, OptionalExtension, params};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::path::Path;

const INDEX_SCHEMA_VERSION: i64 = 1;

pub struct DagIndex {
    conn: Connection,
}

impl std::fmt::Debug for DagIndex {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("DagIndex(sqlite)")
    }
}

/// Extracted metadata passed to `DagIndex::upsert_node`.
pub struct IndexedNode<'a> {
    pub node_id: &'a str,
    pub signer_key_id: &'a str,
    pub signer_trust: SignerTrust,
    pub statement: Option<&'a InTotoStatement>,
    pub raw_payload_json: &'a str,
}

impl DagIndex {
    pub fn open(path: &Path) -> Result<Self> {
        let conn = Connection::open(path)
            .with_context(|| format!("open DAG SQLite index {}", path.display()))?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        conn.pragma_update(None, "foreign_keys", "OFF")?;
        let index = Self { conn };
        index.init_schema()?;
        Ok(index)
    }

    fn init_schema(&self) -> Result<()> {
        self.conn.execute_batch(
            "
            CREATE TABLE IF NOT EXISTS meta (
                key TEXT PRIMARY KEY,
                value TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS nodes (
                node_id TEXT PRIMARY KEY,
                kind TEXT NOT NULL,
                subject TEXT NOT NULL,
                verdict TEXT,
                source TEXT,
                slot TEXT,
                content_sha256 TEXT,
                branch_ref TEXT,
                signer_key_id TEXT NOT NULL,
                signer_trust TEXT NOT NULL,
                is_active INTEGER NOT NULL DEFAULT 1,
                created_unix_ms INTEGER NOT NULL,
                payload_json TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS edges (
                src TEXT NOT NULL,
                dst TEXT NOT NULL,
                rel TEXT NOT NULL,
                PRIMARY KEY (src, dst, rel)
            );
            CREATE TABLE IF NOT EXISTS frontier (
                branch_ref TEXT NOT NULL,
                slot TEXT NOT NULL,
                content_sha256 TEXT NOT NULL,
                node_id TEXT,
                PRIMARY KEY (branch_ref, slot)
            );
            CREATE INDEX IF NOT EXISTS idx_nodes_kind_active ON nodes(kind, is_active);
            CREATE INDEX IF NOT EXISTS idx_nodes_claim_cover ON nodes(kind, branch_ref, is_active, node_id, verdict, signer_trust);
            CREATE INDEX IF NOT EXISTS idx_nodes_req_cover ON nodes(kind, signer_trust, subject, created_unix_ms, node_id, slot, content_sha256);
            CREATE INDEX IF NOT EXISTS idx_nodes_slot ON nodes(slot);
            CREATE INDEX IF NOT EXISTS idx_nodes_trust ON nodes(signer_trust);
            CREATE INDEX IF NOT EXISTS idx_edges_dst_rel ON edges(dst, rel);
            CREATE INDEX IF NOT EXISTS idx_edges_src_rel ON edges(src, rel);
            CREATE INDEX IF NOT EXISTS idx_frontier_branch_sha ON frontier(branch_ref, content_sha256);
            ",
        )?;
        self.conn.execute(
            "INSERT OR REPLACE INTO meta(key, value) VALUES ('schema_version', ?1)",
            params![INDEX_SCHEMA_VERSION.to_string()],
        )?;
        Ok(())
    }

    pub fn get_meta(&self, key: &str) -> Result<Option<String>> {
        Ok(self
            .conn
            .query_row("SELECT value FROM meta WHERE key = ?1", params![key], |r| {
                r.get(0)
            })
            .optional()?)
    }

    pub fn set_meta(&self, key: &str, value: &str) -> Result<()> {
        self.conn.execute(
            "INSERT OR REPLACE INTO meta(key, value) VALUES (?1, ?2)",
            params![key, value],
        )?;
        Ok(())
    }

    pub fn clear_all(&mut self) -> Result<()> {
        self.conn.execute_batch(
            "
            DELETE FROM edges;
            DELETE FROM nodes;
            DELETE FROM frontier;
            ",
        )?;
        Ok(())
    }

    pub fn contains_node(&self, node_id: &str) -> Result<bool> {
        let hit: Option<i64> = self
            .conn
            .query_row(
                "SELECT 1 FROM nodes WHERE node_id = ?1",
                params![node_id],
                |row| row.get(0),
            )
            .optional()?;
        Ok(hit.is_some())
    }

    /// Reject cycles in the DAG: returns `true` if `src` is already reachable from `dst`.
    pub fn would_create_cycle(&self, src: &str, dst: &str) -> Result<bool> {
        if src == dst {
            return Ok(true);
        }
        let hit: Option<i64> = self
            .conn
            .query_row(
                "
                WITH RECURSIVE reach(id) AS (
                    SELECT ?1
                    UNION
                    SELECT e.dst FROM edges e JOIN reach r ON e.src = r.id
                )
                SELECT 1 FROM reach WHERE id = ?2 LIMIT 1
                ",
                params![dst, src],
                |row| row.get(0),
            )
            .optional()?;
        Ok(hit.is_some())
    }

    /// Ingest a verified (or explicitly flagged `Tampered`) node into the SQLite index.
    pub fn upsert_node(&mut self, item: IndexedNode<'_>) -> Result<()> {
        let Some(stmt) = item.statement else {
            // Corrupt or unparseable tampered object: still record it so status reports it.
            self.conn.execute(
                "
                INSERT OR REPLACE INTO nodes(
                    node_id, kind, subject, verdict, source, slot, content_sha256,
                    branch_ref, signer_key_id, signer_trust, is_active, created_unix_ms, payload_json
                ) VALUES (?1, 'claim', '(corrupt DAG object)', 'unverified', 'unverified',
                          NULL, NULL, 'main', ?2, ?3, 1, 0, ?4)
                ",
                params![
                    item.node_id,
                    item.signer_key_id,
                    item.signer_trust.as_str(),
                    item.raw_payload_json,
                ],
            )?;
            return Ok(());
        };

        let p: &DagNodePayload = &stmt.predicate;
        // Validate DAG acyclicity before mutating anything.
        for edge in &p.edges {
            ensure!(
                !self.would_create_cycle(item.node_id, &edge.target)?,
                "DAG cycle rejected: {} --{}--> {}",
                item.node_id,
                edge.rel.as_str(),
                edge.target
            );
        }

        let (slot, content_sha256, branch_ref) = extract_node_columns(&p.body);
        let source_str = p.body.source().map(|s| {
            serde_json::to_value(s)
                .ok()
                .and_then(|v| v.as_str().map(str::to_owned))
                .unwrap_or_default()
        });

        let tx = self.conn.transaction()?;
        tx.execute(
            "
            INSERT OR REPLACE INTO nodes(
                node_id, kind, subject, verdict, source, slot, content_sha256,
                branch_ref, signer_key_id, signer_trust, is_active, created_unix_ms, payload_json
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, 1, ?11, ?12)
            ",
            params![
                item.node_id,
                p.body.kind().as_str(),
                p.body.summary_subject(),
                p.body.verdict_str(),
                source_str,
                slot,
                content_sha256,
                branch_ref,
                item.signer_key_id,
                item.signer_trust.as_str(),
                p.created_unix_ms as i64,
                item.raw_payload_json,
            ],
        )?;

        for edge in &p.edges {
            tx.execute(
                "INSERT OR IGNORE INTO edges(src, dst, rel) VALUES (?1, ?2, ?3)",
                params![item.node_id, edge.target, edge.rel.as_str()],
            )?;
            // Only cryptographically valid Supersedes / Waives edges deactivate older Claims.
            if item.signer_trust.is_cryptographically_valid()
                && matches!(edge.rel, EdgeRel::Supersedes | EdgeRel::Waives)
            {
                tx.execute(
                    "UPDATE nodes SET is_active = 0 WHERE node_id = ?1 AND kind = 'claim'",
                    params![edge.target],
                )?;
            }
        }

        // Also check if any ALREADY-indexed valid Supersedes/Waives edge points to this node
        // (needed when Git union sync ingests a child before its parent).
        if p.body.kind() == NodeKind::Claim {
            let already_superseded: Option<i64> = tx
                .query_row(
                    "
                    SELECT 1 FROM edges e
                    JOIN nodes s ON s.node_id = e.src
                    WHERE e.dst = ?1
                      AND e.rel IN ('supersedes', 'waives')
                      AND s.signer_trust IN ('verifiedLocal', 'verifiedTrustedPeer', 'verifiedExternalKey')
                    LIMIT 1
                    ",
                    params![item.node_id],
                    |r| r.get(0),
                )
                .optional()?;
            if already_superseded.is_some() {
                tx.execute(
                    "UPDATE nodes SET is_active = 0 WHERE node_id = ?1",
                    params![item.node_id],
                )?;
            }
        }

        tx.commit()?;
        Ok(())
    }

    /// Replace the frontier table for `branch_ref` with `(slot -> (content_sha256, node_id))`.
    pub fn set_frontier(
        &mut self,
        branch_ref: &str,
        entries: &BTreeMap<String, (String, Option<String>)>,
    ) -> Result<()> {
        let tx = self.conn.transaction()?;
        tx.execute(
            "DELETE FROM frontier WHERE branch_ref = ?1",
            params![branch_ref],
        )?;
        {
            let mut stmt = tx.prepare(
                "INSERT INTO frontier(branch_ref, slot, content_sha256, node_id) VALUES (?1, ?2, ?3, ?4)",
            )?;
            for (slot, (sha, node_id)) in entries {
                stmt.execute(params![branch_ref, slot, sha, node_id])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Update a single frontier slot (e.g. when a derived export completes).
    pub fn set_frontier_slot(
        &mut self,
        branch_ref: &str,
        slot: &str,
        content_sha256: &str,
        node_id: Option<&str>,
    ) -> Result<()> {
        self.conn.execute(
            "
            INSERT OR REPLACE INTO frontier(branch_ref, slot, content_sha256, node_id)
            VALUES (?1, ?2, ?3, ?4)
            ",
            params![branch_ref, slot, content_sha256, node_id],
        )?;
        Ok(())
    }

    pub fn delete_branch_frontier(&mut self, branch_ref: &str) -> Result<()> {
        self.conn.execute(
            "DELETE FROM frontier WHERE branch_ref = ?1",
            params![branch_ref],
        )?;
        Ok(())
    }

    /// Promote a workcopy branch into `main`: re-attribute claims recorded on `from_ref` to
    /// `main` in the materialized index (the underlying immutable objects remain unchanged) and
    /// copy the promoted frontier.
    pub fn promote_branch(&mut self, from_ref: &str, to_ref: &str) -> Result<()> {
        let tx = self.conn.transaction()?;
        tx.execute(
            "UPDATE nodes SET branch_ref = ?1 WHERE kind = 'claim' AND branch_ref = ?2",
            params![to_ref, from_ref],
        )?;
        tx.execute(
            "
            INSERT OR REPLACE INTO frontier(branch_ref, slot, content_sha256, node_id)
            SELECT ?1, slot, content_sha256, node_id FROM frontier WHERE branch_ref = ?2
            ",
            params![to_ref, from_ref],
        )?;
        tx.execute(
            "DELETE FROM frontier WHERE branch_ref = ?1",
            params![from_ref],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn reattribute_branch_claims(&mut self, from_ref: &str, to_ref: &str) -> Result<()> {
        self.conn.execute(
            "UPDATE nodes SET branch_ref = ?1 WHERE kind = 'claim' AND branch_ref = ?2",
            params![to_ref, from_ref],
        )?;
        Ok(())
    }

    /// Load effective frontier for `branch_ref`. A workcopy branch overlays `main`'s frontier.
    fn effective_frontier(
        &self,
        branch_ref: &str,
    ) -> Result<HashMap<String, (String, Option<String>)>> {
        let mut map = HashMap::new();
        if branch_ref != "main" {
            let mut stmt = self.conn.prepare(
                "SELECT slot, content_sha256, node_id FROM frontier WHERE branch_ref = 'main'",
            )?;
            let rows = stmt.query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, Option<String>>(2)?,
                ))
            })?;
            for row in rows {
                let (slot, sha, nid) = row?;
                map.insert(slot, (sha, nid));
            }
        }
        let mut stmt = self
            .conn
            .prepare("SELECT slot, content_sha256, node_id FROM frontier WHERE branch_ref = ?1")?;
        let rows = stmt.query_map(params![branch_ref], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, Option<String>>(2)?,
            ))
        })?;
        for row in rows {
            let (slot, sha, nid) = row?;
            map.insert(slot, (sha, nid));
        }
        Ok(map)
    }

    /// Check whether an artifact/slice node is fresh on `frontier`, applying **Early Cutoff**:
    /// 1. Its `slot` must exist in `frontier` with an identical `content_sha256`.
    /// 2. If `frontier` points to a fresher `node_id` for that slot (a newer re-export that
    ///    produced the exact same `content_sha256`), we inspect that freshest `node_id`'s
    ///    `DerivedFrom` chain ?? if all its upstream sources match `frontier`, Early Cutoff holds!
    fn check_artifact_fresh(
        &self,
        artifact_node_id: &str,
        frontier: &HashMap<String, (String, Option<String>)>,
        memo: &mut HashMap<String, Result<(), String>>,
    ) -> Result<(), String> {
        if let Some(cached) = memo.get(artifact_node_id) {
            return cached.clone();
        }
        let res = self.eval_artifact_fresh(artifact_node_id, frontier, memo, &mut HashSet::new());
        memo.insert(artifact_node_id.to_owned(), res.clone());
        res
    }

    fn eval_artifact_fresh(
        &self,
        artifact_node_id: &str,
        frontier: &HashMap<String, (String, Option<String>)>,
        memo: &mut HashMap<String, Result<(), String>>,
        visiting: &mut HashSet<String>,
    ) -> Result<(), String> {
        if !visiting.insert(artifact_node_id.to_owned()) {
            return Ok(());
        }
        let row: Option<(Option<String>, Option<String>)> = self
            .conn
            .query_row(
                "SELECT slot, content_sha256 FROM nodes WHERE node_id = ?1",
                params![artifact_node_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(|e| format!("db error: {e}"))?;
        let Some((Some(slot), Some(sha))) = row else {
            return Ok(());
        };
        let Some((live_sha, live_node_id)) = frontier.get(&slot) else {
            return Err(format!("artifact removed from active frontier: {slot}"));
        };
        if live_sha != &sha {
            return Err(format!("artifact changed: {slot}"));
        }
        // Early Cutoff check: inspect DerivedFrom ancestors on the freshest node for this slot
        // (which has the exact same content_sha256).
        let check_id = live_node_id.as_deref().unwrap_or(artifact_node_id);
        let mut stmt = self
            .conn
            .prepare("SELECT dst FROM edges WHERE src = ?1 AND rel = 'derived_from'")
            .map_err(|e| format!("db error: {e}"))?;
        let parents: Vec<String> = stmt
            .query_map(params![check_id], |r| r.get(0))
            .map_err(|e| format!("db error: {e}"))?
            .filter_map(Result::ok)
            .collect();
        for parent in parents {
            if let Err(why) = self.check_artifact_fresh(&parent, frontier, memo) {
                return Err(format!(
                    "upstream input of {slot} changed ({why}); re-derive to verify early cutoff"
                ));
            }
        }
        Ok(())
    }

    /// Evaluate live staleness & open defeaters for claims visible on `branch_ref`.
    pub fn list_claims(
        &self,
        branch_ref: &str,
        include_inactive: bool,
    ) -> Result<Vec<DagClaimView>> {
        let frontier = self.effective_frontier(branch_ref)?;
        let mut memo = HashMap::new();

        // Claims visible on `main`: only `branch_ref = 'main'`.
        // Claims visible on `workcopy/<id>`: `main` + `workcopy/<id>`.
        let sql = if branch_ref == "main" {
            if include_inactive {
                "SELECT node_id, subject, verdict, source, branch_ref, signer_key_id, signer_trust, is_active, created_unix_ms, payload_json
                 FROM nodes WHERE kind = 'claim' AND branch_ref = 'main' ORDER BY created_unix_ms ASC, node_id ASC"
            } else {
                "SELECT node_id, subject, verdict, source, branch_ref, signer_key_id, signer_trust, is_active, created_unix_ms, payload_json
                 FROM nodes WHERE kind = 'claim' AND branch_ref = 'main' AND is_active = 1 ORDER BY created_unix_ms ASC, node_id ASC"
            }
        } else if include_inactive {
            "SELECT node_id, subject, verdict, source, branch_ref, signer_key_id, signer_trust, is_active, created_unix_ms, payload_json
             FROM nodes WHERE kind = 'claim' AND branch_ref IN ('main', ?1) ORDER BY created_unix_ms ASC, node_id ASC"
        } else {
            "SELECT node_id, subject, verdict, source, branch_ref, signer_key_id, signer_trust, is_active, created_unix_ms, payload_json
             FROM nodes WHERE kind = 'claim' AND branch_ref IN ('main', ?1) AND is_active = 1 ORDER BY created_unix_ms ASC, node_id ASC"
        };

        let mut stmt = self.conn.prepare(sql)?;
        let mut raw_rows = Vec::new();
        let collect = |r: &rusqlite::Row<'_>| -> rusqlite::Result<_> {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, Option<String>>(2)?,
                r.get::<_, Option<String>>(3)?,
                r.get::<_, Option<String>>(4)?,
                r.get::<_, String>(5)?,
                r.get::<_, String>(6)?,
                r.get::<_, i64>(7)?,
                r.get::<_, i64>(8)?,
                r.get::<_, String>(9)?,
            ))
        };
        if branch_ref == "main" {
            for r in stmt.query_map([], collect)? {
                raw_rows.push(r?);
            }
        } else {
            for r in stmt.query_map(params![branch_ref], collect)? {
                raw_rows.push(r?);
            }
        }

        // Bulk-load claim edges in two queries instead of 2*N per-row queries.
        let mut used_map: HashMap<String, Vec<String>> = HashMap::new();
        {
            let mut s = self.conn.prepare(
                "SELECT e.src, e.dst FROM edges e JOIN nodes n ON n.node_id = e.src WHERE n.kind = 'claim' AND e.rel = 'used'",
            )?;
            for row in s.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))? {
                let (src, dst) = row?;
                used_map.entry(src).or_default().push(dst);
            }
        }
        let mut defeater_map: HashMap<String, Vec<String>> = HashMap::new();
        {
            let mut s = self.conn.prepare(
                "SELECT e.dst, e.src FROM edges e JOIN nodes d ON d.node_id = e.src
                 WHERE e.rel = 'defeats' AND d.is_active = 1 AND d.signer_trust != 'tampered'",
            )?;
            for row in s.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))? {
                let (dst, src) = row?;
                defeater_map.entry(dst).or_default().push(src);
            }
        }

        let mut out = Vec::with_capacity(raw_rows.len());
        for (
            node_id,
            subject,
            verdict,
            source_str,
            claim_branch,
            signer_key_id,
            trust_str,
            is_active,
            created_unix_ms,
            payload_json,
        ) in raw_rows
        {
            let trust = SignerTrust::from_db(&trust_str);
            let claim_body: Option<ClaimBody> =
                serde_json::from_str::<InTotoStatement>(&payload_json)
                    .ok()
                    .and_then(|s| match s.predicate.body {
                        NodeBody::Claim(c) => Some(c),
                        _ => None,
                    });
            let mut stale_reasons = Vec::new();
            let mut eff_verdict = verdict.unwrap_or_else(|| "unverified".to_owned());
            let mut eff_source = source_str
                .as_deref()
                .and_then(|s| serde_json::from_value::<EvidenceSource>(serde_json::json!(s)).ok())
                .unwrap_or(EvidenceSource::Unverified);
            let mut confirmed_via = claim_body.as_ref().and_then(|c| c.confirmed_via.clone());

            if trust == SignerTrust::Tampered {
                stale_reasons.push(format!(
                    "tampered DAG envelope; claims {eff_verdict:?} from {eff_source:?}"
                ));
                eff_verdict = "unverified".to_owned();
                eff_source = EvidenceSource::Unverified;
                confirmed_via = None;
            }

            if let Some(used_targets) = used_map.get(&node_id) {
                for target in used_targets {
                    if let Err(reason) = self.check_artifact_fresh(target, &frontier, &mut memo)
                        && !stale_reasons.contains(&reason)
                    {
                        stale_reasons.push(reason);
                    }
                }
            }

            let open_defeaters = defeater_map.remove(&node_id).unwrap_or_default();

            out.push(DagClaimView {
                node_id,
                subject,
                verdict: eff_verdict,
                source: eff_source,
                reference: claim_body
                    .as_ref()
                    .map(|c| c.reference.clone())
                    .unwrap_or_default(),
                branch_ref: claim_branch.unwrap_or_else(|| "main".to_owned()),
                is_active: is_active != 0,
                stale: !stale_reasons.is_empty(),
                stale_reasons,
                open_defeaters,
                signer_key_id,
                signer_trust: trust,
                created_unix_ms: created_unix_ms as u64,
                confirmed_via,
                legacy_id: claim_body.and_then(|c| c.legacy_id),
            });
        }
        Ok(out)
    }

    /// Lightweight staleness summary for active claims (skips JSON parsing; shared by `status()`
    /// and `requirements_matrix()` so polling stays in the low single-digit millisecond range).
    fn active_claim_summaries(
        &self,
        branch_ref: &str,
        frontier: &HashMap<String, (String, Option<String>)>,
    ) -> Result<HashMap<String, (String, SignerTrust, bool, bool)>> {
        let mut memo = HashMap::new();
        let mut used_map: HashMap<String, Vec<String>> = HashMap::new();
        {
            let mut s = self.conn.prepare(
                "SELECT e.src, e.dst FROM edges e JOIN nodes n ON n.node_id = e.src
                 WHERE n.kind = 'claim' AND n.is_active = 1 AND e.rel = 'used'",
            )?;
            for row in s.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))? {
                let (src, dst) = row?;
                used_map.entry(src).or_default().push(dst);
            }
        }
        let mut defeated_claims: HashSet<String> = HashSet::new();
        {
            let mut s = self.conn.prepare(
                "SELECT DISTINCT e.dst FROM edges e JOIN nodes d ON d.node_id = e.src
                 WHERE e.rel = 'defeats' AND d.is_active = 1 AND d.signer_trust != 'tampered'",
            )?;
            for row in s.query_map([], |r| r.get::<_, String>(0))? {
                defeated_claims.insert(row?);
            }
        }
        let sql = if branch_ref == "main" {
            "SELECT node_id, verdict, signer_trust FROM nodes WHERE kind = 'claim' AND branch_ref = 'main' AND is_active = 1"
        } else {
            "SELECT node_id, verdict, signer_trust FROM nodes WHERE kind = 'claim' AND branch_ref IN ('main', ?1) AND is_active = 1"
        };
        let mut stmt = self.conn.prepare(sql)?;
        let mut out = HashMap::new();
        let mut push = |nid: String, verdict: Option<String>, trust_s: String| {
            let trust = SignerTrust::from_db(&trust_s);
            let mut stale = trust == SignerTrust::Tampered;
            if !stale && let Some(targets) = used_map.get(&nid) {
                for target in targets {
                    if self
                        .check_artifact_fresh(target, frontier, &mut memo)
                        .is_err()
                    {
                        stale = true;
                        break;
                    }
                }
            }
            let eff_verdict = if trust == SignerTrust::Tampered {
                "unverified".to_owned()
            } else {
                verdict.unwrap_or_else(|| "unverified".to_owned())
            };
            let has_defeater = defeated_claims.contains(&nid);
            out.insert(nid, (eff_verdict, trust, stale, has_defeater));
        };
        if branch_ref == "main" {
            for r in stmt.query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, Option<String>>(1)?,
                    r.get::<_, String>(2)?,
                ))
            })? {
                let (nid, v, t) = r?;
                push(nid, v, t);
            }
        } else {
            for r in stmt.query_map(params![branch_ref], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, Option<String>>(1)?,
                    r.get::<_, String>(2)?,
                ))
            })? {
                let (nid, v, t) = r?;
                push(nid, v, t);
            }
        }
        Ok(out)
    }

    /// Requirement Traceability Matrix (RTM) for all requirements in `branch_ref`'s active frontier.
    pub fn requirements_matrix(&self, branch_ref: &str) -> Result<Vec<RtmRow>> {
        let frontier = self.effective_frontier(branch_ref)?;
        let summaries = self.active_claim_summaries(branch_ref, &frontier)?;
        self.requirements_matrix_with_summaries(&frontier, &summaries)
    }

    fn requirements_matrix_with_summaries(
        &self,
        frontier: &HashMap<String, (String, Option<String>)>,
        active_claims: &HashMap<String, (String, SignerTrust, bool, bool)>,
    ) -> Result<Vec<RtmRow>> {
        // Active requirement nodes: group ALL valid Requirement nodes matching the active
        // (slot, slice_sha256) so claims pointing to any node with the unchanged slice digest
        // (including across re-syncs or Git branches) stay linked cleanly.
        let mut req_stmt = self.conn.prepare(
            "
            SELECT node_id, subject, slot, content_sha256
            FROM nodes
            WHERE kind = 'requirement' AND signer_trust != 'tampered'
            ORDER BY subject ASC, created_unix_ms DESC
            ",
        )?;
        let mut active_reqs: BTreeMap<String, (Vec<String>, String)> = BTreeMap::new();
        for row in req_stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, Option<String>>(2)?,
                r.get::<_, Option<String>>(3)?,
            ))
        })? {
            let (nid, req_id, slot, sha) = row?;
            let (Some(slot), Some(sha)) = (slot, sha) else {
                continue;
            };
            if frontier.get(&slot).is_some_and(|(live, _)| live == &sha) {
                active_reqs
                    .entry(req_id)
                    .or_insert_with(|| (Vec::new(), sha))
                    .0
                    .push(nid);
            }
        }

        let mut req_edges: HashMap<String, Vec<(String, String)>> = HashMap::new();
        {
            let mut s = self.conn.prepare(
                "SELECT e.dst, e.src, e.rel FROM edges e
                 JOIN nodes r ON r.node_id = e.dst
                 WHERE r.kind = 'requirement' AND e.rel IN ('supports', 'defeats')",
            )?;
            for row in s.query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                ))
            })? {
                let (dst, src, rel) = row?;
                req_edges.entry(dst).or_default().push((src, rel));
            }
        }

        let mut rows = Vec::with_capacity(active_reqs.len());
        for (req_id, (req_node_ids, slice_sha256)) in active_reqs {
            let primary_node_id = req_node_ids[0].clone();
            let mut supporting_set = BTreeSet::new();
            let mut defeating_set = BTreeSet::new();
            let mut active_pass_count = 0usize;
            let mut open_defeater_count = 0usize;
            let mut stale_support_count = 0usize;

            for req_nid in &req_node_ids {
                if let Some(edges) = req_edges.get(req_nid) {
                    for (src, rel) in edges {
                        let Some((verdict, trust, stale, _)) = active_claims.get(src) else {
                            continue;
                        };
                        match rel.as_str() {
                            "supports" => {
                                if supporting_set.insert(src.clone()) {
                                    if *stale {
                                        stale_support_count += 1;
                                    } else if verdict == "pass"
                                        && trust.is_cryptographically_valid()
                                    {
                                        active_pass_count += 1;
                                    }
                                }
                            }
                            "defeats" if !*stale && defeating_set.insert(src.clone()) => {
                                open_defeater_count += 1;
                            }
                            _ => {}
                        }
                    }
                }
            }

            let status = if open_defeater_count > 0 {
                RtmStatus::Defeated
            } else if active_pass_count > 0 {
                RtmStatus::Verified
            } else if stale_support_count > 0 {
                RtmStatus::Stale
            } else {
                RtmStatus::Unverified
            };

            rows.push(RtmRow {
                requirement_id: req_id,
                node_id: primary_node_id,
                slice_sha256,
                status,
                active_pass_count,
                open_defeater_count,
                stale_support_count,
                supporting_claims: supporting_set.into_iter().collect(),
                defeating_claims: defeating_set.into_iter().collect(),
            });
        }
        Ok(rows)
    }

    /// Summary status for `workspace_status` (sub-millisecond indexed query).
    pub fn status(&self, branch_ref: &str) -> Result<DagStatus> {
        let frontier = self.effective_frontier(branch_ref)?;
        let summaries = self.active_claim_summaries(branch_ref, &frontier)?;
        let rtm = self.requirements_matrix_with_summaries(&frontier, &summaries)?;
        let total_nodes: i64 = self
            .conn
            .query_row("SELECT COUNT(*) FROM nodes", [], |r| r.get(0))?;
        let tampered_nodes: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM nodes WHERE signer_trust = 'tampered'",
            [],
            |r| r.get(0),
        )?;
        let external_key_nodes: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM nodes WHERE signer_trust = 'verifiedExternalKey'",
            [],
            |r| r.get(0),
        )?;

        let active_claims = summaries.len();
        let active_stale_claims = summaries.values().filter(|(_, _, stale, _)| *stale).count();
        let open_defeaters = summaries
            .values()
            .filter(|(verdict, _, stale, has_def)| !*stale && (verdict == "fail" || *has_def))
            .count();
        let unverified_requirements = rtm
            .iter()
            .filter(|r| r.status != RtmStatus::Verified)
            .count();

        Ok(DagStatus {
            branch_ref: branch_ref.to_owned(),
            total_nodes: total_nodes as usize,
            active_claims,
            active_stale_claims,
            open_defeaters,
            unverified_requirements,
            tampered_nodes: tampered_nodes as usize,
            external_key_nodes: external_key_nodes as usize,
        })
    }

    /// Recursive CTE blast-radius impact query: given a changed Artifact/Requirement/Slice node,
    /// return every downstream Artifact, Activity, active Claim, and Requirement impacted.
    pub fn blast_radius(&self, root_node_id: &str, branch_ref: &str) -> Result<BlastRadiusReport> {
        let mut stmt = self.conn.prepare(
            "
            WITH RECURSIVE affected(id) AS (
                SELECT ?1
                UNION
                SELECT e.src FROM edges e
                JOIN affected a ON e.dst = a.id
                WHERE e.rel IN ('derived_from', 'used', 'generated', 'supports', 'defeats', 'in_slice')
            )
            SELECT n.node_id, n.kind, n.is_active, n.branch_ref
            FROM affected a
            JOIN nodes n ON n.node_id = a.id
            WHERE n.node_id != ?1
            ORDER BY n.created_unix_ms ASC, n.node_id ASC
            ",
        )?;
        let mut report = BlastRadiusReport {
            root_node_id: root_node_id.to_owned(),
            affected_artifacts: Vec::new(),
            affected_activities: Vec::new(),
            affected_active_claims: Vec::new(),
            affected_requirements: Vec::new(),
        };
        for row in stmt.query_map(params![root_node_id], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, i64>(2)?,
                r.get::<_, Option<String>>(3)?,
            ))
        })? {
            let (nid, kind, is_active, c_branch) = row?;
            match kind.as_str() {
                "artifact" | "slice_manifest" => report.affected_artifacts.push(nid),
                "activity" => report.affected_activities.push(nid),
                "claim"
                    if is_active != 0
                        && (branch_ref == "main" && c_branch.as_deref() == Some("main")
                            || branch_ref != "main"
                                && matches!(c_branch.as_deref(), Some("main") | Some(_) if c_branch.as_deref() == Some("main") || c_branch.as_deref() == Some(branch_ref))) =>
                {
                    report.affected_active_claims.push(nid);
                }
                "requirement" => report.affected_requirements.push(nid),
                _ => {}
            }
        }
        Ok(report)
    }

    /// Topologically ordered incremental recheck plan:
    /// Walks upstream from every active stale claim through its supporting Observations and
    /// producing Activities, ordering upstream export Activities (depth 0) before downstream
    /// verification Activities (depth 1+), carrying the exact saved `plugin_id`, `tool`, and
    /// `arguments` so callers can re-execute incrementally and benefit from Early Cutoff.
    pub fn topological_recheck_plan(
        &self,
        branch_ref: &str,
    ) -> Result<Vec<TopologicalRecheckStep>> {
        let stale_claims: Vec<DagClaimView> = self
            .list_claims(branch_ref, false)?
            .into_iter()
            .filter(|c| c.stale && c.signer_trust != SignerTrust::Tampered)
            .collect();
        if stale_claims.is_empty() {
            return Ok(Vec::new());
        }

        // Map activity_id -> (affected claim subjects, stale reasons, upstream activity dependencies).
        let mut activity_claims: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        let mut activity_reasons: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        let mut act_deps: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();

        let mut incoming_stmt = self
            .conn
            .prepare("SELECT src, rel FROM edges WHERE dst = ?1")?;
        let mut outgoing_stmt = self
            .conn
            .prepare("SELECT dst, rel FROM edges WHERE src = ?1")?;
        let mut kind_stmt = self
            .conn
            .prepare("SELECT kind FROM nodes WHERE node_id = ?1")?;

        let kind_of = |stmt: &mut rusqlite::Statement<'_>, id: &str| -> Option<String> {
            stmt.query_row(params![id], |r| r.get(0))
                .optional()
                .ok()
                .flatten()
        };

        for claim in &stale_claims {
            // Walk upstream from claim via `used` / incoming `supports` -> Observation -> generating Activity -> input Artifact -> generating Activity.
            let mut queue: VecDeque<(String, Option<String>)> = VecDeque::new();
            let mut visited = HashSet::new();
            queue.push_back((claim.node_id.clone(), None));

            while let Some((cur, downstream_act)) = queue.pop_front() {
                if !visited.insert((cur.clone(), downstream_act.clone())) {
                    continue;
                }
                let cur_kind = kind_of(&mut kind_stmt, &cur);
                let next_downstream = if cur_kind.as_deref() == Some("activity") {
                    activity_claims
                        .entry(cur.clone())
                        .or_default()
                        .insert(claim.subject.clone());
                    activity_reasons
                        .entry(cur.clone())
                        .or_default()
                        .extend(claim.stale_reasons.iter().cloned());
                    act_deps.entry(cur.clone()).or_default();
                    if let Some(down) = &downstream_act
                        && down != &cur
                    {
                        act_deps
                            .entry(down.clone())
                            .or_default()
                            .insert(cur.clone());
                    }
                    Some(cur.clone())
                } else {
                    downstream_act.clone()
                };

                // Outgoing `used` / `derived_from`
                for row in outgoing_stmt.query_map(params![&cur], |r| {
                    Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
                })? {
                    let (dst, rel) = row?;
                    if matches!(rel.as_str(), "used" | "derived_from") {
                        queue.push_back((dst, next_downstream.clone()));
                    }
                }
                // Incoming `generated` (Activity --generated--> Observation/Artifact) or `supports` (Observation --supports--> Claim)
                for row in incoming_stmt.query_map(params![&cur], |r| {
                    Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
                })? {
                    let (src, rel) = row?;
                    if matches!(rel.as_str(), "generated" | "supports") {
                        queue.push_back((src, next_downstream.clone()));
                    }
                }
            }
        }

        if act_deps.is_empty() {
            return Ok(Vec::new());
        }

        // Kahn's topological layering: depth(node) = 0 if no upstream activities, else 1 + max(depth(upstream)).
        let mut in_deg: BTreeMap<String, usize> = BTreeMap::new();
        let mut dependents: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for (act, deps) in &act_deps {
            in_deg.insert(act.clone(), deps.len());
            for d in deps {
                dependents.entry(d.clone()).or_default().push(act.clone());
            }
        }
        let mut ready: VecDeque<(String, usize)> = in_deg
            .iter()
            .filter(|(_, deg)| **deg == 0)
            .map(|(id, _)| (id.clone(), 0))
            .collect();
        let mut ordered: Vec<(usize, String)> = Vec::new();
        let mut depth_map: HashMap<String, usize> = HashMap::new();

        while let Some((act, d)) = ready.pop_front() {
            ordered.push((d, act.clone()));
            if let Some(children) = dependents.get(&act) {
                for child in children {
                    let entry = depth_map.entry(child.clone()).or_insert(0);
                    *entry = (*entry).max(d + 1);
                    if let Some(deg) = in_deg.get_mut(child) {
                        *deg = deg.saturating_sub(1);
                        if *deg == 0 {
                            ready.push_back((child.clone(), depth_map[child]));
                        }
                    }
                }
            }
        }
        ordered.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));

        let mut payload_stmt = self
            .conn
            .prepare("SELECT payload_json FROM nodes WHERE node_id = ?1")?;
        let mut steps = Vec::with_capacity(ordered.len());
        for (depth, act_id) in ordered {
            let Some(json_str): Option<String> = payload_stmt
                .query_row(params![&act_id], |r| r.get(0))
                .optional()?
            else {
                continue;
            };
            let Ok(stmt) = serde_json::from_str::<InTotoStatement>(&json_str) else {
                continue;
            };
            let NodeBody::Activity(act) = stmt.predicate.body else {
                continue;
            };
            steps.push(TopologicalRecheckStep {
                depth,
                activity_node_id: act_id.clone(),
                plugin_id: act.plugin_id,
                tool: act.tool,
                arguments: act.arguments,
                stale_inputs: activity_reasons
                    .remove(&act_id)
                    .map(|s| s.into_iter().collect())
                    .unwrap_or_default(),
                affected_claims: activity_claims
                    .remove(&act_id)
                    .map(|s| s.into_iter().collect())
                    .unwrap_or_default(),
            });
        }
        Ok(steps)
    }

    /// Extract the full causal/provenance subgraph rooted at `root_node_id` (for UI & bundle export).
    pub fn trace_subgraph(&self, root_node_id: &str) -> Result<TraceSubgraph> {
        let mut visited = BTreeSet::new();
        let mut queue = VecDeque::new();
        let mut edges = BTreeSet::new();
        queue.push_back(root_node_id.to_owned());

        let mut out_stmt = self
            .conn
            .prepare("SELECT dst, rel FROM edges WHERE src = ?1")?;
        let mut in_stmt = self.conn.prepare(
            "SELECT src, rel FROM edges WHERE dst = ?1 AND rel IN ('generated', 'supports', 'defeats')",
        )?;

        while let Some(cur) = queue.pop_front() {
            if !visited.insert(cur.clone()) {
                continue;
            }
            for row in out_stmt.query_map(params![&cur], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })? {
                let (dst, rel_s) = row?;
                if let Some(rel) = EdgeRel::from_db(&rel_s) {
                    edges.insert((cur.clone(), dst.clone(), rel));
                    if !visited.contains(&dst) {
                        queue.push_back(dst);
                    }
                }
            }
            for row in in_stmt.query_map(params![&cur], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })? {
                let (src, rel_s) = row?;
                if let Some(rel) = EdgeRel::from_db(&rel_s) {
                    edges.insert((src.clone(), cur.clone(), rel));
                    if !visited.contains(&src) {
                        queue.push_back(src);
                    }
                }
            }
        }

        let mut node_stmt = self.conn.prepare(
            "SELECT node_id, kind, subject, verdict, signer_key_id, signer_trust, created_unix_ms FROM nodes WHERE node_id = ?1",
        )?;
        let mut nodes = Vec::new();
        for id in &visited {
            if let Some(row) = node_stmt
                .query_row(params![id], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, Option<String>>(2)?,
                        r.get::<_, Option<String>>(3)?,
                        r.get::<_, String>(4)?,
                        r.get::<_, String>(5)?,
                        r.get::<_, i64>(6)?,
                    ))
                })
                .optional()?
                && let Some(kind) = NodeKind::from_db(&row.1)
            {
                nodes.push(TraceNodeSummary {
                    node_id: row.0,
                    kind,
                    subject: row.2.unwrap_or_default(),
                    verdict: row.3,
                    signer_key_id: row.4,
                    signer_trust: SignerTrust::from_db(&row.5),
                    created_unix_ms: row.6 as u64,
                });
            }
        }

        Ok(TraceSubgraph {
            root_node_id: root_node_id.to_owned(),
            nodes,
            edges: edges
                .into_iter()
                .map(|(src, dst, rel)| TraceEdgeSummary { src, dst, rel })
                .collect(),
        })
    }

    /// Look up the [`ActivityBody`] of a previously recorded Activity node by `run_uri`.
    pub fn find_activity_by_run_uri(
        &self,
        run_uri: &str,
    ) -> Result<Option<(String, ActivityBody, SignerTrust)>> {
        // Fast path via indexed `slot = run_uri` (fallback scan for nodes indexed before slot population).
        let mut indexed = self.conn.prepare(
            "SELECT node_id, signer_trust, payload_json FROM nodes WHERE kind = 'activity' AND slot = ?1 ORDER BY created_unix_ms DESC LIMIT 1",
        )?;
        if let Some((nid, trust_s, json_str)) = indexed
            .query_row(params![run_uri], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                ))
            })
            .optional()?
            && let Ok(stmt) = serde_json::from_str::<InTotoStatement>(&json_str)
            && let NodeBody::Activity(act) = stmt.predicate.body
            && act.run_uri == run_uri
        {
            return Ok(Some((nid, act, SignerTrust::from_db(&trust_s))));
        }

        let mut stmt = self.conn.prepare(
            "SELECT node_id, signer_trust, payload_json FROM nodes WHERE kind = 'activity' AND slot IS NULL",
        )?;
        for row in stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })? {
            let (nid, trust_s, json_str) = row?;
            if let Ok(stmt) = serde_json::from_str::<InTotoStatement>(&json_str)
                && let NodeBody::Activity(act) = stmt.predicate.body
                && act.run_uri == run_uri
            {
                return Ok(Some((nid, act, SignerTrust::from_db(&trust_s))));
            }
        }
        Ok(None)
    }

    /// Reuse an existing valid Artifact node with matching `(slot, content_sha256)`.
    pub fn find_artifact_by_slot_sha(&self, slot: &str, sha256: &str) -> Result<Option<String>> {
        let hit: Option<String> = self
            .conn
            .query_row(
                "SELECT node_id FROM nodes WHERE kind = 'artifact' AND slot = ?1 AND content_sha256 = ?2 AND signer_trust != 'tampered' LIMIT 1",
                params![slot, sha256],
                |r| r.get(0),
            )
            .optional()?;
        Ok(hit)
    }

    /// Return the effective `(slot -> content_sha256)` frontier map for `branch_ref`
    /// (workcopy refs overlay `main`).
    pub fn frontier_map(&self, branch_ref: &str) -> Result<BTreeMap<String, String>> {
        let effective = self.effective_frontier(branch_ref)?;
        Ok(effective
            .into_iter()
            .map(|(slot, (sha, _))| (slot, sha))
            .collect())
    }

    /// Resolve a frontier slot (e.g. `slice:project.md:R-3`) on `branch_ref` (overlaying `main`).
    pub fn get_frontier_node(&self, branch_ref: &str, slot: &str) -> Result<Option<String>> {
        let hit: Option<Option<String>> = self
            .conn
            .query_row(
                "SELECT node_id FROM frontier WHERE branch_ref = ?1 AND slot = ?2",
                params![branch_ref, slot],
                |r| r.get(0),
            )
            .optional()?;
        if let Some(Some(nid)) = hit {
            return Ok(Some(nid));
        }
        if branch_ref != "main" {
            let main_hit: Option<Option<String>> = self
                .conn
                .query_row(
                    "SELECT node_id FROM frontier WHERE branch_ref = 'main' AND slot = ?1",
                    params![slot],
                    |r| r.get(0),
                )
                .optional()?;
            if let Some(Some(nid)) = main_hit {
                return Ok(Some(nid));
            }
        }
        Ok(None)
    }

    /// Look up a Claim node ID by its legacy numeric `evidence.jsonl` ID.
    pub fn find_claim_by_legacy_id(&self, legacy_id: u64) -> Result<Option<String>> {
        let mut stmt = self.conn.prepare(
            "SELECT node_id, payload_json FROM nodes WHERE kind = 'claim' AND signer_trust != 'tampered' ORDER BY created_unix_ms DESC",
        )?;
        for row in stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))? {
            let (nid, json_str) = row?;
            if let Ok(stmt) = serde_json::from_str::<InTotoStatement>(&json_str)
                && let NodeBody::Claim(c) = stmt.predicate.body
                && c.legacy_id == Some(legacy_id)
            {
                return Ok(Some(nid));
            }
        }
        Ok(None)
    }

    /// Load a Claim node's signed body, signer trust, effective branch_ref, and active flag.
    pub fn get_claim_record(
        &self,
        node_id: &str,
    ) -> Result<Option<(ClaimBody, SignerTrust, String, bool)>> {
        let row: Option<(String, Option<String>, i64, String)> = self
            .conn
            .query_row(
                "SELECT signer_trust, branch_ref, is_active, payload_json FROM nodes WHERE node_id = ?1 AND kind = 'claim'",
                params![node_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()?;
        let Some((trust_s, branch_ref, is_active, payload_json)) = row else {
            return Ok(None);
        };
        let trust = SignerTrust::from_db(&trust_s);
        let Ok(stmt) = serde_json::from_str::<InTotoStatement>(&payload_json) else {
            return Ok(None);
        };
        let NodeBody::Claim(claim) = stmt.predicate.body else {
            return Ok(None);
        };
        Ok(Some((
            claim,
            trust,
            branch_ref.unwrap_or_else(|| "main".to_owned()),
            is_active != 0,
        )))
    }

    /// Return the node's [`NodeKind`] if present and not tampered.
    pub fn node_kind(&self, node_id: &str) -> Result<Option<NodeKind>> {
        let row: Option<String> = self
            .conn
            .query_row(
                "SELECT kind FROM nodes WHERE node_id = ?1 AND signer_trust != 'tampered'",
                params![node_id],
                |r| r.get(0),
            )
            .optional()?;
        Ok(row.and_then(|s| NodeKind::from_db(&s)))
    }

    /// List all stored node IDs (for bundle export or diagnostics).
    pub fn all_node_ids(&self) -> Result<Vec<String>> {
        let mut stmt = self
            .conn
            .prepare("SELECT node_id FROM nodes ORDER BY created_unix_ms ASC, node_id ASC")?;
        let ids = stmt
            .query_map([], |r| r.get(0))?
            .filter_map(Result::ok)
            .collect();
        Ok(ids)
    }
}

fn extract_node_columns(body: &NodeBody) -> (Option<String>, Option<String>, Option<String>) {
    match body {
        NodeBody::Artifact(a) => (Some(a.slot.clone()), Some(a.content_sha256.clone()), None),
        NodeBody::SliceManifest(s) => (
            Some(format!("slice-root:{}", s.manifest.source_slot)),
            Some(s.manifest.root_sha256.clone()),
            None,
        ),
        NodeBody::Requirement(r) => (
            Some(format!("slice:{}:{}", r.source_slot, r.item_id)),
            Some(r.slice_sha256.clone()),
            None,
        ),
        NodeBody::Decision(d) => (
            Some(format!("slice:{}:{}", d.source_slot, d.item_id)),
            Some(d.slice_sha256.clone()),
            None,
        ),
        NodeBody::Claim(c) => (None, None, Some(c.branch_ref.clone())),
        NodeBody::Activity(a) => (Some(a.run_uri.clone()), None, None),
        NodeBody::Observation(_) => (None, None, None),
    }
}
