//! How a plugin's one site knows who is asking (#579). The manifest says what the user is asked
//! for and where it goes; the user enters it with NextEDA, and only `nexteda-pkg web-call` ever
//! puts it into a request. The plugin does not see it, nor what was made of it.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// What can stand in braces besides the names in `ask`.
const OF_THE_REQUEST: [&str; 6] = [
    "method",
    "path",
    "body",
    "timestamp",
    "timestampMs",
    "nonce",
];
const SIGNATURES: [&str; 2] = ["signature", "signatureHex"];
const MAX_ASKED: usize = 4;
const MAX_PLACES: usize = 6;
const MAX_TEMPLATE_CHARS: usize = 512;
/// Headers that say how the request is to be read, or who it is from in another way.
const OTHER_HEADERS: [&str; 9] = [
    "host",
    "cookie",
    "connection",
    "transfer-encoding",
    "te",
    "trailer",
    "upgrade",
    "expect",
    "user-agent",
];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SiteAuth {
    /// What the user enters, by the names the site gives them, like `apiKey`.
    pub ask: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sign: Option<Sign>,
    /// Header names and what goes in, like `"Authorization": "Bearer {apiKey}"`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub headers: BTreeMap<String, String>,
    /// The same for parameters of the address.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub query: BTreeMap<String, String>,
}

/// A signature made anew for every request: `{signature}` in Base64, or `{signatureHex}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Sign {
    /// The key of the HMAC-SHA256, like `{secretKey}`.
    pub hmac_sha256: String,
    /// What is signed, like `{method}\n{path}\n{body}\n`.
    pub over: String,
}

/// `template` with every `{name}` replaced. The error is the name nobody has a value for, or the
/// brace that does not close.
pub fn fill(template: &str, value: impl Fn(&str) -> Option<String>) -> Result<String, &str> {
    let mut out = String::new();
    let mut rest = template;
    while let Some(open) = rest.find(['{', '}']) {
        let close = rest[open..].find('}').filter(|n| *n > 0).ok_or(rest)? + open;
        let name = &rest[open + 1..close];
        out.push_str(&rest[..open]);
        out.push_str(&value(name).ok_or(name)?);
        rest = &rest[close + 1..];
    }
    out.push_str(rest);
    Ok(out)
}

impl SiteAuth {
    /// What is wrong with it, for the plugin's author.
    pub fn problem(&self) -> Option<String> {
        self.checked().err()
    }

    fn checked(&self) -> Result<(), String> {
        let asked: BTreeSet<&str> = self.ask.iter().map(String::as_str).collect();
        let plain = |name: &str| {
            (1..=32).contains(&name.len())
                && name.bytes().all(|b| b.is_ascii_alphanumeric())
                && !OF_THE_REQUEST.contains(&name)
                && !SIGNATURES.contains(&name)
        };
        if !(1..=MAX_ASKED).contains(&asked.len())
            || asked.len() != self.ask.len()
            || !asked.iter().all(|name| plain(name))
        {
            return Err(format!(
                "ask 写要用户录入的 1 到 {MAX_ASKED} 项，用网站自己的叫法，如 apiKey；只用字母和数字，不能重名，也不能叫 {}、{}",
                OF_THE_REQUEST.join("、"),
                SIGNATURES.join("、")
            ));
        }
        let mut used = BTreeSet::new();
        // The names in `template`, each one of `known`.
        let mut names = |field: &str, template: &str, known: &dyn Fn(&str) -> bool| {
            if template.len() > MAX_TEMPLATE_CHARS {
                return Err(format!("{field} 最多 {MAX_TEMPLATE_CHARS} 个字符"));
            }
            let found = std::cell::RefCell::new(BTreeSet::new());
            fill(template, |name| {
                found.borrow_mut().insert(name.to_owned());
                known(name).then(String::new)
            })
            .map_err(|name| format!("{field} 里的 {{{name}}} 没有这个名字，或花括号没有成对"))?;
            let found = found.into_inner();
            used.extend(found.iter().cloned());
            Ok(found)
        };
        if let Some(sign) = &self.sign {
            let key = names("sign.hmacSha256", &sign.hmac_sha256, &|n| asked.contains(n))?;
            if key.is_empty() {
                return Err("sign.hmacSha256 写用哪一项当密钥，如 {secretKey}".to_owned());
            }
            names("sign.over", &sign.over, &|n| {
                asked.contains(n) || OF_THE_REQUEST.contains(&n)
            })?;
        }
        let places = self.headers.iter().map(|(name, t)| (true, name, t));
        let places = places.chain(self.query.iter().map(|(name, t)| (false, name, t)));
        let count = self.headers.len() + self.query.len();
        if !(1..=MAX_PLACES).contains(&count) {
            return Err(format!(
                "headers 和 query 合起来写 1 到 {MAX_PLACES} 处，说明这几项放在哪"
            ));
        }
        for (header, name, template) in places {
            let lower = name.to_ascii_lowercase();
            let fits = (1..=64).contains(&name.len())
                && name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b));
            let taken = header
                && (OTHER_HEADERS.contains(&lower.as_str())
                    || lower.starts_with("content-")
                    || lower.starts_with("proxy-"));
            if !fits || taken {
                return Err(format!("{name:?} 不能用来放密钥"));
            }
            if !template.bytes().all(|b| (b' '..=b'~').contains(&b)) {
                return Err(format!("{name} 只能写一行英文字符"));
            }
            let found = names(name, template, &|n| {
                asked.contains(n)
                    || ["timestamp", "timestampMs", "nonce"].contains(&n)
                    || self.sign.is_some() && SIGNATURES.contains(&n)
            })?;
            // A fixed one could change what the request means, unseen by the user.
            if found.is_empty() {
                return Err(format!("{name} 里要有一项录入的或算出来的，如 {{apiKey}}"));
            }
        }
        if self.sign.is_some() && !SIGNATURES.iter().any(|name| used.contains(*name)) {
            return Err("写了 sign，就要在 headers 或 query 里用 {signature}".to_owned());
        }
        match asked.iter().find(|name| !used.contains(**name)) {
            Some(name) => Err(format!("让用户录入了 {name}，却没有用到")),
            None => Ok(()),
        }
    }
}

/// What the user's entries for a plugin are for. Should any of it change, they are not used until
/// the user enters them again: a new version may send them elsewhere, and another author may take
/// the same id.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SiteLogin {
    pub plugin: String,
    /// The market or the place it was installed from.
    pub origin: String,
    pub site: String,
    pub auth: SiteAuth,
}

impl SiteLogin {
    /// What the entries are kept with.
    pub fn purpose(&self) -> String {
        let all = serde_json::to_vec(self).unwrap_or_default();
        crate::hex_sha256(&all)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn auth(value: Value) -> SiteAuth {
        serde_json::from_value(value).unwrap()
    }

    /// The signature scheme of the JLCPCB interface, as its documentation gives it.
    fn signed() -> Value {
        json!({
            "ask": ["appId", "accessKey", "secretKey"],
            "sign": {
                "hmacSha256": "{secretKey}",
                "over": "{method}\n{path}\n{timestamp}\n{nonce}\n{body}\n"
            },
            "headers": { "Authorization": "JOP appid=\"{appId}\",accesskey=\"{accessKey}\",nonce=\"{nonce}\",timestamp=\"{timestamp}\",signature=\"{signature}\"" }
        })
    }

    #[test]
    fn one_way_of_writing_it_covers_the_usual_sites() {
        for good in [
            json!({ "ask": ["apiKey"], "headers": { "X-API-Key": "{apiKey}" } }),
            json!({ "ask": ["key"], "headers": { "Authorization": "Bearer {key}" } }),
            json!({ "ask": ["apiKey"], "query": { "apiKey": "{apiKey}" } }),
            json!({ "ask": ["id", "secret"],
                    "headers": { "X-Client-Id": "{id}", "X-Client-Secret": "{secret}" } }),
            signed(),
        ] {
            assert_eq!(auth(good.clone()).problem(), None, "{good}");
        }
    }

    #[test]
    fn what_makes_no_sense_or_could_change_the_request_is_refused() {
        let with = |at: &str, value: Value| {
            let mut all = signed();
            *all.pointer_mut(at).unwrap() = value;
            all
        };
        let one = |place: Value| {
            let mut all = json!({ "ask": ["key"] });
            all.as_object_mut()
                .unwrap()
                .extend(place.as_object().unwrap().clone());
            all
        };
        for (bad, says) in [
            (one(json!({})), "headers"),
            (with("/ask", json!([])), "ask"),
            (with("/ask", json!(["a", "a"])), "ask"),
            (with("/ask", json!(["body"])), "ask"),
            (with("/ask", json!(["app id"])), "ask"),
            (
                with("/ask", json!(["appId", "accessKey", "secretKey", "x"])),
                "没有用到",
            ),
            (with("/sign/hmacSha256", json!("fixed")), "sign.hmacSha256"),
            (with("/sign/over", json!("{metod}")), "metod"),
            (with("/sign/over", json!("{method")), "花括号"),
            (with("/sign", Value::Null), "signature"),
            (
                with(
                    "/headers",
                    json!({ "A": "{appId}{accessKey}{secretKey}{nonce}" }),
                ),
                "{signature}",
            ),
            (one(json!({ "headers": { "Host": "{key}" } })), "Host"),
            (one(json!({ "headers": { "Cookie": "{key}" } })), "Cookie"),
            (
                one(json!({ "headers": { "Content-Length": "{key}" } })),
                "Content-Length",
            ),
            (
                one(json!({ "headers": { "Proxy-Authorization": "{key}" } })),
                "Proxy",
            ),
            (one(json!({ "headers": { "X\r\nHost": "{key}" } })), "Host"),
            (one(json!({ "headers": { "X-Key": "a\n{key}" } })), "一行"),
            (
                one(json!({ "headers": { "X-Key": "{key}", "X-HTTP-Method-Override": "DELETE" } })),
                "X-HTTP-Method-Override",
            ),
            (
                one(json!({ "headers": { "X-Key": "{key}", "X-Echo": "{body}" } })),
                "body",
            ),
            (one(json!({ "query": { "a&b": "{key}" } })), "a&b"),
        ] {
            let why = auth(bad.clone()).problem().unwrap_or_default();
            assert!(why.contains(says), "{bad}: {why}");
        }
        assert!(
            serde_json::from_value::<SiteAuth>(json!({ "ask": ["a"], "cookies": {} })).is_err()
        );
    }

    #[test]
    fn a_template_is_filled_once_and_only_with_what_is_known() {
        let value = |name: &str| match name {
            "a" => Some("{b}".to_owned()),
            "b" => Some("2".to_owned()),
            _ => None,
        };
        assert_eq!(fill("x{a}y{b}", value), Ok("x{b}y2".to_owned()));
        assert_eq!(fill("", value), Ok(String::new()));
        assert_eq!(fill("{c}", value), Err("c"));
        for bad in ["{a", "a}", "}{a}", "{}"] {
            assert!(fill(bad, value).is_err(), "{bad}");
        }
    }

    #[test]
    fn what_was_entered_is_for_one_plugin_from_one_place_on_one_site() {
        let login = SiteLogin {
            plugin: "a.b".into(),
            origin: "market:https://example.com/market".into(),
            site: "api.example.com".into(),
            auth: auth(signed()),
        };
        assert_eq!(login.purpose(), login.clone().purpose());
        let mut others = vec![login.clone(); 4];
        others[0].plugin = "a.c".into();
        others[1].origin = "folder:D:/a".into();
        others[2].site = "example.org".into();
        others[3].auth = auth(json!({ "ask": ["key"], "query": { "k": "{key}" } }));
        for other in others {
            assert_ne!(other.purpose(), login.purpose(), "{other:?}");
        }
    }
}
