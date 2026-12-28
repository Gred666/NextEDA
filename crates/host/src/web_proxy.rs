//! Host-proxied domain-bound outbound HTTPS requests and zero-leak credential injection
//! (`#545`, `#579`).
//!
//! Sandboxed plugins (Node, Python, WASM) have zero direct network capability. When a plugin
//! declares `filesystem: "none"` and `network: "allowlist:<domains>"`, the host performs GET
//! requests on its behalf, injecting any user-authorized domain-bound credential ONLY on the
//! outbound wire request and redacting the raw secret from responses, errors, and receipts so
//! plugin code never sees the secret.

use crate::credentials::{Credentials, SecretInjection, parse_network_allowlist};
use anyhow::{Context, Result, anyhow, ensure};
use nexteda_plugin_sdk::{FilesystemScope, PluginManifest, hex_sha256};
use reqwest::Url;
use reqwest::header::{AUTHORIZATION, HeaderName, HeaderValue};
use reqwest_ssrf_guard::Acl;
use serde::Serialize;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

pub const MAX_URL_CHARS: usize = 2048;
pub const MAX_RESPONSE_BYTES: u64 = 4 * 1024 * 1024;
pub const MAX_REQUESTS_PER_CALL: usize = 200;
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_REDIRECTS: usize = 5;

/// Receipt recorded for every proxied web request (allowed or refused).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WebRequestReceipt {
    /// Request URL with any injected query secret redacted.
    pub url: String,
    pub sent: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<u16>,
    pub bytes: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    pub elapsed_ms: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ProxiedResponse {
    pub status: u16,
    pub content_type: Option<String>,
    pub body: Vec<u8>,
    pub sha256: String,
}

/// Per-tool-call request budget (`MAX_REQUESTS_PER_CALL = 200`).
#[derive(Debug, Default)]
pub struct CallWebBudget {
    used: AtomicUsize,
}

impl CallWebBudget {
    pub fn take(&self) -> Result<()> {
        let prev = self.used.fetch_add(1, Ordering::Relaxed);
        ensure!(
            prev < MAX_REQUESTS_PER_CALL,
            "exceeded per-call web request limit ({MAX_REQUESTS_PER_CALL})"
        );
        Ok(())
    }
}

pub struct WebProxy<'a> {
    pub credentials: &'a Credentials,
    /// Tests only: permit `http://127.0.0.1` / `localhost` on non-443 ports.
    pub allow_local_http: bool,
}

impl WebProxy<'_> {
    /// Perform one host-proxied GET request for `manifest`, optionally injecting a user-authorized
    /// domain-bound `credential_id`. Always returns a `WebRequestReceipt` alongside the outcome.
    pub async fn get(
        &self,
        manifest: &PluginManifest,
        budget: &CallWebBudget,
        raw_url: &str,
        credential_id: Option<&str>,
    ) -> (Result<ProxiedResponse>, WebRequestReceipt) {
        let started = Instant::now();
        let mut receipt = WebRequestReceipt {
            url: raw_url.to_owned(),
            sent: false,
            status: None,
            bytes: 0,
            sha256: None,
            elapsed_ms: 0,
            error: None,
        };
        let res = self
            .get_inner(manifest, budget, raw_url, credential_id, &mut receipt)
            .await;
        receipt.elapsed_ms = started.elapsed().as_millis() as u64;
        if let Err(err) = &res {
            receipt.error = Some(format!("{err:#}"));
        }
        (res, receipt)
    }

    async fn get_inner(
        &self,
        manifest: &PluginManifest,
        budget: &CallWebBudget,
        raw_url: &str,
        credential_id: Option<&str>,
        receipt: &mut WebRequestReceipt,
    ) -> Result<ProxiedResponse> {
        ensure!(
            manifest.permissions.filesystem == FilesystemScope::None,
            "plugin {} cannot make web requests while filesystem != \"none\" (read-project and network are mutually exclusive)",
            manifest.id
        );
        budget.take()?;
        let allowed_hosts =
            parse_network_allowlist(&manifest.permissions.network, self.allow_local_http)?;
        ensure!(
            raw_url.len() <= MAX_URL_CHARS,
            "URL exceeds {MAX_URL_CHARS} characters"
        );
        let mut url =
            Url::parse(raw_url.trim()).with_context(|| format!("invalid URL {raw_url:?}"))?;
        let acl = Acl::new().deny_local_network();
        validate_target_url(&url, &allowed_hosts, self.allow_local_http, &acl)?;
        let host = url
            .host_str()
            .context("URL missing host")?
            .trim_end_matches('.')
            .to_ascii_lowercase();

        let injected = match credential_id {
            Some(cred_id) => Some(self.credentials.authorize_domain_secret(
                &manifest.id,
                &manifest.permissions.credentials,
                cred_id,
                &host,
            )?),
            None => None,
        };
        let secret_to_redact = injected.as_ref().map(|(_, s)| s.clone());

        // Never follow redirects when attaching a credential (prevents open-redirect secret theft).
        let redirect_policy = if injected.is_some() {
            reqwest::redirect::Policy::none()
        } else {
            let allow_local = self.allow_local_http;
            let hop_acl = acl.clone();
            let hop_hosts = allowed_hosts.clone();
            reqwest::redirect::Policy::custom(move |attempt| {
                if attempt.previous().len() > MAX_REDIRECTS {
                    attempt.error("too many redirects")
                } else if let Err(err) =
                    validate_target_url(attempt.url(), &hop_hosts, allow_local, &hop_acl)
                {
                    attempt.error(format!("{err:#}"))
                } else {
                    attempt.follow()
                }
            })
        };

        let mut builder = reqwest::Client::builder()
            .user_agent(concat!("NextEDA/", env!("CARGO_PKG_VERSION")))
            .redirect(redirect_policy)
            .connect_timeout(CONNECT_TIMEOUT)
            .timeout(REQUEST_TIMEOUT);
        if !self.allow_local_http {
            builder = builder
                .no_proxy()
                .dns_resolver(Arc::new(acl))
                .https_only(true);
        }
        let client = builder.build().context("build HTTP client")?;

        let mut extra_header: Option<(HeaderName, HeaderValue)> = None;
        if let Some((injection, secret)) = injected {
            match injection {
                SecretInjection::BearerHeader => {
                    let val = HeaderValue::from_str(&format!("Bearer {secret}"))
                        .map_err(|_| anyhow!("invalid Bearer header value"))?;
                    extra_header = Some((AUTHORIZATION, val));
                }
                SecretInjection::Header { name } => {
                    let hname = HeaderName::from_bytes(name.as_bytes())
                        .map_err(|_| anyhow!("invalid header name"))?;
                    let hval = HeaderValue::from_str(&secret)
                        .map_err(|_| anyhow!("invalid header value"))?;
                    extra_header = Some((hname, hval));
                }
                SecretInjection::QueryParam { name } => {
                    url.query_pairs_mut().append_pair(&name, &secret);
                    // Keep receipt URL free of the raw query secret!
                    let mut clean = url.clone();
                    let pairs: Vec<(String, String)> = url
                        .query_pairs()
                        .map(|(k, v)| {
                            if k == name {
                                (k.into_owned(), "[redacted]".to_owned())
                            } else {
                                (k.into_owned(), v.into_owned())
                            }
                        })
                        .collect();
                    clean.query_pairs_mut().clear().extend_pairs(pairs);
                    receipt.url = clean.into();
                }
            }
        }

        let mut req = client.get(url);
        if let Some((hname, hval)) = extra_header {
            req = req.header(hname, hval);
        }
        receipt.sent = true;
        let mut resp = req.send().await.map_err(|e| {
            let msg = redact_str(&e.to_string(), secret_to_redact.as_deref());
            anyhow!("web request failed: {msg}")
        })?;
        let status = resp.status();
        receipt.status = Some(status.as_u16());
        if secret_to_redact.is_some() && status.is_redirection() {
            return Err(anyhow!(
                "refusing HTTP {} redirect on credentialed request (cross-host secret leak protection)",
                status.as_u16()
            ));
        }
        ensure!(
            resp.content_length()
                .is_none_or(|n| n <= MAX_RESPONSE_BYTES),
            "response exceeds {} byte limit",
            MAX_RESPONSE_BYTES
        );
        let content_type = resp
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned);
        let mut body = Vec::new();
        while let Some(chunk) = resp.chunk().await.map_err(|e| {
            let msg = redact_str(&e.to_string(), secret_to_redact.as_deref());
            anyhow!("read response chunk: {msg}")
        })? {
            ensure!(
                (body.len() as u64).saturating_add(chunk.len() as u64) <= MAX_RESPONSE_BYTES,
                "response exceeds {} byte limit",
                MAX_RESPONSE_BYTES
            );
            body.extend_from_slice(&chunk);
        }
        if let Some(secret) = secret_to_redact.as_deref() {
            body = redact_bytes(&body, secret);
        }
        let sha256 = hex_sha256(&body);
        receipt.bytes = body.len() as u64;
        receipt.sha256 = Some(sha256.clone());
        Ok(ProxiedResponse {
            status: status.as_u16(),
            content_type,
            body,
            sha256,
        })
    }
}

fn validate_target_url(
    url: &Url,
    allowed_hosts: &[String],
    allow_local_http: bool,
    acl: &Acl,
) -> Result<()> {
    ensure!(
        url.scheme() == "https" || (allow_local_http && url.scheme() == "http"),
        "only https:// requests are allowed: {url}"
    );
    ensure!(
        url.username().is_empty() && url.password().is_none(),
        "URL cannot carry username or password"
    );
    if !allow_local_http {
        ensure!(
            url.port_or_known_default() == Some(443),
            "only HTTPS port 443 is allowed"
        );
    }
    let host = url
        .host_str()
        .context("URL missing host")?
        .trim_end_matches('.')
        .to_ascii_lowercase();
    ensure!(
        allowed_hosts.iter().any(|h| h == &host),
        "host {host:?} is not in plugin network allowlist"
    );
    if !allow_local_http {
        acl.validate_url(url)
            .map_err(|e| anyhow!("refusing non-public target address: {e}"))?;
    }
    Ok(())
}

fn redact_str(text: &str, secret: Option<&str>) -> String {
    let Some(secret) = secret.filter(|s| !s.is_empty()) else {
        return text.to_owned();
    };
    text.replace(secret, "[redacted]")
}

fn redact_bytes(input: &[u8], secret: &str) -> Vec<u8> {
    if secret.is_empty() {
        return input.to_vec();
    }
    let mut out = input.to_vec();
    let needle = secret.as_bytes();
    let mut from = 0;
    while from + needle.len() <= out.len() {
        if let Some(pos) = out[from..].windows(needle.len()).position(|w| w == needle) {
            out.splice(from + pos..from + pos + needle.len(), *b"[redacted]");
            from += pos + b"[redacted]".len();
        } else {
            break;
        }
    }
    out
}
