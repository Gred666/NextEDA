"""Write and reopen native PCB routing on a disposable copy of the M0 fixture."""

import argparse
import hashlib
import json
import math
from pathlib import Path
import shutil
import subprocess
import tempfile
import time


VERSION = "4.1.123.e61f456f"
PREFIX = "nexteda-pcb-routing-"
EXPECTED_NETS = {"M0_LINK": ["R1.2", "R2.1"]}


def require(condition, message):
    if not condition:
        raise RuntimeError(message)


def fingerprint(root):
    files = {}
    for path in root.rglob("*"):
        require(not path.is_symlink() and not path.is_junction(), f"linked fixture entry: {path}")
        if path.is_file():
            with path.open("rb") as stream:
                files[path.relative_to(root).as_posix()] = hashlib.file_digest(stream, "sha256").hexdigest()
    return files


def invoke_cli(exe, log, *argv):
    start = time.perf_counter()
    entry = {"argv": argv}
    try:
        command = subprocess.run([exe, *argv], capture_output=True, encoding="utf-8", timeout=50)
        entry.update(exitCode=command.returncode, stdout=command.stdout, stderr=command.stderr)
        envelope = json.loads(command.stdout)
        require(command.returncode == 0 and envelope["ok"], f"{argv[:2]} failed: {envelope.get('error')}")
        return envelope["value"]
    except subprocess.TimeoutExpired as error:
        entry.update(error=str(error), stdout=(error.stdout or b"").decode("utf-8", errors="replace"),
                     stderr=(error.stderr or b"").decode("utf-8", errors="replace"))
        raise
    finally:
        entry["wallMs"] = round((time.perf_counter() - start) * 1000)
        with log.open("a", encoding="utf-8") as stream:
            stream.write(json.dumps(entry, ensure_ascii=False) + "\n")


def active(rows):
    return [row for row in rows if row.get("status") != "closed"]


def matches(row, manifest):
    return row.get("path") and Path(row["path"]).resolve() == manifest


def sample(cli, manifest, phase, **params):
    before = cli("session", "list")
    require(not active(before), "active editor session before probe")
    previous_ids = {row["sessionId"] for row in before}
    try:
        opened = cli("open", "--path", manifest.as_posix(), "--headless", "true")
        session = opened["sessionId"]
        require(session not in previous_ids and opened["headless"] is True and matches(opened, manifest),
                "CLI did not open a new hidden session for the fixture")
        code = Path(__file__).with_name("probe.js").resolve(strict=True)
        args = json.dumps({"manifest": manifest.as_posix(), "phase": phase, **params}, ensure_ascii=True)
        # Only project readiness can be retried. An invocation error may follow partial writes.
        for _ in range(2):
            result = cli("invoke", "--session", session, "--code-file", code.as_posix(),
                         "--args", args, "--timeout", "35000")
            if not result.get("pending"):
                return session, result
        raise RuntimeError("fixture project did not become ready")
    finally:
        for row in active(cli("session", "list")):
            if (row["sessionId"] not in previous_ids and row.get("origin") == "cli"
                    and row.get("headless") is True and matches(row, manifest)):
                session = row["sessionId"]
                closed = cli("session", "close", "--session", session, "--destroy")
                require(closed["sessionId"] == session and closed["status"] == "closed",
                        f"could not verify closure of fixture session {session}")


def nets(text):
    require(text.startswith("!PADS-") and "*END*" in text, "invalid PADS netlist")
    result = {}
    current = None
    for row in text.splitlines():
        line = row.strip()
        if line.startswith("*SIGNAL* "):
            name = line[len("*SIGNAL* "):].strip()
            require(name and name not in result, "missing or duplicate net")
            current = result[name] = []
        elif line.startswith("*"):
            current = None
        elif current is not None and line:
            current.extend(line.split())
    return {name: sorted(pins) for name, pins in result.items()}


def check_point(actual, expected):
    require(len(actual) == len(expected) == 2
            and all(math.isclose(a, b, rel_tol=0, abs_tol=1e-9) for a, b in zip(actual, expected, strict=True)),
            f"point mismatch: {actual} vs. {expected}")


def verify(first, reopened):
    for result in (first, reopened):
        require(nets(result["schematicNetlist"]) == nets(result["pcbNetlist"]) == EXPECTED_NETS,
                "schematic and PCB netlists differ from the fixture")
        drc = result["drc"]
        require(drc["state"] == "passed" and drc["totalCount"] == drc["failedItems"] == 0
                and drc["violations"] == [], "routed fixture did not pass DRC")
    baseline = first["baseline"]
    require(baseline["state"] == "failed" and baseline["totalCount"] == len(baseline["violations"]) == 2
            and {row["obj1"] for row in baseline["violations"]}
                == {pad["id"] for pad in first["pads"] if pad["net"] == "M0_LINK"},
            "unrouted fixture did not report the two M0_LINK pads")
    for row in baseline["violations"]:
        require(row["errorType"] == "No Connection" and all(math.isfinite(row["position"][axis]) for axis in ("x", "y")),
                "unrouted fixture is missing a positioned No Connection violation")
    for key in ("projectId", "pcbId", "pads", "lines", "vias"):
        require(first[key] == reopened[key], f"{key} changed after reopen")
    inputs = first["input"]
    (via,) = first["vias"]
    returned_via = first["created"]["via"]
    for value in (via, returned_via):
        require(value["id"] and value["id"] == returned_via["id"] and value["net"] == inputs["net"]
                and value["locked"] is True and value["blindRule"] in (None, "")
                and (value["holeMil"], value["diameterMil"], value["type"])
                    == (inputs["holeMil"], inputs["diameterMil"], inputs["type"]), "wrong via state")
        check_point(value["center"], inputs["center"])
    created = first["created"]["lines"]
    require(len(first["lines"]) == len(created) == 2
            and {line["id"] for line in first["lines"]} == {line["id"] for line in created},
            "line IDs changed between create and read")
    for returned, start, end in zip(created, (inputs["from"], inputs["center"]), (inputs["center"], inputs["to"]),
                                    strict=True):
        read = next(line for line in first["lines"] if line["id"] == returned["id"])
        for line in (returned, read):
            require(line["id"] and line["net"] == inputs["net"] and line["layer"] == inputs["layer"]
                    and line["widthMil"] == inputs["widthMil"] and line["locked"] is True, "wrong line state")
            check_point(line["start"], start)
            check_point(line["end"], end)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--cli", required=True, type=Path)
    parser.add_argument("--seed", required=True, type=Path, help="closed M0 R1/R2 .eprj3 fixture")
    args = parser.parse_args()
    exe = str(args.cli.resolve(strict=True))
    seed = args.seed.resolve(strict=True)
    root = seed.parent.parent
    require(seed.suffix == ".eprj3" and seed.stem.casefold() == seed.parent.name.casefold()
            and seed.stem.startswith("nexteda-"), "unexpected seed manifest")
    artifacts = Path(tempfile.mkdtemp(prefix=PREFIX))
    print(f"Raw CLI log: {artifacts / 'commands.jsonl'}", flush=True)

    def cli(*argv):
        return invoke_cli(exe, artifacts / "commands.jsonl", *argv)

    doctor = cli("doctor")
    require(doctor["connected"] and doctor["versionMatch"] and doctor["bridgeVersion"] == VERSION,
            "required CLI and matching bridge unavailable")
    require(cli("mode", "query")["mode"] == "HALF_OFFLINE", "expected HALF_OFFLINE mode")
    require(not active(cli("session", "list")), "active editor session before copy")
    report = {"projectEntriesBefore": sorted(p.name for p in root.iterdir()), "seedBefore": fingerprint(seed.parent)}
    fixture = Path(tempfile.mkdtemp(dir=root, prefix=PREFIX)).resolve(strict=True)
    manifest = fixture / (fixture.name + ".eprj3")
    report["fixture"] = str(fixture)
    start = time.perf_counter()
    try:
        shutil.copytree(seed.parent, fixture, dirs_exist_ok=True)
        require(fingerprint(fixture) == report["seedBefore"], "fixture copy differs from seed")
        (fixture / seed.name).rename(manifest)
        report["firstSession"], report["first"] = sample(cli, manifest, "write")
        report["pcbFilesAfterClose"] = {
            name: sha for name, sha in fingerprint(fixture).items() if name.endswith(".epcb2")
        }
        old_pcb = {name: sha for name, sha in report["seedBefore"].items() if name.endswith(".epcb2")}
        require(report["pcbFilesAfterClose"] and report["pcbFilesAfterClose"] != old_pcb,
                "no change persisted to the PCB file")
        report["reopenedSession"], report["reopened"] = sample(cli, manifest, "reopen")
        require(report["firstSession"] != report["reopenedSession"], "expected an independent session")
        verify(report["first"], report["reopened"])
        line = report["first"]["created"]["lines"][0]
        report["faultSession"], report["fault"] = sample(cli, manifest, "width", lineId=line["id"])
        fault = report["fault"]
        narrowed = {**line, "widthMil": fault["fault"]["widthMil"]}
        require(narrowed in fault["lines"], "narrow line missing on readback")
        drc = fault["drc"]
        require(drc["state"] == "failed" and drc["totalCount"] == len(drc["violations"]) == 1,
                "expected one width violation")
        (violation,) = drc["violations"]
        require(violation["errorType"] == "Track Error" and violation["obj1"] == line["id"]
                and violation["ruleName"] == fault["fault"]["ruleName"]
                and violation["layerIds"] == [line["layer"]], "DRC did not identify the narrow line")
        midpoint = [(a + b) / 2 for a, b in zip(line["start"], line["end"], strict=True)]
        check_point([violation["position"][axis] for axis in ("x", "y")], midpoint)
    finally:
        try:
            require(not active(cli("session", "list")), f"active session prevents cleanup of {fixture}")
            require(fixture.parent == root and fixture.name.startswith(PREFIX) and fixture.resolve() == fixture,
                    "fixture escaped project root")
            shutil.rmtree(fixture)
            report["deleted"] = not fixture.exists()
            report["projectEntriesAfter"] = sorted(p.name for p in root.iterdir())
            report["seedAfter"] = fingerprint(seed.parent)
            require(report["deleted"] and report["projectEntriesBefore"] == report["projectEntriesAfter"]
                    and report["seedBefore"] == report["seedAfter"], "cleanup or seed integrity check failed")
        finally:
            report["runWallMs"] = round((time.perf_counter() - start) * 1000)
            (artifacts / "report.json").write_text(json.dumps(report, ensure_ascii=False, indent=2), encoding="utf-8")
    print(f"Verified PCB write, reopen and width fault: {artifacts / 'report.json'}")


if __name__ == "__main__":
    main()
