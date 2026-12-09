"""Measure PCB placement and independent exports on a Windows copy of the M0 fixture."""

import argparse
from contextlib import contextmanager
import csv
from decimal import Decimal
import hashlib
import io
import json
import math
from pathlib import Path
import shutil
import subprocess
import tempfile
import time


PREFIX = "nexteda-pcb-placement-"
VERSION = "4.1.123.e61f456f"
MOVE = {"x": 80.25, "y": -180.5, "rotation": 37.5}
EXPECTED_NETS = {"M0_LINK": ["R1.2", "R2.1"]}


def require(condition, message):
    if not condition:
        raise RuntimeError(message)


def fingerprint(folder):
    files = {}
    for path in sorted(folder.rglob("*")):
        require(not path.is_symlink() and not path.is_junction(), f"linked entry: {path}")
        if path.is_file():
            with path.open("rb") as stream:
                files[path.relative_to(folder).as_posix()] = hashlib.file_digest(stream, "sha256").hexdigest()
    return files


def run(exe, report, *args):
    record = {"args": args}
    report["commands"].append(record)
    started = time.perf_counter()
    try:
        process = subprocess.run([exe, *args], capture_output=True, timeout=45, check=False)
    finally:
        record["wallMs"] = round((time.perf_counter() - started) * 1000)
    record.update(exitCode=process.returncode, stdout=process.stdout.decode("utf-8"),
                  stderr=process.stderr.decode("utf-8", errors="replace"))
    data = json.loads(record["stdout"])
    require(process.returncode == 0 and data["ok"], f"{args[:2]} failed: {data.get('error')}")
    return data["value"]


def active(cli):
    return [row for row in cli("session", "list") if row.get("status") != "closed"]


@contextmanager
def opened(cli, manifest):
    require(not active(cli), "an external editor session is active")
    response = cli("open", "--path", manifest.as_posix(), "--headless", "true")
    session = response["sessionId"]
    require(response["headless"] is True and Path(response["path"]).resolve() == manifest,
            f"CLI did not return a hidden session for this fixture: {response}")
    try:
        yield session
    finally:
        closed = cli("session", "close", "--session", session, "--destroy")
        require(closed["sessionId"] == session and closed["status"] == "closed",
                f"unconfirmed closure: {session}")


def read_export(folder, artifact_dir, exported):
    path = folder / exported["name"]
    require(path.resolve(strict=True).parent == folder, "unexpected export path")
    content = path.read_bytes()
    require(len(content) == exported["bytes"], f"export size mismatch: {path}")
    (artifact_dir / path.name).write_bytes(content)
    exported["sha256"] = hashlib.sha256(content).hexdigest()
    return content


def parse_pads(content):
    lines = [line.strip() for line in content.decode("ascii").splitlines() if line.strip()]
    require(lines[0].startswith("!PADS-") and lines[-1].split()[0] == "*END*", "invalid PADS envelope")
    parts, nets = {}, {}
    section = None
    for line in lines[1:-1]:
        token, *body = line.split(maxsplit=1)
        if token in ("*PART*", "*NET*"):
            section = token
        elif token == "*SIGNAL*" and section == "*NET*":
            name, = body
            require(name and name not in nets, f"invalid PADS net: {line}")
            rows = nets[name] = []
        elif token == "*REMARK*":
            continue
        elif section == "*PART*":
            require(token not in parts and len(body) == 1, f"invalid PADS part: {line}")
            parts[token] = body[0]
        elif section == "*NET*" and nets:
            rows.extend(line.split())
        else:
            raise RuntimeError(f"unexpected PADS row: {line}")
    require(set(parts) == {"R1", "R2"} and {k: sorted(v) for k, v in nets.items()} == EXPECTED_NETS,
            f"unexpected PADS connectivity: {parts}, {nets}")
    return {"parts": parts, "nets": EXPECTED_NETS}


def parse_positions(content, parts):
    require(content.startswith(b"\xff\xfe"), "expected UTF-16LE placement table")
    rows = list(csv.DictReader(io.StringIO(content.decode("utf-16")), delimiter="\t"))
    require(sorted(row["Designator"] for row in rows) == ["R1", "R2"], "unexpected placement rows")
    table = {row["Designator"]: row for row in rows}
    for part in parts:
        row = table[part["ref"]]
        require(row["Layer"] == {1: "T", 2: "B"}[part["layer"]], f"unexpected exported side: {row}")
        for column, axis in (("Ref X", "x"), ("Ref Y", "y")):
            require(row[column].endswith("mm"), f"expected mm: {row}")
            exact_mm = Decimal(str(part[axis])) * Decimal("0.0254")
            shown_mm = Decimal(row[column].removesuffix("mm"))
            require(shown_mm == exact_mm.quantize(Decimal("0.001")),
                    f"unexpected coordinate conversion at {part['ref']} {column}: {shown_mm} vs {exact_mm}")
    return table


def verify(report):
    first, reopened = report["first"], report["reopened"]
    for key in ("projectId", "page", "pcb", "schematicPads"):
        require(first[key] == reopened[key], f"{key} changed after reopening")
    samples = first["samples"] | reopened["samples"]
    before, top, bottom, final = (samples[k] for k in ("before", "top", "bottom", "reopened"))
    r1, control = before["parts"]
    # The recorded canvas angle differs from the modify return by one float step.
    def same_placement(actual, expected):
        angle = expected["rotation"]
        return (actual | {"rotation": angle}) == expected and math.isclose(
            actual["rotation"], angle, rel_tol=0, abs_tol=2 * math.ulp(angle))

    require(same_placement(top["parts"][0], r1 | MOVE), "top placement did not match the requested move")
    require(same_placement(bottom["parts"][0], (r1 | MOVE) | {"layer": 2}),
            "R1 did not retain the requested placement on the bottom")
    require(same_placement(first["move"]["returned"], top["parts"][0]) and
            same_placement(first["flip"]["returned"], bottom["parts"][0]),
            "modify response and canvas read differed")
    for label, sample in samples.items():
        require(sample["parts"][1] == control and sample["table"]["R2"] == before["table"]["R2"],
                "placement or export row changed for the R2 control")
        require(sample["pads"] == first["schematicPads"], "PCB and schematic netlists differ")
        angle = 0 if label == "before" else MOVE["rotation"]
        require(Decimal(sample["table"]["R1"]["Rotation"]) == Decimal(str(angle))
                and Decimal(sample["table"]["R2"]["Rotation"]) == 0,
                f"unexpected exported rotation at {label}")
    require(bottom["parts"] == final["parts"] and bottom["table"] == final["table"],
            "saved PCB placement or exported rows changed after reopening")
    require(bottom["positions"]["sha256"] == final["positions"]["sha256"],
            "saved placement file and reopened export differ")


def measure(cli, root, seed, artifacts, report):
    doctor = cli("doctor")
    require(doctor["connected"] and doctor["versionMatch"] and doctor["bridgeVersion"] == VERSION,
            f"expected the matching running bridge for {VERSION}")
    require(cli("mode", "query")["mode"] == "HALF_OFFLINE", "expected HALF_OFFLINE mode")
    require(not active(cli), "an external editor session is active")
    report["projectEntriesBefore"] = sorted(p.name for p in root.iterdir())
    report["seedBefore"] = fingerprint(seed.parent)
    folder = Path(tempfile.mkdtemp(dir=root, prefix=PREFIX))
    report["fixture"] = folder.as_posix()
    try:
        shutil.copytree(seed.parent, folder, dirs_exist_ok=True)
        copied = fingerprint(folder)
        require(copied == report["seedBefore"], "fixture copy differs from seed")
        manifest = folder / (folder.name + ".eprj3")
        (folder / seed.name).rename(manifest)
        pcb_files = [name for name in copied if name.endswith(".epcb2")]
        require(len(pcb_files) == 1, "expected one PCB file in the fixture")
        pcb_file = pcb_files[0]
        code = Path(__file__).with_suffix(".js").resolve(strict=True)
        for label, move in (("first", MOVE), ("reopened", None)):
            params = json.dumps({"manifest": manifest.as_posix(), "move": move}, separators=(",", ":"))
            with opened(cli, manifest) as session:
                for _ in range(2):
                    result = cli("invoke", "--session", session, "--code-file", code.as_posix(),
                                 "--args", params, "--timeout", "40000")
                    if not result.get("pending"):
                        break
                require(not result.get("pending"), "fixture project did not become ready")
            report[label] = result
            result["schematicPads"] = parse_pads(read_export(folder, artifacts, result["schematicNetlist"]))
            for sample in result["samples"].values():
                sample["pads"] = parse_pads(read_export(folder, artifacts, sample["netlist"]))
                sample["table"] = parse_positions(read_export(folder, artifacts, sample["positions"]),
                                                  sample["parts"])
            result["pcbFileSha256"] = fingerprint(folder)[pcb_file]
            require(result["pcbFileSha256"] != copied[pcb_file], "PCB file hash did not change after save")
        require(report["first"]["pcbFileSha256"] == report["reopened"]["pcbFileSha256"],
                "PCB file changed when reopened for reading")
        verify(report)
    finally:
        try:
            sessions = active(cli)
            require(not sessions, f"active session found; kept fixture at {folder}")
            require(folder.resolve(strict=True) == folder and folder.parent == root
                    and folder.name.startswith(PREFIX), f"unsafe fixture cleanup path: {folder}")
            shutil.rmtree(folder)
            report["fixtureRemoved"] = not folder.exists()
        finally:
            report["projectEntriesAfter"] = sorted(p.name for p in root.iterdir())
            report["seedAfter"] = fingerprint(seed.parent)
            require(report["projectEntriesAfter"] == report["projectEntriesBefore"]
                    and report["seedAfter"] == report["seedBefore"], "project inventory or seed changed")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--cli", required=True, type=Path)
    parser.add_argument("--seed", required=True, type=Path, help="retained schematic_round_trip manifest")
    parser.add_argument("--projects-root", required=True, type=Path)
    args = parser.parse_args()
    root = args.projects_root.resolve(strict=True)
    seed = args.seed.resolve(strict=True)
    exe = args.cli.resolve(strict=True)
    require(exe.name.casefold() == "lceda-pro.exe", "expected the official mainland CLI executable")
    require(seed.is_file() and seed.suffix == ".eprj3" and seed.parent.parent == root
            and seed.parent.name.startswith("nexteda-") and seed.stem.casefold() == seed.parent.name.casefold(),
            "use a retained synthetic fixture directly under the project root")
    artifacts = Path(tempfile.mkdtemp(prefix=PREFIX))
    report = {"commands": []}
    try:
        measure(lambda *argv: run(exe, report, *argv), root, seed, artifacts, report)
    finally:
        evidence = artifacts / "evidence.json"
        evidence.write_text(json.dumps(report, indent=2, ensure_ascii=False), encoding="utf-8")
        print(evidence)


if __name__ == "__main__":
    main()
