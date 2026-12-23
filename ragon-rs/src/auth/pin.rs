//! The CA pinning store: `~/.ragon/nodes/<node id>/ca.pem` (spec §6, §15).
//!
//! Written at first contact with a node id and at pairing; a different CA presented later for the
//! same id is a [`Outcome::Changed`]. The pinned CA is also added to the user's own trust store
//! (never the system's) so browsers and the desktop app warn about nothing.

use std::path::{Path, PathBuf};

use anyhow::Context;

/// What a presented CA means against the store.
#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    /// First contact: the CA was stored at this path.
    Pinned(PathBuf),
    /// The stored CA is the presented one.
    Known(PathBuf),
    /// The stored CA is another one.
    Changed,
}

/// The pinned CA of a node id under `codex_home`. The id is reduced to a safe folder name.
pub fn path(codex_home: &Path, node_id: &str) -> PathBuf {
    let safe: String = node_id.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.' { c } else { '_' }).collect();
    codex_home.join("nodes").join(safe.trim_matches('.')).join("ca.pem")
}

/// Whether any node is paired with this machine: a pinned CA of one is stored. Reads a folder only.
pub fn any(codex_home: &Path) -> bool {
    std::fs::read_dir(codex_home.join("nodes")).is_ok_and(|nodes| nodes.flatten().any(|node| node.path().join("ca.pem").is_file()))
}

/// The certificate's text without line endings and spacing, so a CRLF copy compares equal.
fn canonical(pem: &str) -> String {
    pem.split_whitespace().collect()
}

/// Pins `presented` for `node_id` when none is stored; otherwise compares.
///
/// # Errors
/// The store cannot be written.
pub fn check_or_pin(codex_home: &Path, node_id: &str, presented: &str) -> anyhow::Result<Outcome> {
    let target = path(codex_home, node_id);
    let _lock = lock_pins(&target)?;
    match held_matches(&target, presented)? {
        Some(true) => Ok(Outcome::Known(target)),
        Some(false) => Ok(Outcome::Changed),
        None => {
            write_private(&target, presented.as_bytes())?;
            Ok(Outcome::Pinned(target))
        }
    }
}

fn lock_pins(target: &Path) -> anyhow::Result<std::fs::File> {
    let dir = target.parent().context("a pin has no folder")?;
    std::fs::create_dir_all(dir)?;
    let file = std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(dir.join(".pins.lock"))?;
    file.lock()?;
    Ok(file)
}

fn held_matches(path: &Path, presented: &str) -> std::io::Result<Option<bool>> {
    match std::fs::read_to_string(path) {
        Ok(stored) => Ok(Some(canonical(&stored) == canonical(presented))),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

/// Who holds `id` here, for a refusal: the node's name when `node.json` is for that id, else the id.
fn holder(home: &Path, id: &str) -> String {
    std::fs::read_to_string(home.join("node.json"))
        .ok()
        .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
        .filter(|record| record["node"].as_str() == Some(id))
        .and_then(|record| record["name"].as_str().filter(|name| !name.is_empty()).map(str::to_string))
        .unwrap_or_else(|| id.to_string())
}

/// Checks both certificates against the held pins under one lock and, when `store` is set, writes
/// the missing ones before releasing it. A bundle that claims an id this computer holds under
/// another certificate is refused, naming the node that holds it.
fn bundle_pins_locked(home: &Path, id: &str, gate: &str, web: &str, store: bool) -> anyhow::Result<()> {
    let target = path(home, id);
    let _lock = lock_pins(&target)?;
    let pairs = [(&target, gate), (&target.with_file_name("web-ca.pem"), web)];
    for (path, pem) in &pairs {
        if !pem.is_empty() && held_matches(path, pem)? == Some(false) {
            anyhow::bail!(
                "The join file's certificate for {id} differs from the one this computer holds for {}. Nothing was changed; \
                 if that node was set up again, run `ragon node remote reset-pin --node {id}` first, otherwise ask the node's owner.",
                holder(home, id)
            );
        }
    }
    if store {
        for (path, pem) in &pairs {
            if !pem.is_empty() && held_matches(path, pem)?.is_none() {
                write_private(path, pem.as_bytes())?;
            }
        }
    }
    Ok(())
}

/// Checks both certificates against the held pins and stores nothing.
pub(crate) fn check_bundle_pins(home: &Path, id: &str, gate: &str, web: &str) -> anyhow::Result<()> {
    bundle_pins_locked(home, id, gate, web, false)
}

/// Check both certificates before adding either, under one lock, so a refusal and a write cannot
/// be split by another join. An old bundle cannot erase a held pin.
pub(crate) fn bundle_pins(home: &Path, id: &str, gate: &str, web: &str) -> anyhow::Result<()> {
    bundle_pins_locked(home, id, gate, web, true)
}

/// Forgets the node's local web and gate pins. Returns whether a pin was removed.
pub fn reset(codex_home: &Path, node_id: &str) -> bool {
    let gate = path(codex_home, node_id);
    let Ok(_lock) = lock_pins(&gate) else { return false };
    let removed_web = match std::fs::remove_file(gate.with_file_name("web-ca.pem")) {
        Ok(()) => true,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
        Err(_) => return false,
    };
    match std::fs::remove_file(gate) {
        Ok(()) => true,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => removed_web,
        Err(_) => false,
    }
}

/// Writes a file only the current user can read, making its folders.
pub(crate) fn write_private(target: &Path, contents: &[u8]) -> anyhow::Result<()> {
    let dir = target.parent().context("a pin has no folder")?;
    std::fs::create_dir_all(dir).with_context(|| format!("could not make {}", dir.display()))?;
    let staging = dir.join(format!(".{}.{}.tmp", target.file_name().map_or_else(String::new, |n| n.to_string_lossy().into_owned()), std::process::id()));
    {
        use std::io::Write;
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&staging).with_context(|| format!("could not write {}", staging.display()))?;
        file.write_all(contents)?;
    }
    std::fs::rename(&staging, target).inspect_err(|_| {
        let _ = std::fs::remove_file(&staging);
    })?;
    restrict_to_current_user(target);
    Ok(())
}

/// The arguments of the command that leaves a Windows file to the current user alone: no inherited
/// entries, full control for the user. Codex sets mode 0600 on Unix only (spec §15).
pub fn windows_acl_args(file: &Path, user: &str) -> Vec<String> {
    vec![file.to_string_lossy().into_owned(), "/inheritance:r".into(), "/grant:r".into(), format!("{user}:(F)")]
}

/// Restricts a file to the current user on Windows; a no-op elsewhere (the mode did it).
pub fn restrict_to_current_user(file: &Path) {
    #[cfg(windows)]
    if let Ok(user) = std::env::var("USERNAME") {
        let _ = std::process::Command::new("icacls").args(windows_acl_args(file, &user)).output();
    }
    #[cfg(not(windows))]
    let _ = file;
}

/// The commands that add a CA file to the user's own trust store on `os` (`linux`, `macos`,
/// `windows`), each as a program and arguments. Nothing is system-wide.
pub fn trust_commands(os: &str, home: &Path, pem: &Path, name: &str) -> Vec<Vec<String>> {
    let pem_text = pem.to_string_lossy().into_owned();
    match os {
        "linux" => vec![vec![
            "certutil".into(),
            "-d".into(),
            format!("sql:{}", home.join(".pki").join("nssdb").display()),
            "-A".into(),
            "-t".into(),
            "C,,".into(),
            "-n".into(),
            format!("ragon-{name}"),
            "-i".into(),
            pem_text,
        ]],
        "macos" => vec![vec![
            "security".into(),
            "add-trusted-cert".into(),
            "-r".into(),
            "trustRoot".into(),
            "-k".into(),
            home.join("Library").join("Keychains").join("login.keychain-db").to_string_lossy().into_owned(),
            pem_text,
        ]],
        "windows" => vec![vec!["certutil".into(), "-user".into(), "-addstore".into(), "Root".into(), pem_text]],
        _ => Vec::new(),
    }
}

/// Where the user's certificate directory keeps the copy the desktop app reads (Linux).
pub fn user_certificate_copy(home: &Path, name: &str) -> PathBuf {
    home.join(".local").join("share").join("ca-certificates").join(format!("ragon-{name}.crt"))
}

/// Adds the pinned CA to the user's trust store, best effort: a missing tool or a refusal only
/// means a browser warns, so nothing here stops a start.
pub fn import_into_trust_store(pem: &Path, node_id: &str) {
    let Some(home) = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")).map(PathBuf::from) else { return };
    let name: String = node_id.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-').collect();
    if cfg!(target_os = "linux") {
        let copy = user_certificate_copy(&home, &name);
        if let Some(dir) = copy.parent() {
            let _ = std::fs::create_dir_all(dir);
            let _ = std::fs::copy(pem, &copy);
        }
    }
    for command in trust_commands(std::env::consts::OS, &home, pem, &name) {
        let Some((program, args)) = command.split_first() else { continue };
        let _ = std::process::Command::new(program).args(args).stdin(std::process::Stdio::null()).output();
    }
}

#[cfg(test)]
mod bundle_tests {
    use super::*;

    #[test]
    fn concurrent_joins_never_mix_two_nodes_pins() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path();
        let start = std::sync::Barrier::new(2);
        let claim = |value| {
            start.wait();
            bundle_pins(root, "id", value, value).is_ok()
        };
        std::thread::scope(|scope| {
            let first = scope.spawn(|| claim("first"));
            let second = scope.spawn(|| claim("second"));
            assert_ne!(first.join().unwrap(), second.join().unwrap());
        });
        let gate = path(root, "id");
        let held = std::fs::read_to_string(&gate).unwrap();
        bundle_pins(root, "id", "", "").unwrap();
        assert_eq!(std::fs::read_to_string(&gate).unwrap(), held);
        let web = gate.with_file_name("web-ca.pem");
        assert_eq!(std::fs::read_to_string(&web).unwrap(), held);
        assert!(reset(root, "id"));
        assert!(!gate.exists() && !web.exists());
        assert!(!reset(root, "id"));
    }
}
