//! `ragon-forge secure`, `prepare` and `setup`, run as the built binary: what each leaves on disk,
//! and what `setup` asks of Forgejo (a stand-in script here, which records every call).

#![cfg(unix)]

use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;

fn forge(args: &[&str], root: &Path, install: &Path) -> (i32, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_ragon-forge"))
        .args(args)
        .arg("--root")
        .arg(root)
        .env("RAGON_FORGE_INSTALL", install)
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout).into_owned() + &String::from_utf8_lossy(&out.stderr);
    (out.status.code().unwrap_or(-1), text)
}

#[test]
fn secure_makes_the_folders_and_closes_the_root() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("forge");
    std::fs::create_dir(&root).unwrap();
    std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o755)).unwrap();

    let (code, text) = forge(&["secure"], &root, dir.path());
    assert_eq!(code, 3, "{text}");
    assert!(text.contains("secure needs --account"), "{text}");
    assert!(!root.join("secrets").exists(), "a refused run makes nothing");

    let (code, text) = forge(&["secure", "--account", "ragon-node"], &root, dir.path());
    assert_eq!(code, 0, "{text}");
    for folder in ["data", "secrets", "dumps"] {
        assert!(root.join(folder).is_dir(), "{folder}: {text}");
    }
    let mode = std::fs::metadata(&root).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o700, "others can still enter the forge's folder: {mode:o}");
}

#[test]
fn prepare_writes_the_config_with_the_ports_it_is_given() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("forge");
    let found = dir.path().join("found.json");
    std::fs::write(&found, "[]").unwrap();
    let found = found.to_str().unwrap();

    let args =
        ["prepare", "--host", "winnode", "--node-id", "winnode", "--http", "3301", "--ssh", "2401", "--found", found];
    let (code, text) = forge(&args, &root, dir.path());
    assert_eq!(code, 0, "{text}");
    assert!(text.contains("forge prepared: "), "{text}");
    let ini = std::fs::read_to_string(root.join("data/custom/conf/app.ini")).unwrap();
    let value = |key: &str| {
        ini.lines().find_map(|l| l.split_once('=').filter(|(k, _)| k.trim() == key).map(|(_, v)| v.trim().to_string()))
    };
    assert_eq!(value("HTTP_PORT").as_deref(), Some("3301"), "{ini}");
    assert_eq!(value("SSH_PORT").as_deref(), Some("2401"), "{ini}");
}

#[test]
fn setup_makes_both_accounts_once_and_keeps_their_secrets() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("forge");
    let install = dir.path().join("install");
    std::fs::create_dir_all(&install).unwrap();
    std::fs::create_dir_all(root.join("data")).unwrap();
    std::fs::create_dir_all(root.join("secrets")).unwrap();
    let calls = dir.path().join("calls");
    let token = "0123456789abcdef0123456789abcdef01234567";
    let script = format!(
        "#!/bin/sh\necho \"$*\" >> '{calls}'\ncase \"$3\" in\n  create) echo \"generated random password is 'pw-$5'\" ;;\n  generate-access-token) echo {token} ;;\nesac\n",
        calls = calls.display(),
    );
    let program = install.join("forgejo");
    std::fs::write(&program, script).unwrap();
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();

    let (code, text) = forge(&["setup"], &root, &install);
    assert_eq!(code, 0, "{text}");
    assert!(text.contains("forge accounts ready"), "{text}");
    let secret = |name: &str| std::fs::read_to_string(root.join("secrets").join(name)).unwrap_or_default();
    assert_eq!(secret("admin-password").trim(), "pw-forge-admin");
    assert_eq!(secret("admin-token").trim(), token);
    assert_eq!(secret("owner-password").trim(), "pw-owner");
    for name in ["admin-password", "admin-token", "owner-password"] {
        let mode = std::fs::metadata(root.join("secrets").join(name)).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "{name} is readable by others: {mode:o}");
    }
    let made = std::fs::read_to_string(&calls).unwrap();
    let lines: Vec<&str> = made.lines().collect();
    assert_eq!(lines.len(), 3, "{made}");
    assert!(
        lines[0].starts_with("admin user create --username forge-admin ") && lines[0].contains(" --admin "),
        "{made}"
    );
    assert!(lines[1].starts_with("admin user generate-access-token --username forge-admin "), "{made}");
    assert!(lines[1].contains("--scopes all"), "{made}");
    assert!(lines[2].starts_with("admin user create --username owner ") && !lines[2].contains(" --admin "), "{made}");
    let ini = root.join("data/custom/conf/app.ini");
    assert!(lines.iter().all(|l| l.contains(&format!("--config {}", ini.display()))), "{made}");

    let (code, text) = forge(&["setup"], &root, &install);
    assert_eq!(code, 0, "{text}");
    assert_eq!(std::fs::read_to_string(&calls).unwrap(), made, "a second setup makes nothing again");
}
