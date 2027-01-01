//! The plugin market index (#449): what it lists is what gets installed, or nothing is.

use anyhow::{Context, Result};
use nexteda_host::user_plugins::{load_installed, read_state};
use nexteda_pkg::market::{self, Market};
use nexteda_pkg::plugin_install::Installer;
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
        beside: &[],
        cancelled: &|| false,
        allow_this_computer: true,
        pinned_roots: &[],
        official: &[],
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

/// Write the index as its maintainer would: one number up from the file that was there.
fn write_index(dir: &Path, entries: &[Value]) -> Result<()> {
    let before = fs::read(dir.join("marketplace.json"))
        .ok()
        .and_then(|raw| serde_json::from_slice::<Value>(&raw).ok())
        .and_then(|index| index["sequence"].as_u64());
    write_numbered(dir, before.unwrap_or(0) + 1, entries)
}

fn write_numbered(dir: &Path, sequence: u64, entries: &[Value]) -> Result<()> {
    let index = json!({ "schemaVersion": 3, "sequence": sequence, "plugins": entries });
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

/// Listed for a newer NextEDA, with things in its entry this one does not know: the others go on.
#[test]
fn a_plugin_for_a_newer_nexteda_is_named_and_stops_nothing_else() -> Result<()> {
    let scratch = tempdir()?;
    let (data, market) = (scratch.path().join("data"), scratch.path().join("market"));
    pack(&market.join("parts"), "1.0.0")?;
    let installer = installer(&data);
    let good = entry(&installer, &market.join("parts"), "parts")?;
    let newer = json!({ "id": "a.next", "name": "下一代", "version": "2.0.0",
        "minAppVersion": "99.0.0", "permissions": { "telepathy": true }, "howToGetIt": [] });
    write_index(&market, &[newer.clone(), good.clone()])?;
    let place = market.display().to_string();
    let listed = Market::load(&installer, &place).map_err(|p| anyhow::anyhow!("{p}"))?;
    assert_eq!(listed.entries.len(), 1);
    assert_eq!(listed.newer[0].min_app_version, "99.0.0");
    let why = refusal(listed.stage(&installer, "a.next"));
    assert!(
        why.contains("要 NextEDA 99.0.0") && why.contains("更新 NextEDA"),
        "{why}"
    );
    listed
        .stage(&installer, "liwei.parts")
        .map_err(|p| anyhow::anyhow!("{p}"))?;

    // What people get to see of it is held to the same rules.
    for (field, bad) in [("name", "字".repeat(41)), ("id", "liwei.parts".to_owned())] {
        let mut odd = newer.clone();
        odd[field] = json!(bad);
        write_index(&market, &[odd, good.clone()])?;
        let read = Market::load(&installer, &place).map_err(|p| anyhow::anyhow!("{p}"))?;
        assert!(read.stale.is_some(), "{field}");
    }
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
    for (text, said) in [
        // A newer file says so even though it has fields this program has never heard of.
        (r#"{"schemaVersion":4,"future":true}"#, "不认识"),
        (r#"{"schemaVersion":2,"sequence":1,"plugins":[]}"#, "旧格式"),
        (r#"{"plugins":[]}"#, "不认识"),
        (
            r#"{"schemaVersion":3,"sequence":0,"plugins":[]}"#,
            "从 1 开始",
        ),
        (r#"{"schemaVersion":3,"plugins":[]}"#, "读不懂"),
    ] {
        fs::write(market.join("marketplace.json"), text)?;
        let problem = refusal(load());
        assert!(problem.contains(said), "{text}: {problem}");
    }
    fs::write(market.join("marketplace.json"), " ".repeat((1 << 20) + 1))?;
    assert!(refusal(load()).contains("超过 1 MB"));
    Ok(())
}

fn entry_named(version: &str) -> Value {
    json!({
        "id": "a.b", "name": "n", "version": version, "digest": "a".repeat(64), "source": "p",
        "permissions": { "filesystem": "none", "network": "none" }
    })
}

/// What `location` offers now: the versions listed, and why they are not fresh if they are not.
fn offered(installer: &Installer, dir: &Path) -> Result<(Vec<String>, Option<String>)> {
    let market =
        Market::load(installer, &dir.display().to_string()).map_err(|p| anyhow::anyhow!("{p}"))?;
    let versions = market.entries.iter().map(|e| e.version.clone()).collect();
    let why = market.stale.map(|stale| stale.problem.to_string());
    Ok((versions, why))
}

#[test]
fn an_older_file_is_not_taken_for_the_current_one() -> Result<()> {
    let scratch = tempdir()?;
    let (data, market, other) = (
        scratch.path().join("data"),
        scratch.path().join("m"),
        scratch.path().join("other"),
    );
    fs::create_dir_all(&market)?;
    fs::create_dir_all(&other)?;
    let installer = installer(&data);
    let versions = |v: &str| vec![v.to_owned()];

    write_numbered(&market, 5, &[entry_named("2")])?;
    assert_eq!(offered(&installer, &market)?, (versions("2"), None));
    let old = fs::read(market.join("marketplace.json"))?;

    // Replayed: what was seen stays, and it says why.
    write_numbered(&market, 4, &[entry_named("1")])?;
    let (listed, why) = offered(&installer, &market)?;
    assert_eq!(listed, versions("2"));
    assert!(why.context("why")?.contains("比上次读到的旧"));

    // The same number with something else in it.
    write_numbered(&market, 5, &[entry_named("3")])?;
    let (listed, why) = offered(&installer, &market)?;
    assert_eq!(listed, versions("2"));
    assert!(why.context("why")?.contains("版本号还是 5"));

    // The very same content again, however it is laid out, is fine.
    let pretty = serde_json::to_string_pretty(&serde_json::from_slice::<Value>(&old)?)?;
    fs::write(market.join("marketplace.json"), pretty)?;
    assert_eq!(offered(&installer, &market)?, (versions("2"), None));
    write_numbered(&market, 6, &[entry_named("3")])?;
    assert_eq!(offered(&installer, &market)?, (versions("3"), None));

    // Each market counts for itself.
    write_numbered(&other, 1, &[entry_named("1")])?;
    assert_eq!(offered(&installer, &other)?, (versions("1"), None));

    // Removing a market forgets it, and so does a machine that never saw it: an old file is
    // then taken as it comes.
    write_numbered(&market, 2, &[entry_named("1")])?;
    let location = market.display().to_string();
    let listed =
        |v| market::set_added(&installer, &location, v).map_err(|p| anyhow::anyhow!("{p}"));
    listed(true)?;
    assert!(offered(&installer, &market)?.1.is_some());
    listed(false)?;
    assert_eq!(offered(&installer, &market)?, (versions("1"), None));

    // A record that cannot be read is not quietly started over.
    write_numbered(&market, 9, &[entry_named("9")])?;
    fs::write(data.join("plugins/market-seen.json"), "{")?;
    let said = refusal(Market::load(&installer, &location));
    assert!(said.contains("market-seen.json"), "{said}");
    Ok(())
}

#[test]
fn a_market_that_cannot_be_read_shows_what_was_seen_and_when() -> Result<()> {
    let scratch = tempdir()?;
    let (data, market) = (scratch.path().join("data"), scratch.path().join("m"));
    let installer = installer(&data);
    let location = market.display().to_string();
    let load = || Market::load(&installer, &location);
    assert!(refusal(load()).contains("读不到插件目录"), "never seen");

    let plugin = market.join("plugins/parts");
    pack(&plugin, "1.0.0")?;
    write_index(&market, &[entry(&installer, &plugin, "plugins/parts")?])?;
    let fresh = load().map_err(|p| anyhow::anyhow!("{p}"))?;
    assert!(fresh.stale.is_none());

    fs::remove_file(market.join("marketplace.json"))?;
    let kept = load().map_err(|p| anyhow::anyhow!("{p}"))?;
    let stale = kept.stale.as_ref().context("stale")?;
    assert!(stale.fetched_at_ms > 1_700_000_000_000);
    assert!(stale.problem.message.contains("读不到插件目录"));
    assert_eq!(kept.entries.len(), 1);
    // The plugin's files are still there, so what the kept list pins can still be installed.
    kept.stage(&installer, "liwei.parts")
        .map_err(|p| anyhow::anyhow!("{p}"))?;

    // Also when what is served now cannot be understood.
    fs::write(market.join("marketplace.json"), "<html>")?;
    let kept = load().map_err(|p| anyhow::anyhow!("{p}"))?;
    assert!(
        kept.stale
            .context("stale")?
            .problem
            .message
            .contains("读不懂")
    );
    Ok(())
}

/// Write the next file of the market at `dir`, with a withdrawal list.
fn publish(dir: &Path, entries: &[Value], withdrawn: Value) -> Result<()> {
    write_index(dir, entries)?;
    let path = dir.join("marketplace.json");
    let mut index: Value = serde_json::from_slice(&fs::read(&path)?)?;
    index["withdrawn"] = withdrawn;
    fs::write(path, index.to_string())?;
    Ok(())
}

#[test]
fn a_withdrawn_version_stops_until_the_person_says_otherwise() -> Result<()> {
    let scratch = tempdir()?;
    let (data, dir) = (scratch.path().join("data"), scratch.path().join("m"));
    let installer = installer(&data);
    let plugin = dir.join("plugins/parts");
    pack(&plugin, "1.0.0")?;
    let listed = [entry(&installer, &plugin, "plugins/parts")?];
    write_index(&dir, &listed)?;
    let location = dir.display().to_string();
    let load = || Market::load(&installer, &location).map_err(|p| anyhow::anyhow!("{p}"));
    market::set_added(&installer, &location, true).map_err(|p| anyhow::anyhow!("{p}"))?;
    let staged = load()?
        .stage(&installer, "liwei.parts")
        .map_err(|p| anyhow::anyhow!("{p}"))?;
    let digest = staged.inspected.digest.clone();
    installer
        .commit(staged, &digest)
        .map_err(|p| anyhow::anyhow!("{p}"))?;
    // Another copy of the same plugin id and version, from elsewhere, is not this market's.
    let loaded = || {
        let (plugins, problems) = load_installed(&data, &[], &[]);
        let why = problems.iter().map(|p| p.to_string()).collect::<String>();
        (plugins.len(), why)
    };
    let on = |accept: bool| {
        if accept {
            installer.allow_withdrawn("liwei.parts")?;
        }
        installer.set_enabled("liwei.parts", true)
    };
    assert_eq!(loaded().0, 1);

    // Taking back another version, or another plugin, changes nothing.
    let other =
        |id: &str, version: &str| json!([{ "id": id, "versions": [version], "reason": "r" }]);
    for withdrawn in [other("liwei.parts", "9.9.9"), other("other.parts", "*")] {
        publish(&dir, &listed, withdrawn)?;
        load()?;
        assert_eq!(loaded().0, 1);
    }

    let taken = json!([{ "id": "liwei.parts", "versions": ["1.0.0"], "reason": "引脚表是错的",
        "replacement": "liwei.pins" }]);
    publish(&dir, &listed, taken.clone())?;
    market::refresh(&data);
    let (count, why) = loaded();
    assert_eq!(count, 0, "{why}");
    assert!(
        why.contains("引脚表是错的") && why.contains("换成 liwei.pins"),
        "{why}"
    );
    // The files stay, and switching it on does not happen by itself.
    let record = read_state(&data.join("plugins")).map_err(|p| anyhow::anyhow!("{p}"))?;
    let record = &record.plugins["liwei.parts"];
    assert!(record.enabled && data.join("plugins/store").join(&record.dir).is_dir());
    assert!(refusal(on(false)).contains("撤下"));
    // Nor is it installed again.
    let again = load()?.stage(&installer, "liwei.parts");
    assert!(refusal(again.map(|_| ())).contains("撤下了这个版本"));

    // Out of reach, it stays withdrawn.
    let hidden = dir.join("marketplace.json.hidden");
    fs::rename(dir.join("marketplace.json"), &hidden)?;
    market::refresh(&data);
    assert_eq!(loaded().0, 0);
    fs::rename(&hidden, dir.join("marketplace.json"))?;

    // The person goes on using it; it stays marked, and a refresh does not ask again.
    on(true).map_err(|p| anyhow::anyhow!("{p}"))?;
    market::refresh(&data);
    assert_eq!(loaded().0, 1);
    let marked = read_state(&data.join("plugins")).map_err(|p| anyhow::anyhow!("{p}"))?;
    assert!(
        marked.plugins["liwei.parts"]
            .withdrawal()
            .context("marked")?
            .1
            .allowed
    );

    // Found to be malicious afterwards: that consent does not carry over, and none is taken.
    let mut bad = taken.clone();
    bad[0]["malicious"] = json!(true);
    publish(&dir, &listed, bad)?;
    market::refresh(&data);
    assert_eq!(loaded().0, 0);
    assert!(refusal(on(true)).contains("恶意"));
    // Judged harmless again, the person is asked again.
    publish(&dir, &listed, taken)?;
    market::refresh(&data);
    assert_eq!(loaded().0, 0);

    // Removing the market and adding it again with an older file does not lift it.
    market::set_added(&installer, &location, false).map_err(|p| anyhow::anyhow!("{p}"))?;
    market::set_added(&installer, &location, true).map_err(|p| anyhow::anyhow!("{p}"))?;
    write_numbered(&dir, 1, &listed)?;
    market::refresh(&data);
    assert_eq!(loaded().0, 0);
    write_numbered(&dir, 100, &listed)?;

    // A later file of the same market takes it back.
    publish(&dir, &listed, json!([]))?;
    market::refresh(&data);
    assert_eq!(loaded().0, 1);
    Ok(())
}

#[test]
fn a_withdrawal_entry_must_say_what_and_why() -> Result<()> {
    let scratch = tempdir()?;
    let (data, dir) = (scratch.path().join("data"), scratch.path().join("m"));
    fs::create_dir_all(&dir)?;
    let installer = installer(&data);
    for taken in [
        json!({ "id": "a.b", "versions": [], "reason": "r" }),
        json!({ "id": "a.b", "versions": ["1"], "reason": " " }),
        json!({ "id": "a.b", "versions": ["1"], "reason": "a\u{202e}b" }),
        json!({ "id": "a.b", "versions": ["1"], "reason": "r", "replacement": "a\nb" }),
        // A misspelt field must not quietly mean "not malicious".
        json!({ "id": "a.b", "versions": ["1"], "reason": "r", "malicous": true }),
    ] {
        publish(&dir, &[], json!([taken]))?;
        let got = Market::load(&installer, &dir.display().to_string());
        assert!(got.is_err(), "{taken}");
    }
    Ok(())
}

#[test]
fn a_version_is_just_released_for_a_day_by_the_date_the_market_gives() -> Result<()> {
    let mut listed = entry_named("1");
    let day = 24 * 60 * 60 * 1000;
    let at: i64 = 1_798_185_600_000; // 2026-12-25T08:00:00Z
    listed["published"] = json!("2026-12-25T16:00:00+08:00");
    let entry: market::Entry = serde_json::from_value(listed.clone())?;
    for (now, behind) in [
        (at, Some(false)),
        (at + day - 1, Some(false)),
        (at + day, None),
        // A clock a few minutes slow is ordinary; hours slow is not.
        (at - 5 * 60 * 1000, Some(false)),
        (at - day, Some(true)),
    ] {
        let got = entry.just_released(now).map(|fresh| fresh.clock_behind);
        assert_eq!(got, behind, "{now}");
    }
    let undated: market::Entry = serde_json::from_value(entry_named("1"))?;
    assert_eq!(undated.just_released(at), None);

    let scratch = tempdir()?;
    let (data, dir) = (scratch.path().join("data"), scratch.path().join("m"));
    fs::create_dir_all(&dir)?;
    for bad in ["yesterday", "2026-12-25", "2026-12-25T08:00:00"] {
        listed["published"] = json!(bad);
        write_index(&dir, std::slice::from_ref(&listed))?;
        let got = Market::load(&installer(&data), &dir.display().to_string());
        assert!(refusal(got).contains("published"), "{bad}");
    }
    Ok(())
}

/// Content a market withdrew is stopped wherever it was installed from; a plugin that only has
/// the same name and version is left alone (#449).
#[test]
fn withdrawn_content_is_stopped_wherever_it_came_from() -> Result<()> {
    let scratch = tempdir()?;
    let data = scratch.path().join("data");
    let installer = installer(&data);
    let (first, second) = (scratch.path().join("first"), scratch.path().join("second"));
    let source = scratch.path().join("elsewhere");
    pack(&source, "1.0.0")?;
    let digest = entry(&installer, &source, "parts")?["digest"].clone();
    let add = |dir: &Path| {
        market::set_added(&installer, &dir.display().to_string(), true)
            .map_err(|p| anyhow::anyhow!("{p}"))
    };
    let stage = || installer.stage(&source.display().to_string());
    let commit = |staged: nexteda_pkg::plugin_install::Staged| {
        let digest = staged.inspected.digest.clone();
        installer.commit(staged, &digest).map(|_| ())
    };
    commit(stage().map_err(|p| anyhow::anyhow!("{p}"))?).map_err(|p| anyhow::anyhow!("{p}"))?;
    let loaded = || load_installed(&data, &[], &[]).0.len();
    let record = || -> Result<_> {
        let state = read_state(&data.join("plugins")).map_err(|p| anyhow::anyhow!("{p}"))?;
        Ok(state.plugins["liwei.parts"].clone())
    };
    for dir in [&first, &second] {
        fs::create_dir_all(dir)?;
        write_index(dir, &[])?;
        add(dir)?;
    }

    // Same name and version, other content: not this plugin.
    let taken = |reason: &str, digests: Value, malicious: bool| {
        json!([{ "id": "liwei.parts", "versions": ["1.0.0"], "digests": digests,
            "reason": reason, "malicious": malicious }])
    };
    publish(
        &first,
        &[],
        taken("别的内容", json!(["b".repeat(64)]), false),
    )?;
    market::refresh(&data);
    assert_eq!(loaded(), 1);
    let before = stage().map_err(|p| anyhow::anyhow!("{p}"))?;

    let upper = json!([digest.as_str().context("digest")?.to_uppercase()]);
    publish(&first, &[], taken("读数偏大", upper, false))?;
    market::refresh(&data);
    assert_eq!(loaded(), 0);
    // Neither what was staged before nor a fresh fetch gets in.
    assert!(refusal(commit(before)).contains("撤下了这份内容"));
    assert!(refusal(stage().map(|_| ())).contains("读数偏大"));
    installer
        .allow_withdrawn("liwei.parts")
        .map_err(|p| anyhow::anyhow!("{p}"))?;
    assert_eq!(loaded(), 1);

    // Two markets: the stricter one holds, and each takes back only what it said itself.
    publish(&second, &[], taken("带恶意代码", json!([digest]), true))?;
    market::refresh(&data);
    assert_eq!(loaded(), 0);
    let (by, strictest) = record()?
        .withdrawal()
        .map(|(m, w)| (m.to_owned(), w.clone()))
        .context("marked")?;
    assert!(by.ends_with("second") && strictest.malicious, "{by}");
    assert!(refusal(stage().map(|_| ())).contains("带恶意代码"));
    for _ in 0..3 {
        publish(&first, &[], json!([]))?;
    }
    // Read alone: a refresh would let the second market write its record back afterwards.
    Market::load(&installer, &first.display().to_string()).map_err(|p| anyhow::anyhow!("{p}"))?;
    assert_eq!(loaded(), 0);
    assert_eq!(record()?.withdrawals.len(), 1);
    publish(&second, &[], json!([]))?;
    market::refresh(&data);
    assert_eq!(loaded(), 1);

    // A listed version that is withdrawn names its content without repeating the digest.
    let listed = [entry(&installer, &source, "parts")?];
    publish(&first, &listed, taken("引脚表是错的", json!([]), false))?;
    market::refresh(&data);
    assert_eq!(loaded(), 0);

    publish(&second, &[], taken("r", json!(["short"]), false))?;
    let got = Market::load(&installer, &second.display().to_string())
        .map_err(|p| anyhow::anyhow!("{p}"))?;
    assert!(
        got.stale
            .is_some_and(|s| s.problem.to_string().contains("digests"))
    );
    Ok(())
}

#[test]
fn market_index_with_utf8_bom_reports_bom_fix() -> Result<()> {
    let scratch = tempdir()?;
    let (data, market) = (scratch.path().join("data"), scratch.path().join("m"));
    fs::create_dir_all(&market)?;
    let installer = installer(&data);
    let raw = format!(
        "\u{feff}{}",
        json!({ "schemaVersion": 3, "sequence": 1, "plugins": [] })
    );
    fs::write(market.join("marketplace.json"), raw)?;
    let said = refusal(Market::load(&installer, &market.display().to_string()));
    assert!(said.contains("UTF-8 BOM"), "{said}");
    assert!(said.contains("无 BOM"), "{said}");
    Ok(())
}
