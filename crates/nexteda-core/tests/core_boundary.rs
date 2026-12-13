use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};

use serde::Deserialize;

const CORE_CRATES: &[&str] = &[
    "nexteda-core",
    "nexteda-eda-port",
    "nexteda-ir",
    "nexteda-protocol",
    "nexteda-verify",
];

const SKIPPED_DIRS: &[&str] = &[
    "benches",
    "docs",
    "examples",
    "generated",
    "packs",
    "target",
    "testdata",
    "tests",
];
const TEXT_EXTENSIONS: &[&str] = &[
    "rs", "json", "toml", "yaml", "yml", "ron", "js", "ts", "sql", "md", "txt", "inc", "csv",
    "tsv", "xml", "html",
];

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Vocabulary {
    jlc_fields: Vec<String>,
    /// Vendor API namespaces such as `sch_PrimitiveComponent`: a prefix followed by an uppercase letter.
    jlc_api_prefixes: Vec<String>,
    recipe_names: Vec<String>,
    circuit_knowledge: Vec<String>,
}

fn api_prefix_at(text: &str, prefix: &str) -> bool {
    text.match_indices(prefix).any(|(at, _)| {
        let before = text[..at].bytes().next_back();
        let after = text.as_bytes().get(at + prefix.len());
        !before.is_some_and(|b| b.is_ascii_alphanumeric() || b == b'_')
            && after.is_some_and(u8::is_ascii_uppercase)
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Allowance {
    file: String,
    term: String,
    reason: String,
}

#[derive(Debug)]
struct Finding {
    file: String,
    line: usize,
    category: &'static str,
    term: String,
}

impl fmt::Display for Finding {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            out,
            "{}:{}: [{}] {}",
            self.file, self.line, self.category, self.term
        )
    }
}

fn files_in(dir: &Path, files: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).unwrap_or_else(|error| panic!("{}: {error}", dir.display())) {
        let entry = entry.unwrap();
        let kind = entry.file_type().unwrap();
        let path = entry.path();
        let name = entry.file_name();
        if kind.is_dir()
            && !name
                .to_str()
                .is_some_and(|name| SKIPPED_DIRS.contains(&name))
        {
            files_in(&path, files);
        } else if kind.is_file()
            && name != "README.md"
            && !name.to_string_lossy().ends_with(".pack.json")
            && path
                .extension()
                .and_then(|ext| ext.to_str())
                .is_some_and(|ext| TEXT_EXTENSIONS.contains(&ext))
        {
            files.push(path);
        }
    }
}

fn production_lines(text: &str, rust: bool) -> impl Iterator<Item = (usize, &str)> {
    let mut lines = text.lines().enumerate();
    std::iter::from_fn(move || {
        loop {
            let (index, line) = lines.next()?;
            if rust && line.trim() == "#[cfg(test)]" {
                // Rustfmt gives the current test-only blocks a one-line opener and a
                // closing brace at the attribute's indentation. Only skip a complete block.
                let indent = &line[..line.len() - line.trim_start().len()];
                let mut test = lines.clone();
                if let Some((_, head)) = test.next()
                    && let Some(head) = head.strip_prefix(indent)
                    && (head.ends_with(';')
                        || (head.ends_with('{')
                            && test.any(|(_, line)| line.strip_prefix(indent) == Some("}"))))
                {
                    lines = test;
                    continue;
                }
            }
            return Some((index + 1, line));
        }
    })
}

fn words(text: &str) -> Vec<&str> {
    let mut words = Vec::new();
    for run in text
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|s| !s.is_empty())
    {
        let bytes = run.as_bytes();
        let mut start = 0;
        for (i, ch) in bytes.iter().enumerate().skip(1) {
            if ch.is_ascii_uppercase()
                && (!bytes[i - 1].is_ascii_uppercase()
                    || bytes.get(i + 1).is_some_and(u8::is_ascii_lowercase))
            {
                words.push(&run[start..i]);
                start = i;
            }
        }
        words.push(&run[start..]);
    }
    words
}

fn scan(root: &Path) -> Vec<Finding> {
    let vocabulary: Vocabulary =
        serde_json::from_str(include_str!("core_boundary/terms.json")).unwrap();
    let allowlist: Vec<Allowance> =
        serde_json::from_str(include_str!("core_boundary/allowlist.json")).unwrap();
    let terms: Vec<_> = [
        ("嘉立创字段", &vocabulary.jlc_fields),
        ("配方名", &vocabulary.recipe_names),
        ("电路知识", &vocabulary.circuit_knowledge),
    ]
    .into_iter()
    .flat_map(|(category, terms)| {
        assert!(!terms.is_empty(), "empty vocabulary for {category}");
        terms.iter().map(move |term| {
            let pattern = words(term);
            assert!(
                !term.trim().is_empty() && (!term.is_ascii() || !pattern.is_empty()),
                "invalid term in {category}: {term:?}"
            );
            (category, term.as_str(), pattern)
        })
    })
    .collect();
    for prefix in &vocabulary.jlc_api_prefixes {
        assert!(
            prefix.len() > 1 && prefix.ends_with('_') && prefix.is_ascii(),
            "invalid API prefix: {prefix:?}"
        );
    }
    for entry in &allowlist {
        assert!(
            !entry.reason.trim().is_empty(),
            "missing reason for {}: {}",
            entry.file,
            entry.term
        );
        assert!(
            terms.iter().any(|(_, term, _)| *term == entry.term)
                || vocabulary.jlc_api_prefixes.contains(&entry.term),
            "unknown allowed term: {}",
            entry.term
        );
    }

    let mut files = Vec::new();
    for name in CORE_CRATES {
        files_in(&root.join("crates").join(name), &mut files);
    }
    files.sort_unstable();
    let mut findings = Vec::new();
    for path in files {
        let file = path
            .strip_prefix(root)
            .unwrap()
            .to_str()
            .unwrap()
            .replace('\\', "/");
        let text = fs::read_to_string(&path).unwrap_or_else(|error| panic!("{file}: {error}"));
        let rust = path.extension().is_some_and(|ext| ext == "rs");
        let allowed = |term: &str| {
            allowlist
                .iter()
                .any(|entry| entry.file == file && entry.term == term)
        };
        for (line, text) in production_lines(&text, rust) {
            let tokens = words(text);
            for prefix in &vocabulary.jlc_api_prefixes {
                if api_prefix_at(text, prefix) && !allowed(prefix) {
                    findings.push(Finding {
                        file: file.clone(),
                        line,
                        category: "嘉立创字段",
                        term: prefix.clone(),
                    });
                }
            }
            for (category, term, pattern) in &terms {
                let matches = if term.is_ascii() {
                    tokens.windows(pattern.len()).any(|window| {
                        window
                            .iter()
                            .zip(pattern)
                            .all(|(a, b)| a.eq_ignore_ascii_case(b))
                    })
                } else {
                    text.contains(term)
                };
                if matches && !allowed(term) {
                    findings.push(Finding {
                        file: file.clone(),
                        line,
                        category,
                        term: (*term).to_owned(),
                    });
                }
            }
        }
    }
    findings
}

#[test]
fn core_has_no_domain_specific_terms() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let violations: Vec<_> = scan(&root).iter().map(ToString::to_string).collect();
    assert!(
        violations.is_empty(),
        "core boundary violations:\n{}",
        violations.join("\n")
    );
}

fn write(root: &Path, file: &str, text: &str) {
    let path = root.join(file);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

fn fixture() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    for name in CORE_CRATES {
        fs::create_dir_all(dir.path().join("crates").join(name)).unwrap();
    }
    dir
}

#[test]
fn detects_all_three_categories_in_production_scope() {
    let dir = fixture();
    let root = dir.path();
    write(
        root,
        "crates/nexteda-ir/src/nested/item.rs",
        concat!(
            "#[cfg(test)]\r\nmod tests {\r\n    fn from_scratch() {}\r\n}\r\n",
            "#[cfg(not(test))]\r\nfn setPrimitiveId() {}\r\n",
            "fn target_impedances() {}\r\n",
        ),
    );
    write(
        root,
        "crates/nexteda-core/resources/defaults.toml",
        "name = '默认从零开始流程'\n",
    );
    write(
        root,
        "crates/nexteda-verify/schema/v1/runtime.schema.json",
        "{\n    \"derivePcbCreepageMm\": 1,\n    \"defaultRule\": \"BUCK-L01\"\n}\n",
    );
    write(
        root,
        "crates/nexteda-eda-port/src/vendor.rs",
        concat!(
            "let c = api.sch_PrimitiveComponent();\n",
            "if adapter_id == \"jlc\" {}\n",
            "const MPN: &str = \"Manufacturer Part\";\n",
            "let pcb_layer = 1; let my_sch_Thing = 2;\n",
        ),
    );
    for file in [
        "crates/nexteda-eda/src/lib.rs",
        "crates/nexteda-core/tests/example.rs",
        "crates/nexteda-protocol/src/generated/types.rs",
        "crates/nexteda-verify/schema/v1/examples/example.json",
        "crates/nexteda-verify/resources/rules.pack.json",
    ] {
        write(root, file, "LCSC BUCK-L01 从零开始");
    }
    let findings: Vec<_> = scan(root).iter().map(ToString::to_string).collect();
    assert_eq!(
        findings,
        [
            "crates/nexteda-core/resources/defaults.toml:1: [配方名] 从零开始",
            "crates/nexteda-eda-port/src/vendor.rs:1: [嘉立创字段] sch_",
            "crates/nexteda-eda-port/src/vendor.rs:2: [嘉立创字段] JLC",
            "crates/nexteda-eda-port/src/vendor.rs:3: [嘉立创字段] Manufacturer Part",
            "crates/nexteda-ir/src/nested/item.rs:6: [嘉立创字段] primitiveId",
            "crates/nexteda-verify/schema/v1/runtime.schema.json:2: [电路知识] creepage",
            "crates/nexteda-verify/schema/v1/runtime.schema.json:3: [电路知识] BUCK-L01",
        ]
    );
}

#[test]
fn allowance_matches_only_its_file_and_term() {
    let dir = fixture();
    let root = dir.path();
    let report = "crates/nexteda-verify/src/report.rs";
    let nearby = "crates/nexteda-verify/src/nearby.rs";
    write(
        root,
        report,
        "const HIGH_VOLTAGE: &str = \"derivePcbImpedance\";\n",
    );
    write(root, nearby, "// High-voltage\n");
    let findings: Vec<_> = scan(root).iter().map(ToString::to_string).collect();
    assert_eq!(
        findings,
        [
            "crates/nexteda-verify/src/nearby.rs:1: [电路知识] high voltage",
            "crates/nexteda-verify/src/report.rs:1: [电路知识] impedance",
        ]
    );
}
