"""Recount #163's adjacent edits from published data, without running issue code."""

import ast
import hashlib
import sys
from collections import Counter, defaultdict
from graphlib import TopologicalSorter
from itertools import pairwise, permutations
from pathlib import Path

# Pin just the stage definitions and the successful route columns, not the prose.
DIGEST = "da5acc17e81346fa87ec4ada5f26269c02c9838ed8890a522b41badf4f14a942"


def data(path):
    body = path.read_text(encoding="utf-8")
    definitions = body[body.index("SIGNOFF_INS = ") : body.index("\nSBY = ")]
    rows = []
    for line in body.splitlines():
        fields = [f.strip() for f in line.split("|")]
        if len(fields) == 9 and fields[6] == "ok":
            rows.append("|".join((fields[1], fields[6], fields[7])))
    text = "\n".join([definitions, *rows])
    if hashlib.sha256(text.encode()).hexdigest() != DIGEST:
        raise ValueError(
            "The #163 inputs changed; review them before comparing results"
        )
    routes = {key: route.split(" → ") for key, _, route in (r.split("|") for r in rows)}
    # No import, eval or execution of the remote scheduler or its validators.
    fields = {}
    for node in ast.parse(definitions).body:
        if isinstance(node, ast.Assign):
            fields[node.targets[0].id] = node.value
    stages = {}
    for call in fields["STAGES"].elts:
        name, inputs, outputs, _, mode = call.args[:5]
        if isinstance(inputs, ast.Name):
            inputs = fields[inputs.id]
        updates = next(
            (ast.literal_eval(k.value) for k in call.keywords if k.arg == "sup"), ()
        )
        stages[ast.literal_eval(name)] = (
            set(ast.literal_eval(inputs)),
            set(ast.literal_eval(outputs)),
            set(updates),
            ast.literal_eval(mode),
        )
    assert (len(stages), len(routes)) == (26, 40)
    return stages, routes


def dependencies(stages, route):
    # The experiment never adds/deletes a stage. Unproduced inputs are held fixed.
    writers = [(item, step) for step in route for item in stages[step][1]]
    producer = dict(writers)
    assert len(writers) == len(producer) and len(route) == len(set(route))
    return {s: {producer[a] for a in stages[s][0] if a in producer} for s in route}


def topological(graph, route):
    order = TopologicalSorter(graph)
    order.prepare()
    ready = set()
    for step in route:
        ready.update(order.get_ready())
        if step not in ready:
            return False
        ready.remove(step)
        order.done(step)
    return not order.is_active()


def reads(stages, route):
    # Each writer runs once. Its name identifies the version it leaves behind.
    latest, seen = {}, {}
    for step in route:
        inputs, outputs, updates, _ = stages[step]
        for item in inputs:
            seen[step, item] = latest.get(item, "initial")
        for item in outputs | updates:
            latest[item] = step
    return seen


def recount(stages, routes):
    totals = Counter()
    groups = defaultdict(list)
    for key, route in routes.items():
        graph = dependencies(stages, route)
        assert topological(graph, route)
        reference = reads(stages, route)
        for i, (left, right) in enumerate(pairwise(route)):
            swap = route.copy()
            swap[i : i + 2] = [right, left]
            assert swap != route
            if not topological(graph, swap):
                totals["missing"] += 1
                continue
            actual = reads(stages, swap)
            changed = sorted(
                f"{s}.{a}" for (s, a), old in reference.items() if actual[s, a] != old
            )
            if changed:
                outcome = "version"
            elif stages[left][3] == stages[right][3] == "read":
                outcome = "read/read"
            else:
                outcome = "other"
            totals[outcome] += 1
            groups[outcome, left, right, ",".join(changed)].append(key)
    for label, cases in sorted(groups.items()):
        print(*label, len(cases), ",".join(cases))
    print("adjacent:", totals.total(), dict(sorted(totals.items())))
    assert totals == {"missing": 137, "version": 8, "read/read": 7, "other": 15}


def controls(stages, routes):
    # A different order can be valid. Keep the same eight actions, gates and goals.
    route = routes["z1"]
    graph = dependencies(stages, route)
    choices = [p for p in permutations(route) if topological(graph, p)]
    assert len(choices) == 3 and all(
        reads(stages, p) == reads(stages, route) for p in choices
    )
    assert sum(tuple(route) == choice for choice in choices) == 1
    for choice in sorted(choices):
        print("z1:", " -> ".join(choice))
    # Conversely all stages may be present while the exported files are stale.
    route = routes["c7"]
    swap = route.copy()
    swap[1], swap[2] = swap[2], swap[1]
    assert topological(dependencies(stages, route), swap)
    for plan, expected_export in [(route, "revise"), (swap, "import_jlc")]:
        versions = reads(stages, plan)
        exported = versions["export", "pcb"]
        signed = versions["signoff", "pcb"]
        assert (exported, signed) == (expected_export, "revise")
        print("c7: PCB at export, PCB at signoff:", exported, signed)


if __name__ == "__main__":
    if not __debug__:
        raise SystemExit("Do not disable experiment assertions")
    stages, routes = data(Path(sys.argv[1]))
    recount(stages, routes)
    controls(stages, routes)
