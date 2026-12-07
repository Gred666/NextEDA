"""Recipes run only on disposable unprivileged matrix runners, never in the publisher."""

import argparse
import json
import subprocess
import sys
import tempfile
from pathlib import Path


def inventory(repo, ref):
    from gate import HERE, decode, git, require

    catalog = decode((HERE / "catalog.json").read_bytes())

    result = {}
    for line in git(repo, "ls-tree", "-rz", ref, ".github/workflows").split(b"\0"):
        if not line:
            continue
        meta, path = line.decode().split("\t", 1)
        name = path.removeprefix(".github/workflows/")
        mode, kind, blob = meta.split()
        require(
            mode == "100644" and kind == "blob" and blob in catalog.get(name, {}),
            f"unregistered workflow definition: {name} {blob}",
        )
        result[name] = set(catalog[name][blob])
    return result


def recipes(repo, base, merge):
    from gate import git, require

    previous, current = inventory(repo, base), inventory(repo, merge)
    require({"ci-core.yml", "pr-rules.yml"} <= current.keys(), "baseline CI missing")
    for name, jobs in previous.items():
        require(jobs <= current.get(name, set()), f"removed mandatory CI: {name}")
    jobs = set.union(*current.values())
    for path, recipe in (
        ("sidecar/pyproject.toml", "sidecar"),
        ("apps/desktop/package.json", "desktop"),
        ("crates/resonance-protocol/src/bin/generate-protocol.rs", "protocol"),
        ("crates/resonance-verify/schema/v1/validate.py", "packs"),
    ):
        present = git(repo, "ls-tree", merge, "--", path)
        require(not present or recipe in jobs, f"missing CI for {path}")
    return sorted(jobs)


def run(repo, jobs, merge):
    actual = subprocess.check_output(["git", "-C", str(repo), "rev-parse", "HEAD"], timeout=30)
    if actual.decode().strip() != merge:
        raise ValueError("runner checkout mismatch")
    if set(jobs) - {"rust", "protocol", "packs", "sidecar", "flow", "gate", "format"}:
        raise ValueError("unimplemented recipe")

    def step(*cmd, cwd=repo):
        subprocess.run(cmd, cwd=cwd, check=True, timeout=600)

    if "rust" in jobs:
        step("cargo", "fmt", "--check")
        step("cargo", "clippy", "--locked", "--all-targets", "--", "-D", "warnings")
        step("cargo", "test", "--locked")
    if "protocol" in jobs:
        with tempfile.TemporaryDirectory() as tmp:
            step(
                "cargo",
                "run",
                "--locked",
                "-p",
                "resonance-protocol",
                "--bin",
                "generate-protocol",
                "--",
                tmp,
            )
            for path in ("apps/desktop/src/protocol/generated", "sidecar/schema"):
                step(
                    "git", "diff", "--no-index", "--exit-code", "--", str(repo / path), str(Path(tmp) / path)
                )
    if "packs" in jobs:
        step(sys.executable, "-m", "pip", "install", "jsonschema==4.25.1")
        step(sys.executable, "crates/resonance-verify/schema/v1/validate.py", "packs")
    if "sidecar" in jobs:
        for cmd in (
            ["sync", "--locked"],
            ["run", "--locked", "ruff", "check"],
            ["run", "--locked", "ruff", "format", "--check"],
            ["run", "--locked", "pytest", "-v"],
            ["run", "--locked", "resonance-sidecar", "--version"],
        ):
            step("uv", *cmd, cwd=repo / "sidecar")
    if "flow" in jobs:
        step(
            sys.executable,
            "-B",
            "-m",
            "unittest",
            "discover",
            "-s",
            ".github/scripts",
            "-p",
            "test_review_flow.py",
        )
    if "gate" in jobs:
        step(
            sys.executable, "-B", "-m", "unittest", "discover", "-s", ".github/review-gate", "-p", "test_*.py"
        )


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("repo", type=Path)
    parser.add_argument("merge")
    parser.add_argument("jobs", type=json.loads)
    args = parser.parse_args()
    run(args.repo.resolve(), args.jobs, args.merge)
