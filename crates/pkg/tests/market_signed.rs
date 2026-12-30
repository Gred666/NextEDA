//! A signed market on a plain website (#579): whoever controls the website, but not the keys, can
//! neither change what is listed nor drop the signature, and a revoked key counts for nothing.

use anyhow::{Context, Result, anyhow};
use nexteda_crypto_ed25519::Ed25519Signer;
use nexteda_host::user_plugins::{PluginProblem, inspect_plugin, load_user_plugins, read_state};
use nexteda_pkg::endorsement::{sign_endorsement, sign_trust_roots};
use nexteda_pkg::market::{self, Market, sign_index};
use nexteda_pkg::plugin_install::Installer;
use nexteda_pkg::plugin_manager::PluginManager;
use nexteda_plugin_sdk::endorsement::{EndorsementClaim, EndorsementTier};
use rmcp::ServiceExt;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs;
use std::io::{BufRead, BufReader, Cursor, Write};
use std::net::TcpListener;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tempfile::tempdir;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt};

const LATER: &str = "2099-01-01T00:00:00Z";

/// Files by path; each answers with its length and first bytes' hash as `ETag`.
type Files = Arc<Mutex<BTreeMap<String, Vec<u8>>>>;

/// The paths asked for, and whether the answer was "not modified".
type Asked = Arc<Mutex<Vec<(String, bool)>>>;

/// A website anyone could rent: it serves files and signs nothing.
struct Website {
    base: String,
    files: Files,
    asked: Asked,
}

impl Website {
    fn open() -> Website {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let (files, asked) = (Files::default(), Asked::default());
        let (served, seen) = (files.clone(), asked.clone());
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let mut lines = BufReader::new(stream.try_clone().unwrap()).lines();
                let request = lines.next().unwrap().unwrap();
                let path = request.split(' ').nth(1).unwrap().to_owned();
                let known = lines
                    .map_while(|l| l.ok().filter(|l| !l.is_empty()))
                    .filter_map(|l| {
                        l.split_once(": ")
                            .map(|(k, v)| (k.to_owned(), v.to_owned()))
                    })
                    .find(|(k, _)| k.eq_ignore_ascii_case("if-none-match"))
                    .map(|(_, tag)| tag);
                let body = served.lock().unwrap().get(&path).cloned();
                let tag = body
                    .as_ref()
                    .map(|b| format!("\"{}\"", nexteda_plugin_sdk::hex_sha256(b)));
                let same = tag.is_some() && known == tag;
                let status = match (&body, same) {
                    (_, true) => "304 Not Modified",
                    (Some(_), _) => "200 OK",
                    (None, _) => "404 Not Found",
                };
                seen.lock().unwrap().push((path, same));
                let body = body.filter(|_| !same).unwrap_or_default();
                let tag = tag.unwrap_or("\"\"".to_owned());
                let head = format!(
                    "HTTP/1.1 {status}\r\nConnection: close\r\nETag: {tag}\r\nContent-Length: {}\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(head.as_bytes());
                let _ = stream.write_all(&body);
            }
        });
        Website { base, files, asked }
    }

    fn put(&self, path: &str, body: impl Into<Vec<u8>>) {
        self.files
            .lock()
            .unwrap()
            .insert(path.to_owned(), body.into());
    }

    fn index(&self) -> Value {
        serde_json::from_slice(&self.files.lock().unwrap()["/marketplace.json"]).unwrap()
    }

    fn address(&self) -> String {
        format!("{}/marketplace.json", self.base)
    }
}

/// The people behind an honest market, and the keys they hold.
struct Keepers {
    root: Ed25519Signer,
    index: Ed25519Signer,
    vendor: Ed25519Signer,
    auditor: Ed25519Signer,
}

impl Keepers {
    fn new() -> Keepers {
        let key = || Ed25519Signer::generate().unwrap().0;
        Keepers {
            root: key(),
            index: key(),
            vendor: key(),
            auditor: key(),
        }
    }

    /// Trust roots number `version`, valid until `expires`, with these keys revoked.
    fn roots(&self, version: u64, expires: &str, revoked: &[&Ed25519Signer]) -> Vec<u8> {
        let body = json!({
            "schemaVersion": 1, "version": version, "expires": expires,
            "indexPubkeys": [self.index.pubkey_hex()],
            "revokedPubkeys": revoked.iter().map(|k| k.pubkey_hex()).collect::<Vec<_>>(),
            "delegations": [
                { "role": "jlceda-official", "badge": "嘉立创官方", "tier": "verified-vendor",
                  "idPrefixes": ["jlceda."], "pubkeys": [self.vendor.pubkey_hex()] },
                { "role": "community-audit", "badge": "社区已审", "tier": "audited",
                  "idPrefixes": ["*"], "countersignOnly": true,
                  "pubkeys": [self.auditor.pubkey_hex()] }
            ]
        });
        let signed = sign_trust_roots(serde_json::from_value(body).unwrap(), &self.root).unwrap();
        serde_json::to_vec(&signed).unwrap()
    }

    fn endorse(&self, role: &str, key: &Ed25519Signer, entry: &mut Value) {
        let text = |field: &str| entry[field].as_str().unwrap().to_owned();
        let claim = EndorsementClaim {
            id: text("id"),
            version: text("version"),
            digest: text("digest"),
            role: role.to_owned(),
            published: None,
        };
        entry["endorsement"] = json!(sign_endorsement(claim, key).unwrap());
    }

    /// Put `entries` on the website as file number `sequence` (2 or more: signing adds one).
    fn publish(&self, site: &Website, sequence: u64, entries: &[Value]) {
        self.publish_until(site, sequence, LATER, entries, json!([]));
    }

    fn publish_until(
        &self,
        site: &Website,
        sequence: u64,
        expires: &str,
        entries: &[Value],
        withdrawn: Value,
    ) {
        let draft = json!({ "schemaVersion": 3, "sequence": sequence - 1, "plugins": entries,
            "withdrawn": withdrawn });
        let (_, text) = sign_index(draft.to_string().as_bytes(), &self.index, expires).unwrap();
        site.put("/marketplace.json", text);
    }
}

/// A zipped pack on the website at `path`, and how a market lists it.
fn pack(site: &Website, path: &str, id: &str, name: &str, text: &str) -> Value {
    let dir = tempdir().unwrap();
    let manifest = json!({
        "schemaVersion": 1, "id": id, "name": name, "version": "1.0.0", "kind": "pack",
        "license": "MIT", "files": ["guide.md"], "description": "参考资料",
        "permissions": { "filesystem": "none", "network": "none" },
        "signature": { "publisher": "someone", "status": "unsigned" }
    })
    .to_string();
    fs::write(dir.path().join("guide.md"), text).unwrap();
    fs::write(dir.path().join("nexteda-plugin.json"), &manifest).unwrap();
    let found = inspect_plugin(dir.path()).unwrap();
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for (file, body) in [
        ("nexteda-plugin.json", manifest.as_str()),
        ("guide.md", text),
    ] {
        zip.start_file(file, zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(body.as_bytes()).unwrap();
    }
    site.put(path, zip.finish().unwrap().into_inner());
    json!({ "id": id, "name": name, "version": "1.0.0", "digest": found.digest,
        "permissions": found.manifest.permissions, "source": &path[1..] })
}

fn installer<'a>(data: &'a Path, roots: &'a [&'a str]) -> Installer<'a> {
    Installer {
        data_dir: data,
        builtins: &[],
        cancelled: &|| false,
        allow_local_git: true,
        pinned_roots: roots,
    }
}

type Refused = Box<PluginProblem>;

fn load(installer: &Installer, location: &str) -> Result<Market> {
    Market::load(installer, location).map_err(|p: Refused| anyhow!("{p}"))
}

fn why_stale(market: &Market) -> String {
    let stale = market.stale.as_ref().expect("what was served is refused");
    stale.problem.to_string()
}

fn ids(market: &Market) -> Vec<&str> {
    market.entries.iter().map(|e| e.id.as_str()).collect()
}

#[test]
fn a_signed_web_market_is_fetched_once_and_installs_from_a_mirror() -> Result<()> {
    let (site, keepers, data) = (Website::open(), Keepers::new(), tempdir()?);
    let mut entry = pack(
        &site,
        "/a/parts.zip",
        "jlceda.parts",
        "选型参考",
        "# parts\n",
    );
    pack(
        &site,
        "/bad/parts.zip",
        "jlceda.parts",
        "选型参考",
        "# not the same\n",
    );
    keepers.endorse("jlceda-official", &keepers.vendor, &mut entry);
    entry["source"] = json!(format!("{}/gone/parts.zip", site.base));
    entry["mirrors"] = json!(["bad/parts.zip", "a/parts.zip"]);
    site.put("/trust-roots.json", keepers.roots(1, LATER, &[]));
    keepers.publish(&site, 2, &[entry]);
    let pinned = [keepers.root.pubkey_hex()];
    let installer = installer(data.path(), &pinned);

    let market = load(&installer, &site.address())?;
    assert!(market.signed && market.stale.is_none() && market.blocked.is_none());
    let again = load(&installer, &site.address())?;
    assert!(again.signed && again.stale.is_none());
    let asked = site.asked.lock().unwrap().clone();
    let index: Vec<bool> = asked
        .iter()
        .filter_map(|(path, same)| (path == "/marketplace.json").then_some(*same))
        .collect();
    assert_eq!(index, [false, true], "the second time nothing had changed");

    let staged = again
        .stage(&installer, "jlceda.parts")
        .map_err(|p| anyhow!("{p}"))?;
    let digest = staged.inspected.digest.clone();
    installer
        .commit(staged, &digest)
        .map_err(|p| anyhow!("{p}"))?;
    let state = read_state(&data.path().join("plugins")).unwrap();
    let record = &state.plugins["jlceda.parts"];
    assert_eq!(record.endorsement.as_ref().unwrap().claim.digest, digest);
    assert_eq!(load_user_plugins(data.path(), &[]).0.len(), 1);

    site.files.lock().unwrap().remove("/a/parts.zip");
    let refused = again
        .stage(&installer, "jlceda.parts")
        .unwrap_err()
        .to_string();
    for part in ["3 个下载地址都不行", "404", "不一样"] {
        assert!(refused.contains(part), "{part}: {refused}");
    }
    Ok(())
}

#[test]
fn a_market_once_signed_is_never_taken_without_its_signature() -> Result<()> {
    let (site, keepers, data) = (Website::open(), Keepers::new(), tempdir()?);
    let good = pack(&site, "/good.zip", "a.good", "好的", "# good\n");
    let evil = pack(&site, "/evil.zip", "a.evil", "坏的", "# evil\n");
    site.put("/trust-roots.json", keepers.roots(1, LATER, &[]));
    keepers.publish(&site, 2, &[good]);
    let pinned = [keepers.root.pubkey_hex()];
    let installer = installer(data.path(), &pinned);
    assert!(load(&installer, &site.address())?.signed);

    // Whoever took over the website has no key, so they leave the signature out.
    for (version, fields) in [(2, json!({})), (3, json!({ "expires": LATER }))] {
        let mut stripped = json!({ "schemaVersion": version, "sequence": 9, "plugins": [evil] });
        for (key, value) in fields.as_object().unwrap() {
            stripped[key] = value.clone();
        }
        site.put("/marketplace.json", stripped.to_string());
        // Twice: a refused file must not become the one the next is compared with.
        for _ in 0..2 {
            let market = load(&installer, &site.address())?;
            assert!(
                why_stale(&market).contains("一直有签名"),
                "{}",
                why_stale(&market)
            );
            assert_eq!(ids(&market), ["a.good"], "what was signed is still shown");
            assert!(market.signed && market.stage(&installer, "a.evil").is_err());
        }
    }
    Ok(())
}

#[test]
fn an_altered_or_untrusted_signature_is_refused() -> Result<()> {
    let (site, keepers) = (Website::open(), Keepers::new());
    let good = pack(&site, "/good.zip", "a.good", "好的", "# good\n");
    let evil = pack(&site, "/evil.zip", "a.evil", "坏的", "# evil\n");
    let roots = keepers.roots(1, LATER, &[]);
    keepers.publish(&site, 2, std::slice::from_ref(&good));
    let signed = site.index();
    let pinned = [keepers.root.pubkey_hex()];

    let with = |change: &dyn Fn(&mut Value)| {
        let mut index = signed.clone();
        change(&mut index);
        index
    };
    // Someone with keys of their own, who signs everything the right way.
    let stranger = Keepers::new();
    stranger.publish(&site, 2, std::slice::from_ref(&evil));
    let by_stranger = site.index();
    let other_sig = by_stranger["sig"].clone();
    for (what, index, roots, said) in [
        (
            "another plugin",
            with(&|i| i["plugins"] = json!([evil])),
            &roots,
            "签名不对",
        ),
        (
            "another date",
            with(&|i| i["expires"] = json!("2098-01-01T00:00:00Z")),
            &roots,
            "签名不对",
        ),
        (
            "another number",
            with(&|i| i["sequence"] = json!(7)),
            &roots,
            "签名不对",
        ),
        (
            "another signature",
            with(&|i| i["sig"] = other_sig.clone()),
            &roots,
            "签名不对",
        ),
        (
            "half a signature",
            with(&|i| i["sig"] = Value::Null),
            &roots,
            "pubkey 和 sig",
        ),
        (
            "no end date",
            with(&|i| i["expires"] = Value::Null),
            &roots,
            "expires",
        ),
        ("a stranger's index", by_stranger, &roots, "签名不对"),
        (
            "a stranger's roots",
            signed.clone(),
            &stranger.roots(1, LATER, &[]),
            "信任名单不能用",
        ),
        (
            "expired roots",
            signed.clone(),
            &keepers.roots(1, "2026-01-01T00:00:00Z", &[]),
            "名单过期",
        ),
        (
            "a revoked signer",
            signed.clone(),
            &keepers.roots(2, LATER, &[&keepers.index]),
            "签名不对",
        ),
    ] {
        site.put("/marketplace.json", index.to_string());
        site.put("/trust-roots.json", roots.clone());
        let data = tempdir()?;
        let refused = load(&installer(data.path(), &pinned), &site.address());
        let refused = refused.err().with_context(|| what.to_owned())?.to_string();
        assert!(refused.contains(said), "{what}: {refused}");
        assert!(
            !data.path().join("plugins/market-seen.json").exists(),
            "{what}"
        );
    }

    // The same file with its own signature and roots is fine.
    site.put("/marketplace.json", signed.to_string());
    site.put("/trust-roots.json", roots);
    let data = tempdir()?;
    assert!(load(&installer(data.path(), &pinned), &site.address())?.signed);
    Ok(())
}

#[test]
fn a_revoked_publisher_loses_the_badge_everywhere_and_the_market_goes_on() -> Result<()> {
    let (site, keepers, data) = (Website::open(), Keepers::new(), tempdir()?);
    let mut parts = pack(&site, "/parts.zip", "jlceda.parts", "选型参考", "# parts\n");
    let other = pack(&site, "/other.zip", "a.other", "别的", "# other\n");
    keepers.endorse("jlceda-official", &keepers.vendor, &mut parts);
    let old_roots = keepers.roots(1, LATER, &[]);
    site.put("/trust-roots.json", old_roots.clone());
    keepers.publish(&site, 2, &[parts.clone(), other.clone()]);
    let pinned = [keepers.root.pubkey_hex()];
    let installer = installer(data.path(), &pinned);
    let badge = |market: &Market| market.endorsement("jlceda.parts").badge;
    let market = load(&installer, &site.address())?;
    assert_eq!(badge(&market), "嘉立创官方");

    // Only the roots change; the index is still "not modified".
    site.put(
        "/trust-roots.json",
        keepers.roots(2, LATER, &[&keepers.vendor]),
    );
    let market = load(&installer, &site.address())?;
    assert!(
        market.signed && market.stale.is_none(),
        "the rest of the market is fine"
    );
    assert_eq!(
        market.endorsement("jlceda.parts").tier,
        EndorsementTier::Unverified
    );
    let why = market.endorsement_problem("jlceda.parts").unwrap();
    assert!(why.contains("revoked"), "{why}");
    let staged = market
        .stage(&installer, "jlceda.parts")
        .map_err(|p| anyhow!("{p}"))?;
    assert!(
        staged.endorsement.is_none(),
        "it can be installed, by nobody in particular"
    );

    // Withdrawals still arrive though that endorsement no longer holds.
    let taken = json!([{ "id": "a.other", "versions": ["*"], "reason": "引脚表是错的" }]);
    keepers.publish_until(&site, 3, LATER, &[parts.clone(), other.clone()], taken);
    let market = load(&installer, &site.address())?;
    assert!(market.stale.is_none() && market.stage(&installer, "a.other").is_err());

    // With the website gone, the kept copy is judged by what is known now, not then.
    let gone = site
        .files
        .lock()
        .unwrap()
        .remove("/marketplace.json")
        .unwrap();
    let market = load(&installer, &site.address())?;
    assert!(market.stale.is_some() && market.signed);
    assert_eq!(
        market.endorsement("jlceda.parts").tier,
        EndorsementTier::Unverified
    );
    site.put("/marketplace.json", gone);

    // The thief opens a market of their own with the roots from before: seen here is seen there.
    let theirs = Website::open();
    let mut fake = pack(
        &theirs,
        "/fake.zip",
        "jlceda.fake",
        "嘉立创工具",
        "# fake\n",
    );
    keepers.endorse("jlceda-official", &keepers.vendor, &mut fake);
    theirs.put("/trust-roots.json", old_roots);
    let index = json!({ "schemaVersion": 3, "sequence": 1, "plugins": [fake] });
    theirs.put("/marketplace.json", index.to_string());
    let market = load(&installer, &theirs.address())?;
    assert_eq!(
        market.endorsement("jlceda.fake").tier,
        EndorsementTier::Unverified
    );

    // Nor does removing the market and adding it again bring the old roots back.
    for present in [true, false, true] {
        market::set_added(&installer, &site.address(), present).map_err(|p| anyhow!("{p}"))?;
    }
    site.put("/trust-roots.json", keepers.roots(1, LATER, &[]));
    let market = load(&installer, &site.address())?;
    assert_eq!(
        market.endorsement("jlceda.parts").tier,
        EndorsementTier::Unverified
    );
    Ok(())
}

#[test]
fn nothing_is_installed_from_a_copy_whose_signing_key_was_revoked() -> Result<()> {
    let (site, mut keepers, data) = (Website::open(), Keepers::new(), tempdir()?);
    let good = pack(&site, "/good.zip", "a.good", "好的", "# good\n");
    let evil = pack(&site, "/evil.zip", "a.evil", "坏的", "# evil\n");
    site.put("/trust-roots.json", keepers.roots(1, LATER, &[]));
    // The key was stolen: this file is signed, and its number leaves no room above it.
    keepers.publish(&site, u64::MAX - 1, &[evil]);
    let root = keepers.root.pubkey_hex().to_owned();
    let pinned = [root.as_str()];
    let installer = installer(data.path(), &pinned);
    let market = load(&installer, &site.address())?;
    assert!(market.signed && market.stage(&installer, "a.evil").is_ok());

    let stolen = std::mem::replace(&mut keepers.index, Ed25519Signer::generate()?.0);
    site.put("/trust-roots.json", keepers.roots(2, LATER, &[&stolen]));
    let market = load(&installer, &site.address())?;
    assert!(!market.signed && market.blocked.is_some());
    let refused = market.stage(&installer, "a.evil").unwrap_err().to_string();
    assert!(refused.contains("签名不对"), "{refused}");

    // The keepers start over with a new key, and are not held to the thief's number.
    keepers.publish(&site, 2, &[good]);
    let market = load(&installer, &site.address())?;
    assert!(market.signed && market.stale.is_none() && market.blocked.is_none());
    assert_eq!(ids(&market), ["a.good"]);
    Ok(())
}

#[test]
fn an_expired_copy_is_shown_but_not_installed_from() -> Result<()> {
    let (site, keepers, data) = (Website::open(), Keepers::new(), tempdir()?);
    let good = pack(&site, "/good.zip", "a.good", "好的", "# good\n");
    site.put("/trust-roots.json", keepers.roots(1, LATER, &[]));
    let soon = jiff::Timestamp::from_millisecond(market::now_ms() + 1500)?.to_string();
    keepers.publish_until(&site, 2, &soon, &[good], json!([]));
    let pinned = [keepers.root.pubkey_hex()];
    let installer = installer(data.path(), &pinned);
    assert!(load(&installer, &site.address())?.signed);

    // The website goes on serving the same file, as if nothing had been published since.
    std::thread::sleep(Duration::from_millis(1600));
    let market = load(&installer, &site.address())?;
    assert!(
        why_stale(&market).contains("过期"),
        "{}",
        why_stale(&market)
    );
    assert_eq!(ids(&market), ["a.good"]);
    assert!(!market.signed);
    let refused = market.stage(&installer, "a.good").unwrap_err().to_string();
    assert!(refused.contains("过期"), "{refused}");
    // Somebody meeting it for the first time gets nothing.
    let fresh = tempdir()?;
    assert!(load(&self::installer(fresh.path(), &pinned), &site.address()).is_err());
    Ok(())
}

#[test]
fn a_program_without_root_keys_calls_nothing_signed() -> Result<()> {
    let (site, keepers, data) = (Website::open(), Keepers::new(), tempdir()?);
    let mut parts = pack(&site, "/parts.zip", "jlceda.parts", "选型参考", "# parts\n");
    keepers.endorse("jlceda-official", &keepers.vendor, &mut parts);
    site.put("/trust-roots.json", keepers.roots(1, LATER, &[]));
    keepers.publish(&site, 2, &[parts]);
    let installer = installer(data.path(), &[]);
    let market = load(&installer, &site.address())?;
    assert!(!market.signed && market.blocked.is_none());
    assert_eq!(
        market.endorsement("jlceda.parts").tier,
        EndorsementTier::Unverified
    );
    let staged = market
        .stage(&installer, "jlceda.parts")
        .map_err(|p| anyhow!("{p}"))?;
    assert!(staged.endorsement.is_none());
    Ok(())
}

/// Speaks to the manager as the application does, and says yes to every card.
struct App {
    reader: tokio::io::BufReader<tokio::io::ReadHalf<tokio::io::DuplexStream>>,
    writer: tokio::io::WriteHalf<tokio::io::DuplexStream>,
    next_id: u64,
    cards: Vec<(String, Value)>,
}

impl App {
    async fn start(manager: PluginManager) -> Result<App> {
        let (here, there) = tokio::io::duplex(64 * 1024);
        tokio::spawn(async move {
            let service = manager.serve(there).await.unwrap();
            let _ = service.waiting().await;
        });
        let (reader, writer) = tokio::io::split(here);
        let reader = tokio::io::BufReader::new(reader);
        let mut app = App {
            reader,
            writer,
            next_id: 0,
            cards: Vec::new(),
        };
        app.request(
            "initialize",
            json!({ "protocolVersion": "2025-11-25",
                "capabilities": { "elicitation": { "form": {} } },
                "clientInfo": { "name": "test", "version": "0" } }),
        )
        .await?;
        app.send(json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }))
            .await?;
        Ok(app)
    }

    async fn send(&mut self, message: Value) -> Result<()> {
        self.writer
            .write_all(format!("{message}\n").as_bytes())
            .await?;
        Ok(self.writer.flush().await?)
    }

    async fn request(&mut self, method: &str, params: Value) -> Result<Value> {
        self.next_id += 1;
        let id = self.next_id;
        self.send(json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }))
            .await?;
        loop {
            let mut line = String::new();
            anyhow::ensure!(self.reader.read_line(&mut line).await? > 0, "closed");
            let message: Value = serde_json::from_str(&line)?;
            if message["method"] == "elicitation/create" {
                let asked = &message["params"];
                let text = asked["message"].as_str().unwrap_or_default().to_owned();
                self.cards
                    .push((text, asked["_meta"]["io.nexteda/card"].clone()));
                let yes = json!({ "action": "accept", "content": { "approve": true } });
                self.send(json!({ "jsonrpc": "2.0", "id": message["id"], "result": yes }))
                    .await?;
            } else if message["id"] == id {
                return Ok(message["result"].clone());
            }
        }
    }

    async fn call(&mut self, tool: &str, args: Value) -> Result<Value> {
        let call = json!({ "name": tool, "arguments": args });
        Ok(self.request("tools/call", call).await?["structuredContent"].clone())
    }
}

#[tokio::test]
async fn cards_and_lists_say_who_vouches_and_who_only_looks_the_part() -> Result<()> {
    let (site, keepers, data) = (Website::open(), Keepers::new(), tempdir()?);
    let mut own = pack(
        &site,
        "/own.zip",
        "jlceda.bom",
        "嘉立创 BOM 规则",
        "# bom\n",
    );
    let mut audited = pack(&site, "/audited.zip", "a.audited", "审过的", "# audited\n");
    let mut looks = pack(&site, "/looks.zip", "a.looks", "嘉立创小技巧", "# tip\n");
    keepers.endorse("jlceda-official", &keepers.vendor, &mut own);
    keepers.endorse("community-audit", &keepers.auditor, &mut audited);
    // The auditor's word for another plugin, pasted onto this one.
    looks["endorsement"] = audited["endorsement"].clone();
    site.put("/trust-roots.json", keepers.roots(1, LATER, &[]));
    keepers.publish(&site, 2, &[own, audited, looks]);

    let pinned: &'static [&'static str] =
        Box::leak(Box::new([&*keepers.root.pubkey_hex().to_owned().leak()]));
    let manager = PluginManager::new(None, data.path().to_owned(), Duration::from_secs(30))?;
    let mut app = App::start(manager.for_tests(pinned)).await?;
    let market = site.address();
    let added = app
        .call("market_add", json!({ "location": market }))
        .await?;
    assert_eq!(added["status"], "added");
    let (text, card) = app.cards.pop().unwrap();
    assert!(
        text.contains("签名核对过") && card["signed"] == true,
        "{text}"
    );
    assert_eq!(
        card["reviewed"], false,
        "a signed list is not a reviewed one"
    );

    let listed = app.call("market_list", json!({})).await?;
    let listed = &listed["markets"][0];
    assert_eq!(
        (&listed["signed"], &listed["blocked"]),
        (&json!(true), &Value::Null)
    );
    let rows = &listed["plugins"];
    assert_eq!(rows[0]["endorsement"]["badge"], "嘉立创官方");
    assert_eq!(rows[0]["endorsementProblem"], Value::Null);
    assert_eq!(rows[2]["endorsement"]["tier"], "unverified");
    assert!(rows[2]["endorsementProblem"].is_string());

    for (id, says, never, reviewed, brands) in [
        (
            "jlceda.bom",
            "嘉立创官方出的",
            "没有人审过",
            false,
            json!([]),
        ),
        ("a.audited", "社区已审", "没有人审过", true, json!([])),
        (
            "a.looks",
            "没有人审过",
            "签名核对过",
            false,
            json!(["嘉立创"]),
        ),
    ] {
        let args = json!({ "market": market, "id": id });
        assert_eq!(
            app.call("plugin_install", args).await?["status"],
            "installed"
        );
        let (text, card) = app.cards.pop().unwrap();
        assert!(text.contains(says) && !text.contains(never), "{id}: {text}");
        assert_eq!(
            (&card["reviewed"], &card["brands"]),
            (&json!(reviewed), &brands),
            "{id}"
        );
    }

    let badges = async |app: &mut App| -> Result<Vec<Value>> {
        let listed = app.call("plugin_list", json!({})).await?;
        let rows = listed["plugins"].as_array().unwrap().iter();
        Ok(rows.map(|row| row["endorsement"]["tier"].clone()).collect())
    };
    // By id: a.audited, a.looks, jlceda.bom.
    let installed = badges(&mut app).await?;
    assert_eq!(installed, ["audited", "unverified", "verified-vendor"]);
    site.put(
        "/trust-roots.json",
        keepers.roots(2, LATER, &[&keepers.vendor]),
    );
    app.call("market_list", json!({})).await?;
    let installed = badges(&mut app).await?;
    assert_eq!(
        installed,
        ["audited", "unverified", "unverified"],
        "revoked since"
    );
    Ok(())
}
