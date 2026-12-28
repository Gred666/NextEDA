//! Host-side credentials contract and domain-bound policy (`#370`, `#545`, `#579`, `#595`).
//!
//! All operating system credential store access lives exclusively in the standalone `nexteda-cred`
//! binary next to the host (keeping `nexteda-host` at zero keyring/rpassword/zbus dependencies):
//! - Legacy built-in `jlcpcb-openapi` keeps `_meta["io.nexteda/credential"]` forwarding via
//!   `nexteda-cred get`.
//! - Generalized domain-bound secrets (`DomainSecretBinding`) persist non-secret policy (domains,
//!   injection kind, authorized plugins) in `<data_dir>/credentials/bindings.json` while storing
//!   the raw secret exclusively in `nexteda-cred` (`domain-set` / `domain-get` / `domain-delete`)
//!   and injecting it only on outbound `WebProxy` requests so plugin code never sees the secret.

use crate::data_dir::default_data_dir;
use crate::workspace::write_json_atomic;
use anyhow::{Context, Result, bail, ensure};
use nexteda_plugin_sdk::{FilesystemScope, PluginManifest};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

/// The `_meta` key a legacy built-in plugin receives its credential under.
pub const CREDENTIAL_META_KEY: &str = "io.nexteda/credential";
pub const JLCPCB_OPENAPI: &str = "jlcpcb-openapi";
const BINDINGS_FILE: &str = "bindings.json";
const BINDINGS_VERSION: u32 = 1;
pub const MAX_CREDENTIAL_DOMAINS: usize = 5;
pub const MAX_PLUGIN_CREDENTIALS: usize = 4;

const FORBIDDEN_HEADERS: &[&str] = &[
    "host",
    "content-length",
    "transfer-encoding",
    "connection",
    "upgrade",
    "cookie",
    "proxy-authorization",
    "x-forwarded-for",
];

const PRIVATE_TLDS: &[&str] = &[
    ".local",
    ".localhost",
    ".internal",
    ".lan",
    ".home",
    ".corp",
    ".localdomain",
    ".home.arpa",
];

/// Validate a generalized credential id (e.g. `mouser-api`, `digikey-token`).
pub fn validate_credential_id(id: &str) -> Result<()> {
    ensure!(
        (1..=64).contains(&id.len())
            && id.as_bytes()[0].is_ascii_alphanumeric()
            && id.bytes().all(|b| b.is_ascii_lowercase()
                || b.is_ascii_digit()
                || matches!(b, b'.' | b'_' | b'-')),
        "credential id {id:?} must be 1..=64 lowercase ASCII letters, digits, '.', '_' or '-'"
    );
    Ok(())
}

/// Validate a single exact HTTPS hostname (no wildcards, ports, IPs, or private/internal names).
pub fn validate_domain(raw: &str, allow_local: bool) -> Result<String> {
    let host = raw.trim().to_ascii_lowercase();
    let host = host.strip_suffix('.').unwrap_or(&host).to_owned();
    ensure!(
        (1..=253).contains(&host.len()),
        "domain {raw:?} has invalid length"
    );
    ensure!(
        !host.contains('*')
            && !host.contains(':')
            && !host.contains('/')
            && !host.contains('\\')
            && !host.contains('@'),
        "domain {raw:?} must be a bare hostname without wildcards, ports, or paths"
    );
    if allow_local && (host == "localhost" || host == "127.0.0.1") {
        return Ok(host);
    }
    ensure!(
        host.parse::<IpAddr>().is_err(),
        "domain {raw:?} must be a hostname, not an IP address"
    );
    ensure!(
        host != "localhost" && !PRIVATE_TLDS.iter().any(|tld| host.ends_with(tld)),
        "domain {raw:?} must be a public hostname, not a local or internal name"
    );
    let labels: Vec<&str> = host.split('.').collect();
    ensure!(
        labels.len() >= 2,
        "domain {raw:?} must be a fully-qualified public domain"
    );
    for label in &labels {
        ensure!(
            (1..=63).contains(&label.len())
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-'),
            "domain {raw:?} contains invalid label {label:?}"
        );
    }
    Ok(host)
}

/// Parse `network: "allowlist:a.com,b.com"` into 1..=5 validated exact domains.
pub fn parse_network_allowlist(network: &str, allow_local: bool) -> Result<Vec<String>> {
    let list = network.strip_prefix("allowlist:").with_context(|| {
        format!("network permission {network:?} must be \"allowlist:<domain,...>\"")
    })?;
    let mut domains = Vec::new();
    let mut seen = BTreeSet::new();
    for item in list.split(',') {
        let norm = validate_domain(item, allow_local)?;
        if seen.insert(norm.clone()) {
            domains.push(norm);
        }
    }
    ensure!(
        (1..=MAX_CREDENTIAL_DOMAINS).contains(&domains.len()),
        "network allowlist must list 1..={MAX_CREDENTIAL_DOMAINS} domains"
    );
    Ok(domains)
}

/// How the host injects a domain-bound secret on outbound `WebProxy` requests (the plugin never
/// receives the secret bytes).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case", deny_unknown_fields)]
pub enum SecretInjection {
    BearerHeader,
    Header { name: String },
    QueryParam { name: String },
}

impl SecretInjection {
    pub fn validate(&self) -> Result<()> {
        match self {
            SecretInjection::BearerHeader => Ok(()),
            SecretInjection::Header { name } => {
                ensure!(
                    (1..=64).contains(&name.len())
                        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'),
                    "invalid HTTP header name {name:?}"
                );
                let lower = name.to_ascii_lowercase();
                ensure!(
                    !FORBIDDEN_HEADERS.contains(&lower.as_str()),
                    "header {name:?} cannot be used for credential injection"
                );
                Ok(())
            }
            SecretInjection::QueryParam { name } => {
                ensure!(
                    (1..=64).contains(&name.len())
                        && name
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.')),
                    "invalid query parameter name {name:?}"
                );
                Ok(())
            }
        }
    }
}

/// Non-secret user authorization metadata persisted in `<data_dir>/credentials/bindings.json`.
/// The actual secret value lives exclusively in `nexteda-cred` (`SecretStore`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DomainSecretBinding {
    pub id: String,
    pub allowed_domains: Vec<String>,
    pub injection: SecretInjection,
    pub allowed_plugins: BTreeSet<String>,
}

impl DomainSecretBinding {
    pub fn validate(&self, allow_local: bool) -> Result<Self> {
        validate_credential_id(&self.id)?;
        ensure!(
            self.id != JLCPCB_OPENAPI,
            "{JLCPCB_OPENAPI} uses the legacy ApiKey command (`credentials set {JLCPCB_OPENAPI}`)"
        );
        self.injection.validate()?;
        ensure!(
            (1..=MAX_CREDENTIAL_DOMAINS).contains(&self.allowed_domains.len()),
            "binding {} needs 1..={MAX_CREDENTIAL_DOMAINS} allowedDomains",
            self.id
        );
        let mut domains = Vec::new();
        let mut seen = BTreeSet::new();
        for d in &self.allowed_domains {
            let norm = validate_domain(d, allow_local)?;
            if seen.insert(norm.clone()) {
                domains.push(norm);
            }
        }
        ensure!(
            !self.allowed_plugins.is_empty(),
            "binding {} must authorize at least one plugin id",
            self.id
        );
        for plugin_id in &self.allowed_plugins {
            ensure!(
                !plugin_id.is_empty()
                    && plugin_id.len() <= 64
                    && plugin_id.bytes().all(|b| b.is_ascii_lowercase()
                        || b.is_ascii_digit()
                        || matches!(b, b'.' | b'-')),
                "invalid authorized plugin id {plugin_id:?}"
            );
        }
        Ok(Self {
            id: self.id.clone(),
            allowed_domains: domains,
            injection: self.injection.clone(),
            allowed_plugins: self.allowed_plugins.clone(),
        })
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct BindingsFile {
    version: u32,
    bindings: BTreeMap<String, DomainSecretBinding>,
}

/// Verify that a plugin declaring generalized host-proxied credentials obeys `#545` / `#579`
/// isolation rules (`filesystem: none` + valid `network: allowlist:...`). Never returns a raw key.
pub fn validate_proxied_credentials(manifest: &PluginManifest, allow_local: bool) -> Result<()> {
    if manifest.permissions.credentials.is_empty() {
        return Ok(());
    }
    ensure!(
        manifest.permissions.credentials.len() <= MAX_PLUGIN_CREDENTIALS,
        "plugin {} asks for too many credentials (max {MAX_PLUGIN_CREDENTIALS})",
        manifest.id
    );
    ensure!(
        manifest.permissions.filesystem == FilesystemScope::None,
        "plugin {} declares credentials and must set filesystem=\"none\" (no project read + network exfiltration)",
        manifest.id
    );
    parse_network_allowlist(&manifest.permissions.network, allow_local)?;
    let mut seen = BTreeSet::new();
    for id in &manifest.permissions.credentials {
        validate_credential_id(id)?;
        ensure!(
            seen.insert(id.as_str()),
            "plugin {} lists credential {id:?} twice",
            manifest.id
        );
    }
    Ok(())
}

/// Who may receive a legacy raw `_meta` credential.
const CONSUMERS: [(&str, &str, &str); 1] = [(
    "nexteda.supply-jlcpcb",
    "nexteda-supply-jlcpcb",
    JLCPCB_OPENAPI,
)];

/// The legacy `_meta` credential this plugin gets, if it asks for one. Asking for anything else is
/// an error (generalized plugins use [`validate_proxied_credentials`] + `WebProxy` instead).
pub fn credential_for(manifest: &PluginManifest) -> Result<Option<&'static str>> {
    let [wanted] = manifest.permissions.credentials.as_slice() else {
        ensure!(
            manifest.permissions.credentials.is_empty(),
            "plugin {} asks for more than one credential",
            manifest.id
        );
        return Ok(None);
    };
    CONSUMERS
        .iter()
        .find(|(id, entry, credential)| {
            *id == manifest.id && manifest.entry.as_deref() == Some(*entry) && credential == wanted
        })
        .map(|(_, _, credential)| Some(*credential))
        .with_context(|| {
            format!(
                "plugin {} asks for the credential {wanted:?}, which the host does not give it",
                manifest.id
            )
        })
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ApiKey {
    pub app_id: String,
    pub access_key: String,
    pub secret_key: String,
}

impl ApiKey {
    fn check(&self) -> Result<()> {
        for (name, value) in [
            ("AppID", &self.app_id),
            ("AccessKey", &self.access_key),
            ("SecretKey", &self.secret_key),
        ] {
            ensure!(
                !value.is_empty()
                    && value.len() <= 256
                    && value
                        .bytes()
                        .all(|b| b.is_ascii_graphic() && b != b'"' && b != b'\\'),
                "{name} must be 1 to 256 printable ASCII characters without spaces or quotes"
            );
        }
        Ok(())
    }
}

/// What `nexteda-cred get` answers, and what a legacy plugin is told about its credential.
#[derive(Clone, Deserialize)]
#[serde(tag = "mode", rename_all = "camelCase")]
pub enum Credential {
    Live(ApiKey),
    Sample,
    None { reason: String },
}

impl Credential {
    pub fn meta(&self) -> Value {
        match self {
            Credential::Live(key) => json!({
                "mode": "live",
                "appId": key.app_id,
                "accessKey": key.access_key,
                "secretKey": key.secret_key,
            }),
            Credential::Sample => json!({ "mode": "sample" }),
            Credential::None { reason } => json!({ "mode": "none", "reason": reason }),
        }
    }
}

/// Secret storage seam for domain-bound secrets: `CredHelperStore` talks to `nexteda-cred`
/// (keeping `nexteda-host` at zero keyring deps), while tests inject an in-memory store.
pub trait SecretStore: Send + Sync {
    fn get(&self, account: &str) -> Result<Option<String>>;
    fn set(&self, account: &str, secret: &str) -> Result<()>;
    fn delete(&self, account: &str) -> Result<bool>;
}

/// Delegates domain-bound secret storage to `nexteda-cred` next to `nexteda-host`.
pub struct CredHelperStore {
    host_dir: PathBuf,
    data_dir: PathBuf,
}

impl CredHelperStore {
    pub fn for_host(data_dir: &Path) -> Result<Self> {
        let host = std::env::current_exe().context("locate the host executable")?;
        let host_dir = host
            .parent()
            .context("the host executable has no parent directory")?
            .to_path_buf();
        Ok(Self {
            host_dir,
            data_dir: data_dir.to_path_buf(),
        })
    }

    fn domain_id_of(account: &str) -> Result<&str> {
        let rest = account
            .strip_prefix("domain-secret:")
            .context("invalid domain secret account key")?;
        let id = rest
            .split_once('@')
            .map(|(id, _)| id)
            .context("invalid domain secret account key")?;
        validate_credential_id(id)?;
        Ok(id)
    }

    fn command(&self) -> Result<Command> {
        let cmd = helper_in(&self.host_dir, &self.data_dir)?;
        #[cfg(windows)]
        let mut cmd = cmd;
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
        }
        Ok(cmd)
    }
}

#[derive(Deserialize)]
struct DomainGetAnswer {
    found: bool,
    secret: Option<String>,
}

impl SecretStore for CredHelperStore {
    fn get(&self, account: &str) -> Result<Option<String>> {
        let id = Self::domain_id_of(account)?;
        let out = self
            .command()?
            .args(["domain-get", id])
            .stdin(Stdio::null())
            .output()
            .context("start the credential helper")?;
        ensure!(
            out.status.success(),
            "the credential helper failed ({}): {}",
            out.status,
            String::from_utf8_lossy(&out.stderr).trim()
        );
        let Ok(ans) = serde_json::from_slice::<DomainGetAnswer>(&out.stdout) else {
            bail!("the credential helper gave an unreadable answer");
        };
        Ok(if ans.found { ans.secret } else { None })
    }

    fn set(&self, account: &str, secret: &str) -> Result<()> {
        use std::io::Write;
        let id = Self::domain_id_of(account)?;
        let mut child = self
            .command()?
            .args(["domain-set", id])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .context("start the credential helper")?;
        if let Some(mut stdin) = child.stdin.take() {
            writeln!(stdin, "{secret}")?;
        }
        let out = child
            .wait_with_output()
            .context("wait for the credential helper")?;
        ensure!(
            out.status.success(),
            "the credential helper failed ({}): {}",
            out.status,
            String::from_utf8_lossy(&out.stderr).trim()
        );
        Ok(())
    }

    fn delete(&self, account: &str) -> Result<bool> {
        let id = Self::domain_id_of(account)?;
        let out = self
            .command()?
            .args(["domain-delete", id])
            .stdin(Stdio::null())
            .output()
            .context("start the credential helper")?;
        ensure!(
            out.status.success(),
            "the credential helper failed ({}): {}",
            out.status,
            String::from_utf8_lossy(&out.stderr).trim()
        );
        let text = String::from_utf8_lossy(&out.stdout);
        Ok(!text.contains("nothing to remove"))
    }
}

pub struct Credentials {
    data_dir: PathBuf,
    store: Box<dyn SecretStore>,
}

impl Credentials {
    pub fn new(data_dir: &Path, store: Box<dyn SecretStore>) -> Result<Self> {
        ensure!(
            data_dir.is_absolute(),
            "the data directory must be absolute: {}",
            data_dir.display()
        );
        Ok(Self {
            data_dir: data_dir.to_path_buf(),
            store,
        })
    }

    pub fn open_default() -> Result<Self> {
        let dir = default_data_dir()?;
        let store = CredHelperStore::for_host(&dir)?;
        Self::new(&dir, Box::new(store))
    }

    fn bindings_path(&self) -> PathBuf {
        self.data_dir.join("credentials").join(BINDINGS_FILE)
    }

    fn domain_account(&self, id: &str) -> String {
        format!("domain-secret:{id}@{}", self.data_dir.display())
    }

    fn read_bindings(&self) -> Result<BindingsFile> {
        let path = self.bindings_path();
        match fs::read(&path) {
            Ok(raw) => {
                let parsed: BindingsFile = serde_json::from_slice(&raw)
                    .with_context(|| format!("parse {}", path.display()))?;
                ensure!(
                    parsed.version == BINDINGS_VERSION,
                    "unsupported credential bindings version {}",
                    parsed.version
                );
                Ok(parsed)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(BindingsFile {
                version: BINDINGS_VERSION,
                bindings: BTreeMap::new(),
            }),
            Err(e) => Err(e).with_context(|| format!("read {}", path.display())),
        }
    }

    fn save_binding_policy(&self, normalized: &DomainSecretBinding) -> Result<()> {
        let mut file = self.read_bindings()?;
        file.bindings
            .insert(normalized.id.clone(), normalized.clone());
        let path = self.bindings_path();
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).with_context(|| format!("create {}", parent.display()))?;
        }
        write_json_atomic(&path, &file).with_context(|| format!("write {}", path.display()))
    }

    /// Save a domain-bound HTTP secret into `SecretStore` (`nexteda-cred`) and persist its
    /// non-secret authorization policy (domains, injection kind, authorized plugins).
    pub fn bind_domain_secret(
        &self,
        binding: DomainSecretBinding,
        secret: &str,
        allow_local: bool,
    ) -> Result<DomainSecretBinding> {
        let normalized = binding.validate(allow_local)?;
        ensure!(
            (1..=512).contains(&secret.len())
                && secret
                    .bytes()
                    .all(|b| b.is_ascii_graphic() && b != b'\r' && b != b'\n'),
            "secret must be 1..=512 printable ASCII characters without spaces or newlines"
        );
        self.store
            .set(&self.domain_account(&normalized.id), secret)?;
        self.save_binding_policy(&normalized)?;
        Ok(normalized)
    }

    /// Remove a domain-bound secret from both `SecretStore` and `bindings.json`.
    pub fn unbind_domain_secret(&self, id: &str) -> Result<bool> {
        validate_credential_id(id)?;
        let mut file = self.read_bindings()?;
        let had_policy = file.bindings.remove(id).is_some();
        if had_policy {
            let path = self.bindings_path();
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent)
                    .with_context(|| format!("create {}", parent.display()))?;
            }
            write_json_atomic(&path, &file).with_context(|| format!("write {}", path.display()))?;
        }
        let had_secret = self.store.delete(&self.domain_account(id))?;
        Ok(had_policy || had_secret)
    }

    /// List all configured non-secret domain bindings (never returns secret values).
    pub fn list_domain_bindings(&self) -> Result<Vec<DomainSecretBinding>> {
        Ok(self.read_bindings()?.bindings.into_values().collect())
    }

    /// Authorize and fetch `(SecretInjection, secret)` ONLY when:
    /// 1. `plugin_id` declared `credential_id` in its manifest,
    /// 2. the user explicitly authorized `plugin_id` in `bindings.json`, and
    /// 3. `target_host` exactly matches one of the binding's `allowed_domains`.
    pub fn authorize_domain_secret(
        &self,
        plugin_id: &str,
        declared_credentials: &[String],
        credential_id: &str,
        target_host: &str,
    ) -> Result<(SecretInjection, String)> {
        validate_credential_id(credential_id)?;
        ensure!(
            declared_credentials.iter().any(|c| c == credential_id),
            "plugin {plugin_id} did not declare credential {credential_id:?} in its manifest"
        );
        let file = self.read_bindings()?;
        let binding = file.bindings.get(credential_id).with_context(|| {
            format!(
                "credential {credential_id:?} is not configured; run `nexteda-host credentials bind {credential_id} ...`"
            )
        })?;
        ensure!(
            binding.allowed_plugins.contains(plugin_id),
            "plugin {plugin_id} is not authorized to use credential {credential_id:?}"
        );
        let norm_host = target_host
            .trim()
            .trim_end_matches('.')
            .to_ascii_lowercase();
        ensure!(
            binding.allowed_domains.iter().any(|d| d == &norm_host),
            "credential {credential_id:?} is not bound to host {norm_host:?}"
        );
        let secret = self
            .store
            .get(&self.domain_account(credential_id))?
            .with_context(|| {
                format!("credential {credential_id:?} secret missing from credential store")
            })?;
        Ok((binding.injection.clone(), secret))
    }
}

/// `nexteda-cred` next to this program; never one found through `PATH` or in the project.
fn helper() -> Result<Command> {
    let host = std::env::current_exe().context("locate the host executable")?;
    let dir = host
        .parent()
        .context("the host executable has no parent directory")?;
    helper_in(dir, &default_data_dir()?)
}

fn helper_in(dir: &Path, data_dir: &Path) -> Result<Command> {
    let exe = dir.join(format!("nexteda-cred{}", std::env::consts::EXE_SUFFIX));
    ensure!(
        exe.is_file(),
        "the credential helper {} is missing",
        exe.display()
    );
    let mut command = Command::new(exe);
    // Not in the project: Windows also looks for libraries in the current directory.
    command.current_dir(dir).env("NEXTEDA_DATA_DIR", data_dir);
    Ok(command)
}

/// Ask `nexteda-cred` for a legacy `_meta` credential. Blocks while it runs.
pub(crate) fn load(id: &str) -> Credential {
    let asked = helper().and_then(|mut command| {
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
        }
        command
            .args(["get", id])
            .stdin(Stdio::null())
            .output()
            .context("start the credential helper")
    });
    asked
        .and_then(|output| read_answer(&output))
        .unwrap_or_else(|err| Credential::None {
            reason: format!("{err:#}"),
        })
}

/// No error quotes standard output, which may hold a key.
fn read_answer(output: &Output) -> Result<Credential> {
    ensure!(
        output.status.success(),
        "the credential helper failed ({}): {}",
        output.status,
        String::from_utf8_lossy(&output.stderr).trim()
    );
    let Ok(answer) = serde_json::from_slice(&output.stdout) else {
        bail!("the credential helper gave an unreadable answer");
    };
    if let Credential::Live(key) = &answer {
        key.check()?;
    }
    Ok(answer)
}

/// `nexteda-host credentials set|sample|status|remove <id> | bind|list|unbind ...`
pub fn run_cli(args: &[&str]) -> Result<i32> {
    match args {
        // Legacy ApiKey commands forwarded straight to `nexteda-cred` (never `get`).
        ["set" | "sample" | "status" | "remove", _] => {
            let status = helper()?
                .args(args)
                .status()
                .context("start the credential helper")?;
            Ok(status.code().unwrap_or(1))
        }
        ["list"] => {
            let creds = Credentials::open_default()?;
            let bindings = creds.list_domain_bindings()?;
            println!("{}", serde_json::to_string_pretty(&bindings)?);
            Ok(0)
        }
        ["unbind", id] => {
            let creds = Credentials::open_default()?;
            if creds.unbind_domain_secret(id)? {
                println!("{id}: unbound");
            } else {
                println!("{id}: nothing to unbind");
            }
            Ok(0)
        }
        ["bind", id, rest @ ..] => {
            let mut domains = Vec::new();
            let mut plugins = BTreeSet::new();
            let mut injection = SecretInjection::BearerHeader;
            let mut i = 0;
            while i < rest.len() {
                match rest[i] {
                    "--domain" => {
                        let v = rest
                            .get(i + 1)
                            .copied()
                            .ok_or_else(|| anyhow::anyhow!("--domain requires a hostname"))?;
                        domains.push(v.to_owned());
                        i += 2;
                    }
                    "--plugin" => {
                        let v = rest
                            .get(i + 1)
                            .copied()
                            .ok_or_else(|| anyhow::anyhow!("--plugin requires a plugin id"))?;
                        plugins.insert(v.to_owned());
                        i += 2;
                    }
                    "--bearer" => {
                        injection = SecretInjection::BearerHeader;
                        i += 1;
                    }
                    "--header" => {
                        let v = rest
                            .get(i + 1)
                            .copied()
                            .ok_or_else(|| anyhow::anyhow!("--header requires a header name"))?;
                        injection = SecretInjection::Header { name: v.to_owned() };
                        i += 2;
                    }
                    "--query" => {
                        let v = rest
                            .get(i + 1)
                            .copied()
                            .ok_or_else(|| anyhow::anyhow!("--query requires a parameter name"))?;
                        injection = SecretInjection::QueryParam { name: v.to_owned() };
                        i += 2;
                    }
                    other => bail!("unknown flag {other:?}"),
                }
            }
            let normalized = DomainSecretBinding {
                id: (*id).to_owned(),
                allowed_domains: domains,
                injection,
                allowed_plugins: plugins,
            }
            .validate(false)?;
            // Prompt and persist the raw secret directly inside `nexteda-cred` so `nexteda-host`
            // never links `rpassword` or touches the secret during interactive binding.
            let status = helper()?
                .args(["domain-set", &normalized.id])
                .status()
                .context("start the credential helper")?;
            if !status.success() {
                return Ok(status.code().unwrap_or(1));
            }
            let creds = Credentials::open_default()?;
            creds.save_binding_policy(&normalized)?;
            println!(
                "{}: bound to domains {:?} for plugins {:?}",
                normalized.id, normalized.allowed_domains, normalized.allowed_plugins
            );
            Ok(0)
        }
        _ => bail!(
            "usage: nexteda-host credentials set|sample|status|remove {JLCPCB_OPENAPI} | bind <id> --domain <host> --plugin <id> [--bearer|--header <name>|--query <name>] | list | unbind <id>"
        ),
    }
}

#[cfg(test)]
mod tests;
