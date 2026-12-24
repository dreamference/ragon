//! The public page of a scratch node, as `ragon-admin web public enable --staging` leaves it, and
//! the relay box's PROXY header. Shared by `public_browser.rs`, `public_deny_cli.rs`
//! and `public_windows.rs`.

#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use ragon_web_server::public_wiring;
use serde_json::json;

/// The owner's test name (release rulings 2026-12-20, ruling 9). Never resolved here.
pub const NAME: &str = "ragon-test.dreamference.ai";
pub const TAG: &[u8] = b"0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
pub const AUTHORITY: &str = "Ragon test staging authority";

#[cfg(unix)]
pub fn private(path: &Path, bytes: &[u8]) {
    std::fs::write(path, bytes).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).unwrap();
}

/// Owned by this account, which alone stands in the access list.
#[cfg(windows)]
pub fn private(path: &Path, bytes: &[u8]) {
    let run = |program: &str, args: &[&str]| {
        let done = std::process::Command::new(program).args(args).output().unwrap();
        let said = String::from_utf8_lossy(&done.stdout).into_owned();
        assert!(done.status.success(), "{program} {args:?}: {said}");
        said
    };
    std::fs::write(path, bytes).unwrap();
    let said = run("whoami", &["/user", "/fo", "csv", "/nh"]);
    let me = format!("*{}", said.trim().rsplit('"').nth(1).unwrap());
    let file = path.to_str().unwrap();
    run("icacls", &[file, "/setowner", &me]);
    run("icacls", &[file, "/inheritance:r", "/grant:r", &format!("{me}:F")]);
}

/// A test authority and the staging pair it signs for NAME, written where `ragon-admin web public
/// enable --staging` keeps it; returns the leaf's PEM and the authority's DER.
pub fn staging_pair(home: &Path) -> (String, Vec<u8>) {
    let authority_key = rcgen::KeyPair::generate().unwrap();
    let mut authority = rcgen::CertificateParams::new(Vec::<String>::new()).unwrap();
    authority.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
    authority.distinguished_name.push(rcgen::DnType::CommonName, AUTHORITY);
    authority.key_usages = vec![rcgen::KeyUsagePurpose::KeyCertSign, rcgen::KeyUsagePurpose::CrlSign];
    let authority_cert = authority.self_signed(&authority_key).unwrap();
    let issuer = rcgen::Issuer::new(authority, authority_key);
    let leaf_key = rcgen::KeyPair::generate().unwrap();
    let mut leaf = rcgen::CertificateParams::new(vec![NAME.to_string()]).unwrap();
    leaf.distinguished_name.push(rcgen::DnType::CommonName, NAME);
    leaf.extended_key_usages = vec![rcgen::ExtendedKeyUsagePurpose::ServerAuth];
    let leaf_cert = leaf.signed_by(&leaf_key, &issuer).unwrap();
    let folder = public_wiring::name_folder(home, NAME, true);
    std::fs::create_dir_all(&folder).unwrap();
    private(
        &folder.join("serving.pem"),
        format!("{}{}{}", leaf_key.serialize_pem(), leaf_cert.pem(), authority_cert.pem()).as_bytes(),
    );
    (leaf_cert.pem(), authority_cert.der().to_vec())
}

/// The node's setting for the staging name, its start permission and the tunnel's route secret.
pub fn enable(home: &Path) {
    let config = home.join(".config/dreamference");
    std::fs::create_dir_all(config.join("remote/public")).unwrap();
    let settings = home.join(public_wiring::SETTINGS);
    private(&settings, format!("enabled = true\nname = \"{NAME}\"\nstaging = true\n").as_bytes());
    private(&settings.with_extension("resume"), b"1");
    private(&config.join("remote/public/route-secret"), TAG);
    // The served names as `ragon-admin web public enable` records them (`remote_public_web_store.py`).
    let store = home.join(public_wiring::STORE);
    std::fs::create_dir_all(&store).unwrap();
    // Owner only, as the command keeps it: it refuses a store others can write.
    #[cfg(unix)]
    std::fs::set_permissions(&store, std::fs::Permissions::from_mode(0o700)).unwrap();
    private(&store.join("names.json"), json!({ "project": NAME, "own": null }).to_string().as_bytes());
    assert_eq!(public_wiring::page_names(home), [NAME]);
}

/// The PROXY v2 header the relay box prepends: a client at 203.0.113.7, the route's tag.
pub fn proxy_v2() -> Vec<u8> {
    let mut out = b"\r\n\r\n\0\r\nQUIT\n".to_vec();
    out.extend([0x21, 0x11, 0, 79, 203, 0, 113, 7, 10, 0, 0, 1]);
    out.extend(40000u16.to_be_bytes());
    out.extend(443u16.to_be_bytes());
    out.extend([ragon_web_server::public::ROUTE_TLV, 0, TAG.len() as u8]);
    out.extend(TAG);
    out
}
