//! The key this computer signs with, and the keys of others whose records count here. Both are the
//! user's and lie in the user data directory: a project folder may come from anyone.

use crate::unix_ms;
use anyhow::{Context, Result, ensure};
use nexteda_crypto_ed25519::{
    Ed25519Signer, decode_seed, generate_seed, key_id_of_pubkey, parse_ed25519_pubkey,
    write_seed_file,
};
use nexteda_sandbox::fs_util::is_link_or_reparse;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{ErrorKind, Write as _};
use std::path::{Path, PathBuf};
use std::sync::Arc;

const KEY_FILE: &str = "evidence-ed25519.key";
const TRUSTED_FILE: &str = "trusted-signers.json";
const MAX_NAME_CHARS: usize = 80;

/// This computer's signing key.
#[derive(Clone)]
pub struct Identity(Arc<Ed25519Signer>);

impl std::fmt::Debug for Identity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Identity({})", self.key_id())
    }
}

impl Identity {
    /// The user's key, made the first time.
    ///
    /// Written in place and under a lock, never by renaming: where `NEXTEDA_DATA_DIR` points into
    /// AppData renames may fail (`docs/PITFALLS/host.md`).
    pub fn load_or_create(data_dir: &Path) -> Result<Self> {
        let path = data_dir.join(KEY_FILE);
        let failed = || {
            format!(
                "NextEDA signs what it records with a key in {}; make that folder writable or set NEXTEDA_DATA_DIR",
                path.display()
            )
        };
        let _lock = lock(data_dir, KEY_FILE).with_context(failed)?;
        if let Some(text) = read_plain(&path).with_context(failed)? {
            if let Ok(seed) = decode_seed(&text) {
                return Self::from_seed(&seed);
            }
            // Not to be repaired, and no reason to keep projects shut: what it signed can still be
            // checked, it only reads as signed by a key nobody here has confirmed.
            let aside = data_dir.join(format!("{KEY_FILE}.damaged-{}", unix_ms()));
            fs::copy(&path, &aside).with_context(failed)?;
            fs::remove_file(&path).with_context(failed)?;
            eprintln!(
                "nexteda warning: {} was damaged; it is now {} and a new key takes its place",
                path.display(),
                aside.display()
            );
        }
        let seed = generate_seed()?;
        write_seed_file(&path, &seed).with_context(failed)?;
        Self::from_seed(&seed)
    }

    pub fn from_seed(seed: &[u8; 32]) -> Result<Self> {
        Ok(Self(Arc::new(Ed25519Signer::from_seed(seed)?)))
    }

    pub(crate) fn signer(&self) -> &Ed25519Signer {
        &self.0
    }

    /// 64 hex characters.
    pub fn public_key(&self) -> &str {
        self.0.pubkey_hex()
    }

    /// Short name of the key, for people to compare.
    pub fn key_id(&self) -> &str {
        self.0.key_id()
    }
}

/// Somebody else whose records count here as if they had been written on this computer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrustedSigner {
    /// What the user calls them.
    pub name: String,
    pub since_unix_ms: u64,
}

/// By public key, not by its short name: that is only for people.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Trusted {
    signers: BTreeMap<String, TrustedSigner>,
}

impl Trusted {
    /// A list that cannot be read counts as empty: then fewer records count, never more.
    pub fn load(data_dir: &Path) -> Self {
        let path = data_dir.join(TRUSTED_FILE);
        read_list(&path).unwrap_or_else(|err| {
            eprintln!("nexteda warning: nobody else's records count: {err:#}");
            Self::default()
        })
    }

    /// Only after a person said so.
    pub fn add(data_dir: &Path, public_key: &str, name: &str) -> Result<Self> {
        let name = Self::check_name(name)?;
        parse_ed25519_pubkey(public_key)?;
        change(data_dir, |list| {
            let signer = TrustedSigner {
                name: name.to_owned(),
                since_unix_ms: unix_ms(),
            };
            list.signers.insert(public_key.to_owned(), signer);
        })
    }

    pub fn check_name(name: &str) -> Result<&str> {
        let name = name.trim();
        ensure!(
            !name.is_empty()
                && name.chars().count() <= MAX_NAME_CHARS
                && !name.chars().any(char::is_control),
            "name whose key this is, in at most {MAX_NAME_CHARS} characters"
        );
        Ok(name)
    }

    pub fn remove(data_dir: &Path, public_key: &str) -> Result<Self> {
        change(data_dir, |list| {
            list.signers.remove(public_key);
        })
    }

    pub fn get(&self, public_key: &str) -> Option<&TrustedSigner> {
        self.signers.get(public_key)
    }
}

/// Short name of a public key, for people to compare.
pub fn key_id(public_key: &str) -> Result<String> {
    Ok(key_id_of_pubkey(&parse_ed25519_pubkey(public_key)?))
}

fn read_list(path: &Path) -> Result<Trusted> {
    let Some(bytes) = read_plain(path)? else {
        return Ok(Trusted::default());
    };
    serde_json::from_slice(&bytes).with_context(|| format!("read {}", path.display()))
}

fn change(data_dir: &Path, edit: impl FnOnce(&mut Trusted)) -> Result<Trusted> {
    let _lock = lock(data_dir, TRUSTED_FILE)?;
    let path = data_dir.join(TRUSTED_FILE);
    // Not taken for empty here: that would drop everybody on it.
    let mut list = read_list(&path)?;
    edit(&mut list);
    let mut file = File::create(&path).with_context(|| format!("write {}", path.display()))?;
    file.write_all(&serde_json::to_vec_pretty(&list)?)?;
    file.sync_all()?;
    Ok(list)
}

fn lock(data_dir: &Path, name: &str) -> Result<File> {
    fs::create_dir_all(data_dir)?;
    let path: PathBuf = data_dir.join(format!("{name}.lock"));
    // Only looked at: on Windows a file somebody has locked cannot be read.
    is_plain(&path)?;
    let lock = File::create(path)?;
    lock.lock()?;
    Ok(lock)
}

/// `None` when there is no such file. Refuses links.
pub(crate) fn read_plain(path: &Path) -> Result<Option<Vec<u8>>> {
    if !is_plain(path)? {
        return Ok(None);
    }
    let read = fs::read(path).with_context(|| format!("read {}", path.display()))?;
    Ok(Some(read))
}

/// Whether it is there; an error when it is anything but a plain file.
fn is_plain(path: &Path) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(false),
        Err(err) => Err(err).with_context(|| format!("read {}", path.display())),
        Ok(meta) => {
            ensure!(
                meta.is_file() && !is_link_or_reparse(&meta),
                "{} is not a regular file",
                path.display()
            );
            Ok(true)
        }
    }
}
