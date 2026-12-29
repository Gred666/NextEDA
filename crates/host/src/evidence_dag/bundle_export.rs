//! Portable DSSE v1 / in-toto v1 / SLSA VSA delivery bundle exporter (#588).
//!
//! Exports all immutable DSSE objects (`evidence/dag/objects/...`), public Ed25519 signers
//! (`evidence/dag/signers/*.pub.json`), active `main` branch ref (`evidence/dag/refs/main.json`),
//! a signed SLSA Verification Summary Statement (`evidence/vsa.dsse.json`), and a zero-dependency
//! standalone Python 3 offline cryptographic verifier (`verify_evidence.py`) with built-in
//! RFC 8032 Ed25519 signature verification.

use crate::evidence_dag::dsse::{IN_TOTO_PAYLOAD_TYPE, sign_ed25519};
use crate::evidence_dag::keys::{DeviceSigner, PublicSignerRecord, unix_ms};
use crate::evidence_dag::model::{IN_TOTO_STATEMENT_TYPE, StatementSubject};
use crate::evidence_dag::store::ObjectStore;
use anyhow::{Context, Result};
use nexteda_plugin_sdk::hex_sha256;
use serde_json::json;
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

pub const SLSA_VSA_PREDICATE_TYPE: &str = "https://slsa.dev/verification_summary/v1";

/// Files generated for inclusion inside a portable delivery ZIP archive.
#[derive(Debug, Default)]
pub struct PortableDagArtifacts {
    /// Archive-relative path -> raw file bytes.
    pub entries: BTreeMap<String, Vec<u8>>,
    /// Content-addressed SHA-256 node ID of `evidence/vsa.dsse.json`, when signed.
    pub vsa_node_id: Option<String>,
    pub exported_object_count: usize,
    pub exported_signer_count: usize,
}

/// Collect immutable DAG objects, public keys, branch refs, SLSA VSA, and `verify_evidence.py`
/// for inclusion in a portable delivery archive.
pub fn build_portable_dag_artifacts(
    dag_dir: &Path,
    delivered_files: &BTreeMap<String, String>,
    signer: Option<&DeviceSigner>,
    project_name: &str,
    verification_passed: bool,
) -> Result<PortableDagArtifacts> {
    let mut out = PortableDagArtifacts::default();
    let mut vsa_subjects: Vec<StatementSubject> = delivered_files
        .iter()
        .map(|(path, sha)| StatementSubject::sha256(path.clone(), sha.clone()))
        .collect();

    if dag_dir.is_dir() {
        let store = ObjectStore::open(dag_dir.to_path_buf())?;
        for (node_id, raw_bytes) in store.scan_objects()? {
            // Only export objects whose bytes match their content-addressed ID.
            if hex_sha256(&raw_bytes) != node_id {
                continue;
            }
            let rel = format!("evidence/dag/objects/{}/{node_id}.dsse.json", &node_id[..2]);
            vsa_subjects.push(StatementSubject::sha256(rel.clone(), node_id));
            out.entries.insert(rel, raw_bytes);
            out.exported_object_count += 1;
        }

        let signers_dir = dag_dir.join("signers");
        if signers_dir.is_dir() {
            for entry in fs::read_dir(&signers_dir)? {
                let entry = entry?;
                let path = entry.path();
                if !path.is_file() {
                    continue;
                }
                let name = entry.file_name().to_string_lossy().into_owned();
                if !name.ends_with(".pub.json") {
                    continue;
                }
                let bytes = fs::read(&path)?;
                let rel = format!("evidence/dag/signers/{name}");
                vsa_subjects.push(StatementSubject::sha256(rel.clone(), hex_sha256(&bytes)));
                out.entries.insert(rel, bytes);
                out.exported_signer_count += 1;
            }
        }

        if let Some(main_ref) = store.read_ref("main")? {
            let bytes = serde_json::to_vec_pretty(&main_ref)?;
            let rel = "evidence/dag/refs/main.json".to_owned();
            vsa_subjects.push(StatementSubject::sha256(rel.clone(), hex_sha256(&bytes)));
            out.entries.insert(rel, bytes);
        }
    }

    if let Some(signer) = signer {
        let signer_rel = format!("evidence/dag/signers/{}.pub.json", signer.key_id());
        if let std::collections::btree_map::Entry::Vacant(slot) =
            out.entries.entry(signer_rel.clone())
        {
            let pub_rec = PublicSignerRecord {
                schema_version: 1,
                key_id: signer.key_id().to_owned(),
                pubkey_hex: signer.pubkey_hex().to_owned(),
                created_unix_ms: unix_ms(),
                label: None,
            };
            let bytes = serde_json::to_vec_pretty(&pub_rec)?;
            vsa_subjects.push(StatementSubject::sha256(signer_rel, hex_sha256(&bytes)));
            slot.insert(bytes);
            out.exported_signer_count += 1;
        }

        vsa_subjects.sort_by(|a, b| a.name.cmp(&b.name));
        let vsa_stmt = json!({
            "_type": IN_TOTO_STATEMENT_TYPE,
            "subject": vsa_subjects,
            "predicateType": SLSA_VSA_PREDICATE_TYPE,
            "predicate": {
                "verifier": {
                    "id": "https://nexteda.dev/host/v1"
                },
                "timeVerifiedUnixMs": unix_ms(),
                "resourceUri": format!("nexteda:project/{project_name}"),
                "verificationResult": if verification_passed { "PASSED" } else { "FAILED" },
                "verifiedLevels": if verification_passed {
                    vec!["NEXTEDA_DAG_ED25519_V1"]
                } else {
                    Vec::<&str>::new()
                },
                "dependencySummary": {
                    "deliveredFiles": delivered_files.len(),
                    "dagObjects": out.exported_object_count,
                    "signers": out.exported_signer_count,
                }
            }
        });
        let raw_payload =
            serde_json::to_vec_pretty(&vsa_stmt).context("serialize SLSA VSA statement")?;
        let (vsa_id, _env, env_bytes) = sign_ed25519(
            IN_TOTO_PAYLOAD_TYPE,
            &raw_payload,
            signer.keypair(),
            signer.key_id(),
        )?;
        out.entries
            .insert("evidence/vsa.dsse.json".to_owned(), env_bytes);
        out.vsa_node_id = Some(vsa_id);
    }

    out.entries.insert(
        "verify_evidence.py".to_owned(),
        VERIFY_EVIDENCE_PY.as_bytes().to_vec(),
    );
    Ok(out)
}

/// Self-contained zero-dependency Python 3 offline verifier embedded into every delivery ZIP.
/// Implements SHA-256 file checks, DSSE v1 PAE framing, RFC 8032 Ed25519 cryptographic signature
/// verification (pure Python stdlib `hashlib.sha512` + twisted Edwards arithmetic), SLSA VSA
/// subject verification, and DAG acyclicity verification.
pub const VERIFY_EVIDENCE_PY: &str = r#"#!/usr/bin/env python3
"""NextEDA Portable Evidence Bundle Offline Verifier (Zero External Dependencies).

Verifies a NextEDA delivery bundle completely offline using only Python 3 stdlib:
  1. SHA-256 integrity of every delivered file listed in MANIFEST.json.
  2. Public Ed25519 signer records under evidence/dag/signers/*.pub.json.
  3. Content-addressing, DSSE v1 PAE, RFC 8032 Ed25519 signatures, in-toto Statement v1
     framing, and DAG acyclicity of every node under evidence/dag/objects/*/*.dsse.json.
  4. DSSE v1 Ed25519 signature and all subject digests in evidence/vsa.dsse.json.

Usage:
  python3 verify_evidence.py [--json] [bundle_dir]
"""

from __future__ import annotations

import base64
import hashlib
import json
import os
import sys
from pathlib import Path

# ---- Pure-Python RFC 8032 Ed25519 Verification (stdlib only) ----

_P = (1 << 255) - 19
_L = (1 << 252) + 27742317777372353535851937790883648493
_D = (-121665 * pow(121666, _P - 2, _P)) % _P
_I = pow(2, (_P - 1) // 4, _P)
_ID = (0, 1, 1, 0)  # Extended coordinates (X, Y, Z, T) for neutral point (0, 1)


def _xrecover(y: int, sign: int) -> int | None:
    y2 = (y * y) % _P
    u = (y2 - 1) % _P
    v = (_D * y2 + 1) % _P
    uv3 = (u * pow(v, 3, _P)) % _P
    uv7 = (u * pow(v, 7, _P)) % _P
    x = (uv3 * pow(uv7, (_P - 5) // 8, _P)) % _P
    vx2 = (v * x * x) % _P
    if vx2 != u:
        if (vx2 + u) % _P == 0:
            x = (x * _I) % _P
        else:
            return None
    if x == 0 and sign == 1:
        return None
    if (x & 1) != sign:
        x = _P - x
    return x


def _decode_point(raw: bytes) -> tuple[int, int, int, int] | None:
    if len(raw) != 32:
        return None
    y_int = int.from_bytes(raw, "little")
    sign = (y_int >> 255) & 1
    y = y_int & ((1 << 255) - 1)
    if y >= _P:
        return None
    x = _xrecover(y, sign)
    if x is None:
        return None
    return (x, y, 1, (x * y) % _P)


def _point_add(
    p1: tuple[int, int, int, int], p2: tuple[int, int, int, int]
) -> tuple[int, int, int, int]:
    x1, y1, z1, t1 = p1
    x2, y2, z2, t2 = p2
    a = ((y1 - x1) * (y2 - x2)) % _P
    b = ((y1 + x1) * (y2 + x2)) % _P
    c = (2 * t1 * t2 * _D) % _P
    d = (2 * z1 * z2) % _P
    e = (b - a) % _P
    f = (d - c) % _P
    g = (d + c) % _P
    h = (b + a) % _P
    return ((e * f) % _P, (g * h) % _P, (f * g) % _P, (e * h) % _P)


def _point_mul(pt: tuple[int, int, int, int], scalar: int) -> tuple[int, int, int, int]:
    acc = _ID
    addend = pt
    k = scalar
    while k > 0:
        if k & 1:
            acc = _point_add(acc, addend)
        addend = _point_add(addend, addend)
        k >>= 1
    return acc


def _point_equal(
    p1: tuple[int, int, int, int], p2: tuple[int, int, int, int]
) -> bool:
    x1, y1, z1, _ = p1
    x2, y2, z2, _ = p2
    return (x1 * z2 - x2 * z1) % _P == 0 and (y1 * z2 - y2 * z1) % _P == 0


_BY = (4 * pow(5, _P - 2, _P)) % _P
_BX = _xrecover(_BY, 0)
assert _BX is not None
_B = (_BX, _BY, 1, (_BX * _BY) % _P)


def ed25519_verify(pubkey: bytes, message: bytes, signature: bytes) -> bool:
    if len(pubkey) != 32 or len(signature) != 64:
        return False
    a_pt = _decode_point(pubkey)
    if a_pt is None or _point_equal(_point_mul(a_pt, 8), _ID):
        return False
    r_bytes = signature[:32]
    r_pt = _decode_point(r_bytes)
    if r_pt is None:
        return False
    s = int.from_bytes(signature[32:], "little")
    if s >= _L:
        return False
    h = hashlib.sha512(r_bytes + pubkey + message).digest()
    k = int.from_bytes(h, "little") % _L
    lhs = _point_mul(_B, s)
    rhs = _point_add(r_pt, _point_mul(a_pt, k))
    return _point_equal(lhs, rhs)


# ---- DSSE v1 PAE & Bundle Verification ----

IN_TOTO_PAYLOAD_TYPE = "application/vnd.in-toto+json"
IN_TOTO_STATEMENT_TYPE = "https://in-toto.io/Statement/v1"


def dsse_pae(payload_type: str, payload: bytes) -> bytes:
    pt = payload_type.encode("utf-8")
    return (
        b"DSSEv1 "
        + str(len(pt)).encode("ascii")
        + b" "
        + pt
        + b" "
        + str(len(payload)).encode("ascii")
        + b" "
        + payload
    )


def sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as fh:
        while True:
            chunk = fh.read(65536)
            if not chunk:
                break
            h.update(chunk)
    return h.hexdigest()


def safe_rel_path(root: Path, rel: str) -> Path | None:
    if not rel or rel.startswith("/") or "\\" in rel:
        return None
    parts = rel.split("/")
    if any(p in ("", ".", "..") for p in parts):
        return None
    candidate = root.joinpath(*parts)
    try:
        resolved = candidate.resolve(strict=True)
        root_resolved = root.resolve(strict=True)
        resolved.relative_to(root_resolved)
    except Exception:
        return None
    if os.path.islink(candidate) or not resolved.is_file():
        return None
    return resolved


def verify_dsse_envelope(
    raw_bytes: bytes, signers: dict[str, bytes], label: str
) -> tuple[dict | None, list[str]]:
    errors: list[str] = []
    try:
        env = json.loads(raw_bytes.decode("utf-8"))
    except Exception as exc:
        return None, [f"{label}: invalid DSSE JSON ({exc})"]
    if env.get("payloadType") != IN_TOTO_PAYLOAD_TYPE:
        return None, [f"{label}: unexpected payloadType {env.get('payloadType')!r}"]
    try:
        payload = base64.b64decode(env["payload"], validate=True)
    except Exception as exc:
        return None, [f"{label}: invalid base64 payload ({exc})"]
    sigs = env.get("signatures")
    if not isinstance(sigs, list) or not sigs:
        return None, [f"{label}: missing signatures"]

    pae = dsse_pae(IN_TOTO_PAYLOAD_TYPE, payload)
    verified = False
    for sig_entry in sigs:
        keyid = sig_entry.get("keyid", "")
        sig_b64 = sig_entry.get("sig", "")
        pubkey = signers.get(keyid)
        if pubkey is None:
            errors.append(f"{label}: unknown signer keyid {keyid!r}")
            continue
        try:
            sig_bytes = base64.b64decode(sig_b64, validate=True)
        except Exception:
            errors.append(f"{label}: invalid base64 signature for {keyid!r}")
            continue
        if ed25519_verify(pubkey, pae, sig_bytes):
            verified = True
            break
        errors.append(f"{label}: Ed25519 signature verification FAILED for keyid {keyid!r}")

    if not verified:
        return None, errors or [f"{label}: no valid signature"]

    try:
        stmt = json.loads(payload.decode("utf-8"))
    except Exception as exc:
        return None, [f"{label}: invalid in-toto statement JSON ({exc})"]
    if stmt.get("_type") != IN_TOTO_STATEMENT_TYPE:
        return None, [f"{label}: unexpected in-toto _type {stmt.get('_type')!r}"]
    return stmt, []


def verify_dag_acyclic(edges: dict[str, list[str]]) -> list[str]:
    color: dict[str, int] = {}  # 0=unvisited, 1=visiting, 2=done
    errors: list[str] = []

    def dfs(node: str) -> None:
        color[node] = 1
        for nxt in edges.get(node, ()):
            st = color.get(nxt, 0)
            if st == 1:
                errors.append(f"DAG cycle detected involving {node} -> {nxt}")
            elif st == 0 and nxt in edges:
                dfs(nxt)
        color[node] = 2

    for nid in sorted(edges):
        if color.get(nid, 0) == 0:
            dfs(nid)
    return errors


def verify_bundle(bundle_dir: Path) -> dict:
    errors: list[str] = []
    manifest_path = bundle_dir / "MANIFEST.json"
    if not manifest_path.is_file():
        return {"ok": False, "errors": ["missing MANIFEST.json"]}
    try:
        manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
    except Exception as exc:
        return {"ok": False, "errors": [f"invalid MANIFEST.json: {exc}"]}

    # 1. Verify all delivered files listed in MANIFEST.json.
    manifest_files = manifest.get("files", {})
    files_verified = 0
    for rel, expected_sha in sorted(manifest_files.items()):
        resolved = safe_rel_path(bundle_dir, rel)
        if resolved is None:
            errors.append(f"MANIFEST file missing or unsafe path: {rel}")
            continue
        actual = sha256_file(resolved)
        if actual != expected_sha:
            errors.append(f"SHA-256 mismatch on {rel}: expected {expected_sha}, got {actual}")
        else:
            files_verified += 1

    # 2. Load and validate public Ed25519 signers.
    signers: dict[str, bytes] = {}
    signers_dir = bundle_dir / "evidence" / "dag" / "signers"
    if signers_dir.is_dir():
        for pub_file in sorted(signers_dir.glob("*.pub.json")):
            try:
                rec = json.loads(pub_file.read_text(encoding="utf-8"))
                pub_bytes = bytes.fromhex(rec.get("pubkeyHex") or rec["publicKeyHex"])
                expected_kid = hashlib.sha256(b"nexteda-ed25519-keyid-v1\x00" + pub_bytes).hexdigest()[:16]
                if rec.get("keyId") != expected_kid:
                    errors.append(
                        f"signer keyId mismatch in {pub_file.name}: {rec.get('keyId')} != {expected_kid}"
                    )
                    continue
                if _decode_point(pub_bytes) is None:
                    errors.append(f"invalid Ed25519 public key in {pub_file.name}")
                    continue
                signers[expected_kid] = pub_bytes
            except Exception as exc:
                errors.append(f"unreadable signer file {pub_file.name}: {exc}")

    # 3. Verify every immutable DSSE DAG object and DAG acyclicity.
    objects_dir = bundle_dir / "evidence" / "dag" / "objects"
    dag_verified = 0
    dag_edges: dict[str, list[str]] = {}
    if objects_dir.is_dir():
        for obj_file in sorted(objects_dir.rglob("*.dsse.json")):
            stem = obj_file.name[: -len(".dsse.json")]
            raw = obj_file.read_bytes()
            actual_id = hashlib.sha256(raw).hexdigest()
            if actual_id != stem:
                errors.append(
                    f"DAG object content hash mismatch on {obj_file.relative_to(bundle_dir)}: expected {stem}, got {actual_id}"
                )
                continue
            stmt, env_errors = verify_dsse_envelope(
                raw, signers, str(obj_file.relative_to(bundle_dir))
            )
            if env_errors or stmt is None:
                errors.extend(env_errors)
                continue
            dag_verified += 1
            pred = stmt.get("predicate", {})
            targets = [e["target"] for e in pred.get("edges", []) if isinstance(e, dict) and "target" in e]
            dag_edges[stem] = targets

    errors.extend(verify_dag_acyclic(dag_edges))

    # 4. Verify SLSA VSA if present.
    vsa_path = bundle_dir / "evidence" / "vsa.dsse.json"
    vsa_verified = False
    vsa_result = None
    if vsa_path.is_file():
        stmt, vsa_errors = verify_dsse_envelope(
            vsa_path.read_bytes(), signers, "evidence/vsa.dsse.json"
        )
        if vsa_errors or stmt is None:
            errors.extend(vsa_errors)
        else:
            vsa_verified = True
            vsa_result = stmt.get("predicate", {}).get("verificationResult")
            for subj in stmt.get("subject", []):
                name = subj.get("name", "")
                expected = subj.get("digest", {}).get("sha256", "")
                resolved = safe_rel_path(bundle_dir, name)
                if resolved is None:
                    errors.append(f"VSA subject missing from bundle: {name}")
                    continue
                actual = sha256_file(resolved)
                if actual != expected:
                    errors.append(
                        f"VSA subject digest mismatch on {name}: expected {expected}, got {actual}"
                    )

    return {
        "ok": len(errors) == 0,
        "filesVerified": files_verified,
        "signersLoaded": len(signers),
        "dagObjectsVerified": dag_verified,
        "vsaVerified": vsa_verified,
        "vsaResult": vsa_result,
        "errors": errors,
    }


def main(argv: list[str]) -> int:
    as_json = "--json" in argv
    positional = [a for a in argv[1:] if not a.startswith("--")]
    bundle_dir = Path(positional[0]) if positional else Path(__file__).resolve().parent
    report = verify_bundle(bundle_dir)
    if as_json:
        print(json.dumps(report, indent=2, ensure_ascii=False))
    else:
        status = "PASS" if report["ok"] else "FAIL"
        print(
            f"NextEDA Offline Verification: {status} "
            f"(files={report['filesVerified']}, dagObjects={report['dagObjectsVerified']}, "
            f"signers={report['signersLoaded']}, vsaVerified={report['vsaVerified']})"
        )
        for err in report["errors"]:
            print(f"  ERROR: {err}", file=sys.stderr)
    return 0 if report["ok"] else 1


if __name__ == "__main__":
    raise SystemExit(main(sys.argv))
"#;
