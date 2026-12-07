# /// script
# requires-python = ">=3.12,<3.13"
# dependencies = ["wasmtime==51.0.0"]
# ///
"""Reproduce the isolated rule-backend comparison for Resonance issue #5."""

import ctypes
import hashlib
import importlib.metadata
import json
import platform
import sqlite3
import statistics
import subprocess
import sys
import tempfile
import time
from pathlib import Path

import wasmtime
from wasmtime.component import Component, Linker

HERE = Path(__file__).resolve().parent
LIB = {"Windows": "rule.dll", "Linux": "librule.so", "Darwin": "librule.dylib"}[
    platform.system()
]
STATES = ("pass", "fail", "insufficient", "inapplicable")
FIXTURE = json.loads((HERE / "snapshots.json").read_text(encoding="utf-8"))
CASES = FIXTURE["snapshots"]
CASE_EXPR = """CASE WHEN scope = 0 THEN 3
            WHEN scope IS NOT 1 OR measured_nm IS NULL OR limit_nm IS NULL
                 OR measured_nm < 0 OR limit_nm < 0 THEN 2
            WHEN measured_nm >= limit_nm THEN 0 ELSE 1 END
"""
QUERY = f"WITH facts(scope, measured_nm, limit_nm) AS (VALUES (?, ?, ?)) SELECT {CASE_EXPR} FROM facts"


def fixture_facts(case):
    applicable = case["applicable"]
    scope = None if applicable is None else int(applicable)
    return scope, case["measured_nm"], case["limit_nm"]


def encode(facts):
    return tuple(-1 if value is None else value for value in facts)


def build(temp, source=HERE / "rule.rs"):
    flags = [
        "rustc",
        "+1.96.0",
        "--edition=2024",
        "--crate-type=cdylib",
        "-Copt-level=2",
        "-Cpanic=abort",
        "-Cstrip=symbols",
        str(source),
    ]
    subprocess.run([*flags, "-o", LIB], cwd=temp, check=True, timeout=120)
    subprocess.run(
        [*flags, "--target=wasm32-unknown-unknown", "-o", "rule.wasm"],
        cwd=temp,
        check=True,
        timeout=120,
    )


def measure():
    native = ctypes.CDLL(str(Path(LIB).resolve())).check
    native.argtypes = [ctypes.c_int32] * 3
    native.restype = ctypes.c_int32

    # Lift the same compiled rule through a real Component Model interface.
    component_bytes = wasmtime.wat2wasm("""(component
        (core type $rule (module (export "check" (func (param i32 i32 i32) (result i32)))))
        (import "rule" (core module $m (type $rule)))
        (core instance $inst (instantiate $m))
        (func (export "check") (param "scope" s32) (param "measured-nm" s32)
          (param "limit-nm" s32) (result s32)
          (canon lift (core func $inst "check"))))""")
    config = wasmtime.Config()
    config.consume_fuel = True
    config.wasm_component_model = True
    engine = wasmtime.Engine(config)
    component = Component(engine, component_bytes)
    store = wasmtime.Store(engine)
    store.set_fuel(2_000_000)
    core = wasmtime.Module.from_file(engine, "rule.wasm")
    if core.imports:
        raise ValueError("rule module must import no host functions")
    linker = Linker(engine)
    with linker.root() as root:
        root.add_module("rule", core)
    check = linker.instantiate(store, component).get_func(store, "check")

    def call_wasm(facts):
        value = check(store, *encode(facts))
        check.post_return(store)
        return value

    db = sqlite3.connect(":memory:")
    db.execute("PRAGMA query_only = ON")
    backends = {
        "native": lambda facts: native(*encode(facts)),
        "component": call_wasm,
        "query": lambda facts: db.execute(QUERY, facts).fetchone()[0],
    }
    reports = []
    for name, evaluate in backends.items():
        for repeat in range(2):
            rows = []
            for case in CASES:
                key = case["id"]
                facts = fixture_facts(case)
                code = evaluate(facts)
                if code not in range(len(STATES)):
                    raise ValueError((name, key, code))
                state = STATES[code]
                expected = case["expected_state"]
                if state != expected:
                    raise ValueError((name, key, state, expected))
                _, measured, limit = facts
                margin = measured - limit if state in ("pass", "fail") else None
                if margin != case["expected_margin_nm"]:
                    raise ValueError((name, key, margin, case["expected_margin_nm"]))
                rows.append(
                    {
                        "snapshot": key,
                        "rule": "fixture.clearance@1",
                        "objects": FIXTURE["objects"],
                        "measured_nm": measured,
                        "limit_nm": limit,
                        "margin_nm": margin,
                        "state": state,
                        "source": f"fixture:{key}",
                    }
                )
            reports.append(
                json.dumps(rows, sort_keys=True, separators=(",", ":")).encode()
            )
    if len(set(reports)) != 1:
        raise ValueError("report bytes differ")
    print(
        "snapshots",
        len(CASES),
        "reports",
        len(reports),
        "sha256",
        hashlib.sha256(reports[0]).hexdigest(),
    )
    print(
        "python",
        platform.python_version(),
        "sqlite",
        sqlite3.sqlite_version,
        "wasmtime",
        importlib.metadata.version("wasmtime"),
        "component/core bytes",
        len(component_bytes),
        Path("rule.wasm").stat().st_size,
    )

    facts = [fixture_facts(case) for case in CASES]
    samples = {name: [] for name in backends}
    names = list(backends)
    for round_no in range(5):
        shift = round_no % len(names)
        for name in names[shift:] + names[:shift]:
            evaluate = backends[name]
            start = time.perf_counter_ns()
            for _ in range(100):
                for row in facts:
                    evaluate(row)
            samples[name].append(round((time.perf_counter_ns() - start) / 1_000, 1))
    for name, times in samples.items():
        print(
            name,
            f"us per {100 * len(facts)} calls",
            times,
            "median",
            statistics.median(times),
        )
    db.close()


if __name__ == "__main__":
    if sys.argv[1:] == ["--measure"]:
        measure()
    else:
        with tempfile.TemporaryDirectory(prefix="resonance-rule-") as temp:
            build(temp)
            # The child releases the native library before the parent removes it.
            subprocess.run(
                [sys.executable, str(Path(__file__).resolve()), "--measure"],
                cwd=temp,
                check=True,
                timeout=60,
            )
