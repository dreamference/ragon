//! `ragon update`, end to end: the real `update_release` path (release lookup, signed-sums check,
//! download, checksum, swap) against a release server on loopback, into a temporary install
//! folder. Only GitHub is stood in for; the downloads, the signature check and the file swap are
//! the shipped code. The server and the signing key are the test's own (see `ReleaseSource`).

use super::*;
use crate::release_signature::testing::{key_line, sign};
use ed25519_dalek::SigningKey;
use flate2::{Compression, write::GzEncoder};
use std::io::{Read, Write};
use std::net::{Ipv4Addr, TcpListener};

const OLD: &str = "0.9.10";
const CANDIDATE: &str = "0.9.11-rc.1";

fn program(version_line: &str) -> Vec<u8> {
    format!("#!/bin/sh\necho '{version_line}'\n").into_bytes()
}

fn gz(bytes: &[u8]) -> Vec<u8> {
    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(bytes).unwrap();
    encoder.finish().unwrap()
}

/// A release the way GitHub prints it, served on loopback until the process ends.
struct Served {
    api: String,
}

fn serve(tag: &str, prerelease: bool, signer: &SigningKey, tamper: bool) -> Served {
    let target = target().expect("a supported test machine");
    let mut assets: Vec<(String, Vec<u8>)> = Vec::new();
    let mut per_target = String::new();
    for (name, body) in [
        ("ragon", program(&format!("ragon {}", tag.trim_start_matches('v')))),
        (CODE_MODE_HOST, program("code mode host from the release")),
    ] {
        let archive = gz(&body);
        per_target.push_str(&format!("{}  {name}-{target}.gz\n", hex_sha256(&archive)));
        let shipped = if tamper && name == CODE_MODE_HOST { gz(b"something else") } else { archive };
        assets.push((format!("{name}-{target}.gz"), shipped));
    }
    assets.push((format!("ragon-{target}.sha256sums"), per_target.clone().into_bytes()));
    let sums: String = assets
        .iter()
        .map(|(name, body)| format!("{}  {name}\n", hex_sha256(body)))
        .collect();
    let signature = sign(sums.as_bytes(), signer, release_signature::RELEASE_NAMESPACE);
    assets.push((release_signature::SUMS_ASSET.into(), sums.into_bytes()));
    assets.push((release_signature::SIGNATURE_ASSET.into(), signature.into_bytes()));

    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let document = serde_json::json!({
        "tag_name": tag,
        "draft": false,
        "prerelease": prerelease,
        "assets": assets.iter().enumerate().map(|(index, (name, _))| serde_json::json!({
            "name": name, "url": format!("{base}/assets/{index}"),
        })).collect::<Vec<_>>(),
    })
    .to_string();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let mut request = [0u8; 2048];
            let read = stream.read(&mut request).unwrap_or(0);
            let line = String::from_utf8_lossy(&request[..read]);
            let path = line.split_whitespace().nth(1).unwrap_or("").to_string();
            let (code, body) = if path.ends_with("/releases/latest") {
                (200, document.clone().into_bytes())
            } else if let Some(index) = path.strip_prefix("/assets/").and_then(|i| i.parse::<usize>().ok()) {
                (200, assets[index].1.clone())
            } else {
                (404, b"{\"message\": \"Not Found\"}".to_vec())
            };
            let head = format!("HTTP/1.1 {code} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
            let _ = stream.write_all(head.as_bytes());
            let _ = stream.write_all(&body);
        }
    });
    Served { api: format!("{base}/") }
}

/// An install folder holding release 0.9.10's `ragon`, which prints its version as the real one does.
fn installed_old() -> (tempfile::TempDir, PathBuf) {
    use std::os::unix::fs::PermissionsExt;
    let root = tempfile::tempdir().unwrap();
    let bin = root.path().join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let ragon = bin.join("ragon");
    std::fs::write(&ragon, program(&format!("ragon {OLD}"))).unwrap();
    std::fs::set_permissions(&ragon, std::fs::Permissions::from_mode(0o755)).unwrap();
    (root, bin)
}

fn version_of(bin: &Path) -> String {
    installed_launcher_version(bin, "ragon").unwrap()
}

fn update(release: &Served, bin: &Path, signer: &SigningKey, offer_prerelease: bool) -> anyhow::Result<()> {
    update_with(release, bin, signer, offer_prerelease, None)
}

fn update_with(
    release: &Served,
    bin: &Path,
    signer: &SigningKey,
    offer_prerelease: bool,
    record: Option<ragon_update_rollback::Layout>,
) -> anyhow::Result<()> {
    let source = ReleaseSource {
        api: release.api.clone(),
        install_dir: Some(bin.to_path_buf()),
        extra_keys: parse_keys_for_test(signer),
        offer_prerelease,
        running: Some(OLD),
        record,
    };
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(update_release_from(source))
}

fn parse_keys_for_test(signer: &SigningKey) -> Vec<[u8; 32]> {
    release_signature::parse_keys(&key_line(signer)).unwrap()
}

#[test]
fn a_candidate_release_replaces_the_installed_one_with_everything_it_carries() {
    let key = SigningKey::from_bytes(&[7; 32]);
    let release = serve(&format!("v{CANDIDATE}"), true, &key, false);
    let (_root, bin) = installed_old();
    update(&release, &bin, &key, true).expect("the candidate installs");
    assert_eq!(version_of(&bin), CANDIDATE);
    let host = std::fs::read_to_string(bin.join(CODE_MODE_HOST)).expect("the host program came too");
    assert!(host.contains("code mode host from the release"));
}

#[test]
fn a_pre_release_is_not_offered_as_an_update_and_nothing_changes() {
    let key = SigningKey::from_bytes(&[7; 32]);
    let release = serve(&format!("v{CANDIDATE}"), true, &key, false);
    let (_root, bin) = installed_old();
    let error = update(&release, &bin, &key, false).unwrap_err();
    assert!(format!("{error:#}").contains("pre-release"), "{error:#}");
    assert_eq!(version_of(&bin), OLD);
    assert!(!bin.join(CODE_MODE_HOST).exists());
}

#[test]
fn a_download_that_fails_its_checksum_leaves_the_installed_release_whole() {
    let key = SigningKey::from_bytes(&[7; 32]);
    let release = serve("v0.9.11", false, &key, true);
    let (_root, bin) = installed_old();
    let error = update(&release, &bin, &key, false).unwrap_err();
    assert!(format!("{error:#}").contains("does not match its checksum"), "{error:#}");
    assert_eq!(version_of(&bin), OLD, "the old ragon must still be the one installed");
    assert!(!bin.join(CODE_MODE_HOST).exists());
}

#[test]
fn a_release_signed_by_a_key_nobody_trusts_installs_nothing() {
    let attacker = SigningKey::from_bytes(&[8; 32]);
    let trusted = SigningKey::from_bytes(&[7; 32]);
    let release = serve("v0.9.11", false, &attacker, false);
    let (_root, bin) = installed_old();
    let error = update(&release, &bin, &trusted, false).unwrap_err();
    assert!(format!("{error:#}").contains("does not trust"), "{error:#}");
    assert_eq!(version_of(&bin), OLD);
    assert!(!bin.join(CODE_MODE_HOST).exists());
}

#[test]
fn an_unfinished_update_or_rollback_stops_the_update_before_it_asks_for_a_release() {
    use ragon_update_rollback::{Folders, Installed, Layout};
    let key = SigningKey::from_bytes(&[7; 32]);
    let (root, bin) = installed_old();
    let folders = Folders { generations: root.path().join("generations"), state: root.path().join("state") };
    let installed = Installed { client: Some(bin.clone()), user: Some("501".into()), ..Installed::default() };
    let layout = Layout::mac(&folders, &installed);
    std::fs::create_dir_all(&layout.state).unwrap();
    // A record that cannot be read counts as unfinished: nobody knows what it would have said.
    std::fs::write(layout.record(), "{").unwrap();
    let nobody = Served { api: "http://127.0.0.1:1/".into() };
    let error = update_with(&nobody, &bin, &key, true, Some(layout.clone())).unwrap_err();
    assert!(format!("{error:#}").contains("the update record"), "{error:#}");
    assert_eq!(version_of(&bin), OLD);

    // Another update holds the shared lock.
    std::fs::remove_file(layout.record()).unwrap();
    let held = ragon_update_rollback::before_update(&layout).unwrap().expect("the lock is free");
    let error = update_with(&nobody, &bin, &key, true, Some(layout.clone())).unwrap_err();
    assert!(format!("{error:#}").contains("another update or rollback is running"), "{error:#}");
    drop(held);

    // No record and nobody else: the update runs as before.
    let release = serve(&format!("v{CANDIDATE}"), true, &key, false);
    update_with(&release, &bin, &key, true, Some(layout)).expect("the candidate installs");
    assert_eq!(version_of(&bin), CANDIDATE);
}
