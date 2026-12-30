//! The proxy this computer is set to use: the environment variables curl knows, then the proxy
//! in the system's settings (Windows, macOS). A setup script (PAC) is not run.

use hyper_util::client::proxy::matcher::Matcher;
use reqwest::Url;
use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use std::collections::BTreeSet;
use std::net::ToSocketAddrs;
use std::sync::{Arc, Mutex, PoisonError};

/// The proxy for `target`, with its account when the setting names one.
pub fn proxy_for(target: &Url) -> Option<Url> {
    let to = target.as_str().parse().ok()?;
    let (found, written_out) = match Matcher::from_env().intercept(&to) {
        Some(found) => (found, true),
        None => (Matcher::from_system().intercept(&to)?, false),
    };
    let mut proxy = Url::parse(&found.uri().to_string()).ok()?;
    if !written_out {
        proxy = in_plain_http(proxy)?;
    }
    if let Some((user, password)) = account(&found) {
        proxy.set_username(&user).ok()?;
        proxy.set_password(Some(&password)).ok()?;
    }
    Some(proxy)
}

/// The system's settings say which traffic a proxy is for, not that it speaks TLS itself.
fn in_plain_http(mut proxy: Url) -> Option<Url> {
    if proxy.scheme() == "https" {
        // Written out, because the port left unsaid changes with the scheme.
        let port = proxy.port_or_known_default();
        proxy.set_scheme("http").ok()?;
        proxy.set_port(port).ok()?;
    }
    Some(proxy)
}

fn account(found: &hyper_util::client::proxy::matcher::Intercept) -> Option<(String, String)> {
    use base64::Engine as _;
    if let Some((user, password)) = found.raw_auth() {
        return Some((user.to_owned(), password.to_owned()));
    }
    let basic = found.basic_auth()?.to_str().ok()?.strip_prefix("Basic ")?;
    let plain = base64::engine::general_purpose::STANDARD
        .decode(basic)
        .ok()?;
    let plain = String::from_utf8(plain).ok()?;
    let (user, password) = plain.split_once(':')?;
    Some((user.to_owned(), password.to_owned()))
}

/// The names of the proxies in use. A proxy may well be on the local network, so its own name is
/// looked up without the address check that every other name goes through.
#[derive(Clone, Default)]
pub struct ProxyNames(Arc<Mutex<BTreeSet<String>>>);

impl ProxyNames {
    /// What `reqwest` asks for each connection.
    pub fn proxy(&self) -> reqwest::Proxy {
        let names = self.clone();
        reqwest::Proxy::custom(move |target| {
            let proxy = proxy_for(target)?;
            if let Some(name) = proxy.host_str() {
                names.lock().insert(name.to_owned());
            }
            Some(proxy)
        })
    }

    /// `checked` for every name but a proxy's own.
    pub fn resolver(&self, checked: impl Resolve + 'static) -> Arc<dyn Resolve> {
        Arc::new(ProxyOr {
            names: self.clone(),
            checked,
        })
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, BTreeSet<String>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

struct ProxyOr<R> {
    names: ProxyNames,
    checked: R,
}

impl<R: Resolve> Resolve for ProxyOr<R> {
    fn resolve(&self, name: Name) -> Resolving {
        if !self.names.lock().contains(name.as_str()) {
            return self.checked.resolve(name);
        }
        Box::pin(async move {
            let host = name.as_str().to_owned();
            let found = tokio::task::spawn_blocking(move || (host.as_str(), 0).to_socket_addrs());
            let addrs: Addrs = Box::new(found.await??);
            Ok(addrs)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_systems_proxy_is_spoken_to_in_plain_http_and_keeps_its_port() {
        for (set, spoken) in [
            ("https://127.0.0.1:7890/", "http://127.0.0.1:7890/"),
            ("https://proxy.example/", "http://proxy.example:443/"),
            ("http://127.0.0.1:7890/", "http://127.0.0.1:7890/"),
            ("socks5h://127.0.0.1:7890", "socks5h://127.0.0.1:7890"),
        ] {
            let set = Url::parse(set).unwrap();
            assert_eq!(in_plain_http(set).unwrap().as_str(), spoken);
        }
    }
}
