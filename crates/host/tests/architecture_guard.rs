//! Automated CI architecture boundary guard for `nexteda-host` (#595).
//!
//! Keeps the Rust Engineering Host small, domain-agnostic, zero-network, and free of package
//! management, OS credential stores, and ML runtimes. Heavy or volatile capabilities belong in
//! `crates/pkg` (`nexteda-pkg`), `crates/cred` (`nexteda-cred`), or isolated process plugins.

use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Crates that must never be added directly to `crates/host/Cargo.toml`.
const FORBIDDEN_DIRECT_DEPS: &[&str] = &[
    // HTTP / TLS / network client stacks (belong in `nexteda-pkg` or dedicated egress helpers)
    "reqwest",
    "reqwest-ssrf-guard",
    "ureq",
    "hyper",
    "rustls",
    "h2",
    "curl",
    // Git / VCS libraries (belong in `nexteda-pkg`)
    "git2",
    "libgit2-sys",
    "gix",
    // OS keyring / terminal password / DBus secret service (belong in `nexteda-cred`)
    "keyring-core",
    "rpassword",
    "windows-native-keyring-store",
    "apple-native-keyring-store",
    "zbus-secret-service-keyring-store",
    "zbus",
    "security-framework",
    // Calendar / datetime crates (only `rmcp` may pull `jiff` transitively)
    "jiff",
    "chrono",
    "time",
    // WebAssembly runtimes (belong in `nexteda-wasm`)
    "wasmi",
    "wasmtime",
    "wasmer",
    // ML / embedding inference runtimes (belong in isolated plugins, e.g. experience plugin)
    "rten",
    "ort",
    "candle-core",
    "tokenizers",
];

/// Crates that must never appear anywhere in `nexteda-host`'s transitive normal dependency graph.
const FORBIDDEN_TRANSITIVE_NORMAL_DEPS: &[&str] = &[
    "git2",
    "libgit2-sys",
    "keyring-core",
    "rpassword",
    "windows-native-keyring-store",
    "apple-native-keyring-store",
    "zbus-secret-service-keyring-store",
    "zbus",
    "reqwest",
    "reqwest-ssrf-guard",
    "ureq",
    "hyper",
    "hyper-util",
    "hyper-rustls",
    "tokio-rustls",
    "rustls",
    "rustls-platform-verifier",
    "h2",
    // The delivery ZIP is packed by `nexteda-pkg pack-zip`; tests may still unpack one.
    "zip",
    "wasmi",
    "wasmtime",
    "rten",
    "ort",
    "candle-core",
];

/// Transitive normal crate ceiling for `nexteda-host` (baseline before #595 was 257; after
/// extracting `nexteda-cred`, `nexteda-pkg`, and HTTPS fetching it is 119 on Windows). Leaves
/// small headroom for #588 `nexteda-crypto-ed25519` while blocking accidental network/git/ML bloat.
const MAX_HOST_NORMAL_CRATES: usize = 135;

/// Extracted modules that must not creep back into `crates/host/src/`.
const FORBIDDEN_HOST_SRC_FILES: &[&str] = &[
    "market.rs",
    "plugin_install.rs",
    "plugin_manager.rs",
    "plugin_import.rs",
    "plugin_test.rs",
    "vendors.rs",
];

/// Rust crate import prefixes forbidden in `crates/host/src/**/*.rs`.
const FORBIDDEN_USE_PREFIXES: &[&str] = &[
    "reqwest",
    "reqwest_ssrf_guard",
    "ureq",
    "git2",
    "keyring_core",
    "rpassword",
    "wasmi",
    "rten",
];

fn host_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

#[test]
fn host_manifest_forbids_out_of_kernel_dependencies() {
    let manifest_path = host_dir().join("Cargo.toml");
    let raw = fs::read_to_string(&manifest_path).expect("read crates/host/Cargo.toml");
    let mut section = String::new();
    let mut violations = Vec::new();

    for (idx, line) in raw.lines().enumerate() {
        let trimmed = line.split('#').next().unwrap_or("").trim();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            section = trimmed.to_owned();
            continue;
        }
        if !section.ends_with("dependencies]") {
            continue;
        }
        let Some((key, rhs)) = trimmed.split_once('=') else {
            continue;
        };
        let dep_name = key.trim().trim_matches('"');
        if FORBIDDEN_DIRECT_DEPS.contains(&dep_name) {
            violations.push(format!(
                "line {}: forbidden dependency `{dep_name}` in {section}",
                idx + 1
            ));
        }
        // Catch renamed dependencies such as `foo = { package = "reqwest", ... }`.
        for banned in FORBIDDEN_DIRECT_DEPS {
            let needle = format!("package = \"{banned}\"");
            if rhs.contains(&needle) {
                violations.push(format!(
                    "line {}: forbidden renamed dependency `{banned}` in {section}",
                    idx + 1
                ));
            }
        }
    }

    assert!(
        violations.is_empty(),
        "crates/host/Cargo.toml violates kernel boundary (#595):\n  {}\n\
         Put HTTP/Git/package features in crates/pkg, keyring features in crates/cred, \
         and domain/ML features in isolated plugins.",
        violations.join("\n  ")
    );
}

#[test]
fn host_transitive_normal_dependencies_stay_lean_and_network_free() {
    let out = Command::new(env!("CARGO"))
        .args(["metadata", "--locked", "--format-version", "1"])
        .current_dir(host_dir())
        .output()
        .expect("run cargo metadata");
    assert!(
        out.status.success(),
        "cargo metadata failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let meta: Value = serde_json::from_slice(&out.stdout).expect("parse cargo metadata JSON");

    let packages = meta["packages"].as_array().expect("packages array");
    let mut id_to_name: BTreeMap<String, String> = BTreeMap::new();
    let mut host_id: Option<String> = None;
    for pkg in packages {
        let id = pkg["id"].as_str().expect("pkg id").to_owned();
        let name = pkg["name"].as_str().expect("pkg name").to_owned();
        if name == "nexteda-host" {
            host_id = Some(id.clone());
        }
        id_to_name.insert(id, name);
    }
    let host_id = host_id.expect("nexteda-host package in cargo metadata");

    let nodes = meta["resolve"]["nodes"]
        .as_array()
        .expect("resolve.nodes array");
    let mut adj: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for node in nodes {
        let id = node["id"].as_str().expect("node id").to_owned();
        let mut normal_deps = Vec::new();
        for dep in node["deps"].as_array().into_iter().flatten() {
            let is_normal = dep["dep_kinds"]
                .as_array()
                .is_some_and(|kinds| kinds.iter().any(|k| k["kind"].is_null()));
            if is_normal && let Some(pkg) = dep["pkg"].as_str() {
                normal_deps.push(pkg.to_owned());
            }
        }
        adj.insert(id, normal_deps);
    }

    let mut visited: BTreeSet<String> = BTreeSet::new();
    let mut queue = VecDeque::new();
    visited.insert(host_id.clone());
    queue.push_back(host_id);
    while let Some(cur) = queue.pop_front() {
        for next in adj.get(&cur).into_iter().flatten() {
            if visited.insert(next.clone()) {
                queue.push_back(next.clone());
            }
        }
    }

    let normal_names: BTreeSet<String> = visited
        .iter()
        .filter_map(|id| id_to_name.get(id).cloned())
        .collect();

    let forbidden_present: Vec<&str> = FORBIDDEN_TRANSITIVE_NORMAL_DEPS
        .iter()
        .copied()
        .filter(|banned| normal_names.contains(*banned))
        .collect();
    assert!(
        forbidden_present.is_empty(),
        "nexteda-host transitively links forbidden normal crates (#595): {forbidden_present:?}\n\
         Run `cargo tree --locked -p nexteda-host -e normal -i <crate>` to find why it entered."
    );

    assert!(
        visited.len() <= MAX_HOST_NORMAL_CRATES,
        "nexteda-host transitive normal crate count {} exceeded ceiling {} (#595).\n\
         Move heavy features to crates/pkg, crates/cred, or an isolated plugin.",
        visited.len(),
        MAX_HOST_NORMAL_CRATES
    );
}

fn walk_rs(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).expect("read src dir") {
        let path = entry.expect("dir entry").path();
        if path.is_dir() {
            walk_rs(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
}

#[test]
fn host_source_excludes_extracted_pkg_cred_and_network_modules() {
    let src_dir = host_dir().join("src");
    let mut files = Vec::new();
    walk_rs(&src_dir, &mut files);
    assert!(!files.is_empty());

    let mut violations = Vec::new();
    for file in files {
        let rel = file
            .strip_prefix(&src_dir)
            .unwrap()
            .to_string_lossy()
            .replace('\\', "/");
        let name = file.file_name().unwrap().to_string_lossy();
        if FORBIDDEN_HOST_SRC_FILES.contains(&name.as_ref()) {
            violations.push(format!(
                "{rel}: extracted module `{name}` must live in crates/pkg, not crates/host"
            ));
        }
        let text = fs::read_to_string(&file).expect("read rust source");
        for (idx, line) in text.lines().enumerate() {
            let trimmed = line.trim_start();
            if trimmed.starts_with("//") {
                continue;
            }
            for prefix in FORBIDDEN_USE_PREFIXES {
                let use_stmt = format!("use {prefix}");
                let extern_stmt = format!("extern crate {prefix}");
                if let Some(rest) = trimmed.strip_prefix(&use_stmt)
                    && (rest.is_empty()
                        || rest.starts_with("::")
                        || rest.starts_with(';')
                        || rest.starts_with(' '))
                {
                    violations.push(format!(
                        "{rel}:{}: forbidden import `{use_stmt}` in host kernel",
                        idx + 1
                    ));
                }
                if trimmed.starts_with(&extern_stmt) {
                    violations.push(format!(
                        "{rel}:{}: forbidden `{extern_stmt}` in host kernel",
                        idx + 1
                    ));
                }
            }
        }
    }

    assert!(
        violations.is_empty(),
        "crates/host/src violates kernel boundary (#595):\n  {}",
        violations.join("\n  ")
    );
}
