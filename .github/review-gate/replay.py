"""Read-only replay using immutable objects from NextEDA PRs. No production signatures."""

import argparse
from pathlib import Path

from ci import recipes
from gate import classify, git, paths, tree


def replay(repo):
    base = "486fb4868e4360f7a3eae75c70f357c59e54e0ce"
    next_base = "d8824874c9b62c4de8f5031a7724194c05191958"
    for number, head, parent, landed in (
        (20, "32e6ac27736ae3b803cf3fc76e468122508853dd", base, next_base),
        (
            22,
            "227fed86f2e9e76c5f8782c39542402e6b42c3d2",
            next_base,
            "985f9f417a9c4ca5629ea458d35af484a898b820",
        ),
    ):
        actual = git(repo, "merge-tree", "--write-tree", parent, head).decode().strip()
        if actual != tree(repo, landed):
            raise ValueError(f"PR {number} integration mismatch")
        print(
            f"#{number}: actual squash tree {actual}, applicable trusted CI {recipes(repo, parent, landed)}"
        )
    head = "227fed86f2e9e76c5f8782c39542402e6b42c3d2"
    old = git(repo, "merge-tree", "--write-tree", base, head).decode().strip()
    new = git(repo, "merge-tree", "--write-tree", next_base, head).decode().strip()
    delta = paths(repo, old, new)
    if delta != {"README.md", "docs/验收表.md"} or delta & paths(repo, next_base + "..." + head):
        raise ValueError("PR 22 reuse boundary mismatch")
    print("#22: only unrelated README and acceptance table changed; identical authored scope")
    for number, head, expected in (
        (15, "ed20570b3c20ba383535cae0a51c6d103889eaeb", "hardware"),
        (19, "e41e055bccb176fd725b9e111f14778813dd893b", "sidecar-consumer"),
        (24, "9250540140b95d6c9d1114657658d0333943da07", "pack-consumer"),
        (25, "4e091a5cac2dbb558d734f26d4fe134d0e7c1fb8", "source-pages"),
    ):
        changed = paths(repo, base + "..." + head)
        _, risk, seats, proofs, _ = classify(changed)
        if expected not in proofs or risk != "high":
            raise ValueError(f"PR {number} missing requirement")
        print(
            f"#{number}: {risk}; seats={sorted(seats)}; required proof={expected}; no signed historical release"
        )


if __name__ == "__main__":
    cli = argparse.ArgumentParser()
    cli.add_argument("repo", type=Path)
    replay(cli.parse_args().repo.resolve())
