use super::*;
use crate::env::testing::{env, env_without_network};
use crate::fetch::sha256_hex;
use crate::fetch::testserver::serve;
use crate::office::{setup_office, OfficeRequest};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

type Log = Rc<RefCell<Vec<String>>>;
type Behaviour = Box<dyn Fn(&str, &[OsString]) -> Result<(), String>>;

struct Fake {
    log: Log,
    behaviour: Behaviour,
    dpkg: bool,
}

impl Commands for Fake {
    fn run(&self, program: &str, args: &[OsString]) -> Result<(), String> {
        let line = format!("{program} {}", args.iter().map(|arg| arg.to_string_lossy()).collect::<Vec<_>>().join(" "));
        self.log.borrow_mut().push(line);
        (self.behaviour)(program, args)
    }
    fn has(&self, program: &str) -> bool {
        self.dpkg && program == "dpkg-deb"
    }
}

fn yes(_: &str) -> Option<bool> {
    Some(true)
}
fn no(_: &str) -> Option<bool> {
    Some(false)
}
fn no_terminal(_: &str) -> Option<bool> {
    None
}
fn never_asked(_: &str) -> Option<bool> {
    panic!("the user was asked although consent was given")
}

fn touch(path: &Path) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, b"x").unwrap();
}

/// What the real tools would leave behind, per tool.
fn linux_tools() -> Behaviour {
    Box::new(|program, args| {
        match program {
            "tar" => touch(&PathBuf::from(&args[3]).join("LibreOffice_deb/DEBS/libreoffice26.8_26.8.3-1_amd64.deb")),
            "dpkg-deb" => touch(&PathBuf::from(&args[2]).join("opt/libreoffice26.8/program/soffice")),
            _ => {}
        }
        Ok(())
    })
}

fn installer(os: Os, home: &Path, pins: Vec<Pin>, behaviour: Behaviour, ask: Ask) -> (OfficeInstaller, Log) {
    let log: Log = Rc::default();
    let platform = Platform {
        os,
        arch: Arch::X86_64,
        home: home.join("user"),
        local_app_data: Some(home.join("user/AppData/Local")),
    };
    let commands = Box::new(Fake { log: log.clone(), behaviour, dpkg: true });
    (OfficeInstaller { platform, pins, commands, ask }, log)
}

fn pin_for(os: Os, kind: Kind, name: &str, bytes: &[u8], base: &str) -> Pin {
    Pin { os, arch: Arch::X86_64, kind, url: format!("{base}/{name}"), sha256: sha256_hex(bytes), bytes: bytes.len() as u64 + 16 }
}

fn serving(name: &str, bytes: &[u8]) -> crate::fetch::testserver::Server {
    serve(HashMap::from([(format!("/{name}"), bytes.to_vec())]))
}

const TARBALL: &str = "LibreOffice_26.8.3_Linux_x86-64_deb.tar.gz";

fn run(env: &Env, installer: &OfficeInstaller, request: &OfficeRequest) -> i32 {
    setup_office(env, installer, &[], request)
}

fn consent() -> OfficeRequest {
    OfficeRequest { yes: true, ..OfficeRequest::default() }
}

#[test]
fn the_pins_cover_every_platform_with_https_and_a_digest() {
    let pins = official_pins();
    for (os, arch) in [(Os::Linux, Arch::X86_64), (Os::Linux, Arch::Aarch64), (Os::Mac, Arch::Aarch64), (Os::Mac, Arch::X86_64), (Os::Windows, Arch::X86_64)] {
        let found: Vec<_> = pins.iter().filter(|pin| pin.os == os && pin.arch == arch).collect();
        assert_eq!(found.len(), 1, "{os:?} {arch:?}");
        assert!(found[0].url.starts_with("https://download.documentfoundation.org/libreoffice/stable/"));
        assert!(fetch::is_sha256(&found[0].sha256));
        assert!(found[0].url.contains(LIBREOFFICE_VERSION) && found[0].bytes > 100_000_000);
    }
}

#[test]
fn the_consent_text_names_the_size_and_the_source() {
    let pin = &official_pins()[0];
    let text = consent_question(pin);
    assert!(text.starts_with("To check how your file looks, Ragon needs LibreOffice (about 300 MB, free software). Install it now?"));
    assert!(text.contains("download.documentfoundation.org") && text.contains(&pin.sha256));
}

#[test]
fn the_platform_command_builders_install_for_this_user_only() {
    let mac = mac_attach_args(Path::new("/d/LibreOffice.dmg"), Path::new("/m"));
    let mac: Vec<_> = mac.iter().map(|arg| arg.to_string_lossy().into_owned()).collect();
    assert_eq!(mac[..5], ["attach", "-nobrowse", "-readonly", "-noautoopen", "-mountpoint"]);
    assert_eq!(mac[5..], ["/m", "/d/LibreOffice.dmg"]);
    let msi: Vec<_> = msi_args(Path::new("C:/d/lo.msi"), Path::new("C:/Users/u/AppData/Local/LibreOffice"))
        .iter()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    assert!(msi.contains(&"/qn".to_string()) && msi.contains(&"MSIINSTALLPERUSER=1".to_string()) && msi.contains(&"ALLUSERS=2".to_string()));
    assert!(msi.iter().any(|arg| arg.starts_with("INSTALLLOCATION=") && arg.ends_with("LibreOffice")));
    assert!(!msi.iter().any(|arg| arg.contains("runas") || arg == "ALLUSERS=1"));
    assert_eq!(
        soffice_in(Os::Mac, Path::new("/r"), Path::new("/h"), None).unwrap(),
        PathBuf::from("/h/Applications/LibreOffice.app/Contents/MacOS/soffice")
    );
    assert_eq!(soffice_in(Os::Windows, Path::new("/r"), Path::new("/h"), None), None);
}

#[cfg(unix)]
#[test]
fn linux_downloads_after_consent_checks_the_digest_and_installs_without_root() {
    let tarball = b"pretend archive";
    let server = serving(TARBALL, tarball);
    let home = tempfile::tempdir().unwrap();
    let pins = vec![pin_for(Os::Linux, Kind::DebTarball, TARBALL, tarball, &server.base)];
    let (installer, log) = installer(Os::Linux, home.path(), pins, linux_tools(), yes);
    assert_eq!(run(&env(home.path(), false, &server.base), &installer, &OfficeRequest::default()), 0);
    let office = home.path().join("desk/office");
    let launcher = fs::read_to_string(office.join("soffice")).unwrap();
    assert!(launcher.starts_with("#!/bin/sh\nexec '") && launcher.contains("opt/libreoffice26.8/program/soffice"));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(fs::metadata(office.join("soffice")).unwrap().permissions().mode() & 0o777, 0o755);
    }
    assert_eq!(crate::office::detect(&home.path().join("desk"), &[]), Some(office.join("soffice")));
    let log = log.borrow();
    assert!(log[0].starts_with("tar -xzf ") && log[1].starts_with("dpkg-deb -x "), "{log:?}");
    assert!(!home.path().join("desk/office.download").exists() && !home.path().join("desk/office.staging").exists());
    assert_eq!(server.hits(), 1);
}

#[test]
fn linux_without_dpkg_unpacks_each_package_with_ar_and_tar() {
    let tarball = b"pretend archive";
    let server = serving(TARBALL, tarball);
    let home = tempfile::tempdir().unwrap();
    let pins = vec![pin_for(Os::Linux, Kind::DebTarball, TARBALL, tarball, &server.base)];
    let (mut installer, log) = installer(Os::Linux, home.path(), pins, linux_tools(), yes);
    installer.commands = Box::new(Fake {
        log: log.clone(),
        behaviour: Box::new(|program, args| {
            match program {
                "tar" => touch(&PathBuf::from(&args[3]).join("LibreOffice_deb/DEBS/a.deb")),
                "sh" => touch(&PathBuf::from(&args[4]).join("opt/libreoffice26.8/program/soffice")),
                _ => {}
            }
            Ok(())
        }),
        dpkg: false,
    });
    assert_eq!(run(&env(home.path(), false, &server.base), &installer, &consent()), 0);
    assert!(log.borrow()[1].starts_with("sh -c ar p"), "{:?}", log.borrow());
}

#[test]
fn declining_or_having_no_terminal_installs_nothing_and_downloads_nothing() {
    let tarball = b"pretend archive";
    let server = serving(TARBALL, tarball);
    for ask in [no as Ask, no_terminal] {
        let home = tempfile::tempdir().unwrap();
        let pins = vec![pin_for(Os::Linux, Kind::DebTarball, TARBALL, tarball, &server.base)];
        let (installer, log) = installer(Os::Linux, home.path(), pins, linux_tools(), ask);
        assert_eq!(run(&env(home.path(), false, &server.base), &installer, &OfficeRequest::default()), 1);
        assert!(!home.path().join("desk/office").exists());
        assert!(log.borrow().is_empty());
    }
    assert_eq!(server.hits(), 0);
}

#[test]
fn yes_skips_the_question() {
    let tarball = b"pretend archive";
    let server = serving(TARBALL, tarball);
    let home = tempfile::tempdir().unwrap();
    let pins = vec![pin_for(Os::Linux, Kind::DebTarball, TARBALL, tarball, &server.base)];
    let (installer, _) = installer(Os::Linux, home.path(), pins, linux_tools(), never_asked);
    assert_eq!(run(&env(home.path(), false, &server.base), &installer, &consent()), 0);
}

#[test]
fn a_download_with_the_wrong_digest_installs_nothing() {
    let server = serving(TARBALL, b"tampered archive!");
    let home = tempfile::tempdir().unwrap();
    let pins = vec![pin_for(Os::Linux, Kind::DebTarball, TARBALL, b"pretend archive", &server.base)];
    let (installer, log) = installer(Os::Linux, home.path(), pins, linux_tools(), yes);
    assert_eq!(run(&env(home.path(), false, &server.base), &installer, &consent()), 1);
    assert!(log.borrow().is_empty(), "nothing is executed before the digest matches");
    assert!(!home.path().join("desk/office").exists() && !home.path().join("desk/office.download").exists());
}

#[test]
fn a_file_the_server_no_longer_has_is_reported() {
    let server = serve(HashMap::new());
    let home = tempfile::tempdir().unwrap();
    let pins = vec![pin_for(Os::Linux, Kind::DebTarball, TARBALL, b"x", &server.base)];
    let (installer, _) = installer(Os::Linux, home.path(), pins, linux_tools(), yes);
    assert_eq!(run(&env(home.path(), false, &server.base), &installer, &consent()), 1);
}

#[test]
fn at_airgapped_on_nothing_is_fetched_and_the_fallback_is_named() {
    let home = tempfile::tempdir().unwrap();
    let (installer, log) = installer(Os::Linux, home.path(), official_pins(), linux_tools(), never_asked);
    assert_eq!(run(&env_without_network(home.path(), true), &installer, &consent()), 2);
    assert!(log.borrow().is_empty());
    // Called directly, the installer refuses as well, still without the network.
    let direct = installer.acquire(&env_without_network(home.path(), true), &home.path().join("desk"), &consent());
    assert!(direct.unwrap_err().contains("airgapped"));
    assert!(crate::office::TEXT_ONLY_NOTE.contains("Looked at as text only: LibreOffice is not installed"));
}

#[test]
fn from_a_file_works_at_airgapped_on_with_the_right_digest_only() {
    let bytes = b"pretend appimage";
    let files = tempfile::tempdir().unwrap();
    let file = files.path().join("LibreOffice-fresh.basic-x86_64.AppImage");
    fs::write(&file, bytes).unwrap();
    let digest = sha256_hex(bytes);
    for (sha256, code) in [(None, 1), (Some("0".repeat(64)), 1), (Some(digest.clone()), 0)] {
        let home = tempfile::tempdir().unwrap();
        let (installer, _) = installer(Os::Linux, home.path(), official_pins(), linux_tools(), never_asked);
        let request = OfficeRequest { yes: false, from: Some(file.clone()), sha256 };
        assert_eq!(run(&env_without_network(home.path(), true), &installer, &request), code, "{:?}", request.sha256);
        assert_eq!(home.path().join("desk/office/LibreOffice.AppImage").is_file(), code == 0);
        assert!(!home.path().join("desk/office.staging").exists());
    }
}

#[test]
fn from_a_pinned_file_needs_no_sha256_and_a_disagreeing_one_is_refused() {
    let files = tempfile::tempdir().unwrap();
    let file = files.path().join(TARBALL);
    fs::write(&file, b"not the real archive").unwrap();
    let home = tempfile::tempdir().unwrap();
    let (installer, log) = installer(Os::Linux, home.path(), official_pins(), linux_tools(), never_asked);
    let off = env_without_network(home.path(), true);
    // The pinned digest does not match these bytes.
    assert_eq!(run(&off, &installer, &OfficeRequest { from: Some(file.clone()), ..OfficeRequest::default() }), 1);
    let disagreeing = OfficeRequest { from: Some(file), sha256: Some(sha256_hex(b"not the real archive")), ..OfficeRequest::default() };
    assert!(installer.local(disagreeing.from.as_ref().unwrap(), disagreeing.sha256.as_deref()).unwrap_err().contains("disagrees"));
    assert!(log.borrow().is_empty());
}

#[test]
fn an_installer_for_another_system_or_a_stranger_file_is_refused() {
    let files = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let (installer, _) = installer(Os::Linux, home.path(), official_pins(), linux_tools(), never_asked);
    for name in ["LibreOffice.dmg", "LibreOffice.msi", "notes.txt"] {
        let file = files.path().join(name);
        fs::write(&file, b"x").unwrap();
        assert!(installer.local(&file, Some(&sha256_hex(b"x"))).is_err(), "{name}");
    }
}

#[test]
fn macos_mounts_read_only_copies_into_user_applications_and_always_unmounts() {
    let dmg = b"pretend dmg";
    let name = "LibreOffice_26.8.3_MacOS_aarch64.dmg";
    let server = serving(name, dmg);
    let home = tempfile::tempdir().unwrap();
    let apps_soffice = home.path().join("user/Applications/LibreOffice.app/Contents/MacOS/soffice");
    let copy_to = apps_soffice.clone();
    let behaviour: Behaviour = Box::new(move |program, _| {
        if program == "ditto" {
            touch(&copy_to);
        }
        Ok(())
    });
    let pins = vec![pin_for(Os::Mac, Kind::Dmg, name, dmg, &server.base)];
    let (installer, log) = installer(Os::Mac, home.path(), pins, behaviour, yes);
    assert_eq!(run(&env(home.path(), false, &server.base), &installer, &OfficeRequest::default()), 0);
    assert!(apps_soffice.is_file());
    let log = log.borrow();
    assert!(log[0].starts_with("hdiutil attach -nobrowse -readonly"), "{log:?}");
    assert!(log[1].starts_with("ditto ") && log[2].starts_with("hdiutil detach "), "{log:?}");
}

#[test]
fn macos_unmounts_even_when_the_copy_fails() {
    let dmg = b"pretend dmg";
    let name = "LibreOffice_26.8.3_MacOS_aarch64.dmg";
    let server = serving(name, dmg);
    let home = tempfile::tempdir().unwrap();
    let behaviour: Behaviour = Box::new(|program, _| if program == "ditto" { Err("ditto failed".into()) } else { Ok(()) });
    let pins = vec![pin_for(Os::Mac, Kind::Dmg, name, dmg, &server.base)];
    let (installer, log) = installer(Os::Mac, home.path(), pins, behaviour, yes);
    assert_eq!(run(&env(home.path(), false, &server.base), &installer, &consent()), 1);
    assert!(log.borrow().last().unwrap().starts_with("hdiutil detach "));
}

#[test]
fn windows_runs_a_quiet_per_user_msiexec_into_local_app_data() {
    let msi = b"pretend msi";
    let name = "LibreOffice_26.8.3_Win_x86-64.msi";
    let server = serving(name, msi);
    let home = tempfile::tempdir().unwrap();
    let soffice = home.path().join("user/AppData/Local/LibreOffice/program/soffice.exe");
    let made = soffice.clone();
    let behaviour: Behaviour = Box::new(move |program, _| {
        if program == "msiexec" {
            touch(&made);
        }
        Ok(())
    });
    let pins = vec![pin_for(Os::Windows, Kind::Msi, name, msi, &server.base)];
    let (installer, log) = installer(Os::Windows, home.path(), pins, behaviour, yes);
    assert_eq!(run(&env(home.path(), false, &server.base), &installer, &consent()), 0);
    let log = log.borrow();
    assert!(log[0].starts_with("msiexec /i ") && log[0].contains("/qn") && log[0].contains("MSIINSTALLPERUSER=1"), "{log:?}");
    assert!(soffice.is_file());
}

#[test]
fn windows_without_rights_says_to_install_it_by_hand() {
    let msi = b"pretend msi";
    let name = "LibreOffice_26.8.3_Win_x86-64.msi";
    let server = serving(name, msi);
    let home = tempfile::tempdir().unwrap();
    let behaviour: Behaviour = Box::new(|_, _| Err("msiexec failed (exit code: 1925)".into()));
    let pins = vec![pin_for(Os::Windows, Kind::Msi, name, msi, &server.base)];
    let (installer, _) = installer(Os::Windows, home.path(), pins, behaviour, yes);
    let error = installer.acquire(&env(home.path(), false, &server.base), &home.path().join("desk"), &consent()).unwrap_err();
    assert!(error.contains("1925") && error.contains("install LibreOffice yourself"));
}
