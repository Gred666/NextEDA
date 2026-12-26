//! The process owner against the fixture plugin, which misbehaves on request (see `embed.mjs`).

use super::*;
use crate::plugin_launch::node_major;
use crate::plugins::{compute_plugin_content_sha256, load_plugins};
use std::path::{Path, PathBuf};
use tempfile::{TempDir, tempdir};

/// Generous for a loaded CI machine: the tests that wait for a limit set their own.
fn limits() -> Limits {
    Limits {
        question: Duration::from_secs(20),
        ..Limits::default()
    }
}

fn node() -> Option<(PathBuf, u32)> {
    let out = std::process::Command::new("node")
        .args(["-p", "process.execPath"])
        .output()
        .ok()?;
    let path = PathBuf::from(String::from_utf8(out.stdout).ok()?.trim());
    let major = node_major(&path)?;
    (major >= 22).then_some((path, major))
}

/// The fixture plugin as `ids`, loaded from their own folders.
fn plugins(root: &Path, ids: &[&str]) -> Vec<LoadedPlugin> {
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/embed-plugin");
    for id in ids {
        let dir = root.join(id);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::copy(fixture.join("embed.mjs"), dir.join("embed.mjs")).unwrap();
        let mut manifest: Value =
            serde_json::from_slice(&std::fs::read(fixture.join("nexteda-plugin.json")).unwrap())
                .unwrap();
        manifest["id"] = json!(id);
        let hash = compute_plugin_content_sha256(&dir, &["embed.mjs".to_owned()]).unwrap();
        manifest["contentSha256"] = json!(hash);
        std::fs::write(dir.join("nexteda-plugin.json"), manifest.to_string()).unwrap();
    }
    load_plugins(root).unwrap()
}

struct Fixture {
    _root: TempDir,
    plugins: Vec<LoadedPlugin>,
    embedding: TextEmbedding,
}

fn fixture(limits: Limits) -> Option<Fixture> {
    let Some((node, major)) = node() else {
        eprintln!("skipped: needs node 22+ on PATH");
        return None;
    };
    let root = tempdir().unwrap();
    let plugins = plugins(&root.path().join("plugins"), &["example.embed"]);
    let launch = LaunchContext {
        host_dir: root.path().to_path_buf(),
        node: Some(node),
        project_root: root.path().to_path_buf(),
        runs_root: root.path().join("runs"),
        node_major: Some(major),
        allow_node_network: true,
        contain: None,
    };
    let embedding = TextEmbedding::new(launch, limits);
    embedding.sync(&plugins);
    Some(Fixture {
        _root: root,
        plugins,
        embedding,
    })
}

impl Fixture {
    async fn ask(&self, text: &str) -> Result<usize, Unused> {
        let answer = self.embedding.question(text.to_owned()).await;
        let (model, vector) = answer.expect("a plugin is installed")?;
        assert_eq!(model.dimensions, 32);
        Ok(vector.len())
    }

    fn state(&self) -> String {
        let status = self.embedding.status("example.embed").unwrap();
        status["state"].as_str().unwrap().to_owned()
    }

    fn process(&self) -> Option<Arc<PluginProcess>> {
        self.embedding.lock().process.clone()
    }
}

async fn ended(process: &PluginProcess) {
    for _ in 0..600 {
        if process.exit_status().is_some() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("the plugin is still running");
}

fn rt() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap()
}

#[test]
fn starts_when_first_asked_stops_when_idle_and_starts_again() {
    rt().block_on(async {
        let idle = Limits {
            idle: Duration::from_millis(1500),
            ..limits()
        };
        let Some(f) = fixture(idle) else { return };
        assert_eq!(f.state(), "notStarted");
        assert_eq!(f.ask("纹波").await, Ok(32));
        let first = f.process().unwrap();
        assert_eq!(f.state(), "running");
        ended(&first).await;
        assert_eq!(f.state(), "notStarted");
        assert_eq!(f.ask("纹波").await, Ok(32));
        assert_ne!(f.process().unwrap().pid(), first.pid());
        f.embedding.shutdown().await;
        assert!(f.process().is_none());
        // Closed for good.
        assert_eq!(f.ask("纹波").await, Err(Unused::Failed));
    });
}

#[test]
fn three_failures_in_a_row_stop_further_tries_until_the_plugins_change() {
    rt().block_on(async {
        for bad in ["zzcrash", "zzshort", "zzecho"] {
            let Some(f) = fixture(limits()) else { return };
            // Twice two with a success between: four, but never three in a row.
            for round in 0..2 {
                for _ in 0..2 {
                    assert_eq!(f.ask(bad).await, Err(Unused::Failed), "{bad}");
                }
                assert_eq!(f.ask("纹波").await, Ok(32), "{bad} {round}");
            }
            for n in 0..3 {
                assert_eq!(f.ask(bad).await, Err(Unused::Failed), "{bad} {n}");
            }
            assert_eq!(f.ask("纹波").await, Err(Unused::Failed), "{bad}");
            assert!(f.process().is_none(), "{bad}: started again");
            let status = f.embedding.status("example.embed").unwrap();
            assert_eq!(status["state"], "failed", "{status}");
            // What the plugin said, which quoted the text, is not passed on.
            assert!(!status.to_string().contains(bad), "{status}");
            f.embedding.sync(&f.plugins);
            assert_eq!(f.ask("纹波").await, Ok(32), "{bad}");
            f.embedding.shutdown().await;
        }
    });
}

#[test]
fn a_question_does_not_wait_for_a_hung_plugin_and_a_hung_call_ends_it() {
    rt().block_on(async {
        let short = Limits {
            question: Duration::from_secs(1),
            call: Duration::from_secs(8),
            ..Limits::default()
        };
        let Some(f) = fixture(short) else { return };
        // The start alone may take longer than that on a busy computer.
        while f.ask("纹波").await != Ok(32) {}
        let process = f.process().unwrap();
        let asked = Instant::now();
        assert_eq!(f.ask("zzhang").await, Err(Unused::TimedOut));
        assert!(asked.elapsed() < Duration::from_secs(6));
        ended(&process).await;
        assert_eq!(f.state(), "failed");
        f.embedding.shutdown().await;
    });
}

#[test]
fn a_slow_start_outlives_the_question_that_began_it() {
    rt().block_on(async {
        let no_time = Limits {
            question: Duration::from_millis(1),
            ..Limits::default()
        };
        let Some(f) = fixture(no_time) else { return };
        assert_eq!(f.ask("纹波").await, Err(Unused::Starting));
        for _ in 0..200 {
            if f.state() == "running" {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert_eq!(f.state(), "running");
        // Ending the host during a start waits for it and leaves nothing.
        f.embedding.sync(&[]);
        f.embedding.sync(&f.plugins);
        let _ = f.ask("纹波").await;
        f.embedding.shutdown().await;
        assert!(f.process().is_none());
        assert!(f.embedding.lock().ending.is_empty());
    });
}

#[test]
fn switching_the_plugin_off_ends_it_at_once_also_during_a_call() {
    rt().block_on(async {
        let Some(f) = fixture(limits()) else { return };
        assert_eq!(f.ask("纹波").await, Ok(32));
        let process = f.process().unwrap();
        let embedding = f.embedding.clone();
        let hung = tokio::spawn(async move { embedding.question("zzhang".into()).await });
        tokio::time::sleep(Duration::from_millis(300)).await;
        f.embedding.sync(&[]);
        ended(&process).await;
        assert_eq!(hung.await.unwrap().unwrap(), Err(Unused::Failed));
        assert!(f.embedding.question("纹波".into()).await.is_none());
        f.embedding.sync(&f.plugins);
        assert_eq!(f.ask("纹波").await, Ok(32));
        f.embedding.shutdown().await;
    });
}

#[test]
fn a_text_the_plugin_fails_on_leaves_out_only_itself() {
    rt().block_on(async {
        let Some(f) = fixture(limits()) else { return };
        let (data, project) = (tempdir().unwrap(), tempdir().unwrap());
        let store = || ExperienceStore::new(data.path(), project.path()).unwrap();
        let parts: Vec<Value> = ["在用", "zzshort", "也在用", "还在用"]
            .iter()
            .enumerate()
            .map(|(n, conditions)| {
                json!({
                    "manufacturer": "m", "mpn": format!("P{n}"), "package": "k",
                    "conditions": conditions, "board": { "version": "V1", "samples": "1" }
                })
            })
            .collect();
        let entries = serde_json::from_value(json!({ "parts": parts })).unwrap();
        let plan = store().plan_record(&entries).unwrap();
        store()
            .commit_record(&entries, &plan.digest, &|| false)
            .unwrap();
        assert_eq!(f.ask("纹波").await, Ok(32));
        let model = {
            let plugin = &f.plugins[0];
            model_of(plugin, plugin.manifest.text_embedding.as_ref().unwrap())
        };
        let filled = async || {
            f.embedding.fill(store());
            while f.embedding.lock().filling {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        };
        filled().await;
        let left = store().texts_to_embed(&model).unwrap();
        assert_eq!(left.len(), 1, "{left:?}");
        assert!(left[0].contains("zzshort"));

        // The next rounds do not end the plugin over it again.
        let process = f.process().unwrap();
        filled().await;
        assert!(Arc::ptr_eq(&process, &f.process().unwrap()));
        assert_eq!(f.state(), "running");
        // Changed plugins may take it: it is tried again, and fails again.
        f.embedding.sync(&f.plugins);
        filled().await;
        assert_eq!(f.state(), "failed");
        f.embedding.shutdown().await;
    });
}

#[test]
fn only_the_first_plugin_is_used_and_the_others_are_reported() {
    rt().block_on(async {
        let Some(f) = fixture(limits()) else { return };
        assert!(f.embedding.problems().is_empty());
        let root = tempdir().unwrap();
        let two = plugins(root.path(), &["a.embed", "b.embed"]);
        f.embedding.sync(&two);
        let problems = f.embedding.problems();
        assert_eq!(problems.len(), 1);
        assert_eq!(problems[0].plugin.as_deref(), Some("b.embed"));
        assert!(problems[0].message.contains("a.embed"), "{problems:?}");
        assert!(!problems[0].fix.is_empty());
        assert!(f.embedding.status("b.embed").is_none());
        assert_eq!(
            f.embedding.status("a.embed").unwrap()["state"],
            "notStarted"
        );
    });
}
