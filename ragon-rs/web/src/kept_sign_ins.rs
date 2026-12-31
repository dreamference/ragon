//! The browsers' hand-overs of `web_login.rs` on disk, so that they outlive a restart of `ragon web`
//! (specs/DREAMFERENCE_AUTH.md §5.8). A sandboxed command can read the state folder, so nothing in the
//! file is a credential: the refresh tokens are sealed with a key made from the browser's cookie, of
//! which the server keeps only the hash.

use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use aws_lc_rs::aead;
use ragon_supervisor::private_file;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// What seals one browser's tokens.
#[derive(Clone)]
pub(crate) struct Key([u8; 32]);

impl std::fmt::Debug for Key {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Key")
    }
}

/// The key of the browser whose cookie is `secret`. The hash of the cookie, which is on disk, says
/// nothing about it.
pub(crate) fn key(secret: &str) -> Key {
    Key(Sha256::new().chain_update(b"ragon web kept sign-in\0").chain_update(secret).finalize().into())
}

#[derive(Deserialize, Serialize)]
pub(crate) struct Tokens {
    /// The session's newest refresh token.
    pub(crate) next: String,
    /// The last two the browser held.
    pub(crate) browser: String,
    pub(crate) asked: String,
}

/// One browser's hand-over as the file has it.
#[derive(Clone, Deserialize, Serialize)]
pub(crate) struct Kept {
    /// The hash of the browser's cookie.
    pub(crate) cookie: String,
    pub(crate) account: String,
    pub(crate) session: Option<u64>,
    nonce: [u8; aead::NONCE_LEN],
    sealed: Vec<u8>,
}

impl Kept {
    /// What the seal also covers: nobody can put it under another account, session or cookie.
    fn covered(&self) -> aead::Aad<Vec<u8>> {
        aead::Aad::from(serde_json::json!([self.cookie, self.account, self.session]).to_string().into_bytes())
    }

    pub(crate) fn seal(key: &Key, cookie: &str, account: &str, session: Option<u64>, tokens: &Tokens) -> Option<Kept> {
        let nonce: [u8; aead::NONCE_LEN] = rand::random();
        let mut kept = Kept { cookie: cookie.to_string(), account: account.to_string(), session, nonce, sealed: serde_json::to_vec(tokens).ok()? };
        let covered = kept.covered();
        cipher(key)?.seal_in_place_append_tag(aead::Nonce::assume_unique_for_key(nonce), covered, &mut kept.sealed).ok()?;
        Some(kept)
    }

    pub(crate) fn open(&self, key: &Key) -> Option<Tokens> {
        let mut sealed = self.sealed.clone();
        let text = cipher(key)?.open_in_place(aead::Nonce::assume_unique_for_key(self.nonce), self.covered(), &mut sealed).ok()?;
        serde_json::from_slice(text).ok()
    }
}

fn cipher(key: &Key) -> Option<aead::LessSafeKey> {
    Some(aead::LessSafeKey::new(aead::UnboundKey::new(&aead::AES_256_GCM, &key.0).ok()?))
}

/// The file in the state folder. Its own folder is closed to everyone but the user.
pub(crate) fn file(state: &Path) -> PathBuf {
    state.join("sign-ins").join("browsers.json")
}

/// The newest `most` hand-overs of `file`; none when it is missing or damaged.
pub(crate) fn load(file: &Path, most: usize) -> Vec<Kept> {
    let mut all: Vec<Kept> = std::fs::read(file).ok().and_then(|text| serde_json::from_slice(&text).ok()).unwrap_or_default();
    all.drain(..all.len().saturating_sub(most));
    all
}

/// Replaces `file` with `all`. When that fails the old one goes too: the tokens in it are spent, and
/// presenting one would end its session.
pub(crate) fn save(file: &Path, all: &[Kept]) {
    let written = if all.is_empty() {
        Ok(false)
    } else {
        serde_json::to_vec(all).map_err(std::io::Error::other).and_then(|text| private_file::write(file, &text)).map(|()| true)
    };
    if let Err(error) = &written {
        eprintln!("ragon web: the browsers' sign-ins could not be kept for the next start: {error}");
    }
    if !matches!(written, Ok(true))
        && let Err(error) = std::fs::remove_file(file)
        && error.kind() != ErrorKind::NotFound
    {
        eprintln!("ragon web: the kept sign-ins could not be removed: {error}");
    }
}
