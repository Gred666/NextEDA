use super::*;

fn manifest(id: &str, entry: &str, wanted: &[&str]) -> PluginManifest {
    serde_json::from_value(json!({
        "schemaVersion": 1, "id": id, "name": "x", "version": "0.1.0", "kind": "process",
        "license": "Apache-2.0", "entry": entry, "files": [], "contentSha256": "",
        "permissions": { "filesystem": "none", "network": "allowlist:open.jlcpcb.com",
                         "credentials": wanted, "externalBinary": [] },
        "signature": { "publisher": "official", "status": "unsigned-local" },
    }))
    .unwrap()
}

#[test]
fn only_the_known_plugin_and_executable_get_the_key() {
    let ours = |id, entry, wanted: &[&str]| credential_for(&manifest(id, entry, wanted));
    let id = "nexteda.supply-jlcpcb";
    let entry = "nexteda-supply-jlcpcb";
    assert_eq!(
        ours(id, entry, &[JLCPCB_OPENAPI]).unwrap(),
        Some(JLCPCB_OPENAPI)
    );
    assert_eq!(ours("third.party", "x", &[]).unwrap(), None);
    // Another id, a script or another executable under our id, another or a second credential.
    assert!(ours("third.party", entry, &[JLCPCB_OPENAPI]).is_err());
    assert!(ours(id, "server.mjs", &[JLCPCB_OPENAPI]).is_err());
    assert!(ours(id, "nexteda-datasheet", &[JLCPCB_OPENAPI]).is_err());
    assert!(ours(id, entry, &["model-api-key"]).is_err());
    assert!(ours(id, entry, &[JLCPCB_OPENAPI, JLCPCB_OPENAPI]).is_err());
}

/// Any plugin's, whoever wrote it: what counts is the one site, and where the plugin came from.
#[test]
fn a_login_is_for_the_site_and_the_source_of_the_plugin() {
    let plugin = |id: &str, auth: Value, origin: &str| {
        let mut manifest = manifest(id, "main.mjs", &[]);
        manifest.permissions.network = "allowlist:api.example.com".into();
        manifest.permissions.site_auth = serde_json::from_value(auth).unwrap();
        LoadedPlugin {
            dir: "x".into(),
            manifest,
            endorsement: None,
            origin: Some(origin.into()),
        }
    };
    let header = json!({ "ask": ["appId", "secret"],
        "headers": { "X-Id": "{appId}", "X-Secret": "{secret}" } });
    assert_eq!(
        site_login(&plugin("li.stock", Value::Null, "folder:/a")),
        None
    );
    let of = |id: &str, auth: &Value, origin: &str| {
        site_login(&plugin(id, auth.clone(), origin)).unwrap()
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
    // Another author's plugin under the same id, or another use of it, is another purpose.
    let query = json!({ "ask": ["key"], "query": { "apiKey": "{key}" } });
    let purposes = std::collections::BTreeSet::from([
        login.purpose(),
        of("li.stock", &header, "folder:/a").purpose(),
        of("li.stock", &query, "folder:/a").purpose(),
        of("li.other", &header, "folder:/a").purpose(),
        of("nexteda.x", &header, "folder:/a").purpose(),
    ]);
    assert_eq!(purposes.len(), 5);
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

#[test]
fn an_answer_is_read_and_never_quoted_when_it_is_bad() {
    let ok = std::process::ExitStatus::default();
    let answer = |status, stdout: &str| {
        read_answer(&Output {
            status,
            stdout: stdout.into(),
            stderr: b"no store here".into(),
        })
    };
    let live = |secret: &str| {
        json!({ "mode": "live", "appId": "a", "accessKey": "b", "secretKey": secret }).to_string()
    };
    for (stdout, mode) in [
        (live("leaky-value"), "live"),
        (json!({ "mode": "sample" }).to_string(), "sample"),
        (
            json!({ "mode": "none", "reason": "no key" }).to_string(),
            "none",
        ),
    ] {
        let meta = answer(ok, &stdout).ok().unwrap().meta();
        assert_eq!(meta, serde_json::from_str::<Value>(&stdout).unwrap());
        assert_eq!(meta["mode"], mode);
    }

    #[cfg(windows)]
    let failed: std::process::ExitStatus = std::os::windows::process::ExitStatusExt::from_raw(1);
    #[cfg(unix)]
    let failed: std::process::ExitStatus = std::os::unix::process::ExitStatusExt::from_raw(1 << 8);
    for (status, stdout) in [
        (failed, live("leaky-value")),
        (ok, live("leaky-value has a space")),
        (ok, live("leaky-value").replace("\"}", "")),
        (ok, String::new()),
    ] {
        let error = format!("{:#}", answer(status, &stdout).err().unwrap());
        assert!(!error.contains("leaky"), "{error}");
        assert_eq!(error.contains("no store here"), !status.success());
    }
}
