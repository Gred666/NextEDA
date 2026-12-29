//! Zero-IR Content-Addressed Merkle DAG Evidence Engine (#588).
//!
//! Replaces the single-file linear HMAC chain (`chain.rs` / `seal.rs`), unsealed receipts
//! (`receipts.rs`), and legacy hardcoded circuit-object pseudo-IR with:
//! - Immutable DSSE v1 + Ed25519 signed **in-toto Statement v1** nodes stored by content hash.
//! - Asymmetric per-device Ed25519 keys (`nexteda-crypto-ed25519`) + project public-key [`TrustBook`],
//!   enabling offline verification across laptops, teammates, CI, and factory delivery bundles.
//! - Collision-free Git multi-branch merges (set union of content-addressed objects).
//! - Rebuildable SQLite WAL materialized index (`rusqlite`) with sub-millisecond status,
//!   Requirement Traceability Matrix (RTM), recursive CTE blast-radius, Early Cutoff, and
//!   topologically ordered recheck plans.
//! - Explicit OMG SACM / Eliminative Argumentation edges (`supports`, `defeats`, `supersedes`,
//!   `waives`) and lightweight workcopy branch refs (`refs/workcopy/<id>`).

pub mod dsse;
pub mod index;
pub mod keys;
pub mod legacy;
pub mod model;
pub mod slice;
pub mod store;

use anyhow::Result;
use dsse::{DsseEnvelope, IN_TOTO_PAYLOAD_TYPE, sign_ed25519, verify_ed25519};
use index::{DagIndex, IndexedNode};
use keys::{DeviceSigner, PublicSignerRecord, SignerTrust, TrustBook, unix_ms};
use model::{
    ActivityBody, ArtifactBody, BlastRadiusReport, BranchRef, ClaimBody, DAG_PREDICATE_TYPE,
    DagClaimView, DagEdge, DagNodePayload, DagStatus, DocumentItemBody, EdgeRel,
    IN_TOTO_STATEMENT_TYPE, InTotoStatement, NodeBody, ObservationBody, REF_SCHEMA_VERSION, RtmRow,
    SliceManifestBody, StatementSubject, TopologicalRecheckStep, TraceSubgraph,
};
use nexteda_plugin_sdk::SliceManifest;
use nexteda_plugin_sdk::hex_sha256;
use slice::slice_numbered_markdown;
use std::collections::BTreeMap;
use std::path::Path;
use store::{ObjectStore, validate_ref_name};

pub const DAG_NODE_SCHEMA_VERSION: u32 = 1;

/// High-level handle to one project's Content-Addressed Evidence DAG.
#[derive(Debug)]
pub struct EvidenceDag {
    store: ObjectStore,
    index: DagIndex,
    signer: DeviceSigner,
    trust: TrustBook,
}

impl EvidenceDag {
    /// Open or initialize a DAG at `dag_root` using this machine's Ed25519 key in `data_dir`.
    /// Automatically publishes the local public key and ingests any newly merged objects on disk.
    pub fn open(dag_root: &Path, data_dir: &Path) -> Result<Self> {
        let store = ObjectStore::open(dag_root.to_path_buf())?;
        let signer = DeviceSigner::load_or_create(data_dir)?;
        TrustBook::publish_local(dag_root, &signer)?;
        let trust = TrustBook::load(dag_root, &signer)?;
        let index = DagIndex::open(&dag_root.join("index.sqlite"))?;
        let mut dag = Self {
            store,
            index,
            signer,
            trust,
        };
        // If this index was copied from another machine (different local key) or trusted peers
        // changed, rebuild so `SignerTrust` reflects THIS machine's perspective accurately.
        let trust_fp = dag.trust_fingerprint();
        if dag.index.get_meta("trust_fingerprint")?.as_deref() != Some(trust_fp.as_str()) {
            dag.rebuild_index()?;
        } else {
            dag.sync_from_disk()?;
        }
        Ok(dag)
    }

    fn trust_fingerprint(&self) -> String {
        let mut buf = format!("local:{}\n", self.signer.key_id());
        if let Ok(bytes) = std::fs::read(self.store.root().join("trusted-peers.json")) {
            buf.push_str(&hex_sha256(&bytes));
        }
        hex_sha256(buf.as_bytes())
    }

    pub fn local_key_id(&self) -> &str {
        self.signer.key_id()
    }

    pub fn local_pubkey_hex(&self) -> &str {
        self.signer.pubkey_hex()
    }

    pub fn store(&self) -> &ObjectStore {
        &self.store
    }

    pub fn signers(&self) -> Vec<PublicSignerRecord> {
        self.trust.all_signers()
    }

    /// Pin a collaborator or CI public key as [`SignerTrust::VerifiedTrustedPeer`] and re-verify.
    pub fn trust_peer(&mut self, pubkey_hex: &str, label: Option<String>) -> Result<String> {
        let kid = self
            .trust
            .trust_peer(self.store.root(), pubkey_hex, label)?;
        self.rebuild_index()?;
        Ok(kid)
    }

    /// Scan `objects/` and `refs/` on disk and ingest any new objects (e.g. after `git pull` /
    /// branch merge). Existing indexed nodes are skipped without reading their bytes; new nodes
    /// are verified once with Ed25519.
    pub fn sync_from_disk(&mut self) -> Result<usize> {
        self.trust = TrustBook::load(self.store.root(), &self.signer)?;
        let mut ingested = 0usize;
        for (node_id, path) in self.store.list_object_paths()? {
            if self.index.contains_node(&node_id)? {
                continue;
            }
            let raw_bytes = std::fs::read(&path)?;
            self.ingest_raw_object(&node_id, &raw_bytes)?;
            ingested += 1;
        }
        // Hydrate branch frontiers and promoted branch histories from refs/ if present.
        for (name, branch) in self.store.list_refs()? {
            let entries: BTreeMap<String, (String, Option<String>)> = branch
                .frontier
                .into_iter()
                .map(|(slot, val)| {
                    // Format: "<content_sha256>" or "<content_sha256>@<node_id>"
                    if let Some((sha, nid)) = val.split_once('@') {
                        (slot, (sha.to_owned(), Some(nid.to_owned())))
                    } else {
                        (slot, (val, None))
                    }
                })
                .collect();
            self.index.set_frontier(&name, &entries)?;
            for promoted in &branch.promoted_branches {
                self.index.reattribute_branch_claims(promoted, &name)?;
            }
        }
        Ok(ingested)
    }

    /// Drop the SQLite materialized index and rebuild it completely from immutable disk objects.
    pub fn rebuild_index(&mut self) -> Result<usize> {
        self.trust = TrustBook::load(self.store.root(), &self.signer)?;
        self.index.clear_all()?;
        let count = self.sync_from_disk()?;
        let fp = self.trust_fingerprint();
        self.index.set_meta("trust_fingerprint", &fp)?;
        Ok(count)
    }

    fn ingest_raw_object(&mut self, expected_node_id: &str, raw_bytes: &[u8]) -> Result<()> {
        if hex_sha256(raw_bytes) != expected_node_id {
            self.index.upsert_node(IndexedNode {
                node_id: expected_node_id,
                signer_key_id: "",
                signer_trust: SignerTrust::Tampered,
                statement: None,
                raw_payload_json: "",
            })?;
            return Ok(());
        }
        let Ok(envelope) = serde_json::from_slice::<DsseEnvelope>(raw_bytes) else {
            self.index.upsert_node(IndexedNode {
                node_id: expected_node_id,
                signer_key_id: "",
                signer_trust: SignerTrust::Tampered,
                statement: None,
                raw_payload_json: "",
            })?;
            return Ok(());
        };
        let key_id = envelope
            .signatures
            .first()
            .map(|s| s.keyid.as_str())
            .unwrap_or("");
        let (trust, verified_body) = match self.trust.lookup(key_id) {
            Some((pubkey_hex, tier)) => {
                match verify_ed25519(&envelope, IN_TOTO_PAYLOAD_TYPE, pubkey_hex, Some(key_id)) {
                    Ok(body) => (tier, Some(body)),
                    Err(_) => (SignerTrust::Tampered, None),
                }
            }
            None => (SignerTrust::Tampered, None),
        };
        let parsed: Option<(InTotoStatement, String)> = verified_body.and_then(|body| {
            let text = String::from_utf8(body).ok()?;
            let stmt: InTotoStatement = serde_json::from_str(&text).ok()?;
            if stmt.r#type != IN_TOTO_STATEMENT_TYPE || stmt.predicate_type != DAG_PREDICATE_TYPE {
                return None;
            }
            Some((stmt, text))
        });
        match parsed {
            Some((stmt, text)) => self.index.upsert_node(IndexedNode {
                node_id: expected_node_id,
                signer_key_id: key_id,
                signer_trust: trust,
                statement: Some(&stmt),
                raw_payload_json: &text,
            }),
            None => self.index.upsert_node(IndexedNode {
                node_id: expected_node_id,
                signer_key_id: key_id,
                signer_trust: SignerTrust::Tampered,
                statement: None,
                raw_payload_json: "",
            }),
        }
    }

    fn sign_and_store(
        &mut self,
        subjects: Vec<StatementSubject>,
        edges: Vec<DagEdge>,
        body: NodeBody,
    ) -> Result<String> {
        let statement = InTotoStatement {
            r#type: IN_TOTO_STATEMENT_TYPE.to_owned(),
            subject: subjects,
            predicate_type: DAG_PREDICATE_TYPE.to_owned(),
            predicate: DagNodePayload {
                schema_version: DAG_NODE_SCHEMA_VERSION,
                created_unix_ms: unix_ms(),
                edges,
                body,
            },
        };
        let raw_payload = serde_json::to_vec(&statement)?;
        let (node_id, _envelope, env_bytes) = sign_ed25519(
            IN_TOTO_PAYLOAD_TYPE,
            &raw_payload,
            self.signer.keypair(),
            self.signer.key_id(),
        )?;
        self.store.put_object(&node_id, &env_bytes)?;
        let payload_str = std::str::from_utf8(&raw_payload)?;
        self.index.upsert_node(IndexedNode {
            node_id: &node_id,
            signer_key_id: self.signer.key_id(),
            signer_trust: SignerTrust::VerifiedLocal,
            statement: Some(&statement),
            raw_payload_json: payload_str,
        })?;
        Ok(node_id)
    }

    /// Record an immutable Artifact node (project file or derived plugin output).
    pub fn record_artifact(
        &mut self,
        artifact: ArtifactBody,
        derived_from: Vec<String>,
    ) -> Result<String> {
        let subjects = vec![StatementSubject::sha256(
            artifact.slot.clone(),
            artifact.content_sha256.clone(),
        )];
        let edges = derived_from
            .into_iter()
            .map(|target| DagEdge {
                rel: EdgeRel::DerivedFrom,
                target,
            })
            .collect();
        self.sign_and_store(subjects, edges, NodeBody::Artifact(artifact))
    }

    /// Record a generic domain-agnostic [`SliceManifest`] node (`opaque_selector -> sha256`).
    pub fn record_slice_manifest(
        &mut self,
        manifest: SliceManifest,
        source_artifact_node_id: Option<String>,
    ) -> Result<String> {
        manifest.validate()?;
        let subjects = vec![StatementSubject::sha256(
            format!("slice-root:{}", manifest.source_slot),
            manifest.root_sha256.clone(),
        )];
        let edges = source_artifact_node_id
            .into_iter()
            .map(|target| DagEdge {
                rel: EdgeRel::DerivedFrom,
                target,
            })
            .collect();
        self.sign_and_store(
            subjects,
            edges,
            NodeBody::SliceManifest(SliceManifestBody { manifest }),
        )
    }

    /// Parse a numbered Markdown document (`project.md` `'R'` or `decisions.md` `'D'`) **once**,
    /// emit independent Requirement/Decision slice nodes plus a collection [`SliceManifest`], and
    /// update `branch_ref`'s frontier for those slices.
    pub fn sync_numbered_markdown(
        &mut self,
        branch_ref: &str,
        source_slot: &str,
        text: &str,
        prefix: char,
    ) -> Result<BTreeMap<String, String>> {
        validate_ref_name(branch_ref)?;
        let doc_sha = hex_sha256(text.as_bytes());
        let sliced = slice_numbered_markdown(source_slot, &doc_sha, text, prefix)?;
        let manifest_id = self.record_slice_manifest(sliced.manifest.clone(), None)?;

        let mut item_nodes = BTreeMap::new();
        let mut branch = self
            .store
            .read_ref(branch_ref)?
            .unwrap_or_else(|| BranchRef {
                schema_version: REF_SCHEMA_VERSION,
                name: branch_ref.to_owned(),
                updated_unix_ms: unix_ms(),
                frontier: BTreeMap::new(),
                promoted_branches: Vec::new(),
            });

        // Preserve unchanged slice nodes (same slot + same slice_sha256) so stable requirement
        // node IDs are reused across edits to unrelated sections.
        let slice_prefix = format!("slice:{source_slot}:");
        let previous_slices: BTreeMap<String, (String, Option<String>)> = branch
            .frontier
            .iter()
            .filter(|(k, _)| k.starts_with(&slice_prefix))
            .map(|(k, v)| {
                if let Some((sha, nid)) = v.split_once('@') {
                    (k.clone(), (sha.to_owned(), Some(nid.to_owned())))
                } else {
                    (k.clone(), (v.clone(), None))
                }
            })
            .collect();

        branch.frontier.retain(|k, _| !k.starts_with(&slice_prefix));
        branch.frontier.insert(
            format!("slice-root:{source_slot}"),
            format!("{}@{manifest_id}", sliced.manifest.root_sha256),
        );
        self.index.set_frontier_slot(
            branch_ref,
            &format!("slice-root:{source_slot}"),
            &sliced.manifest.root_sha256,
            Some(&manifest_id),
        )?;

        for (item_id, slice_sha) in &sliced.manifest.slices {
            let slot = format!("{slice_prefix}{item_id}");
            let nid = match previous_slices.get(&slot) {
                Some((prev_sha, Some(prev_nid)))
                    if prev_sha == slice_sha && self.index.contains_node(prev_nid)? =>
                {
                    prev_nid.clone()
                }
                _ => {
                    let body = DocumentItemBody {
                        item_id: item_id.clone(),
                        source_slot: source_slot.to_owned(),
                        slice_sha256: slice_sha.clone(),
                        excerpt: sliced.excerpts.get(item_id).cloned(),
                    };
                    let subjects = vec![StatementSubject::sha256(slot.clone(), slice_sha.clone())];
                    let edges = vec![DagEdge {
                        rel: EdgeRel::InSlice,
                        target: manifest_id.clone(),
                    }];
                    let node = if prefix == 'R' {
                        NodeBody::Requirement(body)
                    } else {
                        NodeBody::Decision(body)
                    };
                    self.sign_and_store(subjects, edges, node)?
                }
            };
            branch
                .frontier
                .insert(slot.clone(), format!("{slice_sha}@{nid}"));
            self.index
                .set_frontier_slot(branch_ref, &slot, slice_sha, Some(&nid))?;
            item_nodes.insert(item_id.clone(), nid);
        }

        branch.updated_unix_ms = unix_ms();
        self.store.write_ref(&branch)?;
        Ok(item_nodes)
    }

    /// Record a host-witnessed plugin/tool execution (`Activity`), replacing unsealed receipts.
    pub fn record_activity(
        &mut self,
        activity: ActivityBody,
        used_artifact_nodes: Vec<String>,
        generated_artifact_nodes: Vec<String>,
    ) -> Result<String> {
        let mut subjects: Vec<StatementSubject> = activity
            .outputs
            .iter()
            .map(|(path, sha)| StatementSubject::sha256(path.clone(), sha.clone()))
            .collect();
        if subjects.is_empty() {
            subjects.push(StatementSubject::sha256(
                activity.run_uri.clone(),
                activity.arguments_sha256.clone(),
            ));
        }
        let mut edges = Vec::new();
        for target in used_artifact_nodes {
            edges.push(DagEdge {
                rel: EdgeRel::Used,
                target,
            });
        }
        for target in generated_artifact_nodes {
            edges.push(DagEdge {
                rel: EdgeRel::Generated,
                target,
            });
        }
        self.sign_and_store(subjects, edges, NodeBody::Activity(activity))
    }

    /// Record a host-observed factual [`ObservationBody`] generated by an Activity or datasheet read.
    pub fn record_observation(
        &mut self,
        observation: ObservationBody,
        used_nodes: Vec<String>,
    ) -> Result<String> {
        let subjects = vec![StatementSubject::sha256(
            observation.subject.clone(),
            hex_sha256(observation.summary.as_bytes()),
        )];
        let mut edges = Vec::new();
        if let Some(act_id) = &observation.activity_node_id {
            edges.push(DagEdge {
                rel: EdgeRel::DerivedFrom,
                target: act_id.clone(),
            });
        }
        for target in used_nodes {
            edges.push(DagEdge {
                rel: EdgeRel::Used,
                target,
            });
        }
        self.sign_and_store(subjects, edges, NodeBody::Observation(observation))
    }

    /// Record an engineering Claim (with optional `Supports`, `Defeats`, `Supersedes`, `Waives`,
    /// and `Used` edges).
    pub fn record_claim(&mut self, claim: ClaimBody, edges: Vec<DagEdge>) -> Result<String> {
        validate_ref_name(&claim.branch_ref)?;
        let subjects = vec![StatementSubject::sha256(
            claim.subject.clone(),
            hex_sha256(
                format!("{}:{}:{}", claim.subject, claim.verdict, claim.reference).as_bytes(),
            ),
        )];
        self.sign_and_store(subjects, edges, NodeBody::Claim(claim))
    }

    /// Update the active file/artifact frontier for `branch_ref` (`slot -> (content_sha256, node_id)`).
    pub fn update_frontier(
        &mut self,
        branch_ref: &str,
        updates: BTreeMap<String, (String, Option<String>)>,
        replace_slots_with_prefix: Option<&str>,
    ) -> Result<()> {
        validate_ref_name(branch_ref)?;
        let mut branch = self
            .store
            .read_ref(branch_ref)?
            .unwrap_or_else(|| BranchRef {
                schema_version: REF_SCHEMA_VERSION,
                name: branch_ref.to_owned(),
                updated_unix_ms: unix_ms(),
                frontier: BTreeMap::new(),
                promoted_branches: Vec::new(),
            });
        if let Some(prefix) = replace_slots_with_prefix {
            branch.frontier.retain(|k, _| !k.starts_with(prefix));
        }
        for (slot, (sha, nid)) in updates {
            let encoded = match nid {
                Some(id) => format!("{sha}@{id}"),
                None => sha,
            };
            branch.frontier.insert(slot, encoded);
        }
        branch.updated_unix_ms = unix_ms();
        self.store.write_ref(&branch)?;

        let decoded: BTreeMap<String, (String, Option<String>)> = branch
            .frontier
            .into_iter()
            .map(|(slot, val)| {
                if let Some((sha, nid)) = val.split_once('@') {
                    (slot, (sha.to_owned(), Some(nid.to_owned())))
                } else {
                    (slot, (val, None))
                }
            })
            .collect();
        self.index.set_frontier(branch_ref, &decoded)?;
        Ok(())
    }

    /// Promote a workcopy branch ref (`workcopy/<id>`) into `main`.
    pub fn promote_workcopy_ref(&mut self, run_id: &str) -> Result<()> {
        let from_ref = format!("workcopy/{run_id}");
        validate_ref_name(&from_ref)?;
        let Some(wc) = self.store.read_ref(&from_ref)? else {
            return Ok(());
        };
        let mut main_ref = self.store.read_ref("main")?.unwrap_or_else(|| BranchRef {
            schema_version: REF_SCHEMA_VERSION,
            name: "main".to_owned(),
            updated_unix_ms: unix_ms(),
            frontier: BTreeMap::new(),
            promoted_branches: Vec::new(),
        });
        main_ref.frontier.extend(wc.frontier);
        if !main_ref.promoted_branches.contains(&from_ref) {
            main_ref.promoted_branches.push(from_ref.clone());
        }
        main_ref.updated_unix_ms = unix_ms();
        self.store.write_ref(&main_ref)?;
        self.store.delete_ref(&from_ref)?;
        self.index.promote_branch(&from_ref, "main")?;
        Ok(())
    }

    /// Discard an exploratory workcopy branch ref without polluting `main`.
    pub fn discard_workcopy_ref(&mut self, run_id: &str) -> Result<()> {
        let from_ref = format!("workcopy/{run_id}");
        validate_ref_name(&from_ref)?;
        self.store.delete_ref(&from_ref)?;
        self.index.delete_branch_frontier(&from_ref)?;
        Ok(())
    }

    pub fn status(&self, branch_ref: &str) -> Result<DagStatus> {
        self.index.status(branch_ref)
    }

    pub fn list_claims(
        &self,
        branch_ref: &str,
        include_inactive: bool,
    ) -> Result<Vec<DagClaimView>> {
        self.index.list_claims(branch_ref, include_inactive)
    }

    pub fn requirements_matrix(&self, branch_ref: &str) -> Result<Vec<RtmRow>> {
        self.index.requirements_matrix(branch_ref)
    }

    pub fn blast_radius(&self, root_node_id: &str, branch_ref: &str) -> Result<BlastRadiusReport> {
        self.index.blast_radius(root_node_id, branch_ref)
    }

    pub fn topological_recheck_plan(
        &self,
        branch_ref: &str,
    ) -> Result<Vec<TopologicalRecheckStep>> {
        self.index.topological_recheck_plan(branch_ref)
    }

    pub fn trace_subgraph(&self, root_node_id: &str) -> Result<TraceSubgraph> {
        self.index.trace_subgraph(root_node_id)
    }

    pub fn find_activity_by_run_uri(
        &self,
        run_uri: &str,
    ) -> Result<Option<(String, ActivityBody, SignerTrust)>> {
        self.index.find_activity_by_run_uri(run_uri)
    }

    pub fn find_artifact_by_slot_sha(&self, slot: &str, sha256: &str) -> Result<Option<String>> {
        self.index.find_artifact_by_slot_sha(slot, sha256)
    }

    pub fn get_or_record_artifact(
        &mut self,
        artifact: ArtifactBody,
        derived_from: Vec<String>,
    ) -> Result<String> {
        if derived_from.is_empty()
            && let Some(existing) = self
                .index
                .find_artifact_by_slot_sha(&artifact.slot, &artifact.content_sha256)?
        {
            return Ok(existing);
        }
        self.record_artifact(artifact, derived_from)
    }

    pub fn get_frontier_node(&self, branch_ref: &str, slot: &str) -> Result<Option<String>> {
        self.index.get_frontier_node(branch_ref, slot)
    }

    /// Return the effective `(slot -> content_sha256)` frontier map for `branch_ref`
    /// (workcopy refs overlay `main`).
    pub fn frontier_map(&self, branch_ref: &str) -> Result<BTreeMap<String, String>> {
        self.index.frontier_map(branch_ref)
    }

    pub fn find_claim_by_legacy_id(&self, legacy_id: u64) -> Result<Option<String>> {
        self.index.find_claim_by_legacy_id(legacy_id)
    }

    pub fn get_claim_record(
        &self,
        node_id: &str,
    ) -> Result<Option<(ClaimBody, SignerTrust, String, bool)>> {
        self.index.get_claim_record(node_id)
    }

    pub fn node_kind(&self, node_id: &str) -> Result<Option<model::NodeKind>> {
        self.index.node_kind(node_id)
    }

    pub fn has_ref(&self, branch_ref: &str) -> Result<bool> {
        Ok(self.store.read_ref(branch_ref)?.is_some())
    }

    pub fn clear_frontier_prefix(&mut self, branch_ref: &str, prefix: &str) -> Result<()> {
        self.update_frontier(branch_ref, BTreeMap::new(), Some(prefix))
    }

    pub fn all_node_ids(&self) -> Result<Vec<String>> {
        self.index.all_node_ids()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::evidence_dag::model::RtmStatus;
    use nexteda_plugin_sdk::EvidenceSource;
    use serde_json::json;
    use tempfile::tempdir;

    fn copy_dir_recursive(src: &Path, dst: &Path) -> Result<()> {
        std::fs::create_dir_all(dst)?;
        for entry in std::fs::read_dir(src)? {
            let entry = entry?;
            let target = dst.join(entry.file_name());
            if entry.file_type()?.is_dir() {
                copy_dir_recursive(&entry.path(), &target)?;
            } else {
                std::fs::copy(entry.path(), target)?;
            }
        }
        Ok(())
    }

    #[test]
    fn cross_machine_verification_and_git_two_branch_union_merge() -> Result<()> {
        let dir = tempdir()?;
        let data_a = dir.path().join("data_a");
        let data_b = dir.path().join("data_b");
        let data_c = dir.path().join("data_c");
        let dag_a = dir.path().join("branch_a");
        let dag_b = dir.path().join("branch_b");

        // Machine A creates initial artifact + claim.
        let mut a = EvidenceDag::open(&dag_a, &data_a)?;
        let board_sha = hex_sha256(b"board-v1");
        let art = a.record_artifact(
            ArtifactBody {
                slot: "file:hardware/board.eprj3".into(),
                content_sha256: board_sha.clone(),
                size_bytes: 8,
                media_type: None,
                run_uri: None,
            },
            vec![],
        )?;
        a.update_frontier(
            "main",
            BTreeMap::from([(
                "file:hardware/board.eprj3".into(),
                (board_sha.clone(), Some(art.clone())),
            )]),
            None,
        )?;
        let claim_a = a.record_claim(
            ClaimBody {
                subject: "Machine A DRC check".into(),
                verdict: "pass".into(),
                source: EvidenceSource::Tool,
                reference: "run-a".into(),
                branch_ref: "main".into(),
                confirmed_via: None,
                instrument: None,
                reading: None,
                review: None,
                legacy_id: None,
                waiver_reason: None,
            },
            vec![DagEdge {
                rel: EdgeRel::Used,
                target: art.clone(),
            }],
        )?;

        // Fork to Machine B (simulating Git clone on another engineer's laptop).
        copy_dir_recursive(&dag_a, &dag_b)?;
        let mut b = EvidenceDag::open(&dag_b, &data_b)?;
        let claims_on_b = b.list_claims("main", false)?;
        assert_eq!(claims_on_b.len(), 1);
        assert_eq!(claims_on_b[0].node_id, claim_a);
        assert_eq!(
            claims_on_b[0].signer_trust,
            SignerTrust::VerifiedExternalKey,
            "Machine B verifies Machine A cryptographically without secret key"
        );
        assert_eq!(
            claims_on_b[0].verdict, "pass",
            "valid peer signature is never wiped to unverified"
        );
        assert!(!claims_on_b[0].stale);

        // Concurrent appends on Branch A and Branch B.
        let claim_a2 = a.record_claim(
            ClaimBody {
                subject: "Branch A thermal check".into(),
                verdict: "pass".into(),
                source: EvidenceSource::User,
                reference: "ok".into(),
                branch_ref: "main".into(),
                confirmed_via: Some("desktop 1.0".into()),
                instrument: None,
                reading: None,
                review: None,
                legacy_id: None,
                waiver_reason: None,
            },
            vec![DagEdge {
                rel: EdgeRel::Used,
                target: art.clone(),
            }],
        )?;
        let claim_b2 = b.record_claim(
            ClaimBody {
                subject: "Branch B BOM check".into(),
                verdict: "pass".into(),
                source: EvidenceSource::User,
                reference: "ok".into(),
                branch_ref: "main".into(),
                confirmed_via: Some("desktop 1.0".into()),
                instrument: None,
                reading: None,
                review: None,
                legacy_id: None,
                waiver_reason: None,
            },
            vec![DagEdge {
                rel: EdgeRel::Used,
                target: art.clone(),
            }],
        )?;
        assert_ne!(claim_a2, claim_b2);

        // Git merge = set union of objects/ and signers/ onto Machine C!
        let dag_merged = dir.path().join("merged");
        copy_dir_recursive(&dag_a, &dag_merged)?;
        copy_dir_recursive(&dag_b.join("objects"), &dag_merged.join("objects"))?;
        copy_dir_recursive(&dag_b.join("signers"), &dag_merged.join("signers"))?;
        std::fs::remove_file(dag_merged.join("index.sqlite"))?;

        let mut c = EvidenceDag::open(&dag_merged, &data_c)?;
        c.trust_peer(a.local_pubkey_hex(), Some("Engineer A".into()))?;
        c.trust_peer(b.local_pubkey_hex(), Some("Engineer B".into()))?;
        let merged_claims = c.list_claims("main", false)?;
        assert_eq!(
            merged_claims.len(),
            3,
            "zero merge conflict; all 3 claims kept"
        );
        assert!(
            merged_claims
                .iter()
                .all(|x| x.signer_trust == SignerTrust::VerifiedTrustedPeer)
        );
        assert!(merged_claims.iter().all(|x| !x.stale));
        Ok(())
    }

    #[test]
    fn early_cutoff_and_topological_recheck_plan_work_without_any_global_ir() -> Result<()> {
        let dir = tempdir()?;
        let mut dag = EvidenceDag::open(&dir.path().join("dag"), &dir.path().join("data"))?;

        // v1: board.eprj3 -> export -> netlist.json + F_SilkS.gbr -> downstream checks.
        let b1_sha = hex_sha256(b"board-v1-silk-v1");
        let n1_sha = hex_sha256(b"netlist-canonical-v1");
        let s1_sha = hex_sha256(b"silk-v1");

        let art_b1 = dag.record_artifact(
            ArtifactBody {
                slot: "file:hardware/board.eprj3".into(),
                content_sha256: b1_sha.clone(),
                size_bytes: 16,
                media_type: None,
                run_uri: None,
            },
            vec![],
        )?;
        let art_n1 = dag.record_artifact(
            ArtifactBody {
                slot: "derived:netlist.json".into(),
                content_sha256: n1_sha.clone(),
                size_bytes: 20,
                media_type: Some("application/json".into()),
                run_uri: Some("nexteda://run/eda/r1/netlist.json".into()),
            },
            vec![art_b1.clone()],
        )?;
        let art_s1 = dag.record_artifact(
            ArtifactBody {
                slot: "derived:F_SilkS.gbr".into(),
                content_sha256: s1_sha.clone(),
                size_bytes: 7,
                media_type: None,
                run_uri: Some("nexteda://run/eda/r1/F_SilkS.gbr".into()),
            },
            vec![art_b1.clone()],
        )?;

        let act_export = dag.record_activity(
            ActivityBody {
                run_uri: "nexteda://run/eda/r1/".into(),
                plugin_id: "nexteda.eda-jlceda".into(),
                plugin_version: "0.1.0".into(),
                plugin_content_sha256: "a".repeat(64),
                tool: "jlceda_export_manufacturing".into(),
                read_only: true,
                produces_observations: false,
                outcome: "ok".into(),
                error: None,
                arguments_sha256: hex_sha256(b"{}"),
                arguments: Some(json!({"project": "hardware/board.eprj3"})),
                inputs: BTreeMap::from([("file:hardware/board.eprj3".into(), b1_sha.clone())]),
                outputs: BTreeMap::from([
                    ("netlist.json".into(), n1_sha.clone()),
                    ("F_SilkS.gbr".into(), s1_sha.clone()),
                ]),
                result_sha256: None,
                started_unix_ms: 1000,
                ended_unix_ms: 1100,
            },
            vec![art_b1.clone()],
            vec![art_n1.clone(), art_s1.clone()],
        )?;

        let act_sch = dag.record_activity(
            ActivityBody {
                run_uri: "nexteda://run/schreview/r2/".into(),
                plugin_id: "nexteda.review-schematic".into(),
                plugin_version: "0.1.0".into(),
                plugin_content_sha256: "b".repeat(64),
                tool: "schreview_run".into(),
                read_only: true,
                produces_observations: true,
                outcome: "ok".into(),
                error: None,
                arguments_sha256: hex_sha256(b"{\"mode\":\"rules\"}"),
                arguments: Some(json!({"mode": "rules"})),
                inputs: BTreeMap::from([("derived:netlist.json".into(), n1_sha.clone())]),
                outputs: BTreeMap::new(),
                result_sha256: None,
                started_unix_ms: 1200,
                ended_unix_ms: 1250,
            },
            vec![art_n1.clone()],
            vec![],
        )?;

        let act_silk = dag.record_activity(
            ActivityBody {
                run_uri: "nexteda://run/mfg/r3/".into(),
                plugin_id: "nexteda.mfg-check".into(),
                plugin_version: "0.1.0".into(),
                plugin_content_sha256: "c".repeat(64),
                tool: "mfg_dfm_check".into(),
                read_only: true,
                produces_observations: true,
                outcome: "ok".into(),
                error: None,
                arguments_sha256: hex_sha256(b"{\"layer\":\"silk\"}"),
                arguments: Some(json!({"layer": "silk"})),
                inputs: BTreeMap::from([("derived:F_SilkS.gbr".into(), s1_sha.clone())]),
                outputs: BTreeMap::new(),
                result_sha256: None,
                started_unix_ms: 1300,
                ended_unix_ms: 1350,
            },
            vec![art_s1.clone()],
            vec![],
        )?;

        dag.record_claim(
            ClaimBody {
                subject: "Schematic electrical check".into(),
                verdict: "pass".into(),
                source: EvidenceSource::Tool,
                reference: "nexteda://run/schreview/r2/".into(),
                branch_ref: "main".into(),
                confirmed_via: None,
                instrument: None,
                reading: None,
                review: None,
                legacy_id: None,
                waiver_reason: None,
            },
            vec![
                DagEdge {
                    rel: EdgeRel::Used,
                    target: art_n1.clone(),
                },
                DagEdge {
                    rel: EdgeRel::Used,
                    target: act_sch.clone(),
                },
            ],
        )?;
        dag.record_claim(
            ClaimBody {
                subject: "Silkscreen clearance check".into(),
                verdict: "pass".into(),
                source: EvidenceSource::Tool,
                reference: "nexteda://run/mfg/r3/".into(),
                branch_ref: "main".into(),
                confirmed_via: None,
                instrument: None,
                reading: None,
                review: None,
                legacy_id: None,
                waiver_reason: None,
            },
            vec![
                DagEdge {
                    rel: EdgeRel::Used,
                    target: art_s1.clone(),
                },
                DagEdge {
                    rel: EdgeRel::Used,
                    target: act_silk.clone(),
                },
            ],
        )?;

        dag.update_frontier(
            "main",
            BTreeMap::from([
                (
                    "file:hardware/board.eprj3".into(),
                    (b1_sha, Some(art_b1.clone())),
                ),
                (
                    "derived:netlist.json".into(),
                    (n1_sha.clone(), Some(art_n1)),
                ),
                ("derived:F_SilkS.gbr".into(), (s1_sha, Some(art_s1))),
            ]),
            None,
        )?;
        assert_eq!(dag.status("main")?.active_stale_claims, 0);

        // User edits silkscreen on board -> board.eprj3 changes to b2.
        let b2_sha = hex_sha256(b"board-v2-silk-v2");
        let art_b2 = dag.record_artifact(
            ArtifactBody {
                slot: "file:hardware/board.eprj3".into(),
                content_sha256: b2_sha.clone(),
                size_bytes: 16,
                media_type: None,
                run_uri: None,
            },
            vec![],
        )?;
        dag.update_frontier(
            "main",
            BTreeMap::from([(
                "file:hardware/board.eprj3".into(),
                (b2_sha, Some(art_b2.clone())),
            )]),
            None,
        )?;

        // Before re-export: both claims are suspect, and topological_recheck_plan puts export at depth 0!
        let plan = dag.topological_recheck_plan("main")?;
        assert_eq!(plan.len(), 3);
        assert_eq!(plan[0].depth, 0);
        assert_eq!(plan[0].activity_node_id, act_export);
        assert_eq!(plan[0].tool, "jlceda_export_manufacturing");
        assert!(plan[1].depth >= 1 && plan[2].depth >= 1);

        // Now re-export runs on b2: netlist.json has IDENTICAL hash n1_sha (Early Cutoff!), silk changed to s2!
        let s2_sha = hex_sha256(b"silk-v2");
        let art_n2 = dag.record_artifact(
            ArtifactBody {
                slot: "derived:netlist.json".into(),
                content_sha256: n1_sha.clone(),
                size_bytes: 20,
                media_type: Some("application/json".into()),
                run_uri: Some("nexteda://run/eda/r4/netlist.json".into()),
            },
            vec![art_b2.clone()],
        )?;
        let art_s2 = dag.record_artifact(
            ArtifactBody {
                slot: "derived:F_SilkS.gbr".into(),
                content_sha256: s2_sha.clone(),
                size_bytes: 7,
                media_type: None,
                run_uri: Some("nexteda://run/eda/r4/F_SilkS.gbr".into()),
            },
            vec![art_b2],
        )?;
        dag.update_frontier(
            "main",
            BTreeMap::from([
                ("derived:netlist.json".into(), (n1_sha, Some(art_n2))),
                ("derived:F_SilkS.gbr".into(), (s2_sha, Some(art_s2))),
            ]),
            None,
        )?;

        let claims = dag.list_claims("main", false)?;
        let sch = claims
            .iter()
            .find(|c| c.subject == "Schematic electrical check")
            .unwrap();
        let silk = claims
            .iter()
            .find(|c| c.subject == "Silkscreen clearance check")
            .unwrap();
        assert!(
            !sch.stale,
            "Early Cutoff keeps schematic electrical check valid!"
        );
        assert!(
            silk.stale,
            "Silkscreen check is invalidated because F_SilkS.gbr changed"
        );
        Ok(())
    }

    #[test]
    fn supersedes_eliminates_zombie_stale_and_new_req_never_nukes_existing_reqs() -> Result<()> {
        let dir = tempdir()?;
        let mut dag = EvidenceDag::open(&dir.path().join("dag"), &dir.path().join("data"))?;

        let doc1 = "# Spec\n- [R-1] 3.3V ripple < 30 mV\n- [R-2] USB-C 5.1k CC\n";
        let reqs = dag.sync_numbered_markdown("main", "project.md", doc1, 'R')?;

        // R-1 initially fails (defeats edge).
        let c_fail = dag.record_claim(
            ClaimBody {
                subject: "R-1 ripple check".into(),
                verdict: "fail".into(),
                source: EvidenceSource::Tool,
                reference: "sim-1".into(),
                branch_ref: "main".into(),
                confirmed_via: None,
                instrument: None,
                reading: None,
                review: None,
                legacy_id: None,
                waiver_reason: None,
            },
            vec![
                DagEdge {
                    rel: EdgeRel::Used,
                    target: reqs["R-1"].clone(),
                },
                DagEdge {
                    rel: EdgeRel::Defeats,
                    target: reqs["R-1"].clone(),
                },
            ],
        )?;
        let rtm1 = dag.requirements_matrix("main")?;
        assert_eq!(
            rtm1.iter()
                .find(|r| r.requirement_id == "R-1")
                .unwrap()
                .status,
            RtmStatus::Defeated
        );
        assert_eq!(
            rtm1.iter()
                .find(|r| r.requirement_id == "R-2")
                .unwrap()
                .status,
            RtmStatus::Unverified
        );

        // Fix R-1 and supersede c_fail -> zero zombie stale, R-1 becomes Verified!
        dag.record_claim(
            ClaimBody {
                subject: "R-1 ripple check".into(),
                verdict: "pass".into(),
                source: EvidenceSource::Tool,
                reference: "sim-2".into(),
                branch_ref: "main".into(),
                confirmed_via: None,
                instrument: None,
                reading: None,
                review: None,
                legacy_id: None,
                waiver_reason: None,
            },
            vec![
                DagEdge {
                    rel: EdgeRel::Used,
                    target: reqs["R-1"].clone(),
                },
                DagEdge {
                    rel: EdgeRel::Supports,
                    target: reqs["R-1"].clone(),
                },
                DagEdge {
                    rel: EdgeRel::Supersedes,
                    target: c_fail,
                },
            ],
        )?;

        // Also record an exploratory workcopy claim and discard it: must never pollute main!
        dag.record_claim(
            ClaimBody {
                subject: "Exploratory 47k check".into(),
                verdict: "fail".into(),
                source: EvidenceSource::Inference,
                reference: "wc1".into(),
                branch_ref: "workcopy/wc1".into(),
                confirmed_via: None,
                instrument: None,
                reading: None,
                review: None,
                legacy_id: None,
                waiver_reason: None,
            },
            vec![],
        )?;
        dag.discard_workcopy_ref("wc1")?;

        // Append completely unrelated [R-21] Enclosure color matte black!
        let doc2 = format!("{doc1}- [R-21] Enclosure color matte black\n");
        dag.sync_numbered_markdown("main", "project.md", &doc2, 'R')?;

        let st = dag.status("main")?;
        assert_eq!(
            st.active_stale_claims, 0,
            "R-1 must NOT go stale when R-21 is added"
        );
        assert_eq!(
            st.open_defeaters, 0,
            "superseded fail and discarded workcopy do not pollute main"
        );

        let rtm2 = dag.requirements_matrix("main")?;
        assert_eq!(
            rtm2.iter()
                .find(|r| r.requirement_id == "R-1")
                .unwrap()
                .status,
            RtmStatus::Verified
        );
        assert_eq!(
            rtm2.iter()
                .find(|r| r.requirement_id == "R-21")
                .unwrap()
                .status,
            RtmStatus::Unverified
        );
        Ok(())
    }

    #[test]
    fn tampering_one_byte_of_a_stored_object_is_detected_on_rebuild() -> Result<()> {
        let dir = tempdir()?;
        let mut dag = EvidenceDag::open(&dir.path().join("dag"), &dir.path().join("data"))?;
        let cid = dag.record_claim(
            ClaimBody {
                subject: "Critical isolation test".into(),
                verdict: "pass".into(),
                source: EvidenceSource::User,
                reference: "confirmed".into(),
                branch_ref: "main".into(),
                confirmed_via: Some("desktop 1.0".into()),
                instrument: None,
                reading: None,
                review: None,
                legacy_id: None,
                waiver_reason: None,
            },
            vec![],
        )?;
        // Flip one byte inside the immutable object file on disk.
        let path = dag.store().object_path(&cid)?;
        let mut bytes = std::fs::read(&path)?;
        bytes[10] ^= 0x01;
        std::fs::write(&path, bytes)?;

        dag.rebuild_index()?;
        let st = dag.status("main")?;
        assert_eq!(st.tampered_nodes, 1);
        assert_eq!(st.active_stale_claims, 1);
        let view = &dag.list_claims("main", false)?[0];
        assert_eq!(view.signer_trust, SignerTrust::Tampered);
        assert_eq!(view.verdict, "unverified");
        assert_eq!(view.source, EvidenceSource::Unverified);
        assert!(view.confirmed_via.is_none());
        Ok(())
    }
}
