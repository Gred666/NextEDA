//! DSSE v1 (Dead Simple Signing Envelope) Ed25519 helpers for the Evidence DAG (#588).
//!
//! Delegates all cryptographic primitives (PAE encoding, small-order public key rejection,
//! deterministic `keyid` derivation, RFC 8032 Ed25519 signing and verification) to the shared
//! workspace crate `nexteda-crypto-ed25519` (#598) so there is a single crypto source of truth.

use anyhow::{Result, ensure};
pub use nexteda_crypto_ed25519::{
    DsseEnvelope, DsseSignature, Ed25519Signer, IN_TOTO_PAYLOAD_TYPE, hex_encode as hex_bytes,
    key_id_of_pubkey, pae, parse_ed25519_pubkey,
};
use nexteda_plugin_sdk::hex_sha256;

/// Sign raw payload bytes into a DSSE v1 envelope with an [`Ed25519Signer`].
///
/// Returns `(node_id, envelope, serialized_bytes)` where `node_id = sha256(serialized_bytes)`.
pub fn sign_ed25519(
    payload_type: &str,
    body: &[u8],
    signer: &Ed25519Signer,
    key_id: &str,
) -> Result<(String, DsseEnvelope, Vec<u8>)> {
    ensure!(!payload_type.is_empty(), "DSSE payloadType cannot be empty");
    ensure!(
        key_id == signer.key_id(),
        "DSSE keyid {key_id:?} does not match signer keyid {:?}",
        signer.key_id()
    );
    let envelope = signer.sign_dsse(payload_type, body)?;
    let bytes = serde_json::to_vec(&envelope)?;
    let node_id = hex_sha256(&bytes);
    Ok((node_id, envelope, bytes))
}

/// Verify a DSSE v1 envelope against `pubkey_hex` for `expected_payload_type`.
///
/// Per DSSE verifier guidelines, returns the decoded payload bytes **only** after
/// cryptographic signature verification over the reconstructed PAE succeeds.
pub fn verify_ed25519(
    envelope: &DsseEnvelope,
    expected_payload_type: &str,
    pubkey_hex: &str,
    expected_key_id: Option<&str>,
) -> Result<Vec<u8>> {
    let pubkey = parse_ed25519_pubkey(pubkey_hex)?;
    let derived_id = key_id_of_pubkey(&pubkey);
    if let Some(wanted) = expected_key_id {
        ensure!(
            wanted == derived_id,
            "expected keyid {wanted:?} does not match pubkey keyid {derived_id:?}"
        );
    }
    let verified = nexteda_crypto_ed25519::verify_dsse(envelope, expected_payload_type, |kid| {
        if kid == derived_id {
            Some(pubkey)
        } else {
            None
        }
    })?;
    Ok(verified.payload)
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::Engine as _;
    use base64::engine::general_purpose::STANDARD as BASE64;

    #[test]
    fn pae_matches_dsse_v1_specification_vector() {
        assert_eq!(
            pae("http://example.com/HelloWorld", b"hello world"),
            b"DSSEv1 29 http://example.com/HelloWorld 11 hello world"
        );
    }

    #[test]
    fn sign_verify_and_reject_tampering_or_type_confusion() {
        let (signer, _seed) = Ed25519Signer::generate().unwrap();
        let pub_hex = signer.pubkey_hex().to_owned();
        let key_id = signer.key_id().to_owned();
        let body = br#"{"_type":"https://in-toto.io/Statement/v1","subject":[]}"#;
        let (node_id, env, raw) =
            sign_ed25519(IN_TOTO_PAYLOAD_TYPE, body, &signer, &key_id).unwrap();
        assert_eq!(node_id, hex_sha256(&raw));

        let decoded = verify_ed25519(&env, IN_TOTO_PAYLOAD_TYPE, &pub_hex, Some(&key_id)).unwrap();
        assert_eq!(decoded, body);

        // Wrong payloadType must fail even if raw signature is unchanged.
        assert!(verify_ed25519(&env, "application/json", &pub_hex, Some(&key_id)).is_err());

        // Swapping payloadType on the envelope itself breaks PAE verification.
        let mut confused = env.clone();
        confused.payload_type = "application/json".into();
        assert!(verify_ed25519(&confused, "application/json", &pub_hex, Some(&key_id)).is_err());

        // Flipping one byte of payload fails verification.
        let mut tampered = env.clone();
        let mut bad_body = body.to_vec();
        bad_body[0] ^= 0x01;
        tampered.payload = BASE64.encode(&bad_body);
        assert!(verify_ed25519(&tampered, IN_TOTO_PAYLOAD_TYPE, &pub_hex, Some(&key_id)).is_err());

        // Verifying with another key fails.
        let (other, _) = Ed25519Signer::generate().unwrap();
        assert!(verify_ed25519(&env, IN_TOTO_PAYLOAD_TYPE, other.pubkey_hex(), None).is_err());

        // Weak identity public key is rejected.
        let mut identity = [0u8; 32];
        identity[0] = 1;
        assert!(parse_ed25519_pubkey(&hex_bytes(&identity)).is_err());
    }
}
