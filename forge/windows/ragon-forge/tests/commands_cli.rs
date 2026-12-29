//! `ragon-forge secure`, `prepare` and `setup`, run as the built binary: what each leaves on disk,
//! and what `setup` asks of Forgejo (a stand-in program compiled here, which records every call).
//! `secure` has one test per system: the root's mode, or on Windows what `icacls` says of it.

#[cfg(unix)]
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

#[cfg(unix)]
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

/// `install/forgejo`: appends its arguments to `install/calls` and answers as Forgejo's account
/// commands do. A compiled program, since `setup` starts `forgejo.exe` on Windows.
fn stand_in_forgejo(dir: &Path, install: &Path) {
    let source = dir.join("forgejo.rs");
    std::fs::write(
        &source,
        r#"use std::io::Write;
fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let calls = std::env::current_exe().unwrap().with_file_name("calls");
    let mut log = std::fs::OpenOptions::new().create(true).append(true).open(calls).unwrap();
    writeln!(log, "{}", args.join(" ")).unwrap();
    match args.get(2).map(String::as_str) {
        Some("create") => println!("generated random password is 'pw-{}'", args[4]),
        Some("generate-access-token") => println!("0123456789abcdef0123456789abcdef01234567"),
        _ => {}
    }
}
"#,
    )
    .unwrap();
    let out = Command::new(std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into()))
        .args(["--edition", "2024", "-o"])
        .arg(install.join(format!("forgejo{}", std::env::consts::EXE_SUFFIX)))
        .arg(&source)
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
}

#[test]
fn setup_makes_both_accounts_once_and_keeps_their_secrets() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("forge");
    let install = dir.path().join("install");
    std::fs::create_dir_all(&install).unwrap();
    std::fs::create_dir_all(root.join("data")).unwrap();
    std::fs::create_dir_all(root.join("secrets")).unwrap();
    stand_in_forgejo(dir.path(), &install);
    let calls = install.join("calls");
    let token = "0123456789abcdef0123456789abcdef01234567";

    let (code, text) = forge(&["setup"], &root, &install);
    assert_eq!(code, 0, "{text}");
    assert!(text.contains("forge accounts ready"), "{text}");
    let secret = |name: &str| std::fs::read_to_string(root.join("secrets").join(name)).unwrap_or_default();
    assert_eq!(secret("admin-password").trim(), "pw-forge-admin");
    assert_eq!(secret("admin-token").trim(), token);
    assert_eq!(secret("owner-password").trim(), "pw-owner");
    // Windows has no modes: there the files get the root's list, which `secure` sets.
    #[cfg(unix)]
    for name in ["admin-password", "admin-token", "owner-password"] {
        let mode = std::fs::metadata(root.join("secrets").join(name)).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "{name} is readable by others: {mode:o}");
    }
    let made = std::fs::read_to_string(&calls).unwrap();
    // One spelling of the separators: Windows takes both.
    let spelled = made.replace('\\', "/");
    let lines: Vec<&str> = spelled.lines().collect();
    assert_eq!(lines.len(), 3, "{made}");
    assert!(
        lines[0].starts_with("admin user create --username forge-admin ") && lines[0].contains(" --admin "),
        "{made}"
    );
    assert!(lines[1].starts_with("admin user generate-access-token --username forge-admin "), "{made}");
    assert!(lines[1].contains("--scopes all"), "{made}");
    assert!(lines[2].starts_with("admin user create --username owner ") && !lines[2].contains(" --admin "), "{made}");
    let ini = root.join("data/custom/conf/app.ini");
    assert!(
        lines.iter().all(|l| l.contains(&format!("--config {}", ini.display().to_string().replace('\\', "/")))),
        "{made}"
    );

    let (code, text) = forge(&["setup"], &root, &install);
    assert_eq!(code, 0, "{text}");
    assert_eq!(std::fs::read_to_string(&calls).unwrap(), made, "a second setup makes nothing again");
}

#[cfg(windows)]
#[test]
fn secure_leaves_the_root_to_system_administrators_and_the_account() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("forge");
    std::fs::create_dir(&root).unwrap();

    let (code, text) = forge(&["secure"], &root, dir.path());
    assert_eq!(code, 3, "{text}");
    assert!(!root.join("secrets").exists(), "a refused run makes nothing");

    // LOCAL SERVICE by its SID, which reads the same in every language of Windows.
    let (code, text) = forge(&["secure", "--account", "*S-1-5-19"], &root, dir.path());
    assert_eq!(code, 0, "{text}");
    for folder in ["data", "secrets", "dumps"] {
        assert!(root.join(folder).is_dir(), "{folder}: {text}");
    }
    let (flags, who) = access(&root);
    assert!(flags.contains('P'), "the root still inherits: {flags}");
    assert_eq!(who, ["BA", "LS", "SY"]);
}

/// The list of a folder that has one already (tracker #5334).
#[cfg(windows)]
#[test]
fn secure_writes_the_same_list_on_a_folder_that_had_one() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("forge");
    std::fs::create_dir_all(root.join("secrets")).unwrap();
    let out = Command::new("icacls").arg(&root).args(["/grant", "*S-1-5-32-546:(OI)(CI)F"]).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert!(access(&root).1.contains(&"BG".to_string()));

    let (code, text) = forge(&["secure", "--account", "*S-1-5-19"], &root, dir.path());
    assert_eq!(code, 0, "{text}");
    for folder in [root.clone(), root.join("secrets"), root.join("data")] {
        assert_eq!(access(&folder).1, ["BA", "LS", "SY"], "{}", folder.display());
    }
}

/// The flags of the folder's access list and whom it names, in order.
#[cfg(windows)]
fn access(folder: &Path) -> (String, Vec<String>) {
    let saved = tempfile::NamedTempFile::new().unwrap().into_temp_path();
    let out = Command::new("icacls").arg(folder).arg("/save").arg(&saved).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    // UTF-16: the folder's name, then its list as SDDL, `D:<flags>(type;flags;rights;;;who)...`.
    let bytes = std::fs::read(&saved).unwrap();
    let wide: Vec<u16> = bytes.chunks_exact(2).map(|b| u16::from_le_bytes([b[0], b[1]])).collect();
    let sddl = String::from_utf16_lossy(&wide);
    let list = sddl.lines().find(|l| l.starts_with("D:")).unwrap_or_else(|| panic!("{sddl}"));
    let (flags, entries) = list[2..].split_once('(').unwrap_or_else(|| panic!("{sddl}"));
    let mut who: Vec<String> =
        entries.split(")(").map(|e| e.trim_end_matches(')').rsplit(';').next().unwrap().to_string()).collect();
    who.sort_unstable();
    (flags.to_string(), who)
}
