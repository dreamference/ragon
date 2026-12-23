//! The one primary this node follows, on a node without Python (macOS, Windows): the primary's
//! Admin signing key, pinned at pairing, and the check of what that primary signed.
//!
//! The rules and the file are the Linux node's (dreamference/node/node_admin_runtime.py
//! `pairing_refusal`, `read_pin`; node_admin_hop.py `hop_claims`). A primary sends its key as the
//! comment of the pairing key it asks this node to authorise; a sender that is no primary (a
//! laptop that only runs jobs here) sends none and is authorised as before.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use aws_lc_rs::signature::{RSA_PKCS1_2048_8192_SHA256, UnparsedPublicKey};
use ragon_supervisor::job_cli::base64_url_decode;
use ragon_supervisor::json::{self, Value};
use ragon_supervisor::private_file;
use x509_parser::prelude::FromDer;
use x509_parser::public_key::PublicKey;
use x509_parser::x509::SubjectPublicKeyInfo;

pub const PIN_FILE: &str = "primary-jwt.pub.pem";
/// What the comment of a primary's pairing key starts with.
pub const PIN_COMMENT: &str = "ragon-admin-primary-v1";
const PIN_HEADER: &str = "Primary-Node: ";
const PEM_BEGIN: &str = "-----BEGIN PUBLIC KEY-----";
const PEM_END: &str = "-----END PUBLIC KEY-----";
const PEM_LINE: usize = 64;
const MIN_KEY_BITS: usize = 2048;
/// A token is a few hundred bytes; a longer one is refused before any of it is decoded.
const TOKEN_MAX: usize = 16_384;
const NODE_ID_MAX: usize = 64;

/// A primary's id (empty in a pin from before the id was kept) and its public key (PEM).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pin {
    pub primary: String,
    pub pem: String,
}

/// Where the pin of the account whose home is `home` is kept.
pub fn path(home: &Path) -> PathBuf {
    home.join(".config").join("dreamference").join(PIN_FILE)
}

fn is_node_id(id: &str) -> bool {
    id.len() <= NODE_ID_MAX
        && id.as_bytes().first().is_some_and(u8::is_ascii_alphanumeric)
        && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

impl Pin {
    /// Reads the pin; None when there is none, or none that can be read.
    pub fn read(path: &Path) -> Option<Pin> {
        Pin::parse(&fs::read_to_string(path).ok()?)
    }

    fn parse(text: &str) -> Option<Pin> {
        if text.starts_with(PEM_BEGIN) {
            return Some(Pin { primary: String::new(), pem: text.into() });
        }
        let (line, pem) = text.split_once('\n')?;
        let primary = line.strip_prefix(PIN_HEADER)?;
        is_node_id(primary).then(|| Pin { primary: primary.into(), pem: pem.into() })
    }

    /// Reads the pin a primary's pairing key carries for `member`, this node.
    fn from_comment(comment: &str, member: &str) -> Option<Pin> {
        let fields: Vec<&str> = comment.splitn(4, ':').collect();
        let [PIN_COMMENT, primary, target, encoded] = fields[..] else { return None };
        if !is_node_id(primary) || primary == target || target != member || encoded.contains(['-', '_']) {
            return None;
        }
        let der = base64_url_decode(&encoded.replace('+', "-").replace('/', "_")).ok()?;
        rsa_key(&der)?;
        let lines: Vec<&str> = encoded.as_bytes().chunks(PEM_LINE).filter_map(|line| std::str::from_utf8(line).ok()).collect();
        Some(Pin { primary: primary.into(), pem: format!("{PEM_BEGIN}\n{}\n{PEM_END}\n", lines.join("\n")) })
    }

    /// The claims of a token this primary signed (RS256); None for any other token.
    pub fn claims(&self, token: &str) -> Option<Value> {
        if token.len() > TOKEN_MAX {
            return None;
        }
        let parts: Vec<&str> = token.split('.').collect();
        let [head, claims, signature] = parts[..] else { return None };
        let object = |part: &str| -> Option<Value> {
            let value = json::parse(&String::from_utf8(base64_url_decode(part).ok()?).ok()?).ok()?;
            matches!(value, Value::Object(_)).then_some(value)
        };
        if object(head)?.get("alg").and_then(Value::as_str) != Some("RS256") {
            return None;
        }
        let (_, block) = x509_parser::pem::parse_x509_pem(self.pem.as_bytes()).ok()?;
        UnparsedPublicKey::new(&RSA_PKCS1_2048_8192_SHA256, rsa_key(&block.contents)?)
            .verify(format!("{head}.{claims}").as_bytes(), &base64_url_decode(signature).ok()?)
            .ok()?;
        object(claims)
    }
}

/// The RSA key (PKCS#1) in a public key's DER; None for another kind of key or a short one.
fn rsa_key(der: &[u8]) -> Option<Vec<u8>> {
    let (rest, key) = SubjectPublicKeyInfo::from_der(der).ok()?;
    match key.parsed().ok()? {
        PublicKey::RSA(rsa) if rest.is_empty() && rsa.key_size() >= MIN_KEY_BITS => Some(key.subject_public_key.data.to_vec()),
        _ => None,
    }
}

/// Takes the lock on the file at `path`, making it and its folder when missing: one holder at a
/// time among all processes. It ends when the file is dropped, and with its process.
pub(crate) fn lock(path: &Path) -> io::Result<fs::File> {
    if let Some(folder) = path.parent() {
        fs::create_dir_all(folder)?;
    }
    let file = fs::OpenOptions::new().read(true).write(true).create(true).truncate(false).open(path)?;
    file.lock()?;
    Ok(file)
}

/// Pins the primary whose pairing key this is (nothing for a key that carries no pin), then runs
/// `grant`, which authorises the key. Both happen under the pin's lock, the Linux node's
/// (`pin_lock`), and a pin this call made is taken back when `grant` fails.
///
/// # Errors
/// Why the key must not be authorised (this node follows another primary, or the pin is not one
/// made for this node), or what `grant` answered.
pub fn keep(path: &Path, public_key: &str, member: Option<&str>, grant: impl FnOnce() -> Result<(), String>) -> Result<(), String> {
    if !is_primarys(public_key) {
        return grant();
    }
    let _lock = pin_lock(path)?;
    let new = !path.exists();
    pin(path, comment(public_key), member)?;
    grant().inspect_err(|_| {
        if new {
            let _ = fs::remove_file(path);
        }
    })
}

/// Whether a primary sent this pairing key, to be followed.
pub fn is_primarys(public_key: &str) -> bool {
    comment(public_key).split(':').next() == Some(PIN_COMMENT)
}

fn comment(public_key: &str) -> &str {
    public_key.split_whitespace().last().unwrap_or_default()
}

fn pin_lock(path: &Path) -> Result<fs::File, String> {
    lock(&path.with_extension("lock")).map_err(|error| format!("Could not pin the primary Admin signing key: {error}"))
}

/// The first half of [`keep`], for a pin that another account asks for: pins the primary whose
/// pairing key this is, and returns whether the node had no pin before.
///
/// # Errors
/// As [`keep`].
pub fn follow(path: &Path, public_key: &str, member: Option<&str>) -> Result<bool, String> {
    let _lock = pin_lock(path)?;
    let new = !path.exists();
    pin(path, comment(public_key), member).map(|()| new)
}

/// Takes back what [`follow`] pinned for this key; the pin of any other key stays.
///
/// # Errors
/// The pin could not be deleted.
pub fn unfollow(path: &Path, public_key: &str, member: Option<&str>) -> Result<(), String> {
    let _lock = pin_lock(path)?;
    let asked = member.and_then(|member| Pin::from_comment(comment(public_key), member));
    if asked.is_none() || Pin::read(path) != asked {
        return Ok(());
    }
    fs::remove_file(path).map_err(|error| format!("Could not take back the pin: {error}"))
}

/// The mark beside the pin at `path`: the primary that it names took its certificate back, which it
/// does when it removes this node.
fn withdrawn(path: &Path) -> PathBuf {
    path.with_extension("withdrawn")
}

/// Notes whether the pinned primary, by a request it signed, is removing this node ([`leave`]).
///
/// # Errors
/// The mark could not be written or deleted.
pub(crate) fn mark_withdrawn(path: &Path, leaving: bool) -> Result<(), String> {
    let mark = withdrawn(path);
    let done = if leaving { private_file::write(&mark, b"") } else { fs::remove_file(&mark) };
    match done {
        Err(error) if leaving || error.kind() != io::ErrorKind::NotFound => Err(format!("could not note who removes this node: {error}")),
        _ => Ok(()),
    }
}

/// Ends the pairing with the primary that is removing this node: its pin goes, so that another one
/// may take the node. The pin stays when that primary took nothing back: then a key is removed that
/// is not known to be its own (a laptop's that only runs jobs here).
///
/// # Errors
/// The pin could not be deleted.
pub fn leave(path: &Path) -> Result<(), String> {
    if !withdrawn(path).exists() {
        return Ok(());
    }
    let _lock = pin_lock(path)?;
    match fs::remove_file(path) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(format!("Could not delete the pin of the primary: {error}")),
        _ => mark_withdrawn(path, false),
    }
}

/// Keeps a pin that another account held for `member` until now, after `before`, unless there is
/// one here already: that one stays, and `before` does not run.
///
/// # Errors
/// It is no pin that names a primary, or it could not be written.
pub(crate) fn take_over(path: &Path, text: &str, member: Option<&str>, before: impl FnOnce()) -> Result<(), String> {
    let pin = Pin::parse(text).filter(|pin| !pin.primary.is_empty() && member.is_some_and(|member| member != pin.primary));
    let key = pin.and_then(|pin| rsa_key(&x509_parser::pem::parse_x509_pem(pin.pem.as_bytes()).ok()?.1.contents));
    key.ok_or("this is not the pin of a primary")?;
    let _lock = pin_lock(path)?;
    if path.exists() {
        return Ok(());
    }
    before();
    private_file::write(path, text.as_bytes()).map_err(|error| format!("Could not pin the primary Admin signing key: {error}"))
}

/// The primary whose pairing key this is, when `member` may follow it: the pin that [`keep`] would
/// write. Nothing is written.
///
/// # Errors
/// The key carries no pin made for `member`, or this node follows another primary.
pub fn admissible(path: &Path, public_key: &str, member: Option<&str>) -> Result<Pin, String> {
    admit(path, comment(public_key), member).map(|(wanted, _)| wanted)
}

/// The wanted pin and whether it is the one already held.
fn admit(path: &Path, comment: &str, member: Option<&str>) -> Result<(Pin, bool), String> {
    let wanted = member.and_then(|member| Pin::from_comment(comment, member)).ok_or("Could not pin the primary Admin signing key.")?;
    let remedy = format!("To follow the new one, delete {} here, then pair again.", path.display());
    if path.exists() {
        match Pin::read(path) {
            Some(held) if held == wanted => return Ok((wanted, true)),
            // A pin from before the id was kept: the same key, now with its id.
            Some(held) if held.primary.is_empty() && held.pem == wanted.pem => {}
            Some(held) if !held.primary.is_empty() && held.primary != wanted.primary => {
                return Err(format!("This node follows the primary {}. {remedy}", held.primary));
            }
            _ => return Err(format!("This node holds another key for its primary. {remedy}")),
        }
    }
    Ok((wanted, false))
}

fn pin(path: &Path, comment: &str, member: Option<&str>) -> Result<(), String> {
    let (wanted, held) = admit(path, comment, member)?;
    mark_withdrawn(path, false)?; // It takes this node again.
    if held {
        return Ok(());
    }
    let text = format!("{PIN_HEADER}{}\n{}", wanted.primary, wanted.pem);
    private_file::write(path, text.as_bytes()).map_err(|error| format!("Could not pin the primary Admin signing key: {error}"))
}
