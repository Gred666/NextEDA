//! Our plugins as they are shipped. Compiled ones are not in the repository.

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
