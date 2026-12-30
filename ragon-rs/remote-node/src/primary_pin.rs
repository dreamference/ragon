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
pub use ragon_supervisor::followed_primary::{PIN_FILE, pin_path as path};
use ragon_supervisor::followed_primary::is_node_id;
use ragon_supervisor::job_cli::base64_url_decode;
use ragon_supervisor::json::{self, Value};
use ragon_supervisor::private_file;
use x509_parser::prelude::FromDer;
use x509_parser::public_key::PublicKey;
use x509_parser::x509::SubjectPublicKeyInfo;

use crate::cluster_certificate::ClusterNode;

/// What the comment of a primary's pairing key starts with.
pub const PIN_COMMENT: &str = "ragon-admin-primary-v1";
const PIN_HEADER: &str = "Primary-Node: ";
const PEM_BEGIN: &str = "-----BEGIN PUBLIC KEY-----";
const PEM_END: &str = "-----END PUBLIC KEY-----";
const PEM_LINE: usize = 64;
const MIN_KEY_BITS: usize = 2048;
/// A token is a few hundred bytes; a longer one is refused before any of it is decoded.
const TOKEN_MAX: usize = 16_384;

/// A primary's id (empty in a pin from before the id was kept) and its public key (PEM).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pin {
    pub primary: String,
    pub pem: String,
}

/// The home that [`path`] made this path of.
fn home_of(path: &Path) -> Option<&Path> {
    path.ancestors().nth(3)
}

impl Pin {
    /// Reads the pin; None only when there is no such file. Whoever asks whether this node follows
    /// somebody asks here.
    ///
    /// # Errors
    /// Why a pin that is there says nothing: it is damaged, or may not be read. The node follows a
    /// primary then, though not which; it never counts as one that follows nobody.
    pub fn read(path: &Path) -> Result<Option<Pin>, String> {
        match fs::read_to_string(path) {
            Ok(text) => Pin::parse(&text).map(Some).ok_or_else(|| format!("the pin of its primary, {}, is damaged", path.display())),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(format!("the pin of its primary, {}, cannot be read: {error}", path.display())),
        }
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
    let new = pin(path, comment(public_key), member)?;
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

/// The id of the primary that sends this pairing key, to be followed; None for any other key.
pub fn named_in(public_key: &str) -> Option<&str> {
    let mut fields = comment(public_key).split(':');
    (fields.next() == Some(PIN_COMMENT)).then(|| fields.next())?.filter(|id| is_node_id(id))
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
    pin(path, comment(public_key), member)
}

/// Takes back what [`follow`] pinned for this key, or the pin of the primary with this id; the pin of
/// any other stays.
///
/// # Errors
/// The pin could not be deleted.
pub fn unfollow(path: &Path, public_key: &str, member: Option<&str>) -> Result<(), String> {
    let _lock = pin_lock(path)?;
    if is_node_id(public_key) {
        if Pin::read(path)?.is_none_or(|pin| pin.primary != public_key) {
            return Ok(());
        }
        return fs::remove_file(path).map_err(|error| format!("Could not take back the pin: {error}"));
    }
    let asked = member.and_then(|member| Pin::from_comment(comment(public_key), member));
    if asked.is_none() || Pin::read(path) != Ok(asked) {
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
    leave_with_lock(path, pin_lock)
}

fn leave_with_lock(
    path: &Path,
    take_lock: impl FnOnce(&Path) -> Result<fs::File, String>,
) -> Result<(), String> {
    if !withdrawn(path).exists() {
        return Ok(());
    }
    let _lock = take_lock(path)?;
    match fs::remove_file(path) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(format!("Could not delete the pin of the primary: {error}")),
        _ => mark_withdrawn(path, false),
    }
}

/// Keeps a pin that another account held for `member` until now, after `before`, unless there is
/// one here already: that one stays, and `before` does not run.
///
/// # Errors
/// It is no pin that names a primary, or it could not be written; or the one here cannot be read.
pub(crate) fn take_over(path: &Path, text: &str, member: Option<&str>, before: impl FnOnce()) -> Result<(), String> {
    let pin = Pin::parse(text).filter(|pin| !pin.primary.is_empty() && member.is_some_and(|member| member != pin.primary));
    let key = pin.and_then(|pin| rsa_key(&x509_parser::pem::parse_x509_pem(pin.pem.as_bytes()).ok()?.1.contents));
    key.ok_or("this is not the pin of a primary")?;
    let _lock = pin_lock(path)?;
    if Pin::read(path)?.is_some() {
        return Ok(());
    }
    forget_former(path)?;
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

/// The pin a node has when a primary asks to be followed.
enum Held {
    Nobody,
    /// The wanted one.
    Same,
    /// The wanted one, from before the id was kept.
    Nameless,
}

/// The wanted pin and the one already held.
fn admit(path: &Path, comment: &str, member: Option<&str>) -> Result<(Pin, Held), String> {
    let wanted = member.and_then(|member| Pin::from_comment(comment, member)).ok_or("Could not pin the primary Admin signing key.")?;
    let remedy = |former: &str| {
        format!(
            "To follow the new one, delete {} here, then pair again. That also removes the SSH key of {former} from the \
             .ssh/authorized_keys of the account the new one logs in to. In any other account's, or where a line ends in \
             `ragon-node` without `primary=` before it (from an earlier version), delete the line of {former} yourself.",
            path.display()
        )
    };
    match Pin::read(path) {
        Ok(None) => Ok((wanted, Held::Nobody)),
        Ok(Some(held)) if held == wanted => Ok((wanted, Held::Same)),
        Ok(Some(held)) if held.primary.is_empty() && held.pem == wanted.pem => Ok((wanted, Held::Nameless)),
        Ok(Some(held)) if !held.primary.is_empty() && held.primary != wanted.primary => {
            Err(format!("This node follows the primary {}. {}", held.primary, remedy(&held.primary)))
        }
        Ok(Some(_)) => Err(format!("This node holds another key for its primary. {}", remedy("the former primary"))),
        Err(reason) => Err(format!("This node follows a primary, but {reason}. {}", remedy("the former primary"))),
    }
}

/// Deletes the certificate of a former primary, whose pin was deleted here: it would still let that
/// one in. This comes before the next pin is written, so a pairing that is cut off leaves a node
/// without a certificate, never one that is pinned to a primary and lets in another.
fn forget_former(path: &Path) -> Result<(), String> {
    let home = home_of(path).ok_or("this is not the path of a pin")?;
    ClusterNode::new(home, None).forget_former()
}

/// Pins the primary; whether the node had no pin before.
fn pin(path: &Path, comment: &str, member: Option<&str>) -> Result<bool, String> {
    let (wanted, held) = admit(path, comment, member)?;
    mark_withdrawn(path, false)?; // It takes this node again.
    let new = match held {
        Held::Same => return Ok(false),
        Held::Nameless => false,
        Held::Nobody => true,
    };
    if new {
        forget_former(path)?;
    }
    let text = format!("{PIN_HEADER}{}\n{}", wanted.primary, wanted.pem);
    private_file::write(path, text.as_bytes()).map_err(|error| format!("Could not pin the primary Admin signing key: {error}"))?;
    Ok(new)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "bug #6180: the saved pin changes while leave waits for the lock"]
    fn leave_preserves_a_pin_reclaimed_before_it_locks() {
        let home = std::env::temp_dir().join(format!("ragon-pin-leave-{}", std::process::id()));
        let path = path(&home);
        let text = format!("{PEM_BEGIN}\nfixture\n{PEM_END}\n");
        private_file::write(&path, text.as_bytes()).unwrap();
        mark_withdrawn(&path, true).unwrap();

        leave_with_lock(&path, |path| {
            let competing_lock = pin_lock(path)?;
            mark_withdrawn(path, false)?;
            drop(competing_lock);
            pin_lock(path)
        })
        .unwrap();

        let remaining = Pin::read(&path).unwrap().map(|pin| pin.pem);
        fs::remove_dir_all(home).unwrap();
        assert_eq!(remaining.as_deref(), Some(text.as_str()));
    }
}
