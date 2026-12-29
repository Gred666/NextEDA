//! Shared Ed25519 + DSSE v1 PAE primitives backed by `aws-lc-rs` (#595).
//!
//! Single source of truth for:
//! - RFC 8032 Ed25519 key generation, signing, verification, and secure key-file I/O
//! - Explicit rejection of all 8 small-order Edwards25519 public keys
//! - Deterministic `keyid` derivation (`SHA-256("nexteda-ed25519-keyid-v1\0" || pubkey)[..16]`)
//! - DSSE v1 Pre-Authentication Encoding (PAE) and envelope signing/verification
//!
//! Designed to be shared across plugin endorsement (#580) and the Evidence Merkle DAG (#589)
//! without duplicating cryptographic code or introducing a second crypto stack.

use anyhow::{Context, Result, anyhow, bail, ensure};
use aws_lc_rs::rand::{SecureRandom, SystemRandom};
use aws_lc_rs::signature::{ED25519, Ed25519KeyPair, KeyPair, UnparsedPublicKey};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs;
use std::io::Write;
use std::path::Path;

/// Standard DSSE `payloadType` for in-toto Attestation Statement v1.
pub const IN_TOTO_PAYLOAD_TYPE: &str = "application/vnd.in-toto+json";

/// All 8 small-order points on Edwards25519, explicitly rejected during public-key parsing
/// and signature verification (prevents small-subgroup / malleable-key attacks).
pub const WEAK_ED25519_PUBKEYS: &[[u8; 32]] = &[
    // Identity (0, 1)
    [
        1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        0, 0,
    ],
    // Order 2: (0, -1)
    [
        0xec, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
        0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
        0xff, 0x7f,
    ],
    // Order 4 points
    [
        0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        0, 0,
    ],
    [
        0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        0, 0x80,
    ],
    // Order 8 points
    [
        0xc7, 0x17, 0x6a, 0x70, 0x3d, 0x4d, 0xd8, 0x4f, 0xba, 0x3c, 0x0b, 0x76, 0x0d, 0x10, 0x67,
        0x0f, 0x2a, 0x20, 0x53, 0xfa, 0x2c, 0x39, 0xcc, 0xc6, 0x4e, 0xc7, 0xfd, 0x77, 0x92, 0xac,
        0x03, 0x7a,
    ],
    [
        0xc7, 0x17, 0x6a, 0x70, 0x3d, 0x4d, 0xd8, 0x4f, 0xba, 0x3c, 0x0b, 0x76, 0x0d, 0x10, 0x67,
        0x0f, 0x2a, 0x20, 0x53, 0xfa, 0x2c, 0x39, 0xcc, 0xc6, 0x4e, 0xc7, 0xfd, 0x77, 0x92, 0xac,
        0x03, 0xfa,
    ],
    [
        0x26, 0xe8, 0x95, 0x8f, 0xc2, 0xb2, 0x27, 0xb0, 0x45, 0xc3, 0xf4, 0x89, 0xf2, 0xef, 0x98,
        0xf0, 0xd5, 0xdf, 0xac, 0x05, 0xd3, 0xc6, 0x33, 0x39, 0xb1, 0x38, 0x02, 0x88, 0x6d, 0x53,
        0xfc, 0x05,
    ],
    [
        0x26, 0xe8, 0x95, 0x8f, 0xc2, 0xb2, 0x27, 0xb0, 0x45, 0xc3, 0xf4, 0x89, 0xf2, 0xef, 0x98,
        0xf0, 0xd5, 0xdf, 0xac, 0x05, 0xd3, 0xc6, 0x33, 0x39, 0xb1, 0x38, 0x02, 0x88, 0x6d, 0x53,
        0xfc, 0x85,
    ],
];

/// DSSE v1 Envelope (`payloadType`, base64 `payload`, and one or more `signatures`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DsseEnvelope {
    pub payload_type: String,
    pub payload: String,
    pub signatures: Vec<DsseSignature>,
}

/// One signature entry inside a [`DsseEnvelope`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DsseSignature {
    pub keyid: String,
    pub sig: String,
}

/// Result of verifying a [`DsseEnvelope`]: the verified `keyid` and decoded raw payload bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedDsse {
    pub key_id: String,
    pub payload: Vec<u8>,
}

/// Encode raw bytes as lowercase hex.
pub fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

/// Parse strict lowercase hex into a fixed-size byte array.
pub fn parse_hex_exact<const N: usize>(hex: &str) -> Result<[u8; N]> {
    let bytes = hex.as_bytes();
    ensure!(
        bytes.len() == N * 2,
        "expected {} lowercase hex characters, got {}",
        N * 2,
        bytes.len()
    );
    let mut out = [0u8; N];
    for i in 0..N {
        let hi = decode_lower_nibble(bytes[i * 2])?;
        let lo = decode_lower_nibble(bytes[i * 2 + 1])?;
        out[i] = (hi << 4) | lo;
    }
    Ok(out)
}

fn decode_lower_nibble(b: u8) -> Result<u8> {
    match b {
        b'0'..=b'9' => Ok(b - b'0'),
        b'a'..=b'f' => Ok(b - b'a' + 10),
        _ => bail!("expected lowercase hex character, found byte 0x{b:02x}"),
    }
}

/// Reject small-order Edwards25519 public keys.
pub fn check_ed25519_pubkey(pubkey: &[u8; 32]) -> Result<()> {
    ensure!(
        !WEAK_ED25519_PUBKEYS.contains(pubkey),
        "rejecting weak small-order Ed25519 public key"
    );
    Ok(())
}

/// Parse and validate a 64-char lowercase hex Ed25519 public key, rejecting small-order keys.
pub fn parse_ed25519_pubkey(pubkey_hex: &str) -> Result<[u8; 32]> {
    let bytes = parse_hex_exact::<32>(pubkey_hex.trim())
        .context("Ed25519 public key must be 64 lowercase hex characters")?;
    check_ed25519_pubkey(&bytes)?;
    Ok(bytes)
}

/// Derive a stable 16-char lowercase hex `keyid` from an Ed25519 public key.
pub fn key_id_of_pubkey(pubkey: &[u8; 32]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"nexteda-ed25519-keyid-v1\0");
    hasher.update(pubkey);
    hex_encode(&hasher.finalize())[..16].to_owned()
}

/// DSSE v1 Pre-Authentication Encoding (PAE):
/// `PAE(type, body) = "DSSEv1" SP LEN(type) SP type SP LEN(body) SP body`.
pub fn pae(payload_type: &str, body: &[u8]) -> Vec<u8> {
    let type_bytes = payload_type.as_bytes();
    let prefix = format!("DSSEv1 {} ", type_bytes.len());
    let middle = format!(" {} ", body.len());
    let mut out = Vec::with_capacity(prefix.len() + type_bytes.len() + middle.len() + body.len());
    out.extend_from_slice(prefix.as_bytes());
    out.extend_from_slice(type_bytes);
    out.extend_from_slice(middle.as_bytes());
    out.extend_from_slice(body);
    out
}

/// Generate a fresh 32-byte cryptographically random Ed25519 seed.
pub fn generate_seed() -> Result<[u8; 32]> {
    let mut seed = [0u8; 32];
    SystemRandom::new()
        .fill(&mut seed)
        .map_err(|_| anyhow!("CSPRNG failed while generating Ed25519 seed"))?;
    Ok(seed)
}

/// Verify a raw Ed25519 signature over `message`, explicitly rejecting weak public keys.
pub fn verify_raw(pubkey: &[u8; 32], message: &[u8], signature: &[u8]) -> Result<()> {
    check_ed25519_pubkey(pubkey)?;
    ensure!(
        signature.len() == 64,
        "Ed25519 signature must be 64 bytes, got {}",
        signature.len()
    );
    UnparsedPublicKey::new(&ED25519, pubkey)
        .verify(message, signature)
        .map_err(|_| anyhow!("Ed25519 signature verification failed"))
}

/// Verify a [`DsseEnvelope`] against a caller-supplied `keyid -> pubkey` lookup.
///
/// Succeeds if at least one signature matches its resolved public key (and the resolved public
/// key's derived `keyid` matches the signature's `keyid`). Fails closed when the envelope has
/// no signatures, malformed base64, unknown keys, weak keys, or invalid signatures.
pub fn verify_dsse<F>(envelope: &DsseEnvelope, mut lookup_pubkey: F) -> Result<VerifiedDsse>
where
    F: FnMut(&str) -> Option<[u8; 32]>,
{
    ensure!(
        !envelope.payload_type.is_empty(),
        "DSSE envelope payloadType must not be empty"
    );
    ensure!(
        !envelope.signatures.is_empty(),
        "DSSE envelope carries no signatures"
    );
    let payload = BASE64
        .decode(envelope.payload.as_bytes())
        .context("decode DSSE base64 payload")?;
    let signing_input = pae(&envelope.payload_type, &payload);
    let mut last_err = anyhow!("no matching trusted key found in DSSE signatures");
    for entry in &envelope.signatures {
        let Some(pubkey) = lookup_pubkey(&entry.keyid) else {
            continue;
        };
        if check_ed25519_pubkey(&pubkey).is_err() {
            last_err = anyhow!("weak Ed25519 public key for keyid {}", entry.keyid);
            continue;
        }
        if key_id_of_pubkey(&pubkey) != entry.keyid {
            last_err = anyhow!("keyid mismatch for resolved public key {}", entry.keyid);
            continue;
        }
        let sig_bytes = match BASE64.decode(entry.sig.as_bytes()) {
            Ok(b) => b,
            Err(_) => {
                last_err = anyhow!("invalid base64 signature for keyid {}", entry.keyid);
                continue;
            }
        };
        match verify_raw(&pubkey, &signing_input, &sig_bytes) {
            Ok(()) => {
                return Ok(VerifiedDsse {
                    key_id: entry.keyid.clone(),
                    payload,
                });
            }
            Err(err) => last_err = err,
        }
    }
    Err(last_err)
}

/// An in-memory Ed25519 signing keypair with cached public key and derived `keyid`.
pub struct Ed25519Signer {
    pair: Ed25519KeyPair,
    pubkey: [u8; 32],
    pubkey_hex: String,
    key_id: String,
}

impl Ed25519Signer {
    /// Generate a brand-new random signer, returning `(signer, raw_32_byte_seed)`.
    pub fn generate() -> Result<(Self, [u8; 32])> {
        let seed = generate_seed()?;
        let signer = Self::from_seed(&seed)?;
        Ok((signer, seed))
    }

    /// Construct a signer deterministically from a 32-byte RFC 8032 seed.
    pub fn from_seed(seed: &[u8; 32]) -> Result<Self> {
        let pair = Ed25519KeyPair::from_seed_unchecked(seed)
            .map_err(|_| anyhow!("construct Ed25519 keypair from 32-byte seed"))?;
        Self::from_keypair(pair)
    }

    /// Construct a signer from a PKCS#8 v1/v2 document.
    pub fn from_pkcs8(pkcs8: &[u8]) -> Result<Self> {
        let pair = Ed25519KeyPair::from_pkcs8_maybe_unchecked(pkcs8)
            .map_err(|_| anyhow!("parse Ed25519 PKCS#8 private key"))?;
        Self::from_keypair(pair)
    }

    fn from_keypair(pair: Ed25519KeyPair) -> Result<Self> {
        let pub_slice = pair.public_key().as_ref();
        ensure!(
            pub_slice.len() == 32,
            "unexpected Ed25519 public key length: {}",
            pub_slice.len()
        );
        let mut pubkey = [0u8; 32];
        pubkey.copy_from_slice(pub_slice);
        check_ed25519_pubkey(&pubkey)?;
        let pubkey_hex = hex_encode(&pubkey);
        let key_id = key_id_of_pubkey(&pubkey);
        Ok(Self {
            pair,
            pubkey,
            pubkey_hex,
            key_id,
        })
    }

    /// Load an existing 32-byte seed file (64-char hex or raw 32 bytes), or create a new one
    /// with restrictive permissions (0600 on Unix) if absent. Refuses symlinks.
    pub fn load_or_create_seed_file(path: &Path) -> Result<Self> {
        match fs::symlink_metadata(path) {
            Ok(meta) => {
                ensure!(
                    !meta.file_type().is_symlink() && meta.is_file(),
                    "refusing to read Ed25519 key from symlink or non-regular file: {}",
                    path.display()
                );
                let raw = fs::read(path)
                    .with_context(|| format!("read Ed25519 key file {}", path.display()))?;
                let seed = decode_seed_file_bytes(&raw)
                    .with_context(|| format!("parse Ed25519 seed file {}", path.display()))?;
                Self::from_seed(&seed)
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                let (signer, seed) = Self::generate()?;
                write_seed_file(path, &seed)?;
                Ok(signer)
            }
            Err(err) => Err(err).with_context(|| format!("stat Ed25519 key {}", path.display())),
        }
    }

    pub fn pubkey_bytes(&self) -> &[u8; 32] {
        &self.pubkey
    }

    pub fn pubkey_hex(&self) -> &str {
        &self.pubkey_hex
    }

    pub fn key_id(&self) -> &str {
        &self.key_id
    }

    /// Sign arbitrary message bytes with Ed25519, returning the 64-byte signature.
    pub fn sign_raw(&self, message: &[u8]) -> [u8; 64] {
        let sig = self.pair.sign(message);
        let mut out = [0u8; 64];
        out.copy_from_slice(sig.as_ref());
        out
    }

    /// Sign raw payload bytes into a DSSE v1 envelope.
    pub fn sign_dsse(&self, payload_type: &str, payload: &[u8]) -> Result<DsseEnvelope> {
        ensure!(
            !payload_type.is_empty(),
            "DSSE payloadType must not be empty"
        );
        let sig = self.sign_raw(&pae(payload_type, payload));
        Ok(DsseEnvelope {
            payload_type: payload_type.to_owned(),
            payload: BASE64.encode(payload),
            signatures: vec![DsseSignature {
                keyid: self.key_id.clone(),
                sig: BASE64.encode(sig),
            }],
        })
    }
}

fn decode_seed_file_bytes(raw: &[u8]) -> Result<[u8; 32]> {
    if raw.len() == 32 {
        let mut seed = [0u8; 32];
        seed.copy_from_slice(raw);
        return Ok(seed);
    }
    let text = std::str::from_utf8(raw).context("seed file must be 32 raw bytes or 64-char hex")?;
    parse_hex_exact::<32>(text.trim())
}

fn write_seed_file(path: &Path, seed: &[u8; 32]) -> Result<()> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)
            .with_context(|| format!("create parent directory {}", parent.display()))?;
    }
    let encoded = format!("{}\n", hex_encode(seed));
    let mut opts = fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut file = opts
        .open(path)
        .with_context(|| format!("create Ed25519 key file {}", path.display()))?;
    file.write_all(encoded.as_bytes())?;
    file.sync_all()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rfc8032_test_vector_1_matches_bit_for_bit() {
        // RFC 8032 Section 7.1 TEST 1 (empty message)
        let seed = parse_hex_exact::<32>(
            "9d61b19deffd5a60ba844af492ec2cc44449c5697b326919703bac031cae7f60",
        )
        .unwrap();
        let expected_pub = "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a";
        let expected_sig = "e5564300c360ac729086e2cc806e828a84877f1eb8e5d974d873e06522490155\
5fb8821590a33bacc61e39701cf9b46bd25bf5f0595bbe24655141438e7a100b";

        let signer = Ed25519Signer::from_seed(&seed).unwrap();
        assert_eq!(signer.pubkey_hex(), expected_pub);
        let sig = signer.sign_raw(b"");
        assert_eq!(hex_encode(&sig), expected_sig);
        verify_raw(signer.pubkey_bytes(), b"", &sig).unwrap();
    }

    #[test]
    fn all_eight_small_order_pubkeys_are_rejected() {
        assert_eq!(WEAK_ED25519_PUBKEYS.len(), 8);
        for weak in WEAK_ED25519_PUBKEYS {
            let hex = hex_encode(weak);
            assert!(parse_ed25519_pubkey(&hex).is_err(), "accepted weak {hex}");
            assert!(verify_raw(weak, b"hello", &[0u8; 64]).is_err());
        }
    }

    #[test]
    fn dsse_pae_matches_specification_and_rejects_tampering() {
        assert_eq!(
            pae("http://example.com/HelloWorld", b"hello world"),
            b"DSSEv1 29 http://example.com/HelloWorld 11 hello world"
        );
        let (signer, _) = Ed25519Signer::generate().unwrap();
        let (other, _) = Ed25519Signer::generate().unwrap();
        let payload = br#"{"predicateType":"nexteda.check/v1"}"#;
        let env = signer.sign_dsse(IN_TOTO_PAYLOAD_TYPE, payload).unwrap();

        let verified = verify_dsse(&env, |kid| {
            (kid == signer.key_id()).then_some(*signer.pubkey_bytes())
        })
        .unwrap();
        assert_eq!(verified.key_id, signer.key_id());
        assert_eq!(verified.payload, payload);

        // Tampering payloadType fails PAE verification
        let mut wrong_type = env.clone();
        wrong_type.payload_type = "application/json".into();
        assert!(verify_dsse(&wrong_type, |_| Some(*signer.pubkey_bytes())).is_err());

        // Wrong key fails
        assert!(verify_dsse(&env, |_| Some(*other.pubkey_bytes())).is_err());

        // Unknown key fails closed
        assert!(verify_dsse(&env, |_| None).is_err());
    }

    #[test]
    fn seed_file_round_trips_and_rejects_non_regular_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("keys/device.ed25519");
        let created = Ed25519Signer::load_or_create_seed_file(&path).unwrap();
        let reloaded = Ed25519Signer::load_or_create_seed_file(&path).unwrap();
        assert_eq!(created.pubkey_hex(), reloaded.pubkey_hex());
        assert_eq!(created.key_id(), reloaded.key_id());
        assert!(Ed25519Signer::load_or_create_seed_file(dir.path()).is_err());
    }
}
