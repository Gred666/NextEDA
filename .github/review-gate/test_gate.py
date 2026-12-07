import copy
import hashlib
import os
import subprocess
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

import ci
import gate
import live


def command(args, *, cwd=None, data=None):
    return subprocess.check_output(args, cwd=cwd, input=data, stderr=subprocess.PIPE, timeout=30)


def make_keys(folder):
    trust = {
        "keys": {},
        "assignments": {},
        "capabilities": {"claude": ["desktop", "hardware", "core"], "antigravity": ["sidecar", "packs"]},
    }
    for role in gate.ROUTES:
        key = folder / role
        command(["ssh-keygen", "-q", "-t", "ed25519", "-N", "", "-f", str(key)])
        trust["keys"][role] = " ".join(key.with_suffix(".pub").read_text().split()[:2])
    return trust


def signed(s, keys, *roles):
    signatures = {}
    for who in roles:
        signatures[who] = command(
            ["ssh-keygen", "-Y", "sign", "-f", str(keys / who), "-n", gate.NAMESPACE], data=gate.canonical(s)
        ).decode()
    return {"statement": s, "signatures": signatures}


class GateTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.key_dir = tempfile.TemporaryDirectory()
        cls.keys = Path(cls.key_dir.name)
        cls.trust = make_keys(cls.keys)

    @classmethod
    def tearDownClass(cls):
        cls.key_dir.cleanup()

    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.repo = Path(folder.name)
        self.git("init", "-q")
        self.git("config", "user.name", "fixture")
        self.git("config", "user.email", "fixture@example.invalid")
        self.git("config", "commit.gpgsign", "false")
        self.base = self.commit("README.md", "base\n", "user")
        self.head = self.commit("crates/example/src/lib.rs", "pub fn example() {}\n", "codex")
        self.merge = self.integration(self.base, self.head)
        self.state = {
            "repo": gate.REPO_ID,
            "pr": 42,
            "base": self.base,
            "head": self.head,
            "merge": self.merge,
            "target": "main",
            "branch": "codex/42-test",
            "ready": True,
            "findings": {},
        }
        self.evidence_dir = self.repo / ".git" / "evidence"
        self.evidence_dir.mkdir()
        log = b"fixture command returned the expected observation"
        digest = hashlib.sha256(log).hexdigest()
        (self.evidence_dir / digest).write_bytes(log)
        self.proof = {
            "by": "claude",
            "source": "fixture:log",
            "command": "check",
            "expected": "ok",
            "observed": "ok",
            "sha256": digest,
        }
        self.s = {
            "repo": gate.REPO_ID,
            "pr": 42,
            "base": self.base,
            "head": self.head,
            "merge": self.merge,
            "tree": gate.tree(self.repo, self.merge),
            "policy": gate.policy_id(self.trust),
            "writers": ["codex"],
            "requirements": ["fixture criterion"],
            "actors": {k: {"model": "fixture", "session": "fixture"} for k in gate.ROUTES},
            "delegated_paths": [],
            "seats": {"independent": "claude"},
            "risk": "standard",
            "evidence": {"independent": self.proof},
            "coverage_confirmed": True,
            "tests_preserved": True,
            "verdict": "pass",
            "open_findings": [],
            "resolved_findings": [],
            "additional_proofs": [],
            "unrelated_inputs": ["README.md"],
            "user_decision": False,
            "user_approval": "approved",
            "approval_reason": "witness unsigned legacy authors",
        }

    def git(self, *args, data=None):
        return command(["git", *args], cwd=self.repo, data=data).decode().strip()

    def commit(self, path, text, who):
        p = self.repo / path
        p.parent.mkdir(parents=True, exist_ok=True)
        p.write_text(text, encoding="utf-8")
        self.git("add", "--", path)
        self.git("commit", "-qm", "test(core): exercise gate", "-m", f"Agent: {who}\nModel: fixture")
        return self.git("rev-parse", "HEAD")

    def integration(self, base, head):
        tree = self.git("merge-tree", "--write-tree", base, head)
        return self.git("commit-tree", tree, "-p", base, "-p", head, "-m", "test integration")

    def check(self, record=None):
        if record is None:
            record = signed(self.s, self.keys, "codex", "claude", "user")
        return gate.evaluate(self.repo, self.state, record, self.trust, self.evidence_dir)

    def test_signed_pass_and_missing_user_for_legacy(self):
        self.assertEqual(self.check()["head"], self.head)
        with self.assertRaises(gate.Hold):
            self.check(signed(self.s, self.keys, "codex", "claude"))

    def test_signed_commit_needs_no_legacy_witness(self):
        self.git("checkout", "-q", "--detach", self.base)
        self.git("config", "gpg.format", "ssh")
        self.git("config", "user.signingkey", str(self.keys / "codex"))
        self.git("config", "commit.gpgsign", "true")
        h = self.commit("crates/example/src/lib.rs", "pub fn ok() {}\n", "codex")
        m = self.integration(self.base, h)
        self.s.update(head=h, merge=m, tree=gate.tree(self.repo, m), user_approval="", approval_reason="")
        self.state.update(head=h, merge=m)
        self.assertEqual(self.check(signed(self.s, self.keys, "codex", "claude"))["head"], h)

    def test_wrong_identity_altered_statement_or_replayed_pr(self):
        packet = signed(self.s, self.keys, "codex", "claude", "user")
        packet["signatures"]["claude"] = packet["signatures"]["codex"]
        with self.assertRaises(gate.Hold):
            self.check(packet)
        packet = signed(self.s, self.keys, "codex", "claude", "user")
        packet["statement"]["approval_reason"] += " changed"
        with self.assertRaises(gate.Hold):
            self.check(packet)
        self.state["pr"] += 1
        with self.assertRaises(gate.Hold):
            self.check()

    def test_blocker_risk_missing_proof_and_assignment(self):
        for key, value in [
            ("risk", "low"),
            ("coverage_confirmed", False),
            ("open_findings", ["F1"]),
            ("evidence", {}),
            ("seats", {"independent": "codex"}),
            ("writers", ["antigravity"]),
            ("policy", "old"),
            ("resolved_findings", [{"id": "F1"}]),
        ]:
            with (
                self.subTest(key=key),
                patch.dict(self.s, {key: value}),
                self.assertRaises((gate.Hold, KeyError)),
            ):
                self.check()

    def test_unrelated_base_reuse_and_related_base_hold(self):
        packet = signed(self.s, self.keys, "codex", "claude", "user")
        self.git("checkout", "--detach", "-q", self.base)
        b = self.commit("README.md", "unrelated\n", "user")
        self.state.update(base=b, merge=self.integration(b, self.head))
        self.assertTrue(self.check(packet)["reused"])
        b = self.commit("Cargo.lock", "dependency changed\n", "user")
        self.state.update(base=b, merge=self.integration(b, self.head))
        with self.assertRaises(gate.Hold):
            self.check(packet)

    def test_verified_rebase_and_protected_findings(self):
        self.s["equivalent_rebase"] = True
        packet = signed(self.s, self.keys, "codex", "claude", "user")
        self.git("checkout", "-q", "--detach", self.base)
        b = self.commit("README.md", "guide change\n", "user")
        self.git("config", "gpg.format", "ssh")
        self.git("config", "user.signingkey", str(self.keys / "codex"))
        self.git("config", "commit.gpgsign", "true")
        h = self.commit("crates/example/src/lib.rs", "pub fn example() {}\n", "codex")
        self.state.update(base=b, head=h, merge=self.integration(b, h))
        self.assertTrue(self.check(packet)["reused"])
        self.state["findings"] = {"F1": "open"}
        with self.assertRaises(gate.Hold):
            self.check(packet)
        self.state["findings"]["F1"] = "resolved"
        with self.assertRaises(gate.Hold):
            self.check(packet)
        self.s["resolved_findings"] = [{"id": "F1", "evidence": "fixture rerun"}]
        self.assertTrue(self.check()["reused"])

    def test_stale_and_noncanonical_tree(self):
        self.state["base"] = self.head
        with self.assertRaises(gate.Hold):
            self.check()
        self.state["base"] = self.base
        forged = self.git(
            "commit-tree", gate.tree(self.repo, self.base), "-p", self.base, "-p", self.head, "-m", "fixture"
        )
        self.state["merge"] = forged
        with self.assertRaises(gate.Hold):
            self.check()

    def test_specialist_coverage_and_ci_inventory(self):
        owners, risk, seats, _proofs, _ = gate.classify({"apps/desktop/src/protocol/generated/Id.ts"})
        self.assertEqual(
            (owners, risk, seats), ({"codex"}, "high", {"desktop": "claude", "sidecar": "antigravity"})
        )
        self.assertIn("hardware", gate.classify({"crates/resonance-eda/src/lib.rs"})[3])
        self.assertIn("source-pages", gate.classify({"sidecar/benchmarks/scoring.py"})[3])
        with self.assertRaises(gate.Hold):
            ci.recipes(self.repo, self.base, self.merge)

    def test_protected_user_and_hardware_evidence(self):
        self.git("checkout", "-q", "--detach", self.base)
        h = self.commit("crates/resonance-eda/src/lib.rs", "// fixture\n", "codex")
        m = self.integration(self.base, h)
        self.state.update(head=h, merge=m)
        self.s.update(head=h, merge=m, tree=gate.tree(self.repo, m), risk="high")
        self.s["evidence"].update({"negative-control": self.proof, "hardware": dict(self.proof)})
        with self.assertRaises(gate.Hold):
            self.check()
        self.s["evidence"]["hardware"].update(
            official_cli="lceda-pro",
            client_version="fixture",
            temporary_project=True,
            readback="verified fixture pins",
            artifact_hashes=["a" * 64],
        )
        self.assertEqual(self.check()["risk"], "high")
        self.s["user_approval"] = ""
        with self.assertRaises(gate.Hold):
            self.check()

    def test_signed_contract_requires_both_distinct_consumers(self):
        self.git("checkout", "-q", "--detach", self.base)
        h = self.commit("sidecar/schema/protocol.json", "{}\n", "codex")
        m = self.integration(self.base, h)
        self.state.update(head=h, merge=m)
        self.s.update(
            head=h,
            merge=m,
            tree=gate.tree(self.repo, m),
            risk="high",
            seats={"desktop": "claude", "sidecar": "antigravity"},
        )
        for name in (
            "desktop",
            "sidecar",
            "sidecar-consumer",
            "desktop-consumer",
            "generated-contract",
            "negative-control",
        ):
            self.s["evidence"][name] = dict(self.proof, by="antigravity" if "sidecar" in name else "claude")
        with self.assertRaises(gate.Hold):
            self.check()
        packet = signed(self.s, self.keys, "codex", "claude", "antigravity", "user")
        self.assertEqual(set(self.check(packet)["seats"]), {"desktop", "sidecar"})

    def test_module_ownership_requires_explicit_delegation(self):
        self.git("checkout", "-q", "--detach", self.base)
        h = self.commit("apps/desktop/view.ts", "export {}\n", "codex")
        m = self.integration(self.base, h)
        self.state.update(head=h, merge=m)
        self.s.update(head=h, merge=m, tree=gate.tree(self.repo, m))
        with self.assertRaises(gate.Hold):
            self.check()
        self.s["delegated_paths"] = ["apps/desktop/view.ts"]
        self.assertEqual(self.check()["head"], h)

    def test_missing_artifact_or_wrong_consumer(self):
        self.s["evidence"]["independent"]["by"] = "antigravity"
        with self.assertRaises(gate.Hold):
            self.check()
        self.s["evidence"]["independent"]["by"] = "claude"
        (self.evidence_dir / self.proof["sha256"]).write_bytes(b"changed logs")
        with self.assertRaises(gate.Hold):
            self.check()

    def test_duplicate_keys_and_policy_pins(self):
        with self.assertRaises(gate.Hold):
            gate.decode('{"risk":"low","risk":"high"}')
        two = copy.deepcopy(self.trust)
        two["keys"]["claude"] = two["keys"]["codex"]
        self.assertNotEqual(gate.policy_id(two), self.s["policy"])
        with self.assertRaises(gate.Hold):
            gate.verify_sigs(self.s, {}, two, set())

    def test_native_ci_requires_current_successful_run_and_jobs(self):
        workflow = ".github/workflows/ci-core.yml"
        run = {
            "path": workflow,
            "head_sha": self.head,
            "head_branch": self.state["branch"],
            "event": "pull_request",
            "head_repository": {"id": gate.REPO_ID},
            "pull_requests": [{"number": 42}],
            "run_number": 5,
            "run_attempt": 1,
            "id": 11,
            "status": "completed",
            "conclusion": "success",
        }
        ok = {"status": "completed", "conclusion": "success"}

        def read(response):
            with (
                patch.object(live, "inventory", return_value={"ci-core.yml": {"rust"}}),
                patch.object(live, "api", side_effect=response),
            ):
                live.native_checks(self.repo, self.state)

        page = {"total_count": 1, "workflow_runs": [run]}
        ubuntu = dict(ok, name="core (ubuntu-latest)")
        windows = dict(ok, name="core (windows-latest)")
        read([page, {"total_count": 2, "jobs": [ubuntu, windows]}])
        with self.assertRaises(gate.Hold):
            read([page, {"total_count": 1, "jobs": [ubuntu]}])
        for status in ("skipped", "cancelled", "neutral", "failure"):
            with self.subTest(status=status), self.assertRaises(gate.Hold):
                read([page, {"total_count": 2, "jobs": [ubuntu, dict(windows, conclusion=status)]}])
        for field, value in (
            ("path", "unregistered"),
            ("head_sha", self.base),
            ("pull_requests", [{"number": 43}]),
        ):
            with self.subTest(field=field), self.assertRaises(gate.Hold):
                read([dict(page, workflow_runs=[dict(run, **{field: value})])])
        with self.assertRaises(gate.Hold):
            read(
                [
                    dict(
                        page,
                        total_count=2,
                        workflow_runs=[run, dict(run, run_attempt=2, conclusion="failure")],
                    )
                ]
            )

    def test_control_changes_to_other_reviews_only(self):
        def allowed(*paths):
            return live.control_equivalent(
                42, {"status": "ahead", "files": [{"filename": p, "status": "modified"} for p in paths]}
            )

        self.assertTrue(allowed("receipts/43/head.json", "findings/43.json"))
        for path in (
            "receipts/42/head.json",
            "findings/42.json",
            "trust.json",
            ".github/workflows/review-gate.yml",
            "evidence/hash",
        ):
            self.assertFalse(allowed(path))
        self.assertFalse(live.control_equivalent(42, {"status": "diverged", "files": []}))

    def test_withdraw_before_revalidation_updates_app_owned_check(self):
        state = dict(self.state)
        captured = []

        def api(path, method="GET", payload=None):
            if method == "GET":
                return {
                    "total_count": 2,
                    "check_runs": [
                        {"id": 13, "name": "review-gate", "app": {"id": 321}},
                        {"id": 14, "name": "review-gate", "app": {"id": 123}},
                    ],
                }
            captured.append((path, method, payload["conclusion"]))
            return {"app": {"id": 123}, "head_sha": state["merge"]}

        env = {
            "GATE_APP_ID": "123",
            "GITHUB_SERVER_URL": "https://github.com",
            "GITHUB_REPOSITORY": "owner/control",
            "GITHUB_RUN_ID": "1",
        }
        with (
            patch.dict(os.environ, env),
            patch.object(live, "current", return_value=state),
            patch.object(live, "api", api),
        ):
            live.publish(42, None, False, invalidate=True)
            live.publish(42, state["merge"], True)
        self.assertEqual(
            captured, [("check-runs/14", "PATCH", "failure"), ("check-runs/14", "PATCH", "success")]
        )

    def test_publisher_fails_closed_on_merge_race(self):
        inputs = dict(self.state, merge="a" * 40)
        written = []

        def api(path, method="GET", payload=None):
            if method == "GET":
                return {"total_count": 0, "check_runs": []}
            written.append(payload)
            return {"app": {"id": 123}, "head_sha": inputs["merge"]}

        env = {
            "GATE_APP_ID": "123",
            "GITHUB_SERVER_URL": "https://github.com",
            "GITHUB_REPOSITORY": "owner/control",
            "GITHUB_RUN_ID": "1",
        }
        with (
            patch.dict(os.environ, env),
            patch.object(live, "current", return_value=inputs),
            patch.object(live, "api", api),
            self.assertRaises(gate.Hold),
        ):
            live.publish(42, self.merge, True)
        self.assertEqual(written[0]["conclusion"], "failure")
        self.assertEqual(written[0]["head_sha"], inputs["merge"])


if __name__ == "__main__":
    unittest.main()
