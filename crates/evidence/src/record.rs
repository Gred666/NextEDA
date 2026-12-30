//! One signed record: writing it, and telling whether it can be relied on.

use crate::key::{Identity, Trusted};
use crate::unix_ms;
use anyhow::{Context, Result, ensure};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use nexteda_crypto_ed25519::{
    DsseEnvelope, IN_TOTO_PAYLOAD_TYPE, hex_encode, key_id_of_pubkey, parse_ed25519_pubkey,
    verify_dsse,
};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fmt;
use std::sync::{Arc, PoisonError, RwLock};

const STATEMENT: &str = "https://in-toto.io/Statement/v1";
const PREDICATES: &str = "https://github.com/Gred666/NextEDA/evidence";
/// Raised when a reader of this version would misread what is written.
const VERSION: u32 = 1;

/// What a record is about. A record of one kind is never taken for one of another.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// A tool was called: with what, over which content, and what came out.
    Activity,
    /// Something was concluded.
    Conclusion,
    /// A package was handed over: these files, as they left this computer.
    Delivery,
}

impl Kind {
    fn name(self) -> &'static str {
        match self {
            Self::Activity => "activity",
            Self::Conclusion => "conclusion",
            Self::Delivery => "delivery",
        }
    }
}

/// Content the record is about, by name and SHA-256: what any in-toto reader looks at.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Subject {
    pub name: String,
    pub digest: BTreeMap<String, String>,
}

impl Subject {
    pub fn new(name: impl Into<String>, sha256: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            digest: BTreeMap::from([("sha256".to_owned(), sha256.into())]),
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Statement<T> {
    #[serde(rename = "_type")]
    statement: String,
    subject: Vec<Subject>,
    predicate_type: String,
    predicate: Predicate<T>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Predicate<T> {
    /// One key signs for all of a user's projects; without this a record would pass in any of them.
    project: String,
    /// Public key, so that no second file is needed to check the record.
    signer: String,
    signed_unix_ms: u64,
    body: T,
}

/// A record ready to be written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sealed {
    /// SHA-256 of what was signed.
    pub id: String,
    pub bytes: Vec<u8>,
    pub signed_unix_ms: u64,
}

/// Whose record it is. In each case the signature holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Standing {
    /// Written on this computer.
    Own,
    /// By somebody the user confirmed, under the name the user gave them.
    Confirmed(String),
    /// Nobody here has said whose key this is. Anyone can make a key.
    Stranger,
}

impl Standing {
    /// Whether what the record says may be relied on here.
    pub fn counts(&self) -> bool {
        !matches!(self, Self::Stranger)
    }
}

/// A record whose signature holds and which belongs to this project.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Signed<T> {
    pub id: String,
    pub standing: Standing,
    pub public_key: String,
    pub signed_unix_ms: u64,
    pub body: T,
}

impl<T> Signed<T> {
    /// Short name of the key, for people to compare.
    pub fn key_id(&self) -> String {
        crate::key_id(&self.public_key).unwrap_or_default()
    }
}

/// Why a record says nothing here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refused {
    /// Not signed, changed since, or not a record at all.
    Broken(String),
    /// Genuine, but of another project.
    OtherProject,
    /// Genuine, by a NextEDA that knows more than this one.
    Newer,
}

impl fmt::Display for Refused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Broken(why) => write!(f, "not written by NextEDA, or changed since ({why})"),
            Self::OtherProject => f.write_str("copied here from another project"),
            Self::Newer => f.write_str("written by a newer NextEDA; update NextEDA to use it"),
        }
    }
}

impl std::error::Error for Refused {}

/// Signs and checks the records of one project. Clones share the list of whose records count.
#[derive(Debug, Clone)]
pub struct Notary {
    identity: Identity,
    trusted: Arc<RwLock<Trusted>>,
    project: String,
}

impl Notary {
    pub fn new(identity: Identity, trusted: Trusted, project: impl Into<String>) -> Self {
        Self {
            identity,
            trusted: Arc::new(RwLock::new(trusted)),
            project: project.into(),
        }
    }

    pub fn identity(&self) -> &Identity {
        &self.identity
    }

    pub fn trusted(&self) -> Trusted {
        self.trusted
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    pub fn project(&self) -> &str {
        &self.project
    }

    /// From now on go by this list.
    pub fn trust(&self, trusted: Trusted) {
        *self.trusted.write().unwrap_or_else(PoisonError::into_inner) = trusted;
    }

    /// Whose record this is, as the list stands now.
    pub fn standing(&self, public_key: &str) -> Standing {
        if public_key == self.identity.public_key() {
            return Standing::Own;
        }
        let trusted = self.trusted.read().unwrap_or_else(PoisonError::into_inner);
        match trusted.get(public_key) {
            Some(signer) => Standing::Confirmed(signer.name.clone()),
            None => Standing::Stranger,
        }
    }

    pub fn seal<T: Serialize>(
        &self,
        kind: Kind,
        subject: Vec<Subject>,
        body: &T,
    ) -> Result<Sealed> {
        ensure!(!subject.is_empty(), "a record has to be about something");
        let signed_unix_ms = unix_ms();
        let payload = serde_json::to_vec(&Statement {
            statement: STATEMENT.to_owned(),
            subject,
            predicate_type: format!("{PREDICATES}/{}/v{VERSION}", kind.name()),
            predicate: Predicate {
                project: self.project.clone(),
                signer: self.identity.public_key().to_owned(),
                signed_unix_ms,
                body,
            },
        })?;
        let envelope = self
            .identity
            .signer()
            .sign_dsse(IN_TOTO_PAYLOAD_TYPE, &payload)?;
        Ok(Sealed {
            id: id_of(&payload),
            bytes: serde_json::to_vec(&envelope)?,
            signed_unix_ms,
        })
    }

    pub fn open<T: DeserializeOwned>(
        &self,
        kind: Kind,
        bytes: &[u8],
    ) -> Result<Signed<T>, Refused> {
        let (id, payload, public_key) =
            verified(bytes).map_err(|err| Refused::Broken(format!("{err:#}")))?;
        let broken = |err: serde_json::Error| Refused::Broken(err.to_string());
        // The body last: one of another version need not have the fields expected here.
        let head: Statement<serde_json::Value> =
            serde_json::from_slice(&payload).map_err(broken)?;
        let version = head
            .predicate_type
            .strip_prefix(PREDICATES)
            .and_then(|rest| rest.strip_prefix('/')?.strip_prefix(kind.name()))
            .and_then(|rest| rest.strip_prefix("/v")?.parse::<u32>().ok());
        match version {
            Some(VERSION) => {}
            Some(newer) if newer > VERSION => return Err(Refused::Newer),
            _ => {
                return Err(Refused::Broken(format!(
                    "not a record of a {}",
                    kind.name()
                )));
            }
        }
        if head.predicate.project != self.project {
            return Err(Refused::OtherProject);
        }
        Ok(Signed {
            id,
            standing: self.standing(&public_key),
            public_key,
            signed_unix_ms: head.predicate.signed_unix_ms,
            body: serde_json::from_value(head.predicate.body).map_err(broken)?,
        })
    }
}

/// The project a record says it belongs to, if its signature holds.
pub(crate) fn project_of(bytes: &[u8]) -> Option<String> {
    let (_, payload, _) = verified(bytes).ok()?;
    let head: Statement<serde_json::Value> = serde_json::from_slice(&payload).ok()?;
    Some(head.predicate.project)
}

fn id_of(payload: &[u8]) -> String {
    hex_encode(&Sha256::digest(payload))
}

/// Id, signed bytes and public key of an envelope whose signature is by the key it names itself.
fn verified(bytes: &[u8]) -> Result<(String, Vec<u8>, String)> {
    #[derive(Deserialize)]
    struct Head {
        predicate: Signer,
    }
    #[derive(Deserialize)]
    struct Signer {
        signer: String,
    }
    let envelope: DsseEnvelope = serde_json::from_slice(bytes).context("not a signed record")?;
    let claimed = BASE64.decode(&envelope.payload).context("not base64")?;
    let head: Head = serde_json::from_slice(&claimed).context("names no signer")?;
    let key = parse_ed25519_pubkey(&head.predicate.signer)?;
    let key_id = key_id_of_pubkey(&key);
    let checked = verify_dsse(&envelope, IN_TOTO_PAYLOAD_TYPE, |id| {
        (id == key_id).then_some(key)
    })?;
    let payload = checked.payload;
    Ok((id_of(&payload), payload, hex_encode(&key)))
}
