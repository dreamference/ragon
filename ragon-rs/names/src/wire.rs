//! The request bodies and the bytes a signature covers. Shared by the service and the node client.

use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use serde::{Deserialize, Serialize};

/// The domain tag in front of every signed message, so a signature made for another purpose
/// (or another protocol version) never verifies here.
pub const DOMAIN: &str = "ragon-name-v1";

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ClaimRequest {
    pub name: String,
    pub address: String,
    pub public_key: String,
    pub ts: u64,
    pub signature: String,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct UpdateRequest {
    pub name: String,
    pub address: String,
    pub ts: u64,
    pub signature: String,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ReleaseRequest {
    pub name: String,
    pub ts: u64,
    pub signature: String,
}

/// The bytes signed for an operation. `address` is empty for a release.
pub fn message(op: &str, name: &str, address: &str, ts: u64) -> Vec<u8> {
    format!("{DOMAIN}\n{op}\n{name}\n{address}\n{ts}").into_bytes()
}

pub fn to_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn from_hex(text: &str) -> Option<Vec<u8>> {
    if text.len() % 2 != 0 || !text.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    (0..text.len() / 2)
        .map(|i| u8::from_str_radix(&text[2 * i..2 * i + 2], 16).ok())
        .collect()
}

pub fn sign(key: &SigningKey, op: &str, name: &str, address: &str, ts: u64) -> String {
    to_hex(&key.sign(&message(op, name, address, ts)).to_bytes())
}

/// True only for a well-formed 64-byte signature that verifies under the hex public key.
pub fn verify(public_key_hex: &str, sig_hex: &str, op: &str, name: &str, address: &str, ts: u64) -> bool {
    let Some(pk) = from_hex(public_key_hex).and_then(|b| <[u8; 32]>::try_from(b).ok()) else {
        return false;
    };
    let Some(sg) = from_hex(sig_hex).and_then(|b| <[u8; 64]>::try_from(b).ok()) else {
        return false;
    };
    let Ok(vk) = VerifyingKey::from_bytes(&pk) else {
        return false;
    };
    vk.verify(&message(op, name, address, ts), &Signature::from_bytes(&sg)).is_ok()
}

#[cfg(test)]
mod radix_tests {
    use super::from_hex;

    #[test]
    fn hex_refuses_a_sign_and_non_ascii_digits() {
        assert_eq!(from_hex("0aFF"), Some(vec![0x0a, 0xff]));
        for bad in ["+f", "%+F", "+1+2", "0\u{661}", "zz"] {
            assert_eq!(from_hex(bad), None, "{bad:?}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_round_trips_and_refuses_odd_or_non_hex_text() {
        assert_eq!(to_hex(&[0, 15, 255]), "000fff");
        assert_eq!(from_hex("000fFF"), Some(vec![0, 15, 255]));
        assert_eq!(from_hex(""), Some(vec![]));
        assert_eq!(from_hex("abc"), None);
        assert_eq!(from_hex("zz"), None);
        assert_eq!(from_hex("é1"), None);
    }

    #[test]
    fn hex_refuses_a_sign_so_a_key_has_one_spelling() {
        // `u8::from_str_radix` accepts a leading plus; "+a" must not read as 0x0a.
        assert_eq!(from_hex("+a"), None);
        assert_eq!(from_hex("-1"), None);
        // A key whose first byte is below 0x10, so "0a..." can be respelled "+a...".
        let (key, pk) = (0u8..=255)
            .map(|n| SigningKey::from_bytes(&[n; 32]))
            .map(|k| { let pk = to_hex(k.verifying_key().as_bytes()); (k, pk) })
            .find(|(_, pk)| pk.starts_with('0'))
            .expect("some seed gives a key starting with 0");
        let sig = sign(&key, "claim", "alpha", "8.8.8.8", 5);
        assert!(verify(&pk, &sig, "claim", "alpha", "8.8.8.8", 5));
        let alt = format!("+{}", &pk[1..]);
        assert_eq!(alt.len(), pk.len());
        assert!(!verify(&alt, &sig, "claim", "alpha", "8.8.8.8", 5));
    }

    #[test]
    fn a_signature_covers_the_operation_name_address_and_time() {
        let key = SigningKey::from_bytes(&[1u8; 32]);
        let pk = to_hex(key.verifying_key().as_bytes());
        let sig = sign(&key, "update", "alpha", "8.8.8.8", 100);
        assert!(verify(&pk, &sig, "update", "alpha", "8.8.8.8", 100));
        assert!(!verify(&pk, &sig, "claim", "alpha", "8.8.8.8", 100));
        assert!(!verify(&pk, &sig, "update", "beta", "8.8.8.8", 100));
        assert!(!verify(&pk, &sig, "update", "alpha", "8.8.4.4", 100));
        assert!(!verify(&pk, &sig, "update", "alpha", "8.8.8.8", 101));
    }

    #[test]
    fn verify_refuses_short_long_and_garbled_keys_and_signatures() {
        let key = SigningKey::from_bytes(&[2u8; 32]);
        let pk = to_hex(key.verifying_key().as_bytes());
        let sig = sign(&key, "release", "alpha", "", 9);
        assert!(verify(&pk, &sig, "release", "alpha", "", 9));
        assert!(!verify(&pk[..62], &sig, "release", "alpha", "", 9));
        assert!(!verify(&format!("{pk}00"), &sig, "release", "alpha", "", 9));
        assert!(!verify(&pk, &sig[..126], "release", "alpha", "", 9));
        assert!(!verify(&pk, &format!("{sig}00"), "release", "alpha", "", 9));
        assert!(!verify("", "", "release", "alpha", "", 9));
        assert!(!verify(&pk, &"g".repeat(128), "release", "alpha", "", 9));
    }

    #[test]
    fn the_signed_message_is_domain_separated() {
        let m = String::from_utf8(message("claim", "alpha", "1.2.3.4", 7)).unwrap();
        assert_eq!(m, "ragon-name-v1\nclaim\nalpha\n1.2.3.4\n7");
    }
}
