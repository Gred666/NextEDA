//! Web pages for plugins (#545, `docs/用户插件.md` 第十三节). A plugin's own process stays offline.
//! During a tool call it may ask the host, on the connection they already have, to GET a page from
//! one of the sites its manifest names. The host passes that on to `nexteda-pkg web-get`, one
//! process per call, which does the fetching; the lines between those two are here as well.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The request a plugin sends the host: `{ "call": <token>, "url": "https://…" }`. Answered with
/// `{ status, url, contentType, body }`, or `bodyBase64` for a page that is not UTF-8.
pub const HTTP_GET_METHOD: &str = "io.nexteda/httpGet";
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

/// One request made for a plugin's call, or refused.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebRequest {
    pub url: String,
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

/// One line to `web-get`.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WebAsk {
    pub id: u64,
    pub url: String,
}

/// One line from `web-get`.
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
    use super::allowed_sites;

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
}
