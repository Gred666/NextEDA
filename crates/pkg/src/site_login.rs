//! What the user entered for the one site a plugin uses (#579). `nexteda-cred` keeps it; only
//! `web-call` ever holds it, for as long as a tool call lasts, and makes from it what the site
//! wants to see with each request.

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use hmac::{Hmac, KeyInit, Mac};
use nexteda_host::credentials::helper_for;
use nexteda_plugin_sdk::site_auth::{SiteAuth, SiteLogin, fill};
use reqwest::Url;
use reqwest::header::{HeaderName, HeaderValue};
use serde::Deserialize;
use std::collections::BTreeMap;
use std::path::Path;
use std::process::Stdio;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// In place of what was entered, wherever a site repeats it.
const REMOVED: &[u8] = b"[key removed]";
/// Anything shorter is an account name or the like, and would be blanked out of ordinary text.
const MIN_SECRET_CHARS: usize = 8;

#[derive(Deserialize)]
#[serde(tag = "mode", rename_all = "camelCase")]
enum Answer {
    Live { entries: BTreeMap<String, String> },
    None,
    Changed,
}

/// Ask `nexteda-cred` for it. Blocks while it runs. The error is for the model and the user.
pub fn fetch(data_dir: &Path, login: &SiteLogin) -> Result<Entered, String> {
    let how = format!("在终端里运行 nexteda-host credentials set {}", login.plugin);
    let mut command = helper_for(data_dir).map_err(|e| format!("取不到密钥：{e:#}"))?;
    let output = command
        .stdin(Stdio::null())
        .args(["get", &login.plugin, &login.purpose()])
        .output()
        .map_err(|e| format!("取不到密钥：{e}"))?;
    if !output.status.success() {
        let why = String::from_utf8_lossy(&output.stderr);
        return Err(format!("取不到密钥：{}", why.trim()));
    }
    // Neither error may quote the answer.
    match serde_json::from_slice(&output.stdout) {
        Ok(Answer::Live { entries }) => Ok(Entered::new(login.auth.clone(), entries)),
        Ok(Answer::None) => Err(format!(
            "{} 要用户自己的密钥，还没有录入。请用户{how}",
            login.site
        )),
        Ok(Answer::Changed) => Err(format!(
            "插件换了来源、网站或密钥的用法，原来录入的不再用。请用户{how}，重新录入"
        )),
        Err(_) => Err("取不到密钥：读不懂凭据程序的回答".to_owned()),
    }
}

/// Whether the user entered anything for this plugin. `false` where nothing can be kept.
pub fn entered(data_dir: &Path, plugin: &str) -> bool {
    let answer = helper_for(data_dir).ok().and_then(|mut command| {
        let command = command.stdin(Stdio::null()).stderr(Stdio::null());
        command.args(["has", plugin]).output().ok()
    });
    answer.is_some_and(|out| out.status.success() && out.stdout.trim_ascii() == b"true")
}

/// What was entered for a plugin that is gone. Whatever goes wrong, what is left behind is given
/// to nobody: it is kept with what it was for.
pub fn forget(data_dir: &Path, plugin: &str) {
    if let Ok(mut command) = helper_for(data_dir) {
        let _ = command
            .stdin(Stdio::null())
            .args(["remove", plugin])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}

/// What the user entered and where it goes, ready to be put into requests and taken out of
/// answers.
pub struct Entered {
    auth: SiteAuth,
    entries: BTreeMap<String, String>,
    /// Each secret as a site may repeat it, the longest first.
    seen_as: Vec<Vec<u8>>,
}

/// One request as the site gets it.
pub(crate) struct Signed {
    pub(crate) url: Url,
    pub(crate) headers: Vec<(HeaderName, HeaderValue)>,
}

impl Entered {
    pub fn new(auth: SiteAuth, entries: BTreeMap<String, String>) -> Self {
        let secrets = entries.values().filter(|v| v.len() >= MIN_SECRET_CHARS);
        let mut seen: Vec<Vec<u8>> = secrets.flat_map(|secret| seen_as(secret)).collect();
        seen.sort_by_key(|text| std::cmp::Reverse(text.len()));
        seen.dedup();
        Self {
            auth,
            entries,
            seen_as: seen,
        }
    }

    /// `url` is what the plugin gave, and what is shown and recorded.
    pub(crate) fn sign(&self, method: &str, url: &Url, body: &str) -> Result<Signed, String> {
        let now = SystemTime::now().duration_since(UNIX_EPOCH);
        let mut nonce = [0u8; 16];
        getrandom::fill(&mut nonce).map_err(|e| format!("取不到随机数：{e}"))?;
        let nonce = nonce.iter().map(|b| format!("{b:02x}")).collect();
        self.sign_at(method, url, body, now.unwrap_or_default(), nonce)
    }

    fn sign_at(
        &self,
        method: &str,
        url: &Url,
        body: &str,
        now: Duration,
        nonce: String,
    ) -> Result<Signed, String> {
        let query = url.query().map(|q| format!("?{q}")).unwrap_or_default();
        let mut known = self.entries.clone();
        known.extend([
            ("timestamp".to_owned(), now.as_secs().to_string()),
            ("timestampMs".to_owned(), now.as_millis().to_string()),
            ("nonce".to_owned(), nonce),
            ("method".to_owned(), method.to_owned()),
            ("path".to_owned(), format!("{}{query}", url.path())),
            ("body".to_owned(), body.to_owned()),
        ]);
        let missing = |name: &str| format!("录入的东西里没有 {name}，请重新录入");
        if let Some(sign) = &self.auth.sign {
            let value = |name: &str| known.get(name).cloned();
            let key = fill(&sign.hmac_sha256, value).map_err(missing)?;
            let over = fill(&sign.over, value).map_err(missing)?;
            let mut mac = Hmac::<sha2_011::Sha256>::new_from_slice(key.as_bytes())
                .map_err(|_| "这把密钥签不了名")?;
            mac.update(over.as_bytes());
            let made = mac.finalize().into_bytes();
            let hex = made.iter().map(|b| format!("{b:02x}")).collect();
            known.insert("signature".to_owned(), BASE64.encode(made));
            known.insert("signatureHex".to_owned(), hex);
        }
        let value = |name: &str| known.get(name).cloned();
        let mut headers = Vec::new();
        for (name, template) in &self.auth.headers {
            let name = HeaderName::try_from(name.as_str()).map_err(|_| "请求头的名字不对")?;
            let mut value = HeaderValue::try_from(fill(template, value).map_err(missing)?)
                .map_err(|_| "密钥放不进请求头")?;
            value.set_sensitive(true);
            headers.push((name, value));
        }
        let mut full = url.clone();
        for (name, template) in &self.auth.query {
            if url.query_pairs().any(|(given, _)| given == name.as_str()) {
                return Err(format!("网址里不用写 {name}，由 NextEDA 填"));
            }
            let value = fill(template, value).map_err(missing)?;
            full.query_pairs_mut().append_pair(name, &value);
        }
        Ok(Signed { url: full, headers })
    }

    pub(crate) fn remove_from(&self, text: Vec<u8>) -> Vec<u8> {
        let mut out = Vec::new();
        let (mut kept, mut at) = (0, 0);
        while at < text.len() {
            match self.seen_as.iter().find(|key| text[at..].starts_with(key)) {
                Some(key) => {
                    out.extend_from_slice(&text[kept..at]);
                    out.extend_from_slice(REMOVED);
                    at += key.len();
                    kept = at;
                }
                None => at += 1,
            }
        }
        if kept == 0 {
            return text;
        }
        out.extend_from_slice(&text[kept..]);
        out
    }

    pub(crate) fn remove_from_text(&self, text: String) -> String {
        String::from_utf8_lossy(&self.remove_from(text.into_bytes())).into_owned()
    }
}

/// As it is, percent-encoded the usual ways, and inside JSON.
fn seen_as(key: &str) -> Vec<Vec<u8>> {
    let mut form = Url::parse("https://a/").expect("a fixed address");
    form.query_pairs_mut().append_pair("k", key);
    let form = form.query().unwrap_or_default()["k=".len()..].to_owned();
    let strict: String = key
        .bytes()
        .map(
            |b| match b.is_ascii_alphanumeric() || b"-_.~".contains(&b) {
                true => char::from(b).to_string(),
                false => format!("%{b:02X}"),
            },
        )
        .collect();
    let json = serde_json::to_string(key).unwrap_or_default();
    let json = json.trim_matches('"').to_owned();
    let mut all: Vec<String> = vec![
        key.to_owned(),
        lower_escapes(&form),
        lower_escapes(&strict),
        form,
        strict,
        json.replace('/', "\\/"),
        json,
    ];
    all.sort_by_key(|text| std::cmp::Reverse(text.len()));
    all.dedup();
    all.into_iter().map(String::into_bytes).collect()
}

/// `%2B` as `%2b`.
fn lower_escapes(text: &str) -> String {
    let mut left = 0;
    text.chars()
        .map(|c| {
            left = if c == '%' { 3 } else { left };
            let escaped = left > 0;
            left = if left > 0 { left - 1 } else { 0 };
            if escaped { c.to_ascii_lowercase() } else { c }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn entered(auth: Value, entries: Value) -> Entered {
        let auth: SiteAuth = serde_json::from_value(auth).unwrap();
        assert_eq!(auth.problem(), None);
        Entered::new(auth, serde_json::from_value(entries).unwrap())
    }

    fn in_query(key: &str) -> Entered {
        let auth = json!({ "ask": ["key"], "query": { "apiKey": "{key}" } });
        entered(auth, json!({ "key": key }))
    }

    #[test]
    fn a_key_is_taken_out_however_the_site_writes_it() {
        const KEY: &str = r#"ab+/cd=="x\y"#;
        let entered = in_query(KEY);
        for text in [
            KEY.to_owned(),
            r#"{"key":"ab+/cd==\"x\\y"}"#.to_owned(),
            r#"{"key":"ab+\/cd==\"x\\y"}"#.to_owned(),
            "/v1?key=ab%2B%2Fcd%3D%3D%22x%5Cy&n=1".to_owned(),
            "/v1?key=ab%2b%2fcd%3d%3d%22x%5cy&n=1".to_owned(),
            format!("{KEY}{KEY}"),
        ] {
            let clean = entered.remove_from_text(text.clone());
            assert!(
                !clean.contains("cd") && clean.contains("[key removed]"),
                "{text} -> {clean}"
            );
        }
        let plain = "没有密钥 100%".to_owned();
        assert_eq!(entered.remove_from_text(plain.clone()), plain);
        let around = entered.remove_from(format!("a{KEY}b{KEY}c").into_bytes());
        assert_eq!(around, b"a[key removed]b[key removed]c");
    }

    #[test]
    fn of_several_entries_every_secret_is_taken_out_and_a_short_name_is_not() {
        let auth = json!({ "ask": ["id", "secret"],
            "headers": { "X-Id": "{id}", "X-Secret": "{secret}" } });
        let entered = entered(auth, json!({ "id": "me", "secret": "s-12345678" }));
        let clean = entered.remove_from_text("me, some, s-12345678".into());
        assert_eq!(clean, "me, some, [key removed]");
    }

    #[test]
    fn a_long_answer_full_of_the_key_does_not_take_long() {
        let entered = in_query("k-12345678");
        let started = std::time::Instant::now();
        let clean = entered.remove_from("k-12345678,".repeat(400_000).into_bytes());
        assert!(!clean.windows(10).take(1000).any(|w| w == b"k-12345678"));
        assert!(started.elapsed().as_secs() < 5, "{:?}", started.elapsed());
    }

    #[test]
    fn it_goes_where_the_site_wants_it_and_the_plugin_may_not_write_it_there() {
        let url = Url::parse("https://api.example.com/v1?q=1").unwrap();
        let query = in_query("ab+/cd==").sign("GET", &url, "").unwrap();
        assert_eq!(
            query.url.as_str(),
            "https://api.example.com/v1?q=1&apiKey=ab%2B%2Fcd%3D%3D"
        );
        assert!(query.headers.is_empty());
        for given in ["apiKey=mine", "%61piKey=mine"] {
            let url = Url::parse(&format!("https://api.example.com/?{given}")).unwrap();
            let refused = in_query("ab+/cd==").sign("GET", &url, "");
            assert!(refused.err().unwrap().contains("apiKey"));
        }
        let auth = json!({ "ask": ["key"], "headers": { "Authorization": "Bearer {key}" } });
        let entered = entered(auth, json!({ "key": "k-12345678" }));
        let header = entered.sign("GET", &url, "").unwrap();
        assert_eq!(header.url, url);
        let (name, value) = &header.headers[0];
        assert_eq!(
            (name.as_str(), value.to_str().unwrap()),
            ("authorization", "Bearer k-12345678")
        );
        assert!(
            !format!("{value:?}").contains("12345678"),
            "it may end up in a log"
        );
    }

    /// The worked example of <https://api.jlcpcb.com/docs/api-request-signature>, key included.
    #[test]
    fn a_signature_covers_what_the_manifest_says() {
        let auth = json!({
            "ask": ["appId", "accessKey", "secretKey"],
            "sign": {
                "hmacSha256": "{secretKey}",
                "over": "{method}\n{path}\n{timestamp}\n{nonce}\n{body}\n"
            },
            "headers": { "Authorization": "JOP appid=\"{appId}\",accesskey=\"{accessKey}\",nonce=\"{nonce}\",timestamp=\"{timestamp}\",signature=\"{signature}\"" }
        });
        let entries = json!({ "appId": "293992070061998081",
            "accessKey": "b6713a535d56412f805afadd7e818455",
            "secretKey": "z0BWlikshimuyiwBsH1i2qwnzMb3j3kA" });
        let signed = entered(auth, entries).sign_at(
            "POST",
            &Url::parse("https://open.jlcpcb.com/order/v1/createOrder").unwrap(),
            r#"{"goodsId":100,"quantity":52,"createdTime":"2024-03-21 10:03:20"}"#,
            Duration::from_secs(1_625_208_260),
            "IZHEJYNIHYZIE8S0LLC0VWTPJVRRTO50".into(),
        );
        let header = signed.unwrap().headers[0].1.to_str().unwrap().to_owned();
        assert_eq!(
            header,
            r#"JOP appid="293992070061998081",accesskey="b6713a535d56412f805afadd7e818455",nonce="IZHEJYNIHYZIE8S0LLC0VWTPJVRRTO50",timestamp="1625208260",signature="sygwKhKBkLwHVv0c7D+a/A7JTEJjGH/kLugFKh16918=""#
        );
    }
}
