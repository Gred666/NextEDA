# /// script
# requires-python = ">=3.12,<3.13"
# dependencies = ["wasmtime==51.0.0"]
# ///
"""Compare rule execution on an already materialized synthetic snapshot."""

import ctypes
import sqlite3
import statistics
import subprocess
import sys
import tempfile
import time
from pathlib import Path

import wasmtime
from compare import CASE_EXPR, CASES, HERE, LIB, STATES, build, encode, fixture_facts
from wasmtime.component import Component, Linker

COMPONENT = """(component
  (core type $t (module
    (export "put_row" (func (param i32 i32 i32 i32) (result i32)))
    (export "score" (func (param i32 i32) (result i64)))))
  (import "rule" (core module $m (type $t)))
  (core instance $i (instantiate $m))
  (func (export "put-row") (param "index" u32) (param "scope" s32)
    (param "measured" s32) (param "limit" s32) (result s32)
    (canon lift (core func $i "put_row")))
  (func (export "score") (param "start" u32) (param "end" u32) (result s64)
    (canon lift (core func $i "score"))))"""


def measure():
    native = ctypes.CDLL(str(Path(LIB).resolve()))
    native.score.argtypes = [ctypes.c_uint32, ctypes.c_uint32]
    native.score.restype = ctypes.c_int64
    config = wasmtime.Config()
    config.consume_fuel = True
    engine = wasmtime.Engine(config)
    core = wasmtime.Module.from_file(engine, "rule.wasm")
    if core.imports:
        raise ValueError("unexpected guest imports")
    store = wasmtime.Store(engine)
    store.set_fuel(100_000_000)
    linker = Linker(engine)
    with linker.root() as root:
        root.add_module("rule", core)
    guest = linker.instantiate(store, Component(engine, COMPONENT))
    put_row = guest.get_func(store, "put-row")
    score = guest.get_func(store, "score")
    db = sqlite3.connect(":memory:")
    db.execute(
        "CREATE TABLE facts(i INTEGER PRIMARY KEY, scope INT, measured_nm INT, limit_nm INT) STRICT"
    )
    expected = []
    for i in range(4096):
        case = CASES[(i * 7) % len(CASES)]
        facts = fixture_facts(case)
        args = encode(facts)
        if native.put_row(i, *args) != 1 or put_row(store, i, *args) != 1:
            raise ValueError(f"load failed at {i}")
        put_row.post_return(store)
        db.execute("INSERT INTO facts VALUES (?, ?, ?, ?)", (i, *facts))
        expected.append((i + 1) * (STATES.index(case["expected_state"]) + 1))
    db.execute("PRAGMA query_only = ON")
    query = f"SELECT sum((i+1)*(1+({CASE_EXPR}))) FROM facts WHERE i >= ? AND i < ?"

    def wasm(start, end):
        result = score(store, start, end)
        score.post_return(store)
        return result

    runners = {
        "rust": native.score,
        "component": wasm,
        "sqlite": lambda start, end: db.execute(query, (start, end)).fetchone()[0],
    }
    for i in range(len(CASES)):
        if any(run(i, i + 1) != expected[i] for run in runners.values()):
            raise ValueError(f"incorrect verdict at {i}")
    for n in (64, 1024, 4096):
        want = sum(expected[:n])
        samples = {key: [] for key in runners}
        names = list(runners)
        for trial in range(5):
            shift = trial % len(names)
            for key in names[shift:] + names[:shift]:
                start = time.perf_counter_ns()
                for _ in range(8):
                    if runners[key](0, n) != want:
                        raise ValueError((key, n, want))
                samples[key].append((time.perf_counter_ns() - start) / 8000)
        print(
            n,
            "score",
            want,
            "median us/batch",
            {k: round(statistics.median(v), 2) for k, v in samples.items()},
        )
    store.set_fuel(0)
    try:
        wasm(0, 4096)
    except (wasmtime.Trap, wasmtime.WasmtimeError) as exc:
        if "fuel" not in str(exc):
            raise
        print("fuel exhausted: no verdict returned")
    else:
        raise ValueError("expected fuel exhaustion")
    db.close()


if __name__ == "__main__":
    if sys.argv[1:] == ["--measure"]:
        measure()
    else:
        with tempfile.TemporaryDirectory(prefix="resonance-batch-") as temp:
            build(temp, HERE / "batch.rs")
            subprocess.run(
                [sys.executable, str(Path(__file__).resolve()), "--measure"],
                cwd=temp,
                check=True,
                timeout=90,
            )
