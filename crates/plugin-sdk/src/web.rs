//! The web for plugins (#545, #579, `docs/用户插件.md` 第十三节). A plugin's own process stays
//! offline. During a tool call it may ask the host, on the connection they already have, to get a
//! page from one of the sites its manifest names, or to send something to an address written there.
//! The host passes that on to `nexteda-pkg web-call`, one process per call, which does it; the
//! lines between those two are here as well.

use crate::site_auth::SiteLogin;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The request a plugin sends the host: `{ "call": <token>, "url": "https://…" }`, and to send
/// something `method`, `body` and `contentType` (JSON unless it says otherwise). Answered with
/// `{ status, url, contentType, body }`, or `bodyBase64` for an answer that is not UTF-8.
pub const HTTP_METHOD: &str = "io.nexteda/http";
/// The `_meta` key of a tool call that carries its token, `{ "call": <token> }`.
pub const NETWORK_META_KEY: &str = "io.nexteda/network";

/// More than a person reads on a card.
const MAX_SITES: usize = 5;

/// Last labels of names that never belong to a public website: the IANA special-use names
/// `localhost`, `local`, `test` and `arpa` (`home.arpa`, RFC 8375); `internal` (ICANN Board
/// 2024.07.29.06) and `corp`, `home`, `mail` (2018.02.04.12), never to be delegated; and `lan`,
/// which home routers use. They are refused by name because a fake-IP proxy resolves every name
/// into the same reserved range, where the address check sees nothing.
const PRIVATE_SUFFIXES: [&str; 9] = [
    "localhost",
    "local",
    "internal",
    "lan",
    "home",
    "corp",
    "mail",
    "arpa",
    "test",
];

/// A host name without a dot, or under a private suffix.
pub fn is_private_name(name: &str) -> bool {
    let name = name.trim_end_matches('.');
    match name.rsplit_once('.') {
        None => true,
        Some((_, last)) => PRIVATE_SUFFIXES.contains(&last),
    }
}

/// The sites a manifest's `network` names: whole names, so that the card says all of it. The error
/// says how to write them.
pub fn allowed_sites(network: &str) -> Result<Vec<String>, &'static str> {
    if network == "none" {
        return Ok(Vec::new());
    }
    let Some(list) = network.strip_prefix("allowlist:") else {
        return Err("写 \"none\"，或 \"allowlist:\" 加域名");
    };
    let sites: Vec<String> = list.split(',').map(str::to_owned).collect();
    if sites.len() > MAX_SITES {
        return Err("最多 5 个域名");
    }
    for (i, site) in sites.iter().enumerate() {
        if sites[..i].contains(site) {
            return Err("域名写重了");
        }
        if !is_public_name(site) {
            return Err(
                "每个域名写全，如 api.example.com：小写，不带 https://、端口、路径、* 和空格，不能是 IP 或内网名字",
            );
        }
    }
    Ok(sites)
}

fn is_public_name(name: &str) -> bool {
    let label = |label: &str| {
        (1..=63).contains(&label.len())
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    };
    name.len() <= 253
        && name.split('.').all(label)
        // No public top-level name is a number, and an address is all numbers.
        && !name
            .rsplit('.')
            .next()
            .is_some_and(|last| last.starts_with(|c: char| c.is_ascii_digit()))
        && !is_private_name(name)
}

/// More than a person reads on a card.
const MAX_SUBMITS: usize = 5;
const SUBMIT_METHODS: [&str; 4] = ["POST", "PUT", "PATCH", "DELETE"];

/// What is wrong with a manifest's `submit`: where, on its one site, a plugin may send something
/// to, each as `POST /v1/path`. Written out whole, so that the card says all of it.
pub fn submit_problem(submit: &[String]) -> Option<&'static str> {
    if submit.len() > MAX_SUBMITS {
        return Some("最多 5 个提交地址");
    }
    let whole = |entry: &String| {
        entry.len() <= 256
            && entry.split_once(' ').is_some_and(|(method, path)| {
                SUBMIT_METHODS.contains(&method)
                    && path.starts_with('/')
                    && !path.contains("//")
                    && !path.split('/').any(|part| part == "." || part == "..")
                    && path
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"/-_.~:".contains(&b))
            })
    };
    if !submit.iter().all(whole) {
        return Some(
            "每个写成 \"POST /v1/路径\"：方法是 POST、PUT、PATCH 或 DELETE，路径写全，不带域名、? 和通配符",
        );
    }
    let repeated = |(i, entry)| submit[..i].contains(entry);
    submit
        .iter()
        .enumerate()
        .any(repeated)
        .then_some("提交地址写重了")
}

/// One request made for a plugin's call, or refused.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebRequest {
    /// `None` for a page that was only fetched.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub method: Option<String>,
    pub url: String,
    /// Of what went along.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sent_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sent_sha256: Option<String>,
    /// `false`: refused before anything left this computer.
    pub sent: bool,
    pub duration_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<u16>,
    /// Of the answer the plugin got.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// What `web-call` is told when it starts, on its command line.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WebScope {
    pub sites: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub submit: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub login: Option<SiteLogin>,
}

/// What a plugin asks for.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WebWant {
    pub url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub method: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_type: Option<String>,
}

/// One line to `web-call`.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WebAsk {
    pub id: u64,
    pub want: WebWant,
}

/// One line from `web-call`.
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub enum WebLine {
    /// Request number `n` of this call: before it is sent, and again when it is known how it went.
    Request { n: u64, request: WebRequest },
    /// What the plugin gets for ask `id`.
    Page { id: u64, page: Value },
    /// Why it gets nothing, for the plugin's author and the model.
    Refused { id: u64, why: String },
}

#[cfg(test)]
mod tests {
    use super::{allowed_sites, submit_problem};

    #[test]
    fn a_manifest_names_whole_public_domains() {
        assert_eq!(allowed_sites("none"), Ok(vec![]));
        assert_eq!(
            allowed_sites("allowlist:api.example.com,example.org"),
            Ok(vec!["api.example.com".into(), "example.org".into()])
        );
        for bad in [
            "",
            "all",
            "allowlist:",
            "allowlist:*",
            "allowlist:*.example.com",
            "allowlist:https://example.com",
            "allowlist:example.com:8443",
            "allowlist:example.com/v1",
            "allowlist:Example.com",
            "allowlist:example.com.",
            "allowlist:example..com",
            "allowlist:example.com, example.org",
            "allowlist:example.com,example.com",
            "allowlist:com",
            "allowlist:localhost",
            "allowlist:nas.local",
            "allowlist:printer.lan",
            "allowlist:127.0.0.1",
            "allowlist:0x7f.1",
            "allowlist:[::1]",
            "allowlist:-a.example.com",
            "allowlist:例子.com",
            "allowlist:a.com,b.com,c.com,d.com,e.com,f.com",
        ] {
            assert!(allowed_sites(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn a_manifest_writes_out_every_address_it_sends_to() {
        let problem = |entries: &[&str]| {
            submit_problem(&entries.iter().map(|e| (*e).to_owned()).collect::<Vec<_>>())
        };
        assert_eq!(problem(&[]), None);
        assert_eq!(
            problem(&["POST /v1/parts:search", "DELETE /a_b/c-d.e"]),
            None
        );
        for bad in [
            "POST",
            "/v1/parts",
            "GET /v1/parts",
            "post /v1/parts",
            "POST v1/parts",
            "POST /v1/*",
            "POST /v1/{id}",
            "POST /v1?a=b",
            "POST /v1/../v2",
            "POST //example.org/",
            "POST /v1 /v2",
            "POST https://example.com/v1",
            "POST /%2e%2e/",
        ] {
            assert!(problem(&[bad]).is_some(), "{bad}");
        }
        assert!(problem(&["POST /a", "POST /a"]).is_some());
        assert!(
            problem(&[
                "POST /a", "POST /b", "POST /c", "POST /d", "POST /e", "POST /f"
            ])
            .is_some()
        );
    }
}
