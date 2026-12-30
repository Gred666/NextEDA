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
    // Databases (the host's records are plain files; a library with one is a plugin)
    "rusqlite",
    "libsqlite3-sys",
    // ML / embedding inference runtimes (belong in isolated plugins)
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
    "libsqlite3-sys",
    "rten",
    "ort",
    "candle-core",
];

/// Ceiling for the crates `nexteda-host` builds on, all platforms together: 111 now (257 before
/// #595). The few to spare are for updates of what is there, not for a new feature.
const MAX_HOST_NORMAL_CRATES: usize = 115;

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

/// Where the program still knows a plugin by name, and which step of #579 takes it out. The names
/// a file may hold are listed, so the list can only get shorter: a name that is not here fails,
/// and so does one that is here and gone from the source.
const KNOWN_BY_NAME: &[(&str, &str, &[&str])] = &[
    (
        "crates/host/src/credentials.rs",
        "step 2, keys for any plugin",
        &["nexteda-supply-jlcpcb", "nexteda.supply-jlcpcb"],
    ),
    (
        "crates/host/src/evidence_quote.rs",
        "step 3, quotes from any plugin",
        &[
            "datasheet_crop",
            "datasheet_read_text",
            "nexteda.datasheet-extract",
        ],
    ),
    (
        "apps/desktop/src/worker/diff-card.ts",
        "step 5, board edits",
        &[
            "jlceda_apply_changes",
            "jlceda_apply_pcb",
            "jlceda_apply_schematic",
            "nexteda_eda_jlceda",
        ],
    ),
    (
        "apps/desktop/src/renderer/App.tsx",
        "step 7, plugin pages",
        &["nexteda.eda-jlceda"],
    ),
    (
        "apps/desktop/src/worker/eda-probe.ts",
        "step 7, plugin pages",
        &["jlceda_probe", "nexteda.eda-jlceda", "nexteda_eda_jlceda"],
    ),
    (
        "apps/desktop/src/worker/design-facts.ts",
        "step 7, checks page",
        &[
            "datasheet_check_selection",
            "imp_check_board",
            "jlceda_check_design",
            "jlceda_read_board",
            "mfg_cross_check",
            "nexteda_datasheet_extract",
            "nexteda_eda_jlceda",
            "nexteda_impedance_check",
            "nexteda_mfg_check",
            "nexteda_review_schematic",
            "nexteda_sim_ngspice",
            "ngspice_buck_analyze",
            "ngspice_run",
            "schreview_run",
        ],
    ),
    (
        "apps/desktop/src/shared/agent-protocol.ts",
        "step 8, experience library",
        &["nexteda.experience"],
    ),
    (
        "apps/desktop/src/renderer/chat/host-confirm.ts",
        "step 8, experience library",
        &["experience_write", "nexteda_experience"],
    ),
    (
        "apps/desktop/src/worker/experience.ts",
        "step 8, experience library",
        &["experience_query", "nexteda_experience"],
    ),
];

/// Every plugin in this repository, by its id, the two ways the id is written in other names, and
/// its tools. A new plugin joins by being there.
fn plugin_names(root: &Path) -> BTreeSet<String> {
    let json = |path: &Path| -> Value {
        serde_json::from_slice(&fs::read(path).expect("read JSON")).expect("parse JSON")
    };
    let mut names = BTreeSet::new();
    for entry in fs::read_dir(root.join("plugins")).expect("plugins/") {
        let path = entry.unwrap().path().join("nexteda-plugin.json");
        if path.is_file() {
            let id = json(&path)["id"].as_str().expect("plugin id").to_owned();
            names.insert(id.replace(['.', '-'], "_"));
            names.insert(id.replace('.', "-"));
            names.insert(id);
        }
    }
    for entry in fs::read_dir(root.join("tool-surface")).expect("tool-surface/") {
        let path = entry.unwrap().path();
        if !path.ends_with("host.json") && !path.ends_with("plugin-manager.json") {
            for tool in json(&path)["tools"].as_array().expect("tools") {
                names.insert(tool["name"].as_str().expect("tool name").to_owned());
            }
        }
    }
    names
}

fn source_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).expect("read source directory") {
        let path = entry.unwrap().path();
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        if path.is_dir() {
            if name != "tests" {
                source_files(&path, out);
            }
        } else if name != "tests.rs"
            && !name.contains(".test.")
            && [".rs", ".ts", ".tsx", ".css", ".html"]
                .iter()
                .any(|end| name.ends_with(end))
        {
            out.push(path);
        }
    }
}

/// The names in one file, comments included: an example that names our own plugin is how the next
/// special case starts. The tests at the end of a Rust file may name what they like.
fn names_in(source: &str, names: &BTreeSet<String>) -> BTreeSet<String> {
    let program = source.split("#[cfg(test)]").next().unwrap_or_default();
    program
        .split(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.')))
        .map(|word| word.trim_matches(['.', '-']))
        .flat_map(|word| std::iter::once(word).chain(word.split("__")))
        .filter(|word| names.contains(*word))
        .map(str::to_owned)
        .collect()
}

/// #579: every plugin is equal, so the program knows none of them. What a plugin may do comes from
/// its manifest and from what the user agreed to, never from who made it.
#[test]
fn the_program_knows_no_plugin_by_name() {
    let root = host_dir().join("../..").canonicalize().expect("repo root");
    let names = plugin_names(&root);
    assert!(names.contains("jlceda_probe") && names.contains("nexteda_sim_ngspice"));

    let mut files = Vec::new();
    for entry in fs::read_dir(root.join("crates")).expect("crates/") {
        let src = entry.unwrap().path().join("src");
        if src.is_dir() {
            source_files(&src, &mut files);
        }
    }
    source_files(&root.join("packages/agent-runtime/src"), &mut files);
    source_files(&root.join("apps/desktop/src"), &mut files);

    let mut found: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for path in files {
        let source = fs::read_to_string(&path).expect("read source");
        let hits = names_in(&source, &names);
        if !hits.is_empty() {
            let path = path.strip_prefix(&root).unwrap().to_string_lossy();
            found.insert(path.replace('\\', "/"), hits);
        }
    }
    let mut wrong = Vec::new();
    for (file, step, allowed) in KNOWN_BY_NAME {
        let allowed: BTreeSet<String> = allowed.iter().map(|n| (*n).to_owned()).collect();
        let hits = found.remove(*file).unwrap_or_default();
        for name in hits.difference(&allowed) {
            wrong.push(format!(
                "{file} names {name}, which is not on its list ({step})"
            ));
        }
        for name in allowed.difference(&hits) {
            wrong.push(format!(
                "{file} no longer names {name}: take it off the list"
            ));
        }
    }
    for (file, hits) in found {
        wrong.push(format!("{file} names {hits:?}"));
    }
    assert!(
        wrong.is_empty(),
        "The host, the assistant and the desktop must not know a plugin or its tools by name (#579):\n  {}\n\
         Let the plugin say it in its manifest or its tool's MCP fields, so that anyone's plugin can.",
        wrong.join("\n  ")
    );
}
