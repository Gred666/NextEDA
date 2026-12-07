"""Create an unsigned worksheet, or sign its canonical bytes on the signer's own Desktop."""

import argparse
import hashlib
import json
import subprocess
import sys
from pathlib import Path

from gate import (
    NAMESPACE,
    REPO_ID,
    ROUTES,
    ancestry,
    canonical,
    classify,
    decode,
    oid,
    owner,
    paths,
    policy_id,
    tree,
)


def main():
    cmd = argparse.ArgumentParser()
    sub = cmd.add_subparsers(dest="action", required=True)
    draft = sub.add_parser("draft")
    draft.add_argument("repo", type=Path)
    draft.add_argument("trust", type=Path)
    draft.add_argument("pr", type=int)
    draft.add_argument("branch")
    draft.add_argument("head", type=oid)
    draft.add_argument("merge", type=oid)
    sign = sub.add_parser("sign")
    sign.add_argument("statement", type=Path)
    sign.add_argument("identity", type=Path, help="own SSH signing identity")
    args = cmd.parse_args()
    if args.action == "sign":
        data = canonical(decode(args.statement.read_bytes()))
        print("statement SHA-256 " + hashlib.sha256(data).hexdigest(), file=sys.stderr)
        subprocess.run(
            ["ssh-keygen", "-Y", "sign", "-n", NAMESPACE, "-f", str(args.identity)], input=data, check=True
        )
        return
    base = ancestry(args.repo, args.merge, args.head)
    changed = paths(args.repo, base + "..." + args.head)
    trust = decode(args.trust.read_bytes())
    writer = args.branch.partition("/")[0]
    _, risk, seats, proofs, _ = classify(changed)
    if not seats:
        seats = {"independent": ROUTES[writer]}
    seats = trust.get("assignments", {}).get(f"{args.pr}/{args.head}", seats)
    if risk == "high":
        proofs.add("negative-control")
    if "docs/VERIFICATION.md" in changed:
        proofs.add("shared-verification-scope")
    evidence = {
        key: {
            "by": seats.get(key, ""),
            "command": "",
            "expected": "",
            "observed": "",
            "source": "",
            "sha256": "",
        }
        for key in sorted(proofs | set(seats))
    }
    if "hardware" in evidence:
        evidence["hardware"].update(
            official_cli="", client_version="", temporary_project=False, readback="", artifact_hashes=[]
        )
    if "source-pages" in evidence:
        evidence["source-pages"].update(document_sha256="", pages=[])
    outside = sorted(
        p for p in changed if owner(p) != writer and p not in (".gitignore", "docs/VERIFICATION.md")
    )
    stmt = {
        "repo": REPO_ID,
        "pr": args.pr,
        "head": args.head,
        "base": base,
        "merge": args.merge,
        "tree": tree(args.repo, args.merge),
        "policy": policy_id(trust),
        "writers": [writer],
        "seats": seats,
        "actors": {
            role: {"model": "", "session": ""} for role in sorted({writer, *seats.values()} - {"user"})
        },
        "requirements": [],
        "risk": risk,
        "user_decision": False,
        "user_approval": "",
        "approval_reason": "",
        "delegated_paths": outside,
        "open_findings": [],
        "resolved_findings": [],
        "coverage_confirmed": False,
        "tests_preserved": False,
        "verdict": "pending",
        "unrelated_inputs": [],
        "equivalent_rebase": False,
        "evidence": evidence,
        "additional_proofs": [],
    }
    print(json.dumps(stmt, indent=2, ensure_ascii=False))


if __name__ == "__main__":
    sys.stdout.reconfigure(encoding="utf-8")
    main()
