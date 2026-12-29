//! Shared Ed25519 + DSSE v1 PAE primitives backed by `aws-lc-rs` (#595).
//!
//! Single source of truth for:
//! - RFC 8032 Ed25519 key generation, signing, verification, and key files
//! - Rejection of the small-order Edwards25519 public keys in every encoding
//! - Deterministic `keyid` derivation (`SHA-256("nexteda-ed25519-keyid-v1\0" || pubkey)[..16]`)
//! - DSSE v1 Pre-Authentication Encoding (PAE) and envelope signing/verification
//!
//! Designed to be shared across plugin endorsement (#580) and the Evidence Merkle DAG (#589)
//! without duplicating cryptographic code or introducing a second crypto stack.

use anyhow::{Context, Result, anyhow, bail, ensure};
use aws_lc_rs::rand::{SecureRandom, SystemRandom};
use aws_lc_rs::signature::{ED25519, Ed25519KeyPair, KeyPair, UnparsedPublicKey};
use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD as BASE64, URL_SAFE as BASE64_URL};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs;
use std::io::Write;
use std::path::Path;

/// Standard DSSE `payloadType` for in-toto Attestation Statement v1.
pub const IN_TOTO_PAYLOAD_TYPE: &str = "application/vnd.in-toto+json";

/// The y-coordinates, sign bit cleared, of the 8 small-order points on Edwards25519. A key on one
/// of them verifies signatures nobody made. `p` and `p + 1` also encode y = 0 and y = 1.
const SMALL_ORDER_Y: [[u8; 32]; 7] = [
    y_byte(0x00, 0x00, 0x00),
    y_byte(0x01, 0x00, 0x00),
    // Order 8
    [
        0xc7, 0x17, 0x6a, 0x70, 0x3d, 0x4d, 0xd8, 0x4f, 0xba, 0x3c, 0x0b, 0x76, 0x0d, 0x10, 0x67,
        0x0f, 0x2a, 0x20, 0x53, 0xfa, 0x2c, 0x39, 0xcc, 0xc6, 0x4e, 0xc7, 0xfd, 0x77, 0x92, 0xac,
        0x03, 0x7a,
    ],
    [
        0x26, 0xe8, 0x95, 0x8f, 0xc2, 0xb2, 0x27, 0xb0, 0x45, 0xc3, 0xf4, 0x89, 0xf2, 0xef, 0x98,
        0xf0, 0xd5, 0xdf, 0xac, 0x05, 0xd3, 0xc6, 0x33, 0x39, 0xb1, 0x38, 0x02, 0x88, 0x6d, 0x53,
        0xfc, 0x05,
    ],
    // p - 1, p, p + 1
    y_byte(0xec, 0xff, 0x7f),
    y_byte(0xed, 0xff, 0x7f),
    y_byte(0xee, 0xff, 0x7f),
];

const fn y_byte(first: u8, middle: u8, last: u8) -> [u8; 32] {
    let mut y = [middle; 32];
    y[0] = first;
    y[31] = last;
    y
}

/// DSSE v1 Envelope (`payloadType`, base64 `payload`, and one or more `signatures`). Fields it does
/// not know are ignored and `keyid` may be left out, as the DSSE parsing rules say.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DsseEnvelope {
    pub payload_type: String,
    pub payload: String,
    pub signatures: Vec<DsseSignature>,
}

/// One signature entry inside a [`DsseEnvelope`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DsseSignature {
    #[serde(default)]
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

/// Reject small-order Edwards25519 public keys, in every encoding.
pub fn check_ed25519_pubkey(pubkey: &[u8; 32]) -> Result<()> {
    let mut y = *pubkey;
    y[31] &= 0x7f;
    ensure!(
        !SMALL_ORDER_Y.contains(&y),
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

/// Either base64 alphabet: DSSE signers may use both.
fn decode_base64(text: &str) -> Result<Vec<u8>> {
    BASE64
        .decode(text)
        .or_else(|_| BASE64_URL.decode(text))
        .context("invalid base64")
}

/// Verify a [`DsseEnvelope`] of the expected type against a caller-supplied `keyid -> pubkey` lookup.
///
/// Succeeds if at least one signature matches its resolved public key (and the resolved public
/// key's derived `keyid` matches the signature's `keyid`). Fails closed when the envelope has
/// no signatures, malformed base64, unknown keys, weak keys, or invalid signatures.
pub fn verify_dsse<F>(
    envelope: &DsseEnvelope,
    expected_payload_type: &str,
    mut lookup_pubkey: F,
) -> Result<VerifiedDsse>
where
    F: FnMut(&str) -> Option<[u8; 32]>,
{
    ensure!(
        envelope.payload_type == expected_payload_type,
        "DSSE payloadType is {:?}, not {expected_payload_type:?}",
        envelope.payload_type
    );
    ensure!(
        !envelope.signatures.is_empty(),
        "DSSE envelope carries no signatures"
    );
    let payload = decode_base64(&envelope.payload).context("decode the DSSE payload")?;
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
        let sig_bytes = match decode_base64(&entry.sig) {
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

/// The seed in a key file: 64 hex characters. Anything else is a damaged file, never a key.
pub fn decode_seed(raw: &[u8]) -> Result<[u8; 32]> {
    let text = std::str::from_utf8(raw).map_err(|_| anyhow!("a seed file is 64 hex characters"))?;
    // The error would name a byte of the seed.
    parse_hex_exact::<32>(text.trim()).map_err(|_| anyhow!("a seed file is 64 hex characters"))
}

/// Read a seed file. Refuses links.
pub fn read_seed_file(path: &Path) -> Result<[u8; 32]> {
    let meta = fs::symlink_metadata(path)
        .with_context(|| format!("read Ed25519 key file {}", path.display()))?;
    ensure!(
        meta.is_file(),
        "refusing to read an Ed25519 key from a link or non-regular file: {}",
        path.display()
    );
    let raw =
        fs::read(path).with_context(|| format!("read Ed25519 key file {}", path.display()))?;
    decode_seed(&raw).with_context(|| format!("parse Ed25519 key file {}", path.display()))
}

/// Write a seed file, readable by its owner only on Unix. Never replaces an existing file; two
/// processes that may both create the same key have to take a lock around it.
pub fn write_seed_file(path: &Path, seed: &[u8; 32]) -> Result<()> {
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
    fn small_order_pubkeys_are_rejected_in_every_encoding() {
        for y in SMALL_ORDER_Y {
            for sign in [0x00, 0x80] {
                let mut weak = y;
                weak[31] |= sign;
                let hex = hex_encode(&weak);
                assert!(parse_ed25519_pubkey(&hex).is_err(), "accepted weak {hex}");
                let error = verify_raw(&weak, b"hello", &[0u8; 64]).unwrap_err();
                assert!(error.to_string().contains("small-order"), "{hex}: {error}");
            }
        }
        let (signer, _) = Ed25519Signer::generate().unwrap();
        parse_ed25519_pubkey(signer.pubkey_hex()).unwrap();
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

        let ours = |kid: &str| (kid == signer.key_id()).then_some(*signer.pubkey_bytes());
        let verified = verify_dsse(&env, IN_TOTO_PAYLOAD_TYPE, ours).unwrap();
        assert_eq!(verified.key_id, signer.key_id());
        assert_eq!(verified.payload, payload);

        // An envelope of another type is refused, and so is one that was relabelled to fit.
        assert!(verify_dsse(&env, "application/json", ours).is_err());
        let mut relabelled = env.clone();
        relabelled.payload_type = "application/json".into();
        assert!(verify_dsse(&relabelled, "application/json", ours).is_err());

        let mut tampered = env.clone();
        tampered.payload = BASE64.encode(br#"{"predicateType":"nexteda.check/v2"}"#);
        assert!(verify_dsse(&tampered, IN_TOTO_PAYLOAD_TYPE, ours).is_err());

        // Another key under this keyid, which may well have signed it, an unknown keyid and no
        // signature at all.
        let theirs = |_: &str| Some(*other.pubkey_bytes());
        assert!(verify_dsse(&env, IN_TOTO_PAYLOAD_TYPE, theirs).is_err());
        let mut borrowed = other.sign_dsse(IN_TOTO_PAYLOAD_TYPE, payload).unwrap();
        assert!(verify_dsse(&borrowed, IN_TOTO_PAYLOAD_TYPE, theirs).is_ok());
        borrowed.signatures[0].keyid = signer.key_id().to_owned();
        assert!(verify_dsse(&borrowed, IN_TOTO_PAYLOAD_TYPE, theirs).is_err());
        assert!(verify_dsse(&env, IN_TOTO_PAYLOAD_TYPE, |_| None).is_err());
        let mut unsigned = env.clone();
        unsigned.signatures.clear();
        assert!(verify_dsse(&unsigned, IN_TOTO_PAYLOAD_TYPE, ours).is_err());
    }

    /// What the DSSE parsing rules allow another signer to write.
    #[test]
    fn envelopes_of_other_signers_are_read() {
        let (signer, _) = Ed25519Signer::generate().unwrap();
        let ours = |kid: &str| (kid == signer.key_id()).then_some(*signer.pubkey_bytes());
        // Bytes whose standard base64 has both `+` and `/`.
        let payload = [0xfb, 0xef, 0xbe, 0xff, 0xff, 0xff];
        let env = signer.sign_dsse(IN_TOTO_PAYLOAD_TYPE, &payload).unwrap();
        assert!(env.payload.contains('+') && env.payload.contains('/'));
        let url = |text: &str| text.replace('+', "-").replace('/', "_");
        let foreign = serde_json::json!({
            "payloadType": env.payload_type,
            "payload": url(&env.payload),
            "signatures": [
                { "sig": "AAAA" },
                { "keyid": env.signatures[0].keyid, "sig": url(&env.signatures[0].sig), "cert": "x" },
            ],
            "extra": 1,
        });
        let foreign: DsseEnvelope = serde_json::from_value(foreign).unwrap();
        let verified = verify_dsse(&foreign, IN_TOTO_PAYLOAD_TYPE, ours).unwrap();
        assert_eq!(verified.payload, payload);
    }

    #[test]
    fn a_seed_file_round_trips_and_is_never_replaced_or_half_read() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("keys/device.ed25519");
        assert!(read_seed_file(&path).is_err());
        let (signer, seed) = Ed25519Signer::generate().unwrap();
        write_seed_file(&path, &seed).unwrap();
        assert_eq!(read_seed_file(&path).unwrap(), seed);
        let again = Ed25519Signer::from_seed(&seed).unwrap();
        assert_eq!(again.key_id(), signer.key_id());

        let (_, other) = Ed25519Signer::generate().unwrap();
        assert!(write_seed_file(&path, &other).is_err());
        assert_eq!(read_seed_file(&path).unwrap(), seed);
        assert!(read_seed_file(dir.path()).is_err());

        // Cut off at 32 characters it is still not a (different) key, and the error keeps quiet.
        let text = fs::read(&path).unwrap();
        fs::write(&path, &text[..32]).unwrap();
        assert!(read_seed_file(&path).is_err());
        fs::write(&path, [&b"Z"[..], &text[1..]].concat()).unwrap();
        let error = format!("{:#}", read_seed_file(&path).unwrap_err());
        assert!(!error.contains("0x5a"), "{error}");
    }
}
