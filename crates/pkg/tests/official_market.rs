//! NextEDA's own market (#587): there from the start, on two websites neither of which is
//! trusted, and signed under the root key built into the program.

mod common;

use anyhow::{Result, anyhow};
use common::web::Website;
use common::{Keepers, zipped};
use nexteda_host::trust::{PINNED_ROOTS, Roots};
use nexteda_host::user_plugins::read_state;
use nexteda_pkg::market::{self, Market, sign_index};
use nexteda_pkg::plugin_install::Installer;
use nexteda_pkg::seed_cache::{collect, seed};
use nexteda_plugin_sdk::endorsement::EndorsementTier;
use serde_json::{Value, json};
use std::path::Path;
use tempfile::tempdir;

const LATER: &str = "2099-01-01T00:00:00Z";

fn installer<'a>(data: &'a Path, roots: &'a [&'a str], official: &'a [String]) -> Installer<'a> {
    Installer {
        data_dir: data,
        beside: &[],
        cancelled: &|| false,
        allow_this_computer: true,
        pinned_roots: roots,
        official,
    }
}

fn load(installer: &Installer) -> Result<Market> {
    Market::load(installer, &installer.official[0]).map_err(|p| anyhow!("{p}"))
}

fn added(installer: &Installer) -> Vec<String> {
    market::added(installer).unwrap()
}

/// File number `sequence`, listing `entries`, on `site`.
fn publish(site: &Website, keepers: &Keepers, sequence: u64, entries: &[Value], withdrawn: Value) {
    let draft = json!({ "schemaVersion": 3, "sequence": sequence, "plugins": entries,
        "withdrawn": withdrawn });
    let (_, text) = sign_index(draft.to_string().as_bytes(), &keepers.index, LATER).unwrap();
    site.put("/marketplace.json", text);
    site.put("/trust-roots.json", keepers.roots(1, LATER, &[]));
}

fn why_stale(market: &Market) -> String {
    market.stale.as_ref().unwrap().problem.to_string()
}

#[test]
fn what_was_published_holds_under_the_built_in_root_and_nothing_altered_does() -> Result<()> {
    // As published on 2026-12-30. Expiry is left out: it would fail this test one day.
    let raw = include_bytes!("fixtures/official-market/trust-roots.json");
    let signed = serde_json::from_slice(raw)?;
    let roots = Roots::verify(&signed, PINNED_ROOTS)?;
    let index: Value =
        serde_json::from_slice(include_bytes!("fixtures/official-market/marketplace.json"))?;
    let (pubkey, sig) = (
        index["pubkey"].as_str().unwrap(),
        index["sig"].as_str().unwrap(),
    );
    let mut unsigned = index.clone();
    unsigned.as_object_mut().unwrap().remove("pubkey");
    unsigned.as_object_mut().unwrap().remove("sig");
    roots.check_index(&unsigned, pubkey, sig)?;

    let entries = index["plugins"].as_array().unwrap();
    assert_eq!(entries.len(), 9);
    for entry in entries {
        let text = |field: &str| entry[field].as_str().unwrap();
        let claim = serde_json::from_value(entry["endorsement"].clone())?;
        let (id, version, digest) = (text("id"), text("version"), text("digest"));
        let holds = roots.endorsement(&claim, id, version, digest)?;
        assert_eq!(
            (holds.tier, holds.badge.as_str()),
            (EndorsementTier::Official, "NextEDA 官方"),
            "{id}"
        );
        let other = format!(
            "{}{}",
            if digest.starts_with('0') { "1" } else { "0" },
            &digest[1..]
        );
        assert!(roots.endorsement(&claim, id, version, &other).is_err());
    }

    unsigned["plugins"][0]["version"] = json!("0.1.1");
    assert!(roots.check_index(&unsigned, pubkey, sig).is_err());
    let mut widened = signed.clone();
    widened.body.delegations[0]
        .id_prefixes
        .push("jlceda.".to_owned());
    assert!(Roots::verify(&widened, PINNED_ROOTS).is_err());
    Ok(())
}

#[test]
fn the_second_website_stands_in_and_cannot_turn_back_the_first() -> Result<()> {
    let (main, mirror, keepers) = (Website::open(), Website::open(), Keepers::new());
    let data = tempdir()?;
    let (zip, mut good) = zipped("a.good", "好的", "1.0.0", "# good\n");
    good["source"] = json!("good.zip");
    // Only the second website has the package, next to its own copy of the list.
    mirror.put("/good.zip", zip);
    publish(&mirror, &keepers, 2, std::slice::from_ref(&good), json!([]));
    let official = [main.address(), mirror.address()];
    let pinned = [keepers.root.pubkey_hex()];
    let installer = installer(data.path(), &pinned, &official);

    assert_eq!(added(&installer), official[..1], "nobody has to add it");
    let market = load(&installer)?;
    assert!(market.signed && market.stale.is_none());
    assert_eq!(
        market.location, official[0],
        "one market, wherever it was read"
    );
    let staged = market
        .stage(&installer, "a.good")
        .map_err(|p| anyhow!("{p}"))?;
    assert_eq!(staged.inspected.manifest.id, "a.good");
    drop(staged);

    // Back again, and ahead of the copy.
    publish(&main, &keepers, 3, std::slice::from_ref(&good), json!([]));
    assert!(load(&installer)?.stale.is_none());
    // Both now have the very same file, which either would call by the same tag here. A tag is
    // still only sent back to the website that gave it.
    let same = main.files.lock().unwrap().clone();
    mirror.files.lock().unwrap().extend(same.clone());
    for down in [true, false] {
        match down {
            true => main.files.lock().unwrap().clear(),
            false => main.files.lock().unwrap().extend(same.clone()),
        }
        assert!(load(&installer)?.stale.is_none());
    }
    for site in [&main, &mirror] {
        let asked = site.asked.lock().unwrap().clone();
        assert!(asked.iter().all(|(_, unchanged)| !unchanged), "{asked:?}");
    }
    publish(&mirror, &keepers, 2, std::slice::from_ref(&good), json!([]));

    // Down once more: the copy is from before, and what was seen last stays.
    main.files.lock().unwrap().clear();
    let market = load(&installer)?;
    let why = why_stale(&market);
    for part in ["2 个下载地址都不行", "404", "见过 3", &mirror.base] {
        assert!(why.contains(part), "{part}: {why}");
    }
    assert!(market.signed && market.blocked.is_none());

    // Whoever runs the first website changes a byte: the second still has what was signed.
    publish(&mirror, &keepers, 4, std::slice::from_ref(&good), json!([]));
    let mut altered = mirror.index();
    altered["plugins"][0]["name"] = json!("别的");
    main.put("/marketplace.json", altered.to_string());
    main.put("/trust-roots.json", keepers.roots(1, LATER, &[]));
    let market = load(&installer)?;
    assert!(market.stale.is_none() && market.signed);
    assert_eq!(market.entries[0].name, "好的");
    Ok(())
}

#[test]
fn it_has_to_be_signed_the_first_time_too() -> Result<()> {
    let (main, mirror, keepers) = (Website::open(), Website::open(), Keepers::new());
    let (_, mut evil) = zipped("a.evil", "坏的", "1.0.0", "# evil\n");
    evil["source"] = json!("evil.zip");
    let bare = json!({ "schemaVersion": 3, "sequence": 9, "plugins": [evil] });
    let stranger = Keepers::new();
    main.put("/marketplace.json", bare.to_string());
    publish(
        &mirror,
        &stranger,
        9,
        std::slice::from_ref(&evil),
        json!([]),
    );
    let (official, data) = ([main.address(), mirror.address()], tempdir()?);
    let pinned = [keepers.root.pubkey_hex()];
    let refused = load(&installer(data.path(), &pinned, &official))
        .unwrap_err()
        .to_string();
    for part in ["一直有签名", "信任名单不能用"] {
        assert!(refused.contains(part), "{part}: {refused}");
    }

    // The same file anywhere else is a market like any other.
    let other = installer(data.path(), &pinned, &[]);
    let market = Market::load(&other, &main.address()).map_err(|p| anyhow!("{p}"))?;
    assert!(!market.signed);
    // And seeing it there first does not get it in as ours.
    let ours = load(&installer(data.path(), &pinned, &official))?;
    assert!(ours.blocked.is_some() && ours.stale.is_some());
    Ok(())
}

#[test]
fn it_can_be_removed_and_taken_back() -> Result<()> {
    let (main, keepers, data) = (Website::open(), Keepers::new(), tempdir()?);
    let (_, mut bad) = zipped("a.bad", "坏的", "1.0.0", "# bad\n");
    bad["source"] = json!("bad.zip");
    let digest = bad["digest"].as_str().unwrap().to_owned();
    let withdrawn = json!([{ "id": "a.bad", "versions": ["*"], "digests": [digest],
        "reason": "会往外传", "malicious": true }]);
    publish(&main, &keepers, 1, &[], withdrawn);
    let official = [main.address()];
    let pinned = [keepers.root.pubkey_hex()];
    let installer = installer(data.path(), &pinned, &official);
    let set = |location: &str, present| {
        market::set_added(&installer, location, present).map_err(|p| anyhow!("{p}"))
    };
    load(&installer)?;

    // What it withdrew is stopped here, though nobody added it.
    let (zip, _) = zipped("a.bad", "坏的", "1.0.0", "# bad\n");
    let file = data.path().join("bad.zip");
    std::fs::write(&file, zip)?;
    let refused = installer.stage(file.to_str().unwrap()).unwrap_err();
    assert!(refused.to_string().contains("会往外传"), "{refused}");

    set("https://example.com/marketplace.json", true)?;
    set(&official[0], false)?;
    assert_eq!(added(&installer), ["https://example.com/marketplace.json"]);
    assert!(installer.stage(file.to_str().unwrap()).is_ok());
    // Added twice is there once.
    set(&official[0], true)?;
    set(&official[0], true)?;
    assert_eq!(
        added(&installer),
        [&official[0], "https://example.com/marketplace.json"]
    );
    // Added by hand before it came with the program.
    let by_hand = json!({ "markets": official });
    std::fs::write(
        data.path().join("plugins/markets.json"),
        by_hand.to_string(),
    )?;
    assert_eq!(added(&installer), official);
    Ok(())
}

#[test]
fn what_an_installer_brings_is_what_we_signed_and_follows_our_market() -> Result<()> {
    let (site, keepers, work) = (Website::open(), Keepers::new(), tempdir()?);
    let (official, pinned) = ([site.address()], [keepers.root.pubkey_hex()]);
    let list = |sequence: u64, version: &str| {
        let mut entries = Vec::new();
        for (id, role, key) in [
            ("nexteda.basics", "nexteda-official", &keepers.ours),
            ("jlceda.rules", "jlceda-official", &keepers.vendor),
        ] {
            let (zip, mut entry) = zipped(id, id, version, "# x\n");
            entry["source"] = json!(format!("{id}-{version}.zip"));
            site.put(&format!("/{id}-{version}.zip"), zip);
            keepers.endorse(role, key, &mut entry);
            entries.push(entry);
        }
        publish(&site, &keepers, sequence, &entries, json!([]));
    };
    let builds = |name: &str| {
        let data = tempdir()?;
        let out = work.path().join(name);
        let done = collect(
            &installer(data.path(), &pinned, &official),
            &official[0],
            &out,
        )?;
        anyhow::Ok((out, done))
    };
    list(1, "1.0.0");
    let (first, done) = builds("first")?;
    let ids: Vec<_> = done.iter().map(|s| s.id.as_str()).collect();
    assert_eq!(
        ids,
        ["nexteda.basics"],
        "others are one click away in the market"
    );
    assert!(first.join("packages/nexteda.basics/guide.md").is_file());
    assert!(
        builds("first").is_err(),
        "never into a folder that is there"
    );

    // On somebody's computer: it follows the market, and is still what the installer brought.
    let data = tempdir()?;
    let computer = installer(data.path(), &pinned, &official);
    let record =
        || read_state(&data.path().join("plugins")).unwrap().plugins["nexteda.basics"].clone();
    assert_eq!(seed(&computer, &first)?.installed.len(), 1);
    assert_eq!(record().market.as_ref(), Some(&official[0]));
    list(2, "2.0.0");
    let staged = load(&computer)?
        .stage(&computer, "nexteda.basics")
        .map_err(|p| anyhow!("{p}"))?;
    let digest = staged.inspected.digest.clone();
    computer
        .commit(staged, &digest)
        .map_err(|p| anyhow!("{p}"))?;
    assert!(record().seeded);
    // So a newer installer goes on updating it.
    list(3, "3.0.0");
    assert_eq!(
        seed(&computer, &builds("third")?.0)?.installed[0].version,
        "3.0.0"
    );

    // One package that cannot be had, or a list nobody signed: no installer.
    list(4, "4.0.0");
    site.files
        .lock()
        .unwrap()
        .remove("/nexteda.basics-4.0.0.zip");
    assert!(builds("fourth").is_err());
    let unsigned = json!({ "schemaVersion": 3, "sequence": 5, "plugins": [], "withdrawn": [] });
    site.put("/marketplace.json", unsigned.to_string());
    assert!(builds("fifth").is_err());
    Ok(())
}
