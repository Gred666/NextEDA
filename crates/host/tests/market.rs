//! The plugin market index (#449): what it lists is what gets installed, or nothing is.

use anyhow::{Context, Result};
use nexteda_host::market::Market;
use nexteda_host::plugin_install::Installer;
use serde_json::{Value, json};
use std::fs;
use std::path::Path;
use tempfile::tempdir;

fn pack(dir: &Path, version: &str) -> Result<()> {
    fs::create_dir_all(dir)?;
    fs::write(dir.join("parts.md"), format!("# parts {version}\n"))?;
    let manifest = json!({
        "schemaVersion": 1, "id": "liwei.parts", "name": "常用料", "version": version,
        "kind": "pack", "license": "MIT", "files": ["parts.md"], "description": "常用料清单",
        "permissions": { "filesystem": "none", "network": "none" },
        "signature": { "publisher": "liwei", "status": "unsigned" }
    });
    fs::write(dir.join("nexteda-plugin.json"), manifest.to_string())?;
    Ok(())
}

fn installer<'a>(data: &'a Path) -> Installer<'a> {
    Installer {
        data_dir: data,
        builtins: &[],
        cancelled: &|| false,
        allow_local_git: true,
    }
}

fn entry(installer: &Installer, dir: &Path, source: &str) -> Result<Value> {
    let staged = installer
        .stage(&dir.display().to_string())
        .map_err(|p| anyhow::anyhow!("{p}"))?;
    let m = &staged.inspected.manifest;
    Ok(json!({
        "id": m.id, "name": m.name, "version": m.version, "permissions": m.permissions,
        "digest": staged.inspected.digest, "source": source
    }))
}

fn write_index(dir: &Path, entries: &[Value]) -> Result<()> {
    let index = json!({ "schemaVersion": 1, "plugins": entries });
    fs::write(dir.join("marketplace.json"), index.to_string())?;
    Ok(())
}

fn refusal<T: std::fmt::Debug>(
    result: std::result::Result<T, Box<nexteda_host::user_plugins::PluginProblem>>,
) -> String {
    result.expect_err("refused").to_string()
}

#[test]
fn a_folder_market_installs_only_what_it_lists() -> Result<()> {
    let scratch = tempdir()?;
    let (data, market) = (
        scratch.path().join("data"),
        scratch.path().join("公司 目录"),
    );
    let plugin = market.join("plugins/parts");
    pack(&plugin, "1.0.0")?;
    let installer = installer(&data);
    let good = entry(&installer, &plugin, "plugins/parts")?;
    write_index(&market, std::slice::from_ref(&good))?;

    for location in [market.clone(), market.join("marketplace.json")] {
        let loaded = Market::load(&installer, &location.display().to_string())
            .map_err(|p| anyhow::anyhow!("{p}"))?;
        let staged = loaded
            .stage(&installer, "liwei.parts")
            .map_err(|p| anyhow::anyhow!("{p}"))?;
        assert_eq!(staged.market, Some(location.display().to_string()));
    }
    let location = market.display().to_string();
    let load = || Market::load(&installer, &location);
    let missing = refusal(load().and_then(|m| m.stage(&installer, "no.such").map(|_| ())));
    assert!(missing.contains("目录里没有"), "{missing}");

    // Each pinned field that no longer matches is named.
    for (key, value, named) in [
        ("version", json!("1.0.1"), "版本"),
        (
            "permissions",
            json!({ "filesystem": "project-readonly", "network": "none" }),
            "权限",
        ),
        ("digest", json!("0".repeat(64)), "内容"),
    ] {
        let mut wrong = good.clone();
        wrong[key] = value;
        write_index(&market, &[wrong])?;
        let said = refusal(load().and_then(|m| m.stage(&installer, "liwei.parts").map(|_| ())));
        assert!(said.contains(named), "{key}: {said}");
    }
    let mut wrong = good.clone();
    wrong["id"] = json!("other.id");
    write_index(&market, &[wrong])?;
    let said = refusal(load().and_then(|m| m.stage(&installer, "other.id").map(|_| ())));
    assert!(said.contains("：id"), "{said}");

    // Changed after it was listed, same version.
    write_index(&market, std::slice::from_ref(&good))?;
    fs::write(plugin.join("parts.md"), "# swapped\n")?;
    let said = refusal(load().and_then(|m| m.stage(&installer, "liwei.parts").map(|_| ())));
    assert!(
        said.contains("内容") && !data.join("plugins/store").exists(),
        "{said}"
    );
    let left = fs::read_dir(data.join("plugins/staging"))?.count();
    assert_eq!(left, 0, "nothing staged is left behind");
    Ok(())
}

#[test]
fn a_bad_index_says_what_is_wrong() -> Result<()> {
    let scratch = tempdir()?;
    let (data, market) = (scratch.path().join("data"), scratch.path().join("m"));
    fs::create_dir_all(&market)?;
    let installer = installer(&data);
    let location = market.display().to_string();
    let load = || Market::load(&installer, &location);
    assert!(refusal(load()).contains("读不到插件目录"));
    let good = json!({
        "id": "a.b", "name": "n", "version": "1", "digest": "a".repeat(64), "source": "p",
        "permissions": { "filesystem": "none", "network": "none" }
    });
    let with = |key: &str, value: Value| {
        let mut entry = good.clone();
        entry[key] = value;
        entry
    };
    for (entries, said) in [
        (vec![good.clone(), good.clone()], "列了两次"),
        (vec![with("digest", json!("abc"))], "digest"),
        (vec![with("source", json!("../outside"))], "source"),
        (vec![with("source", json!("C:/Windows"))], "source"),
        (vec![with("name", json!("a\u{202E}b"))], "看不见"),
        (vec![with("description", json!("长".repeat(81)))], "说明"),
        (vec![with("reviewed", json!(true))], "读不懂"),
        (vec![good.clone(); 501], "超过 500 条"),
    ] {
        write_index(&market, &entries)?;
        let problem = refusal(load());
        assert!(problem.contains(said), "{said}: {problem}");
    }
    fs::write(
        market.join("marketplace.json"),
        r#"{"schemaVersion":2,"plugins":[]}"#,
    )?;
    assert!(refusal(load()).contains("schemaVersion"));
    fs::write(market.join("marketplace.json"), " ".repeat((1 << 20) + 1))?;
    assert!(refusal(load()).contains("超过 1 MB"));
    Ok(())
}

#[test]
fn a_repository_market_reads_its_own_folders() -> Result<()> {
    let scratch = tempdir()?;
    let (data, repo_dir) = (scratch.path().join("data"), scratch.path().join("repo"));
    let plugin = repo_dir.join("plugins/parts");
    pack(&plugin, "1.0.0")?;
    let installer = installer(&data);
    write_index(&repo_dir, &[entry(&installer, &plugin, "plugins/parts")?])?;
    let repo = git2::Repository::init(&repo_dir)?;
    let mut index = repo.index()?;
    index.add_all(["*"], git2::IndexAddOption::DEFAULT, None)?;
    let tree = repo.find_tree(index.write_tree()?)?;
    let me = git2::Signature::now("t", "t@example.invalid")?;
    repo.commit(Some("HEAD"), &me, &me, "market", &tree, &[])?;

    let path = repo_dir.to_str().context("path")?.replace('\\', "/");
    let address = format!("file:///{}", path.trim_start_matches('/'));
    let market = Market::load(&installer, &address).map_err(|p| anyhow::anyhow!("{p}"))?;
    let staged = market
        .stage(&installer, "liwei.parts")
        .map_err(|p| anyhow::anyhow!("{p}"))?;
    let digest = staged.inspected.digest.clone();
    installer
        .commit(staged, &digest)
        .map_err(|p| anyhow::anyhow!("{p}"))?;
    let state = fs::read_to_string(data.join("plugins/state.json"))?;
    let state: Value = serde_json::from_str(&state)?;
    assert_eq!(state["plugins"]["liwei.parts"]["market"], json!(address));
    Ok(())
}
