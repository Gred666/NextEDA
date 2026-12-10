"""Compare opaque object IDs and editor selection across two hidden fixture sessions."""

import argparse
import hashlib
import json
import math
import subprocess
import tempfile
import time
from pathlib import Path


def require(condition, message):
    if not condition:
        raise ValueError(message)


def cli(exe, *argv):
    command = subprocess.run(
        [exe, *argv], capture_output=True, encoding="utf-8", timeout=35, check=False
    )
    data = json.loads(command.stdout)
    if command.returncode != 0 or not data["ok"]:
        raise RuntimeError(f"{' '.join(argv[:2])} failed: {data.get('error')}")
    return data["value"]


def fixture_manifest(journal):
    state = journal.parent
    require(not (state / "session.json").exists(), "the fixture has an active lease")
    entries = [json.loads(line) for line in journal.read_text(encoding="utf-8").splitlines()]
    edits = [row["manifest"] for row in entries if row["event"] == "beginEdit"]
    deliveries = [row["manifest"] for row in entries if row["event"] == "deliver"]
    require(len(edits) == 1 and len(deliveries) == 2 and edits[0] == deliveries[-1],
            "use the journal from a successful schematic_round_trip run")
    manifest = Path(deliveries[-1]).resolve(strict=True)
    require(manifest.suffix == ".eprj3" and manifest.stem.casefold() == manifest.parent.name.casefold()
            and manifest.stem.startswith("nexteda-"), "unexpected fixture manifest path")
    return manifest


def fingerprint(root):
    files = {}
    for path in root.rglob("*"):
        require(not path.is_symlink() and not path.is_junction(), f"linked fixture path: {path}")
        if path.is_file():
            with path.open("rb") as stream:
                files[path.relative_to(root).as_posix()] = hashlib.file_digest(stream, "sha256").hexdigest()
    return files


def invoke(exe, session, source, args):
    return cli(exe, "invoke", "--session", session, "--code-file", str(source),
               "--args", json.dumps(args, ensure_ascii=True), "--timeout", "25000")


def sample(exe, manifest, target_script, probe_script, **probe_args):
    existing = cli(exe, "session", "list")
    for row in existing:
        path = row.get("path")
        if row.get("status") != "closed" and path:
            candidate = Path(path)
            require(not candidate.exists() or not candidate.samefile(manifest),
                    "the fixture already has an open session")
    opened = cli(exe, "open", "--path", manifest.as_posix().removeprefix("//?/"), "--headless", "true")
    session = opened["sessionId"]
    require(opened["headless"] is True and all(row["sessionId"] != session for row in existing),
            "CLI did not return a new hidden session")
    try:
        require(Path(opened["path"]).samefile(manifest), "did not open the requested fixture")
        for attempt in range(3):
            target = invoke(exe, session, target_script, {"name": manifest.stem})
            if not target.get("pending"):
                break
            if attempt < 2:
                time.sleep(1)
        require(not target.get("pending"), "fixture project tree did not become ready")
        return invoke(exe, session, probe_script, {"target": target, "changes": [], **probe_args})
    finally:
        closed = cli(exe, "session", "close", "--session", session, "--destroy")
        require(closed["sessionId"] == session and closed["status"] == "closed",
                f"could not verify closure of fixture session {session}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--cli", required=True, type=Path)
    parser.add_argument("--fixture-worktree", required=True, type=Path)
    parser.add_argument("--journal", required=True, type=Path)
    parser.add_argument("--edit-stability", action="store_true",
                        help="Edit the disposable fixture from this round-trip journal")
    args = parser.parse_args()
    manifest = fixture_manifest(args.journal)
    exe = str(args.cli.resolve(strict=True))
    doctor = cli(exe, "doctor")
    require(doctor["connected"] and doctor["versionMatch"], "CLI and editor bridge must match")
    require(cli(exe, "mode", "query")["mode"] == "HALF_OFFLINE", "use a half-offline fixture")
    templates = args.fixture_worktree / "crates" / "nexteda-eda" / "templates" / "v1"
    common = (templates / "common.js").read_text(encoding="utf-8")
    script_name = "edit_stability.js" if args.edit_stability else "probe.js"
    script = Path(__file__).with_name(script_name).read_text(encoding="utf-8")
    before = fingerprint(manifest.parent)
    with tempfile.TemporaryDirectory() as directory:
        probe = Path(directory) / "probe.js"
        probe.write_text(common + "\n" + script, encoding="utf-8")
        if args.edit_stability:
            steps = ("read", "renumber", "rename_net", "move_symbol", "move_footprint", "read")
            samples = []
            for step in steps:
                try:
                    samples.append(sample(exe, manifest, templates / "target.js", probe, step=step))
                except Exception:
                    print(json.dumps({"failedStep": step, "samples": samples}, indent=2))
                    raise
        else:
            samples = [sample(exe, manifest, templates / "target.js", probe) for _ in range(2)]
    after = fingerprint(manifest.parent)
    changed = sorted(name for name in before.keys() | after.keys() if before.get(name) != after.get(name))
    reference = samples[-2] if args.edit_stability else samples[0]
    same_snapshot = reference["snapshot"] == samples[-1]["snapshot"]
    print(json.dumps({
        "version": doctor["bridgeVersion"],
        "snapshotEqual": same_snapshot,
        "changedProjectFiles": changed,
        "samples": samples,
    }, indent=2))
    if args.edit_stability:
        require(any(name.endswith(".esch2") for name in changed) and
                any(name.endswith(".epcb2") for name in changed),
                "expected persisted schematic and PCB changes")
    else:
        verify(samples, same_snapshot, changed)


def verify(samples, same_snapshot, changed):
    require(same_snapshot and not changed, "fixture snapshot or files changed across reopen")
    for result in samples:
        for view, objects in (("schematic", "schematicObjects"), ("pcb", "pcbObjects")):
            location = result["locations"][view]
            expected = result["snapshot"][objects]["R1"]["id"]
            require(location["selectedIds"] == [expected], f"{view} did not select R1")
            viewport = location["viewport"]
            require(isinstance(viewport, dict), f"{view} did not return a viewport")
            coordinates = [viewport.get(key) for key in ("left", "right", "bottom", "top")]
            require(all(isinstance(v, (int, float)) and math.isfinite(v) for v in coordinates),
                    f"{view} returned incomplete viewport coordinates")
            left, right, bottom, top = coordinates
            require(left < right and bottom < top, f"{view} returned an empty viewport")
            require(location["missingIds"] == [], f"{view} selected a nonexistent object")


if __name__ == "__main__":
    main()
