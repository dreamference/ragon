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
