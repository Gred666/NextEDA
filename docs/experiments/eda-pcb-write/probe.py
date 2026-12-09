"""Export Specctra DSN twice from a disposable copy of the M0 R1/R2 fixture."""

import argparse
from contextlib import contextmanager
import hashlib
import json
import math
from pathlib import Path
import re
import shutil
import subprocess
import tempfile
import time


VERSION = "4.1.123.e61f456f"
PREFIX = "nexteda-pcb-dsn-"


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


def run(exe, report, *argv):
    start = time.perf_counter()
    process = subprocess.run([exe, *argv], capture_output=True, timeout=45, check=False)
    stdout = process.stdout.decode("utf-8", errors="replace")
    stderr = process.stderr.decode("utf-8", errors="replace")
    report["commands"].append({
        "argv": argv, "exitCode": process.returncode,
        "wallMs": round((time.perf_counter() - start) * 1000), "stdout": stdout, "stderr": stderr,
    })
    data = json.loads(stdout)
    require(process.returncode == 0 and data["ok"], f"{argv[:2]} failed: {data.get('error')}")
    return data["value"]


def sessions(cli):
    return cli("session", "list")


def active(rows):
    return [row for row in rows if row.get("status") != "closed"]


def close_fixture(cli, session):
    closed = cli("session", "close", "--session", session, "--destroy")
    require(closed["sessionId"] == session and closed["status"] == "closed",
            f"closure could not be verified: {session}")


@contextmanager
def opened_fixture(cli, manifest):
    before = sessions(cli)
    require(not active(before), "close external editor sessions before running the probe")
    before_ids = {row["sessionId"] for row in before}
    try:
        opened = cli("open", "--path", manifest.as_posix(), "--headless", "true")
    except (RuntimeError, ValueError, subprocess.TimeoutExpired):
        for row in active(sessions(cli)):
            if (row["sessionId"] not in before_ids and row.get("origin") == "cli" and row.get("headless")
                    and row.get("path") and Path(row["path"]).resolve() == manifest):
                close_fixture(cli, row["sessionId"])
        raise
    session = opened["sessionId"]
    require(opened["headless"] is True and session not in before_ids,
            "CLI did not return a new hidden session")
    try:
        require(Path(opened["path"]).samefile(manifest), "CLI opened another project")
        yield session
    finally:
        close_fixture(cli, session)


def inventory(root):
    return sorted(entry.name for entry in root.iterdir())


def verify_dsn(content, sample):
    dsn = content.decode("utf-8")
    require(dsn.startswith('(PCB "PCB1"') and "(resolution mil 1000)" in dsn,
            "DSN board header or units differ from the fixture")
    layers = re.findall(r"\(layer\s+(\w+)\s+\(type signal\)", dsn)
    require(layers == ["TopLayer", "BottomLayer"], "DSN copper layers differ from the fixture")
    boundary = re.search(r"\(boundary\s*\(path signal \d+ ([\d\s]+)\)", dsn)
    require(boundary is not None, "DSN board boundary is missing")
    coordinates = list(map(int, boundary.group(1).split()))
    dsn_points = list(zip(coordinates[::2], coordinates[1::2], strict=True))
    outline = [value for value in sample["outlines"][0]["path"] if value != "L"]
    outline_points = list(zip(outline[::2], outline[1::2], strict=True))
    left = min(x for x, _ in outline_points)
    bottom = min(y for _, y in outline_points)
    require(dsn_points[0] == dsn_points[-1]
            and set(dsn_points) == {(x - left, y - bottom) for x, y in outline_points},
            "DSN boundary vertices differ from the saved outline")
    pads = sample["linkedPads"]
    require([(pad["component"], pad["number"]) for pad in pads] == [("R1", "2"), ("R2", "1")],
            "PCB pads differ from the expected M0_LINK")
    net = re.search(r"\(net\s+M0_LINK\s+\(pins\s+([^()]+)\)\s*\)", dsn)
    require(net is not None, "DSN M0_LINK is missing")
    net_pins = net.group(1).split()
    require(len(net_pins) == len(pads) and len(set(net_pins)) == len(pads),
            "DSN M0_LINK pin count differs from the PCB")
    exported_pins = {
        f"u1-{alias}": (float(x), float(y))
        for alias, x, y in re.findall(r"\(pin\s+\S+\s+(\S+)\s+([-\d.]+)\s+([-\d.]+)\)", dsn)
    }
    mapped_pins = {}
    # Canvas getter: 0.1 mil. DSN: 0.01 mil. Allow half a step from each representation.
    tolerance_mil = 0.055
    for pad in pads:
        matching = [pin for pin in net_pins if pin in exported_pins
                    and math.isclose(exported_pins[pin][0], pad["x"] - left, abs_tol=tolerance_mil)
                    and math.isclose(exported_pins[pin][1], pad["y"] - bottom, abs_tol=tolerance_mil)]
        require(len(matching) == 1, f"DSN pad geometry differs for {pad['component']}.{pad['number']}")
        mapped_pins[f"{pad['component']}.{pad['number']}"] = matching[0]
    require(set(mapped_pins.values()) == set(net_pins), "DSN pad mapping is not one-to-one")
    return {"layers": layers, "boundaryMil": dsn_points, "netPins": mapped_pins}


def run_probe(cli, report, seed, root, artifacts):
    doctor = cli("doctor")
    require(doctor["connected"] and doctor["versionMatch"] and doctor["bridgeVersion"] == VERSION,
            "the required client and matching running bridge are unavailable")
    require(cli("mode", "query")["mode"] == "HALF_OFFLINE", "expected HALF_OFFLINE mode")
    before = sessions(cli)
    require(not active(before), "close external editor sessions before running the probe")

    report["projectEntriesBefore"] = inventory(root)
    report["seedBefore"] = fingerprint(seed.parent)
    fixture = Path(tempfile.mkdtemp(dir=root, prefix=PREFIX))
    report["fixture"] = fixture.as_posix()
    try:
        shutil.copytree(seed.parent, fixture, dirs_exist_ok=True)
        require(report["seedBefore"] == fingerprint(fixture), "fixture copy differs from the seed")
        manifest = fixture / (fixture.name + ".eprj3")
        (fixture / seed.name).rename(manifest)
        sample_code = Path(__file__).with_name("probe.js").resolve(strict=True)
        for label in ("first", "reopened"):
            output = fixture / (label + ".dsn")
            params = json.dumps({"manifest": manifest.as_posix(), "output": output.as_posix(),
                                 "prepare": label == "first"})
            with opened_fixture(cli, manifest) as session:
                for _ in range(2):
                    sample = cli("invoke", "--session", session, "--code-file", sample_code.as_posix(),
                                 "--args", params, "--timeout", "30000")
                    if not sample.get("pending"):
                        break
                require(not sample.get("pending"), "fixture project did not become ready")
            report["samples"][label] = sample
            if not sample["saved"]:
                continue
            content = output.read_bytes()
            require(len(content) == sample["file"]["size"], "disk DSN size differs from the returned File")
            (artifacts / output.name).write_bytes(content)
            sample["dsnSha256"] = hashlib.sha256(content).hexdigest()
            sample["dsn"] = verify_dsn(content, sample)
        first = report["samples"]["first"]
        reopened = report["samples"]["reopened"]
        require(first["saved"] and reopened["saved"], "DSN export failed; see the recorded API results")
        for field in ("projectId", "pcbId", "linkedPads", "outlines", "dsnSha256"):
            require(first[field] == reopened[field], f"{field} changed after reopening the fixture")
    finally:
        try:
            after = sessions(cli)
            require(not active([row for row in after if row not in before]),
                    f"new editor sessions are still active; fixture kept at {fixture}")
            resolved = fixture.resolve(strict=True)
            require(resolved == fixture and resolved.parent == root and resolved.name.startswith(PREFIX),
                    f"refusing to remove a directory outside the owned fixture: {resolved}")
            shutil.rmtree(resolved)
        finally:
            report["projectEntriesAfter"] = inventory(root)
            report["seedAfter"] = fingerprint(seed.parent)
            report["inventoryEqual"] = report["projectEntriesBefore"] == report["projectEntriesAfter"]
            report["seedEqual"] = report["seedBefore"] == report["seedAfter"]
            require(report["inventoryEqual"] and report["seedEqual"], "project inventory or seed changed")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--cli", required=True, type=Path)
    parser.add_argument("--seed", required=True, type=Path,
                        help="manifest of the retained synthetic R1/R2 fixture from schematic_round_trip")
    parser.add_argument("--projects-root", required=True, type=Path)
    args = parser.parse_args()
    root = args.projects_root.resolve(strict=True)
    seed = args.seed.resolve(strict=True)
    require(seed.is_file() and seed.suffix == ".eprj3" and seed.parent.parent == root
            and seed.parent.name.startswith("nexteda-") and seed.stem.casefold() == seed.parent.name.casefold(),
            "use a retained nexteda- synthetic fixture directly under the project root")
    exe = args.cli.resolve(strict=True)
    require(exe.name.casefold() == "lceda-pro.exe", "expected the official mainland CLI executable")
    artifacts = Path(tempfile.mkdtemp(prefix=PREFIX))
    report = {"commands": [], "samples": {}}
    try:
        run_probe(lambda *argv: run(exe, report, *argv), report, seed, root, artifacts)
    finally:
        evidence = artifacts / "evidence.json"
        evidence.write_text(json.dumps(report, indent=2, ensure_ascii=False), encoding="utf-8")
        print(evidence)


if __name__ == "__main__":
    main()
