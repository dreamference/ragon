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

/// `ragon-rescue` of a release, which answers `--stores`.
fn rescue_program() -> Vec<u8> {
    b"#!/bin/sh\n# rescue from the release\necho '{\"state\": [\"5\", \"6\"]}'\n".to_vec()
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
    serve_with(tag, prerelease, signer, tamper.then_some(CODE_MODE_HOST), None)
}

/// [`serve`] with a desktop app, `(asset name, bytes)`. The asset whose name starts with `tampered`
/// is served with other bytes than the signed ones.
fn serve_with(
    tag: &str,
    prerelease: bool,
    signer: &SigningKey,
    tampered: Option<&str>,
    app: Option<(String, Vec<u8>)>,
) -> Served {
    let target = target().expect("a supported test machine");
    let mut assets: Vec<(String, Vec<u8>)> = Vec::new();
    let mut per_target = String::new();
    for (name, body) in [
        ("ragon", program(&format!("ragon {}", tag.trim_start_matches('v')))),
        (CODE_MODE_HOST, program("code mode host from the release")),
        // One that ends in `mute` does not say which stores it reads.
        (RESCUE_COMMAND, if tag.ends_with("mute") { program("rescue from the release") } else { rescue_program() }),
        (WATCHDOG_COMMAND, program("watchdog from the release")),
    ] {
        let archive = gz(&body);
        per_target.push_str(&format!("{}  {name}-{target}.gz\n", hex_sha256(&archive)));
        assets.push((format!("{name}-{target}.gz"), archive));
    }
    assets.push((format!("ragon-{target}.sha256sums"), per_target.clone().into_bytes()));
    assets.extend(app);
    let sums: String = assets
        .iter()
        .map(|(name, body)| format!("{}  {name}\n", hex_sha256(body)))
        .collect();
    if let Some(tampered) = tampered {
        let asset = assets.iter_mut().find(|(name, _)| name.starts_with(tampered)).expect("an asset to tamper with");
        asset.1 = gz(b"something else");
    }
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
    let by_tag = format!("/releases/tags/{tag}");
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let mut request = [0u8; 2048];
            let read = stream.read(&mut request).unwrap_or(0);
            let line = String::from_utf8_lossy(&request[..read]);
            let path = line.split_whitespace().nth(1).unwrap_or("").to_string();
            let (code, body) = if path.ends_with("/releases/latest") || path.ends_with(&by_tag) {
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
    here: Option<crate::update_rollback::Here>,
) -> anyhow::Result<()> {
    let source = ReleaseSource {
        api: release.api.clone(),
        install_dir: Some(bin.to_path_buf()),
        extra_keys: parse_keys_for_test(signer),
        offer_prerelease,
        running: Some(OLD),
        here,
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
    // `ragon update --set-up-rollback` needs it beside `ragon`, on every platform.
    let rescue = std::fs::read_to_string(bin.join(RESCUE_COMMAND)).expect("the rollback's program came too");
    assert!(rescue.contains("rescue from the release"));
    // An old one beside the new `ragon` would be a mixture of two versions.
    let watchdog = std::fs::read_to_string(bin.join(WATCHDOG_COMMAND)).expect("the primary's watchdog came too");
    assert!(watchdog.contains("watchdog from the release"));
}

/// What the set-up of update rollback fetches (update_rollback.rs) for the client in `bin` and `node`.
fn installed_release(
    release: &Served,
    signer: &SigningKey,
    level: ragon_airgapped::Level,
    installed: &Installed,
    version: &str,
) -> anyhow::Result<Release> {
    let source = ReleaseSource {
        api: release.api.clone(),
        install_dir: installed.client.clone(),
        extra_keys: parse_keys_for_test(signer),
        offer_prerelease: true,
        running: None,
        here: None,
    };
    installed_release_from(source, level, installed, version)
}

/// Tracker #1858: what `ragon update` installed is the release, and one file of another version is not.
#[test]
fn the_installed_release_is_compared_with_every_program() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let key = SigningKey::from_bytes(&[7; 32]);
    let content = tempfile::tempdir().unwrap();
    std::fs::create_dir(content.path().join("bin")).unwrap();
    std::fs::write(content.path().join("bin/server"), program("server")).unwrap();
    std::fs::write(content.path().join("model.metallib"), CANDIDATE).unwrap();
    let tar = std::process::Command::new("tar").args(["-czf", "-", "-C"]).arg(content.path()).arg(".").output().unwrap();
    let engine = (crate::mac_node_update::engine_asset(CANDIDATE), tar.stdout);
    // A candidate: it is installed, though it is never the latest release.
    let release = serve_with(&format!("v{CANDIDATE}"), true, &key, None, Some(engine));
    let (root, bin) = installed_old();
    update(&release, &bin, &key, true).expect("the candidate installs");
    // The node as install.sh leaves it.
    let node = root.path().join("node");
    let engine = node.join(format!("engine-{CANDIDATE}"));
    std::fs::create_dir_all(engine.join("bin")).unwrap();
    std::fs::create_dir_all(node.join("bin")).unwrap();
    std::fs::copy(bin.join("ragon"), node.join("bin/ragon")).unwrap();
    for name in ["bin/server", "model.metallib"] {
        std::fs::copy(content.path().join(name), engine.join(name)).unwrap();
    }
    symlink(engine.file_name().unwrap(), node.join("engine")).unwrap();

    let folders = ragon_update_rollback::Folders {
        generations: root.path().join("generations"),
        state: root.path().join("state"),
    };
    let alone = Installed { client: Some(bin.clone()), ..Installed::default() };
    let with_node = Installed { node: Some(node.clone()), ..alone.clone() };
    for (installed, files) in [
        (&alone, vec![bin.join("ragon"), bin.join(CODE_MODE_HOST), bin.join(RESCUE_COMMAND)]),
        (&with_node, vec![node.join("bin/ragon"), engine.join("bin/server"), engine.join("model.metallib")]),
    ] {
        let fetched = installed_release(&release, &key, ragon_airgapped::Level::Off, installed, CANDIDATE).unwrap();
        let layout = ragon_update_rollback::Layout::unix(&folders, installed);
        fetched.check_old(&layout).expect("one version");
        for path in files {
            let was = std::fs::read(&path).unwrap();
            let name = path.file_name().unwrap().to_str().unwrap();
            std::fs::write(&path, program("another version")).unwrap();
            let why = fetched.check_old(&layout).unwrap_err();
            assert!(why.contains(name) && why.lines().count() == 1, "{why}");
            std::fs::remove_file(&path).unwrap();
            let why = fetched.check_old(&layout).unwrap_err();
            assert!(why.contains(name) && why.lines().count() == 1, "{why}");
            std::fs::write(&path, was).unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        fetched.check_old(&layout).expect("one version again");
    }
}

#[test]
fn a_release_that_cannot_be_trusted_or_reached_is_no_measure_for_what_is_installed() {
    use ragon_airgapped::Level;
    let key = SigningKey::from_bytes(&[7; 32]);
    let (_root, bin) = installed_old();
    let installed = Installed { client: Some(bin), ..Installed::default() };
    let release = serve(&format!("v{CANDIDATE}"), false, &key, false);
    let fetch = |release: &Served, key: &SigningKey, level, version: &str| {
        let why = installed_release(release, key, level, &installed, version).err().expect("no release");
        format!("{why:#}")
    };
    let why = fetch(&release, &key, Level::Off, OLD);
    assert!(why.contains(&format!("no published release v{OLD}")), "{why}");
    let why = fetch(&release, &SigningKey::from_bytes(&[8; 32]), Level::Off, CANDIDATE);
    assert!(why.contains("sign"), "{why}");
    let tampered = serve(&format!("v{CANDIDATE}"), false, &key, true);
    let why = fetch(&tampered, &key, Level::Off, CANDIDATE);
    assert!(why.contains("checksum"), "{why}");
    let nobody = Served { api: "http://127.0.0.1:9/".into() };
    let why = fetch(&nobody, &key, Level::Off, CANDIDATE);
    assert!(why.contains("could not reach GitHub"), "{why}");
    // Air-gapped, nothing is asked at all.
    let why = fetch(&nobody, &key, Level::On, CANDIDATE);
    assert!(why.contains("air-gapped"), "{why}");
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
    use crate::update_rollback::installation_of;
    use ragon_update_rollback::Folders;
    let key = SigningKey::from_bytes(&[7; 32]);
    let (root, bin) = installed_old();
    let here = || {
        let folders = Folders { generations: root.path().join("generations"), state: root.path().join("state") };
        installation_of(&bin.join("ragon"), folders, None, None).unwrap()
    };
    let layout = here().layout;
    std::fs::create_dir_all(&layout.state).unwrap();
    // A record that cannot be read counts as unfinished: nobody knows what it would have said.
    std::fs::write(layout.record(), "{").unwrap();
    let nobody = Served { api: "http://127.0.0.1:1/".into() };
    let error = update_with(&nobody, &bin, &key, true, Some(here())).unwrap_err();
    assert!(format!("{error:#}").contains("the update record"), "{error:#}");
    assert_eq!(version_of(&bin), OLD);

    // Another update holds the shared lock.
    std::fs::remove_file(layout.record()).unwrap();
    let held = ragon_update_rollback::before_update(&layout).unwrap().expect("the lock is free");
    let error = update_with(&nobody, &bin, &key, true, Some(here())).unwrap_err();
    assert!(format!("{error:#}").contains("another update or rollback is running"), "{error:#}");
    drop(held);

    // No record and nobody else: the update runs as before.
    let release = serve(&format!("v{CANDIDATE}"), true, &key, false);
    update_with(&release, &bin, &key, true, Some(here())).expect("the candidate installs");
    assert_eq!(version_of(&bin), CANDIDATE);
}

/// `ragon update` and `ragon update --rollback` through the record (tracker #216), on a Linux node with
/// real files. Only the services, the fence and the restart are stood in for.
#[cfg(target_os = "linux")]
mod through_the_record {
    use super::*;
    use crate::update_rollback::{Here, installation_of, rollback};
    use ragon_update_rollback::machine::{Machine, NOT_YET, Place};
    use ragon_update_rollback::{Adopt, Folders, Host, Launch, Layout, Operation, Outcome, Record, State, atomic_write, cli, hand_over, rescue};
    use std::collections::BTreeMap;
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::sync::{Arc, Mutex};

    /// The machine under the installation. A version runs only if its own launcher starts.
    #[derive(Clone, Default)]
    struct StandIn(Arc<Mutex<Parts>>);

    #[derive(Default)]
    struct Parts {
        boots: u32,
        closed: bool,
        free: Option<u64>,
        sick: Option<&'static str>,
        running: Option<String>,
    }

    type Answer<T> = Result<T, String>;

    impl Host for StandIn {
        fn free_space(&self, path: &Path) -> std::io::Result<(String, u64)> {
            Ok((path.display().to_string(), self.0.lock().unwrap().free.unwrap_or(u64::MAX)))
        }
        fn services(&self) -> Vec<String> {
            vec!["ragon-web".into()]
        }
        fn model_loads(&self, _: &Launch) -> bool {
            false
        }
        fn needs_administrator(&self) -> bool {
            true
        }
        fn guards(&self) -> Answer<()> {
            Ok(())
        }
        fn can_set_up(&self) -> Answer<()> {
            Ok(())
        }
        fn prepare_rescue(&mut self, _: &Layout) -> Answer<()> {
            Ok(())
        }
        fn guard_starts(&mut self, _: bool) -> Answer<()> {
            Ok(())
        }
        fn fence(&mut self, _: &Layout, on: bool) -> Answer<()> {
            self.0.lock().unwrap().closed = on;
            Ok(())
        }
        fn fenced(&self, _: &Layout) -> Answer<()> {
            if self.0.lock().unwrap().closed { Ok(()) } else { Err("open".into()) }
        }
        fn one_version(&self, folder: &Path, version: &str) -> Answer<()> {
            let found = version_of(&folder.join("client"));
            if found == version { Ok(()) } else { Err(format!("the launcher is of version {found}")) }
        }
        fn now(&self) -> Option<u64> {
            Some(1)
        }
        fn elapsed_ms(&self) -> Option<u64> {
            Some(1)
        }
        fn boot(&self) -> Answer<String> {
            Ok(self.0.lock().unwrap().boots.to_string())
        }
        fn image_present(&self, _: &str) -> bool {
            true
        }
        fn stores(&self) -> Answer<BTreeMap<String, String>> {
            Ok(BTreeMap::new())
        }
        fn hold(&mut self) -> Answer<()> {
            Ok(())
        }
        fn stop(&mut self) -> Answer<()> {
            self.0.lock().unwrap().running = None;
            Ok(())
        }
        fn start(&mut self, folder: &Path, _: &Launch) -> Answer<()> {
            self.0.lock().unwrap().running = Some(version_of(&folder.join("client")));
            Ok(())
        }
        fn start_old(&mut self) -> Answer<()> {
            self.0.lock().unwrap().running = Some(OLD.into());
            Ok(())
        }
        fn healthy(&mut self) -> bool {
            let parts = self.0.lock().unwrap();
            parts.running.is_some() && parts.running.as_deref() != parts.sick
        }
        fn open(&mut self) {}
        fn alert(&mut self, _: &str) {}
    }

    /// What an update printed.
    #[derive(Clone, Default)]
    struct Said(Arc<Mutex<Vec<u8>>>);

    impl Write for Said {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().write(bytes)
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    struct Node {
        root: tempfile::TempDir,
        host: StandIn,
        key: SigningKey,
        said: Said,
        /// The folder of a Mac node.
        node: Option<PathBuf>,
    }

    impl Node {
        /// Version [`OLD`] where install.sh puts it, never set up.
        fn installed() -> Self {
            let node = Self { root: tempfile::tempdir().unwrap(), host: StandIn::default(), key: SigningKey::from_bytes(&[7; 32]), said: Said::default(), node: None };
            let write = |path: PathBuf, bytes: &[u8]| {
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                std::fs::write(&path, bytes).unwrap();
                std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
            };
            write(node.ragon(), &program(&format!("ragon {OLD}")));
            write(node.at("share/ragon/plugins-mirror.tar.zst"), b"mirror");
            write(node.at("share/venv/pyvenv.cfg"), b"home = /usr/bin");
            write(node.at("share/venv/bin/ragon-admin"), &program("admin"));
            symlink("/usr/bin/python3", node.at("share/venv/bin/python3")).unwrap();
            std::fs::create_dir_all(node.at("bin")).unwrap();
            symlink(node.at("share/venv/bin/ragon-admin"), node.at("bin/ragon-admin")).unwrap();
            node.switch(true);
            node
        }

        /// The same, set up for rollback by the product.
        fn set_up() -> Self {
            let node = Self::installed();
            node.adopt();
            node
        }

        /// What `ragon-rescue` reads beside the record.
        fn write_place(&self) {
            let here = self.here();
            std::fs::write(here.layout.state.join("place.json"), serde_json::to_vec(&here.place).unwrap()).unwrap();
        }

        fn adopt(&self) {
            let node = self;
            let adopt = Adopt { id: OLD, version: OLD, launch: Launch::default(), stores: BTreeMap::new(), asked_by: "test" };
            let mut here = node.here();
            assert_eq!(here.with_engine(true, |engine| engine.adopt(&adopt)), Ok(Outcome::Restart));
            node.host.0.lock().unwrap().boots += 1;
            assert_eq!(here.with_engine(true, |engine| engine.resume()), Ok(Outcome::Adopted));
        }

        fn at(&self, name: &str) -> PathBuf {
            self.root.path().canonicalize().unwrap().join(name)
        }

        /// The program that the links on `PATH` name, whatever version is installed.
        fn ragon(&self) -> PathBuf {
            self.at("share/ragon/bin/ragon")
        }

        fn switch(&self, on: bool) {
            std::fs::write(self.at("config.toml"), format!("[features]\nupdate_rollback = {on}\n")).unwrap();
        }

        /// As the product finds this installation, but for the folders and the machine.
        fn here(&self) -> Here {
            let folders = Folders { generations: self.at("generations"), state: self.at("state") };
            let mut here =
                installation_of(&self.ragon(), folders, Some(self.at("config.toml")), Some(self.at("bin/ragon-admin"))).unwrap();
            if self.node.is_some() {
                here.place.installed.node.clone_from(&self.node);
                here = Here::new(Folders { generations: self.at("generations"), state: self.at("state") }, here.place);
            }
            here.layout.reserve_bytes = 1 << 16;
            here.host = Some(Box::new(self.host.clone()));
            here.out = Box::new(self.said.clone());
            here
        }

        /// The lines printed since the last look.
        fn said(&self) -> String {
            String::from_utf8(std::mem::take(&mut *self.said.0.lock().unwrap())).unwrap()
        }

        /// The formats of `state` that a kept version says it reads.
        fn reads(&self, version: &str) -> serde_json::Value {
            let manifest = std::fs::read(self.at("generations").join(version).join("manifest.json")).unwrap();
            serde_json::from_slice::<serde_json::Value>(&manifest).unwrap()["stores"]["state"].clone()
        }

        fn update(&self, api: &str, here: Here) -> anyhow::Result<()> {
            update_with(&Served { api: api.into() }, &self.at("share/ragon/bin"), &self.key, true, Some(here))
        }

        fn update_to(&self, version: &str) -> anyhow::Result<()> {
            self.update(&serve(&format!("v{version}"), true, &self.key, false).api, self.here())
        }

        fn roll_back(&self, here: Here, args: &[&str]) -> (i32, String) {
            let args: Vec<String> = args.iter().map(ToString::to_string).collect();
            let mut out = Vec::new();
            let mut io = cli::Io { input: &mut std::io::empty(), out: &mut out, terminal: false };
            let on = std::fs::read_to_string(self.at("config.toml")).unwrap().contains("true");
            let code = rollback(&args, on, Ok(here), &mut io);
            (code, String::from_utf8(out).unwrap())
        }

        /// Starts `ragon` as a user does, and returns the version that answers.
        fn starts(&self) -> String {
            let next = hand_over(&self.here().layout, &self.ragon()).unwrap();
            version_of(next.unwrap_or_else(|| self.ragon()).parent().unwrap())
        }

        /// What a program at an old path is told to start (`ragon-rescue --which`), or why nothing starts.
        fn which(&self, name: &str) -> Result<Vec<String>, String> {
            let folders = Folders { generations: self.at("generations"), state: self.at("state") };
            let mut out = Vec::new();
            let mut io = cli::Io { input: &mut std::io::empty(), out: &mut out, terminal: false };
            let program = self.at(name);
            let code = rescue::run_in(&folders, |_| Ok(()), &["--which", "--", program.to_str().unwrap()], &mut io);
            let out = String::from_utf8(out).unwrap();
            if code == 0 { Ok(serde_json::from_str(&out).unwrap()) } else { Err(out) }
        }

        fn kept(&self) -> Vec<String> {
            let folder = std::fs::read_dir(self.at("generations")).unwrap();
            let mut names: Vec<String> = folder.map(|item| item.unwrap().file_name().into_string().unwrap()).collect();
            names.sort();
            names
        }

        /// Every file and its content, without the locks.
        fn files(&self) -> BTreeMap<PathBuf, Vec<u8>> {
            let mut found = BTreeMap::new();
            let mut folders = vec![self.at("")];
            while let Some(folder) = folders.pop() {
                for item in std::fs::read_dir(folder).unwrap() {
                    let path = item.unwrap().path();
                    if path.is_dir() && !path.is_symlink() {
                        folders.push(path);
                    } else if path.extension() != Some("lock".as_ref()) && !path.ends_with(".install.lock") {
                        found.insert(path.clone(), std::fs::read(&path).unwrap_or_default());
                    }
                }
            }
            found
        }
    }

    /// Nobody answers here: whoever asks for a release fails.
    const OFFLINE: &str = "http://127.0.0.1:1/";

    #[test]
    fn b1_an_update_keeps_the_version_before_it_and_a_rollback_starts_that_offline() {
        let node = Node::set_up();
        let old = node.files();
        let names: Vec<String> = node.here().layout.old.iter().map(|old| old.name.clone()).collect();
        assert_eq!(names, ["client", "plugins-mirror.tar.zst", "venv"]);
        assert_eq!(node.starts(), OLD);

        node.update_to(CANDIDATE).expect("the candidate installs");
        assert_eq!((node.starts().as_str(), node.kept()), (CANDIDATE, vec![OLD.to_string(), CANDIDATE.into()]));
        assert_eq!(node.reads(CANDIDATE), serde_json::json!(["5", "6"]), "the release says it, not the version before it");
        let new = node.at("generations").join(CANDIDATE);
        assert!(new.join("client").join(CODE_MODE_HOST).is_file(), "every program of the release came too");
        assert!(new.join("venv/bin/ragon-admin").is_file() && new.join("venv/bin/python3").is_symlink());
        assert!(!new.join("client/.install.lock").exists());
        // The old paths and the kept version are as they were.
        let now = node.files();
        assert!(old.iter().filter(|(path, _)| !path.starts_with(node.at("state"))).all(|(path, was)| now.get(path) == Some(was)));

        let (code, out) = node.roll_back(node.here(), &["--rollback", "--check"]);
        assert!(code == 0 && out.contains(&format!("Installed: {CANDIDATE}. Previous: {OLD}.")), "{out}");
        assert_eq!(node.starts(), CANDIDATE);
        let (code, out) = node.roll_back(node.here(), &["--rollback", "--yes"]);
        assert_eq!((code, out.as_str()), (0, "Done: the previous version is installed.\n"));
        assert_eq!((node.starts().as_str(), node.kept()), (OLD, vec![OLD.to_string()]));
        assert_eq!(node.host.0.lock().unwrap().running.as_deref(), Some(OLD));

        // One step back only, until the next update.
        let (code, out) = node.roll_back(node.here(), &["--rollback", "--yes"]);
        assert!(code == 1 && out.contains("no previous version"), "{out}");
        node.update_to(CANDIDATE).expect("the same candidate installs again");
        assert_eq!(node.starts(), CANDIDATE);
    }

    /// Acceptance of #1252: the path of the program that needs no `ragon` is said after every update.
    #[test]
    fn every_update_says_where_ragon_rescue_is_however_it_ended() {
        let node = Node::set_up();
        let rescue = format!("{} --rollback", node.at("generations/ragon-rescue").display());
        node.host.0.lock().unwrap().sick = Some(CANDIDATE);
        node.update_to(CANDIDATE).unwrap_err();
        let said = node.said();
        assert!(said.contains(&rescue) && !said.contains("is installed"), "{said}");
        node.host.0.lock().unwrap().sick = None;
        node.update_to(CANDIDATE).unwrap();
        let said = node.said();
        assert!(said.contains(&rescue) && said.contains(&format!("Ragon {CANDIDATE} is installed")), "{said}");
    }

    #[test]
    fn a_release_that_does_not_say_what_it_reads_is_not_installed() {
        let node = Node::set_up();
        let before = node.files();
        let error = format!("{:#}", node.update_to("0.9.11-mute").unwrap_err());
        assert!(error.contains("which data it can read"), "{error}");
        assert_eq!((node.starts().as_str(), node.files()), (OLD, before));
    }

    /// The node of a Mac as install.sh leaves it: its engine and the daemon's `ragon` are of one version
    /// with the client, so they change in the same copy, and its old folder stays as it is.
    #[test]
    fn a_mac_node_gets_its_engine_and_its_ragon_in_the_copy() {
        let mut node = Node::installed();
        let prefix = node.at("node");
        for folder in ["bin", "engine-0.9.10"] {
            std::fs::create_dir_all(prefix.join(folder)).unwrap();
        }
        std::fs::write(prefix.join("bin/ragon"), program(&format!("ragon {OLD}"))).unwrap();
        std::fs::set_permissions(prefix.join("bin/ragon"), std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::write(prefix.join("engine-0.9.10/server"), OLD).unwrap();
        std::fs::write(prefix.join("engine-0.9.10/only-old"), OLD).unwrap();
        symlink("engine-0.9.10", prefix.join("engine")).unwrap();
        node.node = Some(prefix.clone());
        node.adopt();

        let folder = tempfile::tempdir().unwrap();
        std::fs::write(folder.path().join("server"), CANDIDATE).unwrap();
        let tar = std::process::Command::new("tar").args(["-czf", "-", "-C"]).arg(folder.path()).arg("server").output().unwrap();
        let engine = (crate::mac_node_update::engine_asset(CANDIDATE), tar.stdout);
        let before = node.files();
        // The release of a machine without its engine changes nothing.
        let error = format!("{:#}", node.update_to(CANDIDATE).unwrap_err());
        assert!(error.contains("carries no ragon-engine-macos"), "{error}");
        assert_eq!(node.files(), before);

        let release = serve_with(&format!("v{CANDIDATE}"), true, &node.key, None, Some(engine));
        node.update(&release.api, node.here()).expect("the candidate installs");
        let new = node.at("generations").join(CANDIDATE);
        assert_eq!(version_of(&new.join("node")), CANDIDATE);
        assert_eq!(std::fs::read_to_string(new.join("engine/server")).unwrap(), CANDIDATE);
        assert!(!new.join("engine/only-old").exists(), "the old engine was replaced, not written over");
        let now = node.files();
        assert!(before.iter().filter(|(path, _)| !path.starts_with(node.at("state"))).all(|(path, was)| now.get(path) == Some(was)));
        assert_eq!(node.roll_back(node.here(), &["--rollback", "--yes"]).0, 0);
        assert_eq!(version_of(&node.at("generations").join(OLD).join("node")), OLD);
    }

    /// `ragon-admin` typed by a person and the desktop app both start at an old path, where the fence keeps
    /// the version of the set-up (§7 of the spec).
    #[test]
    fn a_typed_ragon_admin_and_the_desktop_app_start_the_installed_version() {
        let node = Node::installed();
        let app = "share/ragon/app/Ragon";
        std::fs::create_dir_all(node.at(app).parent().unwrap()).unwrap();
        std::fs::write(node.at(app), program("app")).unwrap();
        std::fs::set_permissions(node.at(app), std::fs::Permissions::from_mode(0o755)).unwrap();
        let record = format!("path={}\nversion={OLD}\n", node.at("share/ragon/app").display());
        std::fs::write(node.at("share/ragon/desktop-app"), record).unwrap();
        // An entry script names the Python of its own environment.
        let python = node.at("share/venv/bin/python3");
        let script = format!("#!{}\nimport sys\nprint(sys.argv[1:])\n", python.display());
        std::fs::write(node.at("share/venv/bin/ragon-admin"), script).unwrap();
        node.adopt();
        node.write_place();
        let new = |version: &str, name: &str| node.at("generations").join(version).join(name).display().to_string();
        let admin = |version: &str| vec![new(version, "venv/bin/python3"), new(version, "venv/bin/ragon-admin")];

        for (version, change) in [(OLD, None), (CANDIDATE, Some(true)), (OLD, Some(false))] {
            match change {
                Some(true) => node.update_to(CANDIDATE).expect("the candidate installs"),
                Some(false) => assert_eq!(node.roll_back(node.here(), &["--rollback", "--yes"]).0, 0),
                None => {}
            }
            // By the link on `PATH` and by its own path.
            for name in ["bin/ragon-admin", "share/venv/bin/ragon-admin"] {
                assert_eq!(node.which(name), Ok(admin(version)), "{name}");
            }
            assert_eq!(node.which(app), Ok(vec![new(version, "app/Ragon")]));
            // The answer runs as it is.
            let line = node.which("bin/ragon-admin").unwrap();
            let ran = std::process::Command::new(&line[0]).args(&line[1..]).args(["server", "status"]).output().unwrap();
            assert_eq!(String::from_utf8_lossy(&ran.stdout), "['server', 'status']\n", "{ran:?}");
        }

        // While an update is unfinished neither starts, and both say why.
        let layout = node.here().layout;
        let record = Record::read(&layout).unwrap().unwrap();
        let target = Some(record.installed.clone());
        let held = Record { state: State::Held, operation: Some(Operation::Update), target, ..record };
        atomic_write(&layout.record(), &serde_json::to_vec(&held).unwrap()).unwrap();
        for name in ["bin/ragon-admin", app] {
            let why = node.which(name).unwrap_err();
            assert!(why.contains("unfinished"), "{why}");
        }
    }

    #[test]
    fn b2_a_full_disk_stops_the_update_before_it_asks_for_a_release_or_touches_a_file() {
        let node = Node::set_up();
        let before = node.files();
        node.host.0.lock().unwrap().free = Some(1 << 16);
        let error = format!("{:#}", node.update(OFFLINE, node.here()).unwrap_err());
        assert!(error.contains("Not enough room on") && error.contains("needed") && error.contains("free"), "{error}");
        assert_eq!(node.files(), before);
        assert_eq!(node.starts(), OLD);
    }

    #[test]
    fn b3_with_the_switch_off_no_version_is_kept_and_a_rollback_is_refused() {
        // Never set up: the update of today.
        let node = Node::installed();
        node.switch(false);
        node.update_to(CANDIDATE).expect("the candidate installs");
        assert_eq!(version_of(node.ragon().parent().unwrap()), CANDIDATE);
        assert!(!node.at("generations").exists() && !node.at("state").exists());
        let off = (1, format!("{}\n", ragon_update_rollback::OFF));
        assert_eq!(node.roll_back(node.here(), &["--rollback", "--yes"]), off);

        // Turned off later: still through the record, and nothing is kept.
        let node = Node::set_up();
        node.switch(false);
        node.update_to(CANDIDATE).expect("the candidate installs");
        assert_eq!((node.starts().as_str(), node.kept()), (CANDIDATE, vec![CANDIDATE.to_string()]));
        assert_eq!(node.roll_back(node.here(), &["--rollback", "--yes"]), off);
    }

    #[test]
    fn an_update_that_fails_leaves_the_installed_version_and_no_copy() {
        let node = Node::set_up();
        let before = node.files();
        node.update(OFFLINE, node.here()).unwrap_err();
        assert_eq!(node.files(), before);
        let tampered = serve(&format!("v{CANDIDATE}"), true, &node.key, true);
        let error = node.update(&tampered.api, node.here()).unwrap_err();
        assert!(format!("{error:#}").contains("does not match its checksum"), "{error:#}");
        assert_eq!(node.files(), before);

        node.host.0.lock().unwrap().sick = Some(CANDIDATE);
        let error = node.update_to(CANDIDATE).unwrap_err();
        assert!(format!("{error:#}").contains(&format!("version {OLD} is back")), "{error:#}");
        assert_eq!((node.starts().as_str(), node.kept()), (OLD, vec![OLD.to_string()]));
    }

    #[test]
    fn an_update_in_a_copy_makes_no_link_to_it() {
        let node = Node::installed();
        let name = optional_commands().into_iter().find(|name| linked_onto_path(name)).unwrap();
        let link = ragon_node_locator::home_dir().unwrap().join(".local/bin").join(name);
        let before = std::fs::read_link(&link).ok();
        let bin = node.at("share/ragon/bin");
        install_binaries_locked(&bin, vec![(name.into(), program(name))], false).unwrap();
        assert!(bin.join(name).is_file());
        assert_eq!(std::fs::read_link(&link).ok(), before);
    }

    /// The machine as this version knows it: nothing has set it up, so its boot job and its guards are missing.
    #[test]
    fn on_a_real_machine_both_refuse_with_one_line_and_change_nothing() {
        let node = Node::set_up();
        let record = node.files();
        let real = || {
            let mut here = node.here();
            here.host = None;
            here
        };
        let refused = node.update(OFFLINE, real()).unwrap_err().to_string();
        // This test reads the services of the machine it runs on, and some have one that is only root's.
        let why = ["nothing would run at boot", "only an administrator can read"];
        assert!(why.iter().any(|why| refused.contains(why)) && refused.lines().count() == 1, "{refused}");
        assert_eq!(node.files(), record);

        node.update_to(CANDIDATE).unwrap();
        let both = node.files();
        for args in [["--rollback", "--check"], ["--rollback", "--yes"]] {
            assert_eq!(node.roll_back(real(), &args), (1, format!("{NOT_YET}\n")));
        }
        assert_eq!(node.files(), both);
        let folders = Folders { generations: node.at("generations"), state: node.at("state") };
        let place = Place::new(ragon_update_rollback::Installed::default(), None);
        let refused = Machine::new(&folders, &place).can_set_up().unwrap_err();
        assert_eq!(refused.contains("guarded containers"), cfg!(target_os = "linux"), "{refused}");
    }

    #[test]
    fn an_unfinished_operation_stops_the_update_before_it_asks_for_a_release() {
        let node = Node::set_up();
        let path = node.here().layout.record();
        let mut record: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        record["state"] = serde_json::to_value(State::Repair).unwrap();
        record["result"] = "broken".into();
        std::fs::write(&path, record.to_string()).unwrap();
        let error = node.update(OFFLINE, node.here()).unwrap_err();
        assert!(format!("{error:#}").contains("needs repair: broken"), "{error:#}");
    }

    #[test]
    fn a_client_alone_keeps_its_versions_under_its_user() {
        use std::os::unix::fs::MetadataExt;
        let node = Node::installed();
        let folders = Folders { generations: node.at("generations"), state: node.at("state") };
        // A `ragon-admin` outside an environment does not make a node.
        std::fs::remove_file(node.at("share/venv/pyvenv.cfg")).unwrap();
        let here = installation_of(&node.ragon(), folders, None, Some(node.at("bin/ragon-admin"))).unwrap();
        let user = std::fs::metadata(node.ragon()).unwrap().uid().to_string();
        assert_eq!(here.layout.state, node.at("state").join(&user));
        assert_eq!(here.layout.generations, node.at("generations").join(user));
        assert!(here.layout.old.iter().all(|old| old.name != "venv"));
    }
}

/// The desktop app of a Mac client: a real disk image, mounted and copied by the system's own tools.
#[cfg(target_os = "macos")]
mod mac_app {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::process::Command;

    const NEW: &str = "0.9.11";

    /// Each test starts a program named `Ragon`, and the updater leaves the app alone while one runs.
    static ONE_AT_A_TIME: std::sync::Mutex<()> = std::sync::Mutex::new(());

    /// A `Ragon.app` in `dir` whose program prints its version.
    fn app_in(dir: &Path, version: &str) -> PathBuf {
        let app = dir.join("Ragon.app");
        let programs = app.join("Contents/MacOS");
        std::fs::create_dir_all(&programs).unwrap();
        std::fs::write(programs.join("Ragon"), program(&format!("Ragon {version}"))).unwrap();
        std::fs::set_permissions(programs.join("Ragon"), std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::write(app.join("Contents").join(version), "a file only this release has").unwrap();
        app
    }

    fn app_version(app: &Path) -> String {
        let output = Command::new(app.join("Contents/MacOS/Ragon")).output().unwrap();
        String::from_utf8(output.stdout).unwrap().trim().to_string()
    }

    /// The release's disk image under the name this Mac's updater looks for.
    fn disk_image(version: &str) -> (String, Vec<u8>) {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("image");
        app_in(&folder, version);
        let image = dir.path().join("Ragon.dmg");
        let made = Command::new("hdiutil")
            .args(["create", "-quiet", "-volname", "Ragon", "-format", "UDZO", "-srcfolder"])
            .args([&folder, &image])
            .output()
            .unwrap();
        assert!(made.status.success(), "hdiutil create: {}", String::from_utf8_lossy(&made.stderr));
        let arch = if cfg!(target_arch = "aarch64") { "arm64" } else { "x64" };
        (format!("Ragon-{version}-{arch}.dmg"), std::fs::read(image).unwrap())
    }

    /// Release 0.9.10 as the installer leaves it on a Mac: `ragon`, the app and the app's record.
    fn installed_client() -> (tempfile::TempDir, PathBuf, PathBuf) {
        assert!(!app_is_running(), "quit Ragon first: its app is not updated while it runs");
        let (root, bin) = installed_old();
        let applications = root.path().join("Applications");
        let app = app_in(&applications, OLD);
        let record = AppRecord { path: app.clone(), version: format!("v{OLD}") };
        std::fs::write(root.path().join(APP_RECORD), format_app_record(&record)).unwrap();
        (root, bin, app)
    }

    fn recorded_version(root: &Path) -> String {
        parse_app_record(&std::fs::read_to_string(root.join(APP_RECORD)).unwrap()).unwrap().version
    }

    #[test]
    fn a_release_replaces_ragon_and_the_app_from_its_disk_image() {
        let _turn = ONE_AT_A_TIME.lock().unwrap_or_else(|broken| broken.into_inner());
        let key = SigningKey::from_bytes(&[7; 32]);
        let release = serve_with(&format!("v{NEW}"), false, &key, None, Some(disk_image(NEW)));
        let (root, bin, app) = installed_client();
        update(&release, &bin, &key, false).expect("the release installs");
        assert_eq!(version_of(&bin), NEW);
        assert_eq!(app_version(&app), format!("Ragon {NEW}"));
        assert!(!app.join("Contents").join(OLD).exists(), "the old app was replaced, not written over");
        assert_eq!(recorded_version(root.path()), format!("v{NEW}"));
        let left: Vec<_> = std::fs::read_dir(app.parent().unwrap()).unwrap().map(|entry| entry.unwrap().file_name()).collect();
        assert_eq!(left, ["Ragon.app"], "no half of the swap stays beside the app");
        // Removing the work folder fails while the image is still mounted in it.
        assert!(!bin.join(".update-work").exists(), "the disk image was detached");
    }

    #[test]
    fn a_tampered_release_changes_neither_ragon_nor_the_app() {
        let _turn = ONE_AT_A_TIME.lock().unwrap_or_else(|broken| broken.into_inner());
        let (trusted, attacker) = (SigningKey::from_bytes(&[7; 32]), SigningKey::from_bytes(&[8; 32]));
        for (signer, tampered, refusal) in [
            (&trusted, Some("Ragon-"), "does not match its checksum"),
            (&trusted, Some("ragon-"), "does not match its checksum"),
            (&attacker, None, "does not trust"),
        ] {
            let release = serve_with(&format!("v{NEW}"), false, signer, tampered, Some(disk_image(NEW)));
            let (root, bin, app) = installed_client();
            let error = format!("{:#}", update(&release, &bin, &trusted, false).unwrap_err());
            assert!(error.contains(refusal), "{tampered:?}: {error}");
            assert_eq!(version_of(&bin), OLD, "{tampered:?}");
            assert_eq!(app_version(&app), format!("Ragon {OLD}"), "{tampered:?}");
            assert_eq!(recorded_version(root.path()), format!("v{OLD}"), "{tampered:?}");
        }
    }
}
