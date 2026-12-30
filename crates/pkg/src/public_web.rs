//! How this program reaches the web, for its own downloads (`net_fetch`) and for what a plugin
//! asks for (`web_call`): which addresses are public, and the client that connects to them.
//!
//! On a direct connection the addresses a name leads to are checked too. Behind the computer's
//! proxy the proxy looks names up, so a public name that leads to the intranet is only stopped by
//! the certificate: the server there has to prove it holds that name (`docs/手册下载.md`).

use crate::system_proxy::ProxyNames;
use nexteda_plugin_sdk::web::is_private_name;
use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use reqwest::{ClientBuilder, Url};
use reqwest_ssrf_guard::Acl;
use std::error::Error;
use std::sync::Arc;
use std::time::Duration;

/// Longer ones push the purpose off the card a person confirms.
pub const MAX_URL_CHARS: usize = 2048;
pub(crate) const MAX_REDIRECTS: usize = 5;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);

/// What may be reached. Only tests loosen it.
#[derive(Clone)]
pub(crate) struct Reach {
    pub acl: Acl,
    pub lookup: Arc<dyn Resolve>,
    pub https_only: bool,
    /// Go through the computer's proxy when it has one.
    pub system_proxy: bool,
}

impl Default for Reach {
    fn default() -> Self {
        Self {
            acl: Acl::new().deny_local_network(),
            // Without a rule of its own this is the system's resolver.
            lookup: Arc::new(Acl::new()),
            https_only: true,
            system_proxy: true,
        }
    }
}

impl Reach {
    /// Tests only: also a plain `http://` server on this computer.
    pub fn with_this_computer() -> Self {
        let this_computer = "127.0.0.1/32".parse().expect("a valid range");
        Self {
            acl: Acl::new().deny_local_network().allow_cidr(this_computer),
            https_only: false,
            system_proxy: false,
            ..Self::default()
        }
    }

    pub fn parse(&self, raw: &str) -> Result<Url, String> {
        if raw.len() > MAX_URL_CHARS {
            return Err(format!("网址超过 {MAX_URL_CHARS} 个字符"));
        }
        let url = Url::parse(raw.trim()).map_err(|e| format!("不是网址：{e}"))?;
        self.check(&url)?;
        Ok(url)
    }

    /// Before anyone is asked about the address. A name is checked again when it resolves.
    pub fn check(&self, url: &Url) -> Result<(), String> {
        if url.scheme() != "https" && (self.https_only || url.scheme() != "http") {
            return Err(format!("只能用 https 网址：{url}"));
        }
        if !url.username().is_empty() || url.password().is_some() {
            return Err("网址里不能带账号或密码".to_owned());
        }
        // Addresses written as numbers are judged as addresses.
        if url.domain().is_some_and(is_private_name) || self.acl.validate_url(url).is_err() {
            return Err(format!("拒绝访问本机和内网地址：{url}"));
        }
        Ok(())
    }

    /// Follows redirects as `reqwest` does unless the caller says otherwise.
    pub fn client(&self) -> ClientBuilder {
        let proxies = ProxyNames::default();
        let client = reqwest::Client::builder();
        let client = match self.system_proxy {
            true => client.proxy(proxies.proxy()),
            false => client.no_proxy(),
        };
        let checked = Checked {
            acl: self.acl.clone(),
            lookup: self.lookup.clone(),
        };
        client
            .dns_resolver(proxies.resolver(checked))
            .https_only(self.https_only)
            .connect_timeout(CONNECT_TIMEOUT)
    }
}

/// Hands the connection only addresses the rules allow: what is checked is what is connected to,
/// however often the name's answer changes.
struct Checked {
    acl: Acl,
    lookup: Arc<dyn Resolve>,
}

impl Resolve for Checked {
    fn resolve(&self, name: Name) -> Resolving {
        let (acl, found) = (self.acl.clone(), self.lookup.resolve(name));
        Box::pin(async move {
            let allowed: Vec<_> = found
                .await?
                .filter(|address| acl.is_allowed_ip(address.ip()))
                .collect();
            if allowed.is_empty() {
                return Err("域名指向本机或内网地址".into());
            }
            Ok(Box::new(allowed.into_iter()) as Addrs)
        })
    }
}

/// Why a request failed. The outer layers only repeat the address, which may hold a key.
pub(crate) fn why(e: &reqwest::Error) -> String {
    if e.is_timeout() {
        return "超时".to_owned();
    }
    let mut cause: &dyn Error = e;
    while let Some(source) = cause.source() {
        cause = source;
    }
    cause.to_string()
}
