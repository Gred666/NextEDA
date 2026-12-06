import unittest
from unittest.mock import patch

from review_flow import integration_changes, missing, queue, response


class ReviewFlowTest(unittest.TestCase):
    def test_response_windows_and_existing_assignment(self):
        def route(minutes, critical=True, unavailable=False, transferred=False, ack=None):
            return response("codex", {"claude", "antigravity"}, critical=critical, minutes=minutes,
                            unavailable=unavailable, transferred=transferred, ack=ack)

        self.assertEqual(route(9), "claude")
        self.assertEqual(route(10), "核查首选回执")
        self.assertEqual(route(15), "antigravity")
        self.assertEqual(route(29, False), "claude")
        self.assertEqual(route(30, False), "antigravity")
        self.assertEqual(route(0, unavailable=True), "antigravity")
        self.assertEqual(route(60, ack="claude"), "已接单")
        self.assertEqual(route(0, transferred=True), "等候补回执")
        self.assertEqual(route(15, transferred=True), "候补到期，交用户")

    def test_order_dependency_roots_before_children(self):
        root = dict(number=1, headRefName="root", headRefOid="a", baseRefName="main",
                    createdAt="today", isCrossRepository=False, isDraft=False, mergeable="MERGEABLE",
                    labels=[{"name": "review:claude"}])
        child = dict(root, number=2, headRefName="child", baseRefName="root")
        rows = queue([child, root])
        self.assertEqual(rows, queue([root, child]))
        self.assertEqual([(r["pr"], r["unlocks"]) for r in rows], [(1, 1), (2, 0)])
        self.assertIn("等父项", rows[1]["status"])

    def test_required_receipts_and_two_consumer_contract(self):
        head, tree = "1" * 40, "2" * 40
        writers = {"codex"}
        required = {"review/desktop", "review/sidecar", "ci/rust", "proof/readback"}
        assigned = {"review/desktop": "claude", "review/sidecar": "antigravity"}
        rows = {k: dict(head=head, tree=tree, result="通过", source="fixture",
                        reviewer=assigned.get(k)) for k in required}
        def gaps():
            return missing(head, tree, writers, required, rows, assigned)

        self.assertEqual(gaps(), [])
        rows.pop("proof/readback")
        rows["ci/rust"]["tree"] = "3" * 40
        rows["review/desktop"]["reviewer"] = "codex"
        rows["review/sidecar"]["head"] = "4" * 40
        self.assertEqual(set(gaps()), required)

    @patch("review_flow.git_paths")
    @patch("review_flow.output")
    def test_unrelated_base_and_changed_inputs(self, output, paths):
        tested, base, head, old_base = (str(n) * 40 for n in range(1, 5))
        output.side_effect = [old_base + " " + head, "tree"] * 3 + [old_base + " " + tested]
        paths.side_effect = [{"README.md"}, {"testcases/case.md"}, {"Cargo.lock"}, set(),
                             {"README.md"}, {"README.md"}]
        self.assertTrue(integration_changes(tested, base, head)["candidate"])
        self.assertFalse(integration_changes(tested, base, head)["candidate"])
        self.assertFalse(integration_changes(tested, base, head)["candidate"])
        with self.assertRaises(ValueError):
            integration_changes(tested, base, head)


if __name__ == "__main__":
    unittest.main()
