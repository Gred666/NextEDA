"""Run the #165 comparison outside the workspace; no production Cargo changes."""

import shutil
import subprocess
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
CRATES = HERE.parents[2] / 'crates'

with tempfile.TemporaryDirectory() as temp:
    work = Path(temp)
    src = work / 'src'
    src.mkdir()
    shutil.copy(CRATES.parent / 'Cargo.lock', work)
    shutil.copy(HERE / 'compare.rs', src / 'main.rs')
    shutil.copy(CRATES / 'nexteda-core/src/stdio.rs', src)
    shutil.copy(CRATES / 'nexteda-verify/schema/v1/examples/knowledge.pack.json', src)
    shutil.copy(HERE.parent / 'verify-rule-v1/snapshots.json', src)
    manifest = '''[package]
name = "recheck"
version = "0.0.0"
edition = "2024"
[dependencies]
bytes = "1"
cel-interpreter = { version = "=0.10.0", default-features = false }
jsonlogic = "=0.5.1"
semver = "=1.0.28"
serde = { version = "1", features = ["derive"] }
serde_json = { version = "1", features = ["raw_value"] }
serde_json_canonicalizer = "=0.4.1"
tokio-util = { version = "=0.7.19", features = ["codec"] }
'''
    for name in ('nexteda-ir', 'nexteda-protocol', 'nexteda-verify'):
        manifest += f'{name} = {{ path = "{(CRATES / name).as_posix()}" }}\n'
    path = work / 'Cargo.toml'
    path.write_text(manifest, encoding='utf-8')
    subprocess.run(['cargo', 'run', '--manifest-path', str(path)], check=True)
