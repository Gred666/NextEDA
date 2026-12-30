use super::*;
use serde_json::{Value, json};

fn plugin(id: &str, auth: Value, origin: Option<&str>) -> LoadedPlugin {
    let manifest = json!({
        "schemaVersion": 1, "id": id, "name": "x", "version": "0.1.0", "kind": "process",
        "license": "MIT", "entry": "main.mjs", "files": ["main.mjs"],
        "permissions": { "filesystem": "none", "network": "allowlist:api.example.com",
                         "externalBinary": ["node"], "siteAuth": auth },
        "signature": { "publisher": "li", "status": "unsigned" },
    });
    LoadedPlugin {
        dir: "x".into(),
        manifest: serde_json::from_value(manifest).unwrap(),
        endorsement: None,
        origin: origin.map(str::to_owned),
    }
}

/// Any plugin's, whoever wrote it: what counts is the one site, and where the plugin came from.
#[test]
fn a_login_is_for_the_site_and_the_source_of_the_plugin() {
    let header = json!({ "ask": ["appId", "secret"],
        "headers": { "X-Id": "{appId}", "X-Secret": "{secret}" } });
    assert_eq!(
        site_login(&plugin("li.stock", Value::Null, Some("folder:/a"))),
        None
    );
    let of = |id: &str, auth: &Value, origin: &str| {
        site_login(&plugin(id, auth.clone(), Some(origin))).unwrap()
    };
    let market = "market:https://m.example/marketplace.json";
    let login = of("li.stock", &header, market);
    assert_eq!(login.site, "api.example.com");
    let said = what_for(&login);
    for part in [
        "li.stock",
        "你在 https://api.example.com 的 appId、secret",
        "插件来自 https://m.example/marketplace.json",
    ] {
        assert!(said.contains(part), "{said}");
    }
    let shipped = site_login(&plugin("li.stock", header.clone(), None)).unwrap();
    assert!(what_for(&shipped).ends_with("插件来自 NextEDA 自带"));
    // Another author's plugin under the same id, or another use of it, is another purpose.
    let query = json!({ "ask": ["key"], "query": { "apiKey": "{key}" } });
    let purposes = std::collections::BTreeSet::from([
        login.purpose(),
        shipped.purpose(),
        of("li.stock", &header, "folder:/a").purpose(),
        of("li.stock", &query, "folder:/a").purpose(),
        of("li.other", &header, "folder:/a").purpose(),
        of("nexteda.x", &header, "folder:/a").purpose(),
    ]);
    assert_eq!(purposes.len(), 6);
}

/// Only the program in the host's own directory will do, and it runs there, for the host's data
/// directory.
#[test]
fn the_helper_is_the_program_next_to_the_host() {
    let dir = tempfile::tempdir().unwrap();
    let (bin, data) = (dir.path().join("bin"), dir.path().join("data"));
    std::fs::create_dir(&bin).unwrap();
    let error = helper_in(&bin, &data).unwrap_err().to_string();
    assert!(error.contains("is missing"), "{error}");

    let exe = bin.join(format!("nexteda-cred{}", std::env::consts::EXE_SUFFIX));
    std::fs::write(&exe, "").unwrap();
    let command = helper_in(&bin, &data).unwrap();
    assert_eq!(command.get_program(), exe.as_os_str());
    assert_eq!(command.get_current_dir(), Some(bin.as_path()));
    assert_eq!(
        command.get_envs().collect::<Vec<_>>(),
        [(
            std::ffi::OsStr::new("NEXTEDA_DATA_DIR"),
            Some(data.as_os_str())
        )]
    );
}
