"""Trusted control-plane evaluator. Never import or execute code from the target repository."""

import argparse
import hashlib
import json
import re
import subprocess
import tempfile
from pathlib import Path

REPO = "Gred666/NextEDA"
REPO_ID = 1483844788
NAMESPACE = "nexteda-review-gate-v1"
ROUTES = {"claude": "antigravity", "codex": "claude", "antigravity": "codex", "user": "codex"}
LEVELS = ("low", "standard", "high")
HERE = Path(__file__).resolve().parent


class Hold(ValueError):
    pass


def require(condition, reason):
    if not condition:
        raise Hold(reason)


def canonical(value):
    return json.dumps(
        value, ensure_ascii=False, sort_keys=True, separators=(",", ":"), allow_nan=False
    ).encode("utf-8")


def unique(pairs):
    result = {}
    for key, value in pairs:
        require(key not in result, "duplicate JSON key")
        result[key] = value
    return result


def decode(data):
    return json.loads(data, object_pairs_hook=unique)


def git(repo, *args):
    return subprocess.check_output(["git", "-C", str(repo), *args], timeout=90)


def oid(value):
    require(isinstance(value, str) and re.fullmatch("[0-9a-f]{40}", value), "invalid Git object ID")
    return value


def tree(repo, commit):
    return git(repo, "rev-parse", oid(commit) + "^{tree}").decode().strip()


def paths(repo, *revs):
    raw = git(repo, "diff", "--no-ext-diff", "--no-renames", "--name-only", "-z", *revs, "--")
    return set(raw.decode("utf-8").split("\0")) - {""}


def ancestry(repo, merge, head):
    parents = git(repo, "show", "-s", "--format=%P", oid(merge)).decode().split()
    require(len(parents) == 2 and parents[1] == head, "test merge has different parents")
    return parents[0]


def policy_id(trust):
    # Pin the evaluated code, recipes, publisher template and enrolled identities together.
    digest = hashlib.sha256(canonical(trust))
    for name in ("gate.py", "live.py", "ci.py", "publisher.yml", "on-evidence.yml", "catalog.json"):
        digest.update(name.encode() + b"\0" + (HERE / name).read_bytes() + b"\0")
    return digest.hexdigest()


def owner(path):
    if path.startswith(("apps/desktop/src/protocol/generated/", "sidecar/schema/")):
        return "codex"
    if path.startswith(
        ("crates/", "docs/experiments/verify-", "docs/PITFALLS/eda", "docs/PITFALLS/protocol")
    ) or path in (
        "Cargo.toml",
        "Cargo.lock",
        "rust-toolchain.toml",
        ".github/workflows/ci-core.yml",
        "docs/嘉立创CLI适配器.md",
        "docs/核验引擎.md",
        "docs/协议.md",
    ):
        return "codex"
    if (
        path.startswith("apps/desktop/")
        or path.startswith("pnpm-")
        and "/" not in path
        or path in ("package.json", ".github/workflows/ci-desktop.yml")
    ):
        return "claude"
    if path.startswith(("sidecar/", "packs/", "testcases/")) or path in (
        "README.md",
        "docs/验收表.md",
        "docs/手册解析.md",
        ".github/workflows/ci-sidecar.yml",
    ):
        return "antigravity"
    return "user"


def classify(changed):
    owners = {owner(p) for p in changed if p not in ("docs/VERIFICATION.md", ".gitignore")}
    proofs, seats = set(), {}
    contract = any(
        p.startswith(
            ("crates/resonance-protocol/src/", "apps/desktop/src/protocol/generated/", "sidecar/schema/")
        )
        or p == "docs/协议.md"
        for p in changed
    )
    if contract:
        seats.update(desktop="claude", sidecar="antigravity")
        proofs.update(("generated-contract", "desktop-consumer", "sidecar-consumer"))
    if any(p.startswith("crates/resonance-verify/schema/") for p in changed):
        seats.update(packs="antigravity", core="claude")
        proofs.update(("pack-consumer", "core-consumer"))
    if any(
        p.startswith(("crates/resonance-eda/", "docs/PITFALLS/eda")) or p == "docs/嘉立创CLI适配器.md"
        for p in changed
    ):
        proofs.add("hardware")
    if any(p.startswith(("crates/resonance-verify/", "packs/")) for p in changed):
        proofs.add("bad-board-and-missing-data")
    if any(p.startswith(("sidecar/benchmarks/", "sidecar/src/")) for p in changed):
        proofs.add("sidecar-regression")
    if any("手册" in p or "datasheet" in p.lower() or p.startswith("sidecar/benchmarks/") for p in changed):
        proofs.add("source-pages")
    if any(
        p.startswith(("crates/resonance-plugins/", "crates/resonance-geom/"))
        or re.search(r"approval|permission|waiver|signoff|safety", p, re.IGNORECASE)
        for p in changed
    ):
        proofs.add("safety-negative-control")
    protected = any(
        owner(p) == "user"
        and p not in ("docs/VERIFICATION.md", ".gitignore")
        or p.startswith((".github/", "testcases/"))
        or "/tests/" in p
        or Path(p).name
        in (
            "Cargo.toml",
            "Cargo.lock",
            "package.json",
            "pyproject.toml",
            "uv.lock",
            "pnpm-lock.yaml",
            "rust-toolchain.toml",
        )
        for p in changed
    )
    protected |= any(
        re.search(
            r"(?:^|/)(?:__tests__|tests?|fixtures?|golden|snapshots?|\.cargo|scripts)/"
            r"|(?:^|/)(?:build\.rs|conftest\.py|.*\.(?:test|spec)\.[jt]sx?)$",
            p,
        )
        for p in changed
    )
    level = "high" if proofs or protected else "standard"
    if changed == {"README.md"}:
        level = "low"  # Only a minimum. Every level still needs an independent signature.
    return owners, level, seats, proofs, protected


def verify_sigs(statement, signatures, trust, required):
    keys = trust["keys"]
    require(set(required) <= set(keys), "required signing identities have not been enrolled")
    require(set(signatures) == required, "missing or unexpected signature")
    allowed = []
    fingerprints = set()
    for who, key in keys.items():
        require(
            who in ROUTES
            and re.fullmatch(r"(?:sk-ssh-ed25519@openssh\.com|ssh-ed25519) [A-Za-z0-9+/=]+", key),
            "invalid signing identity or key",
        )
        allowed.append(f"{who} {key}\n")
    with tempfile.TemporaryDirectory() as tmp:
        keyfile = Path(tmp, "principals")
        keyfile.write_text("".join(allowed), encoding="ascii")
        for who, key in keys.items():
            pub = Path(tmp, "public")
            pub.write_text(key + "\n", encoding="ascii")
            fp = subprocess.check_output(["ssh-keygen", "-lf", str(pub)], timeout=10).split()[1]
            require(fp not in fingerprints, "signing key shared between roles")
            fingerprints.add(fp)
        for who in sorted(required):
            sig = Path(tmp, "signature")
            sig.write_text(signatures[who], encoding="ascii")
            result = subprocess.run(
                [
                    "ssh-keygen",
                    "-Y",
                    "verify",
                    "-f",
                    str(keyfile),
                    "-I",
                    who,
                    "-n",
                    NAMESPACE,
                    "-s",
                    str(sig),
                ],
                input=canonical(statement),
                capture_output=True,
                timeout=10,
                check=False,
            )
            require(result.returncode == 0, f"invalid {who} signature")


def evaluate(repo, state, packet, trust, evidence_dir):
    s = packet["statement"]
    head, base, merge = (oid(state[k]) for k in ("head", "base", "merge"))
    require(
        state["repo"] == REPO_ID and state["target"] == "main" and state["ready"], "PR not ready for main"
    )
    require(ancestry(repo, merge, head) == base, "GitHub test merge is stale")
    require(
        (s["repo"], s["pr"], s["policy"]) == (REPO_ID, state["pr"], policy_id(trust)),
        "wrong repo, PR, head or policy",
    )
    old_merge = oid(s["merge"])
    old_head = oid(s["head"])
    old_base = ancestry(repo, old_merge, old_head)
    require(old_base == s["base"] and tree(repo, old_merge) == s["tree"], "incorrect signed integration tree")
    for parent, tip, tested in {(old_base, old_head, old_merge), (base, head, merge)}:
        calculated = git(repo, "merge-tree", "--write-tree", parent, tip).decode().strip()
        require(calculated == tree(repo, tested), "test merge tree does not match Git integration")
    changed = paths(repo, base + "..." + head)
    require(
        0 < len(changed) <= 1500 and changed == paths(repo, old_base + "..." + old_head),
        "scope changed since review",
    )
    require(paths(repo, base, merge) == changed, "integration diff differs from PR scope")
    if head != old_head:
        require(s.get("equivalent_rebase") is True and old_base != base, "head changed; new review required")

        def patch_ids(parent, tip):
            return git(repo, "diff", "--raw", "--no-renames", "--abbrev=40", "-z", parent + "..." + tip)

        require(patch_ids(old_base, old_head) == patch_ids(base, head), "rebased patch differs")
    if old_merge != merge:
        git(repo, "merge-base", "--is-ancestor", old_base, base)
        delta = paths(repo, old_merge, merge)
        require(
            delta <= {"README.md", "docs/验收表.md"}
            and not delta & changed
            and delta <= set(s["unrelated_inputs"]),
            "base changed a relevant or unapproved input",
        )
    writers = set(s["writers"])
    require(
        writers and writers <= set(ROUTES) and state["branch"].partition("/")[0] in writers,
        "unidentified branch writer",
    )
    owners, minimum, seats, proofs, protected = classify(changed)
    outside = {
        path
        for path in changed
        if path not in ("docs/VERIFICATION.md", ".gitignore") and owner(path) not in writers
    }
    require(set(s["delegated_paths"]) == outside, "cross-owner paths lack explicit scoped approval")
    if "docs/VERIFICATION.md" in changed:
        proofs.add("shared-verification-scope")
    commits = git(repo, "rev-list", base + ".." + head).decode().splitlines()
    require(0 < len(commits) <= 200, "commit range outside pilot limits")
    declared = set()
    for commit in commits:
        names = git(repo, "show", "-s", "--format=%(trailers:key=Agent,valueonly)", commit).decode().split()
        require(len(names) == 1, "missing or ambiguous writer trailer")
        declared.add({"claude-code": "claude", "human": "user"}.get(names[0], names[0]))
    require(declared <= writers, "signed writer list omits a commit author")
    # Verify all commit signatures, or require the user's signed provenance attestation for legacy commits.
    signed_count, verified = signed_writers(repo, commits, trust)
    legacy = signed_count != len(commits)
    if old_head != head:
        require(not legacy, "rebased commits need fresh verified provenance")
        old_commits = git(repo, "rev-list", old_base + ".." + old_head).decode().splitlines()
        require(0 < len(old_commits) <= 200, "original commit range outside pilot limits")
        old_count, old_writers = signed_writers(repo, old_commits, trust)
        require(old_writers <= writers, "original writer omitted")
        legacy = old_count != len(old_commits)
    require(verified <= writers, "commit signer omitted from writer list")
    protected |= bool(proofs.intersection({"safety-negative-control"}))
    require(
        isinstance(s["resolved_findings"], list)
        and all(f.get("id") and f.get("evidence") for f in s["resolved_findings"]),
        "unverified finding closure",
    )
    if ".gitignore" in changed:
        previous = git(repo, "ls-tree", base, "--", ".gitignore")
        current = git(repo, "ls-tree", merge, "--", ".gitignore")
        require(current, "removed shared ignore file")
        protected |= bool(
            previous
            and not git(repo, "show", merge + ":.gitignore").startswith(
                git(repo, "show", base + ":.gitignore")
            )
        )
    for path in changed:
        if path.endswith((".rs", ".py", ".ts", ".tsx", ".js")):
            for rev in (base, merge):
                if git(repo, "ls-tree", rev, "--", path) and re.search(
                    rb"#\[(?:cfg\(test\)|test)\]|def test_|\b(?:describe|test|it)\(",
                    git(repo, "show", rev + ":" + path),
                ):
                    protected = True
    if protected:
        minimum = "high"
    require(s["risk"] in LEVELS and LEVELS.index(s["risk"]) >= LEVELS.index(minimum), "risk below floor")
    require(
        type(s["user_decision"]) is bool
        and isinstance(s["additional_proofs"], list)
        and isinstance(s["unrelated_inputs"], list),
        "invalid decision fields",
    )
    required = set(writers)
    if legacy or protected or owners - writers or s["user_decision"]:
        required.add("user")
    if not seats:
        primary = state["branch"].partition("/")[0]
        seats["independent"] = ROUTES[primary]
    override = trust.get("assignments", {}).get(f"{state['pr']}/{head}")
    if override:
        require(set(override) == set(seats), "seat coverage changed by assignment")
        seats = override
    require(
        seats == s["seats"]
        and all(
            seats[a] != seats[b]
            for a, b in (("desktop", "sidecar"), ("core", "packs"))
            if a in seats and b in seats
        )
        and not writers.intersection(seats.values()),
        "missing, duplicate or non-independent seat",
    )
    required.update(seats.values())
    require(
        isinstance(state["findings"], dict)
        and all(disposition == "resolved" for disposition in state["findings"].values()),
        "open finding in protected register",
    )
    require(
        set(state["findings"]) <= {f["id"] for f in s["resolved_findings"]},
        "protected finding closure lacks signed evidence",
    )
    require(
        s["open_findings"] == []
        and s["verdict"] == "pass"
        and s["coverage_confirmed"] is True
        and s["tests_preserved"] is True,
        "open finding, missing coverage or non-pass verdict",
    )
    if "user" in required and (protected or owners - writers or s["user_decision"]):
        require(s.get("approval_reason"), "missing scope of user decision")
    if s["risk"] == "high":
        proofs.add("negative-control")
    proofs.update(seats)
    for role, signer in seats.items():
        if role != "independent":
            require(role in trust["capabilities"].get(signer, []), f"unqualified consumer seat: {role}")
    for name in proofs | set(s["additional_proofs"]):
        evidence = s["evidence"][name]
        require(
            all(
                isinstance(evidence.get(k), str) and evidence[k].strip()
                for k in ("source", "command", "expected", "observed")
            )
            and re.fullmatch("[0-9a-f]{64}", evidence.get("sha256", "")),
            f"incomplete evidence: {name}",
        )
        provider = evidence.get("by")
        require(provider in seats.values(), f"evidence lacks independent witness: {name}")
        if name in seats:
            require(provider == seats[name], f"wrong consumer witness: {name}")
        if name in ("hardware", "source-pages", "safety-negative-control"):
            require(name in trust["capabilities"].get(provider, []), f"unqualified witness: {name}")
        artifact = evidence_dir / evidence["sha256"]
        require(
            artifact.is_file()
            and artifact.stat().st_size <= 8 * 1024 * 1024
            and hashlib.sha256(artifact.read_bytes()).hexdigest() == evidence["sha256"],
            f"missing or mismatched evidence artifact: {name}",
        )
        if name == "source-pages":
            require(
                re.fullmatch("[0-9a-f]{64}", evidence.get("document_sha256", ""))
                and evidence.get("pages")
                and all(type(p) is int and p > 0 for p in evidence["pages"]),
                "missing verified datasheet pages",
            )
        if name == "hardware":
            require(
                evidence.get("official_cli") in ("lceda-pro", "easyeda-pro")
                and evidence.get("temporary_project") is True
                and evidence.get("client_version")
                and evidence.get("readback")
                and isinstance(evidence.get("artifact_hashes"), list)
                and evidence["artifact_hashes"]
                and all(re.fullmatch("[0-9a-f]{64}", h) for h in evidence["artifact_hashes"]),
                "missing local hardware evidence",
            )
    if "user" in required:
        require(
            s.get("user_approval") == "approved", "missing user approval for protected scope or provenance"
        )
    require(
        isinstance(s["requirements"], list)
        and s["requirements"]
        and all(isinstance(r, str) and r.strip() for r in s["requirements"]),
        "missing acceptance references",
    )
    for role in required - {"user"}:
        identity = s["actors"].get(role, {})
        require(identity.get("model") and identity.get("session"), f"missing review provenance: {role}")
    verify_sigs(s, packet["signatures"], trust, required)
    return {
        "head": head,
        "base": base,
        "merge": merge,
        "tree": tree(repo, merge),
        "risk": s["risk"],
        "seats": seats,
        "reused": old_merge != merge,
    }


def signed_writers(repo, commits, trust):
    verified = set()
    count = 0
    with tempfile.TemporaryDirectory() as tmp:
        allowed = Path(tmp, "signers")
        allowed.write_text("".join(f"{k} {v}\n" for k, v in trust["keys"].items()), encoding="ascii")
        for commit in commits:
            if (
                b"\ngpgsig -----BEGIN SSH SIGNATURE-----"
                not in git(repo, "cat-file", "commit", commit).split(b"\n\n", 1)[0]
            ):
                continue
            who = (
                git(
                    repo,
                    "-c",
                    "gpg.format=ssh",
                    "-c",
                    f"gpg.ssh.allowedSignersFile={allowed}",
                    "show",
                    "-s",
                    "--format=%G? %GS",
                    commit,
                )
                .decode()
                .strip()
                .split()
            )
            require(len(who) == 2 and who[0] == "G" and who[1] in trust["keys"], "untrusted commit signature")
            verified.add(who[1])
            count += 1
    return count, verified


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("statement", type=Path)
    args = parser.parse_args()
    import sys

    sys.stdout.buffer.write(canonical(decode(args.statement.read_bytes())))
