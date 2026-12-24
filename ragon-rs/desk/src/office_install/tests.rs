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
    assert!(launcher.starts_with("#!/bin/sh\nexec '") && launcher.replace('\\', "/").contains("opt/libreoffice26.8/program/soffice"), "{launcher}");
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
        let request = OfficeRequest { yes: true, from: Some(file.clone()), sha256 };
        assert_eq!(run(&env_without_network(home.path(), true), &installer, &request), code, "{:?}", request.sha256);
        assert_eq!(home.path().join("desk/office/LibreOffice.AppImage").is_file(), code == 0);
        assert!(!home.path().join("desk/office.staging").exists());
    }
}

#[test]
fn offline_install_consumes_the_verified_private_copy_and_removes_it() {
    let files = tempfile::tempdir().unwrap();
    let from = files.path().join("offline.msi");
    let bytes = b"synthetic installer";
    fs::write(&from, bytes).unwrap();
    let request = OfficeRequest { yes: true, from: Some(from.clone()), sha256: Some(sha256_hex(bytes)), ..OfficeRequest::default() };

    for success in [true, false] {
        let home = tempfile::tempdir().unwrap();
        let expected_home = home.path().to_path_buf();
        let original = from.clone();
        let used = Rc::new(RefCell::new(None));
        let captured = used.clone();
        let behaviour: Behaviour = Box::new(move |program, args| {
            assert_eq!(program, "msiexec");
            let staged = PathBuf::from(&args[1]);
            assert_ne!(staged, original, "the installer must consume a private copy");
            assert_eq!(staged.parent().unwrap().parent().unwrap(), expected_home);
            assert_eq!(staged.extension().and_then(|ext| ext.to_str()), Some("msi"));
            assert_eq!(fs::read(&staged).unwrap(), bytes);
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let mode = fs::metadata(staged.parent().unwrap()).unwrap().permissions().mode();
                assert_eq!(mode & 0o077, 0, "the staging directory must be private");
            }
            *captured.borrow_mut() = Some(staged);
            if success {
                touch(&expected_home.join("user/AppData/Local/LibreOffice/program/soffice.exe"));
                Ok(())
            } else {
                Err("synthetic install failure".into())
            }
        });
        let (installer, _) = installer(Os::Windows, home.path(), vec![], behaviour, never_asked);
        let result = installer.acquire(&env_without_network(home.path(), true), &home.path().join("desk"), &request);
        assert_eq!(result.is_ok(), success, "{result:?}");
        assert!(!used.borrow().as_ref().unwrap().parent().unwrap().exists());
        assert_eq!(fs::read(&from).unwrap(), bytes);
    }
}

#[test]
fn local_installer_requires_consent_even_with_a_matching_checksum() {
    let files = tempfile::tempdir().unwrap();
    let file = files.path().join("Local LibreOffice.msi");
    fs::write(&file, b"local installer").unwrap();
    let ask_about_selected_file: Ask = |question| {
        assert!(question.contains("Local LibreOffice.msi"), "{question}");
        Some(true)
    };
    for (ask, yes, installed) in [
        (no as Ask, false, false),
        (no_terminal, false, false),
        (ask_about_selected_file, false, true),
        (never_asked, true, true),
    ] {
        let home = tempfile::tempdir().unwrap();
        let program = home.path().join("user/AppData/Local/LibreOffice/program/soffice.exe");
        let (installer, log) = installer(
            Os::Windows,
            home.path(),
            vec![],
            Box::new(move |tool, _| {
                assert_eq!(tool, "msiexec");
                touch(&program);
                Ok(())
            }),
            ask,
        );
        let request = OfficeRequest {
            yes,
            from: Some(file.clone()),
            sha256: Some(sha256_hex(b"local installer")),
        };
        assert_eq!(run(&env_without_network(home.path(), true), &installer, &request), i32::from(!installed));
        assert_eq!(log.borrow().len(), usize::from(installed));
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
    assert_eq!(run(&off, &installer, &OfficeRequest { yes: true, from: Some(file.clone()), ..OfficeRequest::default() }), 1);
    let disagreeing = OfficeRequest { from: Some(file), sha256: Some(sha256_hex(b"not the real archive")), ..OfficeRequest::default() };
    assert!(installer.local(home.path(), disagreeing.from.as_ref().unwrap(), disagreeing.sha256.as_deref()).unwrap_err().contains("disagrees"));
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
        assert!(installer.local(home.path(), &file, Some(&sha256_hex(b"x"))).is_err(), "{name}");
    }
}

#[test]
fn macos_mounts_read_only_copies_into_user_applications_and_always_unmounts() {
    let dmg = b"pretend dmg";
    let name = "LibreOffice_26.8.3_MacOS_aarch64.dmg";
    let server = serving(name, dmg);
    let home = tempfile::tempdir().unwrap();
    let apps_soffice = home.path().join("user/Applications/LibreOffice.app/Contents/MacOS/soffice");
    let behaviour: Behaviour = Box::new(move |program, args| {
        if program == "ditto" {
            write_mac_executable(&PathBuf::from(&args[1]).join("Contents/MacOS/soffice"), b"x");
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
    assert_eq!(names_in(&home.path().join("user/Applications")), ["LibreOffice.app"], "nothing left behind");
}

fn names_in(dir: &Path) -> Vec<String> {
    let mut names: Vec<_> = fs::read_dir(dir).unwrap().map(|entry| entry.unwrap().file_name().into_string().unwrap()).collect();
    names.sort();
    names
}

/// Runs the macOS install over an existing application (without `soffice`, so setup does not stop at
/// it) and returns the exit code and the folder of applications.
fn install_over_an_app(home: &Path, ditto: fn(&Path) -> Result<(), String>) -> (i32, PathBuf) {
    let dmg = b"pretend dmg";
    let name = "LibreOffice_26.8.3_MacOS_aarch64.dmg";
    let server = serving(name, dmg);
    let apps = home.join("user/Applications");
    touch(&apps.join("LibreOffice.app/earlier"));
    let behaviour: Behaviour = Box::new(move |program, args| if program == "ditto" { ditto(Path::new(&args[1])) } else { Ok(()) });
    let pins = vec![pin_for(Os::Mac, Kind::Dmg, name, dmg, &server.base)];
    let (installer, log) = installer(Os::Mac, home, pins, behaviour, yes);
    let code = run(&env(home, false, &server.base), &installer, &consent());
    assert!(log.borrow().last().unwrap().starts_with("hdiutil detach "));
    (code, apps)
}

#[test]
fn macos_replaces_an_earlier_app_only_with_a_complete_one() {
    // The exchange of two application folders is a system call of macOS (and Linux); Windows has none.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        let home = tempfile::tempdir().unwrap();
        let (code, apps) = install_over_an_app(home.path(), |new| {
            write_mac_executable(&new.join("Contents/MacOS/soffice"), b"x");
            Ok(())
        });
        assert_eq!(code, 0);
        assert_eq!(names_in(&apps), ["LibreOffice.app"]);
        assert_eq!(names_in(&apps.join("LibreOffice.app")), ["Contents"]);
    }

    // The copy stops half way, and an image without the program.
    let half: fn(&Path) -> Result<(), String> = |new| {
        write_mac_executable(&new.join("Contents/MacOS/soffice"), b"x");
        Err("ditto failed".into())
    };
    let empty: fn(&Path) -> Result<(), String> = |new| {
        touch(&new.join("Contents/Info.plist"));
        Ok(())
    };
    for ditto in [half, empty] {
        let home = tempfile::tempdir().unwrap();
        let (code, apps) = install_over_an_app(home.path(), ditto);
        assert_eq!(code, 1);
        assert_eq!(names_in(&apps), ["LibreOffice.app"]);
        assert_eq!(names_in(&apps.join("LibreOffice.app")), ["earlier"], "the earlier application is untouched");
    }
}

#[cfg(unix)]
#[test]
fn macos_refuses_an_image_whose_program_is_outside_the_app() {
    let home = tempfile::tempdir().unwrap();
    let (code, apps) = install_over_an_app(home.path(), |new| {
        let programs = new.join("Contents/MacOS");
        fs::create_dir_all(&programs).unwrap();
        std::os::unix::fs::symlink("/bin/sh", programs.join("soffice")).unwrap();
        Ok(())
    });
    assert_eq!(code, 1);
    assert_eq!(names_in(&apps.join("LibreOffice.app")), ["earlier"]);
}

#[test]
fn an_unknown_platform_never_downloads_another_platforms_installer() {
    let home = tempfile::tempdir().unwrap();
    let mut installer = OfficeInstaller::on(None);
    installer.ask = never_asked;
    let error = installer.acquire(&env_without_network(home.path(), false), &home.path().join("desk"), &consent()).unwrap_err();
    assert!(error.contains("no LibreOffice download for this platform"), "{error}");
}

#[test]
fn linux_keeps_an_earlier_suite_when_the_archive_has_no_program() {
    let home = tempfile::tempdir().unwrap();
    let root = home.path().join("desk");
    touch(&root.join("office/earlier"));
    let behaviour: Behaviour = Box::new(|program, args| {
        if program == "tar" {
            touch(&PathBuf::from(&args[3]).join("LibreOffice_deb/DEBS/a.deb"));
        }
        Ok(())
    });
    let (installer, _) = installer(Os::Linux, home.path(), official_pins(), behaviour, never_asked);
    let error = installer.install_linux(&root, Path::new("archive.tar.gz"), Kind::DebTarball).unwrap_err();
    assert!(error.contains("no soffice"), "{error}");
    assert_eq!(names_in(&root.join("office")), ["earlier"]);
    assert_eq!(names_in(&root), ["office"]);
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

fn write_mac_executable(path: &Path, contents: &[u8]) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, contents).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }
}

#[test]
fn macos_keeps_the_old_executable_when_staging_or_detaching_fails() {
    for failure in ["copy", "validation", "detach"] {
        let home = tempfile::tempdir().unwrap();
        let env = env_without_network(home.path(), true);
        let image = home.path().join("LibreOffice.dmg");
        fs::write(&image, b"image").unwrap();
        let existing = home.path().join("user/Applications/LibreOffice.app/Contents/MacOS/soffice");
        write_mac_executable(&existing, b"old executable");
        let installed = existing.clone();
        let (installer, log) = installer(Os::Mac, home.path(), vec![], Box::new(move |tool, args| {
            if tool == "ditto" {
                assert_eq!(fs::read(&installed).unwrap(), b"old executable");
                if failure != "validation" {
                    write_mac_executable(&PathBuf::from(&args[1]).join("Contents/MacOS/soffice"), b"new executable");
                }
                if failure == "copy" {
                    return Err("interrupted copy".into());
                }
            } else if args[0] == "detach" && failure == "detach" {
                return Err("detach failed".into());
            }
            Ok(())
        }), never_asked);
        let request = OfficeRequest { yes: true, from: Some(image), sha256: Some(sha256_hex(b"image")) };
        assert!(installer.acquire(&env, &env.desk_root(), &request).is_err(), "{failure}");
        assert_eq!(fs::read(existing).unwrap(), b"old executable", "{failure}");
        assert!(log.borrow().last().unwrap().starts_with("hdiutil detach "));
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn macos_keeps_the_old_executable_after_a_failed_exchange() {
    let temp = tempfile::tempdir().unwrap();
    let current = temp.path().join(MAC_APP);
    let old = current.join(MAC_SOFFICE);
    write_mac_executable(&old, b"old executable");
    let missing_candidate = temp.path().join("stage").join(MAC_APP);
    assert_eq!(promote_mac_app(&missing_candidate, &current).unwrap_err().kind(), std::io::ErrorKind::NotFound);
    assert_eq!(fs::read(old).unwrap(), b"old executable");
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn macos_replaces_an_existing_app_only_with_the_feature_and_a_confirmed_local_dmg() {
    for (config, consent, expected, copies) in [
        (None, true, 0, false),
        (Some("[features]\ndesk_office = false\n"), true, 0, false),
        (Some("[features]\ndesk_office = \"true\"\n"), true, 0, false),
        (Some("[features]\ndesk_office = true\n["), true, 0, false),
        (Some("[features]\ndesk_office = true\n"), false, 1, false),
        (Some("[features]\ndesk_office = true\n"), true, 0, true),
    ] {
        let home = tempfile::tempdir().unwrap();
        if let Some(config) = config {
            fs::write(home.path().join("config.toml"), config).unwrap();
        }
        let mut env = env_without_network(home.path(), true);
        env.target = "aarch64-apple-darwin".into();
        let installed = home.path().join("user/Applications/LibreOffice.app/Contents/MacOS/soffice");
        write_mac_executable(&installed, b"old executable");
        env.office_host_paths.push(installed.clone());
        touch(&env.desk_root().join("bin/desk_tool.py"));
        touch(&env.desk_root().join(if cfg!(windows) { "python/python.exe" } else { "python/bin/python3" }));
        let file = home.path().join("LibreOffice.dmg");
        fs::write(&file, b"image").unwrap();
        let digest = sha256_hex(b"image");
        let (installer, log) = installer(Os::Mac, home.path(), vec![], Box::new(|program, args| {
            if program == "ditto" {
                write_mac_executable(&PathBuf::from(&args[1]).join("Contents/MacOS/soffice"), b"new executable");
            }
            Ok(())
        }), no);
        let mut args = ["--office", "--from", file.to_str().unwrap(), "--sha256", &digest].map(String::from).to_vec();
        if consent {
            args.push("--yes".into());
        }
        assert_eq!(crate::setup::run_setup(&env, &args, &installer), expected, "{config:?}, {consent}");
        assert_eq!(fs::read(installed).unwrap(), if copies { b"new executable" } else { b"old executable" });
        assert_eq!(log.borrow().len(), if copies { 3 } else { 0 });
    }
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
    let associations: Vec<_> = log[0]
        .split_whitespace()
        .filter(|arg| arg.starts_with("REGISTER_") || arg.starts_with("SELECT_"))
        .collect();
    assert_eq!(associations, ["REGISTER_NO_MSO_TYPES=1"], "{log:?}");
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

#[test]
fn a_pin_downloads_under_the_last_segment_of_its_url() {
    let pin = Pin { os: Os::Mac, arch: Arch::Aarch64, kind: Kind::Dmg, url: "https://example.invalid/a/b/LO_26.8.3.dmg".into(), sha256: String::new(), bytes: 1 };
    assert_eq!(pin.file_name(), "LO_26.8.3.dmg");
    let bare = Pin { url: "plain.msi".into(), ..pin };
    assert_eq!(bare.file_name(), "plain.msi");
}

#[test]
fn the_installer_kind_follows_the_file_name_and_must_fit_the_operating_system() {
    let home = tempfile::tempdir().unwrap();
    let kind = |os: Os, name: &str| installer(os, home.path(), vec![], Box::new(|_, _| Ok(())), yes).0.kind_of(name);
    assert_eq!(kind(Os::Linux, "LibreOffice.AppImage"), Ok(Kind::AppImage));
    assert_eq!(kind(Os::Linux, "LO_deb.TAR.GZ"), Ok(Kind::DebTarball));
    assert_eq!(kind(Os::Linux, "LO_deb.tgz"), Ok(Kind::DebTarball));
    assert_eq!(kind(Os::Mac, "LO.DMG"), Ok(Kind::Dmg));
    assert_eq!(kind(Os::Windows, "LO.Msi"), Ok(Kind::Msi));
    assert!(kind(Os::Linux, "LO.dmg").unwrap_err().contains("not an installer for this operating system"));
    assert!(kind(Os::Mac, "LO.msi").is_err());
    assert!(kind(Os::Windows, "LO.AppImage").is_err());
    assert!(kind(Os::Linux, "notes.txt").unwrap_err().contains("is not a LibreOffice installer"));
}

#[test]
fn the_mac_detach_command_forces_the_unmount_of_the_mount_point() {
    let args = mac_detach_args(Path::new("/tmp/mnt"));
    assert_eq!(args, vec![OsString::from("detach"), OsString::from("/tmp/mnt"), OsString::from("-force")]);
}

#[test]
fn deb_files_are_those_of_each_debs_folder_sorted_and_nothing_else() {
    let dir = tempfile::tempdir().unwrap();
    touch(&dir.path().join("LO_a/DEBS/b-core.deb"));
    touch(&dir.path().join("LO_a/DEBS/a-base.deb"));
    touch(&dir.path().join("LO_a/DEBS/readme.txt"));
    touch(&dir.path().join("LO_a/other/c.deb"));
    touch(&dir.path().join("loose.deb"));
    let found = deb_files(dir.path());
    assert_eq!(found, vec![dir.path().join("LO_a/DEBS/a-base.deb"), dir.path().join("LO_a/DEBS/b-core.deb")]);
    assert!(deb_files(&dir.path().join("missing")).is_empty());
}

#[test]
fn soffice_is_found_under_any_opt_libreoffice_folder_and_only_as_a_file() {
    let dir = tempfile::tempdir().unwrap();
    assert!(find_soffice(dir.path()).is_none());
    fs::create_dir_all(dir.path().join("opt/libreoffice26.8/program/soffice")).unwrap();
    assert!(find_soffice(dir.path()).is_none(), "a directory named soffice is not the program");
    touch(&dir.path().join("opt/libreoffice27.0/program/soffice"));
    assert_eq!(find_soffice(dir.path()), Some(dir.path().join("opt/libreoffice27.0/program/soffice")));
}

#[cfg(unix)]
#[test]
fn the_launcher_execs_the_real_program_with_all_arguments_and_replaces_an_old_one() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let real = dir.path().join("opt/lo/program/soffice");
    write_launcher(dir.path(), &real).unwrap();
    let launcher = dir.path().join("soffice");
    let text = fs::read_to_string(&launcher).unwrap();
    assert_eq!(text, format!("#!/bin/sh\nexec '{}' \"$@\"\n", real.display()));
    assert_eq!(fs::metadata(&launcher).unwrap().permissions().mode() & 0o777, 0o755);
    assert!(!dir.path().join(".soffice.tmp").exists());
    let other = dir.path().join("elsewhere/soffice");
    write_launcher(dir.path(), &other).unwrap();
    assert!(fs::read_to_string(&launcher).unwrap().contains("elsewhere/soffice"));
}

#[test]
fn the_launcher_refuses_a_path_it_cannot_quote_and_writes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    for bad in ["/opt/it's/soffice", "/opt/a\nb/soffice"] {
        let error = write_launcher(dir.path(), Path::new(bad)).unwrap_err();
        assert!(error.contains("cannot quote"), "{error}");
    }
    assert!(!dir.path().join("soffice").exists() && !dir.path().join(".soffice.tmp").exists());
}
