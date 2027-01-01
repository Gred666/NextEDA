//! Our plugins as they are shipped. Compiled ones are not in the repository.
#![allow(dead_code)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

/// What `scripts/build-plugins.mjs` puts together, built once per test program.
pub fn dir() -> PathBuf {
    static BUILT: OnceLock<PathBuf> = OnceLock::new();
    let build = || {
        let built = Command::new("node")
            .arg("scripts/build-plugins.mjs")
            .current_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."))
            .output()
            .expect("start node");
        let said = String::from_utf8_lossy(&built.stderr);
        assert!(built.status.success(), "{said}");
        String::from_utf8(built.stdout).unwrap().trim().into()
    };
    BUILT.get_or_init(build).clone()
}

/// One of them alone in `<root>/plugins`, which is returned.
pub fn alone(name: &str, root: &Path) -> PathBuf {
    let target = root.join("plugins").join(name);
    fs::create_dir_all(&target).unwrap();
    for file in fs::read_dir(dir().join(name)).unwrap() {
        let file = file.unwrap();
        fs::copy(file.path(), target.join(file.file_name())).unwrap();
    }
    root.join("plugins")
}

/// The host starts its helpers from its own directory. `cargo test -p nexteda-host` alone does not
/// build them there, and older builds would test the wrong programs. `--workspace`, not `-p`: with
/// one package alone its dependencies get other features than in the `cargo test` around this, and
/// are all built a second time (40 to 76 s per plugin on CI). `sim`: one of the tests stands in for
/// a USB device.
pub fn helpers() {
    static BUILT: OnceLock<()> = OnceLock::new();
    BUILT.get_or_init(build_helpers);
}

fn build_helpers() {
    let mut cargo = Command::new(env!("CARGO"));
    cargo
        .args(["build", "--locked", "--workspace"])
        .args(["--bin", "nexteda-cred", "--bin", "nexteda-pkg"])
        .args(["--bin", "nexteda-wasm", "--bin", "nexteda-run"])
        .args([
            "--bin",
            "nexteda-device",
            "--features",
            "nexteda-device/sim",
        ])
        .current_dir(env!("CARGO_MANIFEST_DIR"));
    if !cfg!(debug_assertions) {
        cargo.arg("--release");
    }
    let built = cargo.status().unwrap();
    assert!(built.success(), "cannot build the helpers");
}
