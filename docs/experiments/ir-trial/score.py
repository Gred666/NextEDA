"""Check the planned edits independently, then compare answers and deviations."""

import json
import sys
from decimal import ROUND_HALF_UP, Decimal
from pathlib import Path


def nm(mil):
    return int((Decimal(mil) * 25400).to_integral_value(rounding=ROUND_HALF_UP))


def deviations(initial, row):
    differences = []
    for ref, values in initial[4].items():
        wanted = values.copy()
        if ref == "R1":
            wanted[0] += 254000
        for key, a, b in zip("xyrl", wanted, row[4][ref], strict=True):
            if a != b:
                differences.append(f"{ref}.{key}")
    for index, table in enumerate(("sch", "pcb")):
        if initial[index] != row[index]:
            differences.append(table)
    return sorted(differences)


if not __debug__:
    raise RuntimeError("run with assertions")
root = Path(sys.argv[1])
rows = {}
for line in Path(sys.argv[2]).read_text(encoding="utf8").splitlines():
    if "TRIAL [" in line:
        stage, route, *result = json.loads(line.split("TRIAL ", 1)[1])
        assert (stage, route) not in rows
        rows[stage, route] = result
assert len(rows) == 15
original = {}
revisions = set()
link = ["R1.2", "R2.1"]
for i, stage in enumerate(["base", "move", "extra", "turn", "detach"]):
    saved = json.loads((root / f"{stage}.json").read_bytes(), parse_float=Decimal)
    raw = saved["raw"]
    revisions.add(saved["revision"])
    if not i:
        target = saved["target"]
        base = raw["placements"]
    assert saved["target"] == target and saved["build"] == "4.1.123.e61f456f"
    assert set(raw["placements"]) == set(base) == {"R1", "R2"}
    anchors = {}
    for name, p in base.items():
        dx = (10 if i >= 1 else 0) if name == "R1" else int(i >= 2)
        x = p["x"] + dx
        rotation = Decimal("37.5") if name == "R1" and i >= 3 else 0
        assert p["rotation"] == 0 and p["layer"] == 1
        assert raw["placements"][name] == dict(p, x=x, rotation=rotation)
        anchors[name] = [nm(x), nm(p["y"]), int(rotation * 1000), p["layer"]]
    schematic = ["R2.1"] if i == 4 else link
    assert raw["nets"] == {"M0_LINK": schematic} and raw["pcbNets"] == {"M0_LINK": link}
    path = [240, 200, 280, 200]
    assert list(raw["wires"].values()) == [{"net": "M0_LINK", "line": path}]
    distance = abs(anchors["R1"][0] - anchors["R2"][0])
    gold = [schematic, link, [path], distance, anchors]
    # A diagnostic consumer may use native answers for fields the projection lacks.
    # This must not turn a refusal into a valid snapshot or restore write authority.
    a, b = (rows[stage, r][1] for r in "AB")
    supplemented = [
        y if x is None else x for x, y in zip(a or [None] * 5, b, strict=True)
    ]
    assert supplemented == gold
    for route in "ABC":
        sizes, answer, reason, ns = rows[stage, route]
        if not i:
            original[route] = answer
        if answer is None:
            assert route == "A" and i >= 3 and reason
            print(stage, route, sizes, ns, "unavailable:", reason)
            continue
        for key, (value, expected) in enumerate(zip(answer, gold, strict=True)):
            if value is None:
                assert route == "A" and key == 2
            else:
                assert value == expected, (stage, route, key, value, expected)
        delta = deviations(original[route], answer)
        assert (
            delta
            == [["R1.x"], [], ["R2.x"], ["R1.r", "R2.x"], ["R1.r", "R2.x", "sch"]][i]
        )
        print(
            stage,
            route,
            sizes,
            ns,
            "missing",
            [j for j, x in enumerate(answer) if x is None],
            distance,
            delta,
        )
assert len(revisions) == 5
