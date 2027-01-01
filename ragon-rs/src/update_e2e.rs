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
    serve_all(tag, prerelease, signer, tampered, app)
}

/// A candidate whose signed sums have a line for each of `more`, also for two with one name.
fn serve_doubled(tag: &str, signer: &SigningKey, more: [(String, Vec<u8>); 2]) -> Served {
    serve_all(tag, true, signer, None, more)
}

fn serve_all(
    tag: &str,
    prerelease: bool,
    signer: &SigningKey,
    tampered: Option<&str>,
    more: impl IntoIterator<Item = (String, Vec<u8>)>,
) -> Served {
    serve_listed(tag, prerelease, signer, tampered, more, "")
}

/// `first` stands before the lines of the list for this system, `ragon-<target>.sha256sums`.
fn serve_listed(
    tag: &str,
    prerelease: bool,
    signer: &SigningKey,
    tampered: Option<&str>,
    more: impl IntoIterator<Item = (String, Vec<u8>)>,
    first: &str,
) -> Served {
    let target = target().expect("a supported test machine");
    let mut assets: Vec<(String, Vec<u8>)> = Vec::new();
    let mut per_target = first.to_string();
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
    assets.extend(more);
    let sums: String = assets
        .iter()
        .map(|(name, body)| format!("{}  {name}\n", hex_sha256(body)))
        .collect();
    if let Some(tampered) = tampered {
        let asset = assets.iter_mut().find(|(name, _)| name.starts_with(tampered)).expect("an asset to tamper with");
        asset.1 = gz(b"something else");
    }
    publish(tag, prerelease, signer, assets, sums)
}

/// Serves `assets` as release `tag`, with `sums` as its signed SHA256SUMS.
fn publish(
    tag: &str,
    prerelease: bool,
    signer: &SigningKey,
    mut assets: Vec<(String, Vec<u8>)>,
    sums: String,
) -> Served {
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

/// The folder of the tests above, at the place install.sh uses, so that a `VERSION` with no record is install.sh's
/// (#2558: elsewhere it is another package's, and an update leaves it).
struct InstallShRoot(tempfile::TempDir, PathBuf);

impl InstallShRoot {
    fn path(&self) -> &Path {
        &self.1
    }
}

fn installed_by_install_sh() -> (InstallShRoot, PathBuf) {
    let (guard, old) = installed_old();
    let root = guard.path().join("dreamference/ragon");
    std::fs::create_dir_all(&root).unwrap();
    let bin = root.join("bin");
    std::fs::rename(&old, &bin).unwrap();
    (InstallShRoot(guard, root), bin)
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
    update_with_probe(release, bin, signer, offer_prerelease, here, || AppProbe::NotRunning)
}

fn update_with_probe(
    release: &Served,
    bin: &Path,
    signer: &SigningKey,
    offer_prerelease: bool,
    here: Option<crate::update_rollback::Here>,
    app_running: fn() -> AppProbe,
) -> anyhow::Result<()> {
    update_from(ReleaseSource {
        api: release.api.clone(),
        install_dir: Some(bin.to_path_buf()),
        extra_keys: parse_keys_for_test(signer),
        offer_prerelease,
        running: Some(OLD),
        here,
        generations: None,
        app_running,
        spark_node: || false,
        target: None,
        mac_node: None,
        windows_node: None,
    })
}

fn update_from(source: ReleaseSource) -> anyhow::Result<()> {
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
        generations: None,
        app_running: || AppProbe::NotRunning,
        spark_node: || false,
        target: None,
        mac_node: None,
        windows_node: None,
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

    // install.sh lists the folders first and the updater does not; an older installer wrote no record.
    let record = format!("{}\ndir\t-\tbin\nfile\t0\tbin/server\n", crate::install_record::HEADER);
    std::fs::write(engine.join(crate::install_record::ENGINE_NAME), record).unwrap();
    let fetched = installed_release(&release, &key, ragon_airgapped::Level::Off, &with_node, CANDIDATE).unwrap();
    let layout = ragon_update_rollback::Layout::unix(&folders, &with_node);
    fetched.check_old(&layout).expect("the record of the installer is no program");
}

/// Tracker #1980: a plugin mirror is data, so nothing but the signed sums shows whose it is. An installation
/// without one is whole.
#[test]
fn a_plugin_mirror_that_the_signed_sums_do_not_name_is_refused() {
    let key = SigningKey::from_bytes(&[7; 32]);
    let (tag, bytes) = (format!("v{CANDIDATE}"), b"\x28\xb5\x2f\xfdmirror".to_vec());
    let without = serve(&tag, true, &key, false);
    let with = serve_with(&tag, true, &key, None, Some((PLUGIN_MIRROR_ASSET.into(), bytes.clone())));
    let (root, bin) = installed_old();
    update(&without, &bin, &key, true).expect("the candidate installs");
    let installed = Installed { client: Some(bin.clone()), ..Installed::default() };
    let folders = ragon_update_rollback::Folders {
        generations: root.path().join("generations"),
        state: root.path().join("state"),
    };
    let answer = |release: &Served| {
        installed_release(release, &key, ragon_airgapped::Level::Off, &installed, CANDIDATE)
            .unwrap()
            .check_old(&ragon_update_rollback::Layout::unix(&folders, &installed))
    };
    let mirror = root.path().join(PLUGIN_MIRROR_ASSET);
    let _ = std::fs::remove_file(&mirror);
    assert_eq!((answer(&without), answer(&with)), (Ok(()), Ok(())));
    std::fs::write(&mirror, &bytes).unwrap();
    assert_eq!(answer(&with), Ok(()));
    let why = answer(&without).unwrap_err();
    assert!(why.contains("does not say") && why.contains(PLUGIN_MIRROR_ASSET), "{why}");
    std::fs::write(&mirror, "of another release").unwrap();
    let why = answer(&with).unwrap_err();
    assert!(why.contains("is not of version"), "{why}");
}

#[test]
fn a_newer_update_keeps_its_own_plugin_mirror() {
    let key = SigningKey::from_bytes(&[7; 32]);
    let (root, bin) = installed_old();
    let newer = serve_with(
        "v0.9.12",
        false,
        &key,
        None,
        Some((PLUGIN_MIRROR_ASSET.into(), b"newer mirror".to_vec())),
    );
    let (other_key, other_bin) = (key.clone(), bin.clone());
    TEST_AFTER_MIRROR_STAGE.with(|run| {
        *run.borrow_mut() = Some(Box::new(move || {
            std::thread::spawn(move || {
                let older = serve_with(
                    "v0.9.11",
                    false,
                    &other_key,
                    None,
                    Some((PLUGIN_MIRROR_ASSET.into(), b"older mirror".to_vec())),
                );
                update(&older, &other_bin, &other_key, false).unwrap();
            })
            .join()
            .unwrap();
        }));
    });

    update(&newer, &bin, &key, false).unwrap();
    assert_eq!(version_of(&bin), "0.9.12");
    assert_eq!(
        std::fs::read(root.path().join(PLUGIN_MIRROR_ASSET)).unwrap(),
        b"newer mirror",
    );
}

/// Tracker #5956: the copy that an update staged is one that uninstall removes, should the update be ended there.
#[test]
fn uninstall_finds_the_plugin_mirror_of_an_update_that_was_cut_off() {
    let key = SigningKey::from_bytes(&[7; 32]);
    let (root, bin) = installed_old();
    let release = serve_with("v0.9.12", false, &key, None, Some((PLUGIN_MIRROR_ASSET.into(), b"mirror".to_vec())));
    let (seen, at) = (std::rc::Rc::new(std::cell::RefCell::new(None)), bin.clone());
    let found = seen.clone();
    TEST_AFTER_MIRROR_STAGE.with(|run| {
        *run.borrow_mut() = Some(Box::new(move || {
            let staged: Vec<Vec<u8>> =
                crate::uninstall::mirror_files(&at).iter().map(|file| std::fs::read(file).unwrap()).collect();
            *found.borrow_mut() = Some(staged);
        }));
    });
    update(&release, &bin, &key, false).unwrap();
    assert_eq!(seen.take(), Some(vec![b"mirror".to_vec()]));
    assert_eq!(crate::uninstall::mirror_files(&bin), [root.path().join(PLUGIN_MIRROR_ASSET)]);
}

/// The signed sums name each file once: of two answers a map would keep one without a word.
#[test]
fn signed_sums_that_name_a_file_twice_are_no_measure_for_what_is_installed() {
    let key = SigningKey::from_bytes(&[7; 32]);
    let mirror = |bytes: &[u8]| (PLUGIN_MIRROR_ASSET.to_string(), bytes.to_vec());
    let (_root, bin) = installed_old();
    let installed = Installed { client: Some(bin), ..Installed::default() };
    let release = serve_doubled(&format!("v{CANDIDATE}"), &key, [mirror(b"one"), mirror(b"two")]);
    let fetched = installed_release(&release, &key, ragon_airgapped::Level::Off, &installed, CANDIDATE);
    let why = format!("{:#}", fetched.err().expect("no release"));
    assert!(why.contains(&format!("names {PLUGIN_MIRROR_ASSET} twice")), "{why}");
}

/// Tracker #1858: the same of the list for this system, which has the client's programs. Nothing is changed.
#[test]
fn a_list_for_this_system_that_names_a_program_twice_is_no_measure_either() {
    let key = SigningKey::from_bytes(&[7; 32]);
    let (_root, bin) = installed_old();
    let installed = Installed { client: Some(bin.clone()), ..Installed::default() };
    let asset = format!("ragon-{}.gz", target().unwrap());
    let first = format!("{}  {asset}\n", hex_sha256(b"another"));
    let release = serve_listed(&format!("v{CANDIDATE}"), true, &key, None, [], &first);
    let fetched = installed_release(&release, &key, ragon_airgapped::Level::Off, &installed, CANDIDATE);
    let why = format!("{:#}", fetched.err().expect("no release"));
    assert!(why.contains(&format!("names {asset} twice")) && why.contains(".sha256sums"), "{why}");
    assert_eq!(version_of(&bin), OLD);
    // `ragon update` goes by the bytes that it installs, as before.
    update(&release, &bin, &key, true).expect("the candidate installs");
    assert_eq!(version_of(&bin), CANDIDATE);
}

/// A release with the advisor's program in the list for this system, as release.yml writes it. The program
/// says `advisor <build>`.
fn serve_advisor_build(tag: &str, build: &str, signer: &SigningKey, tampered: Option<&str>) -> Served {
    let asset = format!("{ADVISOR_COMMAND}-{}.gz", target().unwrap());
    let archive = gz(&program(&format!("advisor {build}")));
    let line = format!("{}  {asset}\n", hex_sha256(&archive));
    serve_listed(tag, false, signer, tampered, [(asset, archive)], &line)
}

fn serve_advisor(tag: &str, signer: &SigningKey, tampered: Option<&str>) -> Served {
    serve_advisor_build(tag, tag, signer, tampered)
}

/// `ragon update` by release `running`, on a DGX Spark node or on another machine.
fn update_node(release: &Served, bin: &Path, signer: &SigningKey, running: &'static str, spark: bool) -> anyhow::Result<()> {
    update_from(node_source(release, bin, signer, running, spark))
}

fn node_source(release: &Served, bin: &Path, signer: &SigningKey, running: &'static str, spark: bool) -> ReleaseSource {
    ReleaseSource {
        api: release.api.clone(),
        install_dir: Some(bin.to_path_buf()),
        extra_keys: parse_keys_for_test(signer),
        offer_prerelease: false,
        running: Some(running),
        here: None,
        generations: None,
        app_running: || AppProbe::NotRunning,
        spark_node: if spark { || true } else { || false },
        target: None,
        mac_node: None,
        windows_node: None,
    }
}

/// Where a user's own program of that name could be. Setup never looks there, and an update leaves it alone.
fn advisor_on_path() -> PathBuf {
    ragon_node_locator::home_dir().unwrap().join(".local/bin").join(ADVISOR_COMMAND)
}

fn says(program: &Path) -> String {
    std::fs::read_to_string(program).unwrap_or_else(|error| format!("{}: {error}", program.display()))
}

/// Tracker #5063: no release had the advisor's program, so no DGX Spark could set the advisor up.
#[test]
fn an_update_brings_a_dgx_spark_the_advisors_program_and_nobody_else() {
    let key = SigningKey::from_bytes(&[7; 32]);
    let release = serve_advisor("v0.9.12", &key, None);
    let (_other, client) = installed_old();
    update_node(&release, &client, &key, OLD, false).expect("the release installs");
    assert!(!client.join(ADVISOR_COMMAND).exists());

    let (_root, bin) = installed_old();
    update_node(&release, &bin, &key, OLD, true).expect("the release installs");
    assert!(says(&bin.join(ADVISOR_COMMAND)).contains("advisor v0.9.12"));
    assert!(!advisor_on_path().is_symlink(), "a link could name another version's");
}

/// The updater of 0.9.11 does not know the program, so the first update leaves it out and the next adds it.
#[test]
fn a_dgx_spark_on_the_latest_release_without_the_advisors_program_gets_it() {
    let key = SigningKey::from_bytes(&[7; 32]);
    let release = serve_advisor("v0.9.12", &key, None);
    let (_root, bin) = installed_old();
    update_node(&release, &bin, &key, OLD, false).expect("the release installs");
    assert!(!bin.join(ADVISOR_COMMAND).exists());
    update_node(&release, &bin, &key, "0.9.12", true).expect("the program is added");
    assert!(says(&bin.join(ADVISOR_COMMAND)).contains("advisor v0.9.12"));
}

/// Two candidates of one version, and an old updater that leaves the older one's program beside the new
/// `ragon`: the version number is the same, so only the bytes tell.
#[test]
fn a_dgx_spark_on_the_latest_version_gets_the_advisors_program_of_that_very_release() {
    let key = SigningKey::from_bytes(&[7; 32]);
    let (_root, bin) = installed_old();
    let earlier = serve_advisor_build("v0.9.12", "candidate 1", &key, None);
    update_node(&earlier, &bin, &key, OLD, true).expect("the first candidate installs");
    assert!(says(&bin.join(ADVISOR_COMMAND)).contains("advisor candidate 1"));

    // A promoted one that cannot be trusted changes nothing.
    let tampered = serve_advisor_build("v0.9.12", "candidate 2", &key, Some(ADVISOR_COMMAND));
    update_node(&tampered, &bin, &key, "0.9.12", true).unwrap_err();
    assert!(says(&bin.join(ADVISOR_COMMAND)).contains("advisor candidate 1"));

    let promoted = serve_advisor_build("v0.9.12", "candidate 2", &key, None);
    update_node(&promoted, &bin, &key, "0.9.12", true).expect("the promoted one replaces it");
    assert!(says(&bin.join(ADVISOR_COMMAND)).contains("advisor candidate 2"));

    // With the right one nothing is written again.
    let written = |name: &str| std::fs::metadata(bin.join(name)).unwrap().modified().unwrap();
    let before = (written("ragon"), written(ADVISOR_COMMAND));
    update_node(&promoted, &bin, &key, "0.9.12", true).expect("nothing to do");
    assert_eq!((written("ragon"), written(ADVISOR_COMMAND)), before);

    // The same version without the program: the one of the other build goes.
    update_node(&serve("v0.9.12", false, &key, false), &bin, &key, "0.9.12", true).expect("it installs");
    assert!(!bin.join(ADVISOR_COMMAND).exists());
}

#[test]
fn an_advisor_program_that_is_not_the_signed_one_installs_nothing() {
    let key = SigningKey::from_bytes(&[7; 32]);
    let release = serve_advisor("v0.9.12", &key, Some(ADVISOR_COMMAND));
    let (_root, bin) = installed_old();
    let error = format!("{:#}", update_node(&release, &bin, &key, OLD, true).unwrap_err());
    assert!(error.contains(ADVISOR_COMMAND) && error.contains("does not match its checksum"), "{error}");
    assert_eq!(version_of(&bin), OLD);
    assert!(!bin.join(ADVISOR_COMMAND).exists());
}

/// Proof on the tree with #5088: the installed launcher says which candidate it is.
#[test]
fn a_launcher_stamped_with_its_build_gets_the_promoted_candidates_advisor_program() {
    let key = SigningKey::from_bytes(&[7; 32]);
    let (_root, bin) = installed_old();
    update_node(&serve_advisor_build("v0.9.12", "candidate 1", &key, None), &bin, &key, OLD, true).unwrap();
    std::fs::write(bin.join("ragon"), program("ragon 0.9.12+g012345abcdef")).unwrap();
    update_node(&serve_advisor_build("v0.9.12", "candidate 2", &key, None), &bin, &key, "0.9.12", true).expect("it installs");
    assert!(says(&bin.join(ADVISOR_COMMAND)).contains("advisor candidate 2"));
}

/// The program of the release before does not stay beside a newer `ragon`; a user's own file does, elsewhere.
#[test]
fn an_update_leaves_no_advisor_program_of_another_release() {
    let key = SigningKey::from_bytes(&[7; 32]);
    let (_root, bin) = installed_old();
    std::fs::create_dir_all(advisor_on_path().parent().unwrap()).unwrap();
    std::fs::write(advisor_on_path(), "by hand").unwrap();
    update_node(&serve_advisor("v0.9.12", &key, None), &bin, &key, OLD, true).expect("0.9.12 installs");
    assert!(says(&bin.join(ADVISOR_COMMAND)).contains("advisor v0.9.12"));

    let without = serve("v0.9.13", false, &key, false);
    update_node(&without, &bin, &key, "0.9.12", true).expect("0.9.13 installs without the program");
    assert_eq!(version_of(&bin), "0.9.13");
    assert!(!bin.join(ADVISOR_COMMAND).exists());
    assert_eq!(says(&advisor_on_path()), "by hand");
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
fn an_anonymous_update_downloads_assets_from_browser_download_url_with_one_api_call() {
    use std::sync::{Arc, Mutex};

    let signer = SigningKey::from_bytes(&[7; 32]);
    let tag = "v0.9.11";
    let target = target().expect("a supported test machine");
    let mut assets: Vec<(String, Vec<u8>)> = Vec::new();
    let mut per_target = String::new();
    for (name, body) in [
        ("ragon", program("ragon 0.9.11")),
        (CODE_MODE_HOST, program("code mode host from the release")),
        (RESCUE_COMMAND, rescue_program()),
        (WATCHDOG_COMMAND, program("watchdog from the release")),
    ] {
        let archive = gz(&body);
        per_target.push_str(&format!("{}  {name}-{target}.gz\n", hex_sha256(&archive)));
        assets.push((format!("{name}-{target}.gz"), archive));
    }
    assets.push((format!("ragon-{target}.sha256sums"), per_target.into_bytes()));
    let sums: String = assets
        .iter()
        .map(|(name, body)| format!("{}  {name}\n", hex_sha256(body)))
        .collect();
    let signature = sign(sums.as_bytes(), &signer, release_signature::RELEASE_NAMESPACE);
    assets.push((release_signature::SUMS_ASSET.into(), sums.into_bytes()));
    assets.push((release_signature::SIGNATURE_ASSET.into(), signature.into_bytes()));

    let api_listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let cdn_listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let api_base = format!("http://{}", api_listener.local_addr().unwrap());
    let cdn_base = format!("http://{}", cdn_listener.local_addr().unwrap());
    let document = serde_json::json!({
        "tag_name": tag,
        "draft": false,
        "prerelease": false,
        "assets": assets.iter().enumerate().map(|(index, (name, _))| serde_json::json!({
            "url": format!("{api_base}/repos/dreamference/ragon/releases/assets/{index}"),
            "id": index,
            "name": name,
            "browser_download_url": format!("{cdn_base}/dreamference/ragon/releases/download/{tag}/{name}"),
        })).collect::<Vec<_>>(),
    })
    .to_string();

    let api_requests = Arc::new(Mutex::new(Vec::<String>::new()));
    let api_seen = Arc::clone(&api_requests);
    std::thread::spawn(move || {
        for stream in api_listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let mut request = [0u8; 2048];
            let read = stream.read(&mut request).unwrap_or(0);
            let line = String::from_utf8_lossy(&request[..read]);
            let path = line.split_whitespace().nth(1).unwrap_or("").to_string();
            api_seen.lock().unwrap().push(path.clone());
            let (code, body) = if path.ends_with("/releases/latest") {
                ("200 OK", document.clone().into_bytes())
            } else if path.contains("/releases/assets/") {
                ("403 Forbidden", b"{\"message\":\"API rate limit exceeded\"}".to_vec())
            } else {
                ("404 Not Found", b"{\"message\":\"Not Found\"}".to_vec())
            };
            let head = format!(
                "HTTP/1.1 {code}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(head.as_bytes());
            let _ = stream.write_all(&body);
        }
    });

    let cdn_requests = Arc::new(Mutex::new(Vec::<(String, bool)>::new()));
    let cdn_seen = Arc::clone(&cdn_requests);
    std::thread::spawn(move || {
        for stream in cdn_listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let mut request = [0u8; 2048];
            let read = stream.read(&mut request).unwrap_or(0);
            let raw = String::from_utf8_lossy(&request[..read]);
            let path = raw.split_whitespace().nth(1).unwrap_or("").to_string();
            let has_auth = raw
                .lines()
                .any(|line| line.to_ascii_lowercase().starts_with("authorization:"));
            cdn_seen.lock().unwrap().push((path.clone(), has_auth));
            let prefix = format!("/dreamference/ragon/releases/download/{tag}/");
            let found = path
                .strip_prefix(&prefix)
                .and_then(|wanted| assets.iter().find(|(name, _)| name == wanted));
            let (code, body) = match found {
                Some((_, bytes)) => ("200 OK", bytes.clone()),
                None => ("404 Not Found", b"{\"message\":\"Not Found\"}".to_vec()),
            };
            let head = format!(
                "HTTP/1.1 {code}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(head.as_bytes());
            let _ = stream.write_all(&body);
        }
    });

    let (_root, bin) = installed_old();
    let release = Served { api: format!("{api_base}/") };
    update(&release, &bin, &signer, false)
        .expect("anonymous update downloads from browser_download_url without burning asset API calls");
    assert_eq!(version_of(&bin), "0.9.11");
    let api_paths = api_requests.lock().unwrap().clone();
    assert_eq!(
        api_paths.len(),
        1,
        "expected only 1 api.github.com call (/releases/latest), got {api_paths:?}"
    );
    assert!(api_paths[0].ends_with("/releases/latest"), "{api_paths:?}");
    let cdn_hits = cdn_requests.lock().unwrap().clone();
    assert!(!cdn_hits.is_empty(), "expected asset downloads on browser_download_url");
    assert!(
        cdn_hits.iter().all(|(_, has_auth)| !has_auth),
        "browser_download_url must never receive an Authorization header: {cdn_hits:?}"
    );
}

#[test]
fn an_unfinished_update_or_rollback_stops_the_update_before_it_asks_for_a_release() {
    use crate::update_rollback::installation_of;
    use ragon_update_rollback::Folders;
    let key = SigningKey::from_bytes(&[7; 32]);
    let (root, bin) = installed_old();
    let here = || {
        let folders = Folders { generations: root.path().join("generations"), state: root.path().join("state") };
        installation_of(&bin.join("ragon"), folders, None, None, |_| Ok(())).unwrap().unwrap()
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

/// Tracker #2037: `install.sh` leaves a `VERSION` beside the install folder, and an update keeps it true.
#[test]
fn an_update_names_the_installed_release_in_version_and_leaves_it_on_failure() {
    let key = SigningKey::from_bytes(&[7; 32]);
    let (root, bin) = installed_by_install_sh();
    let version_file = root.path().join("VERSION");
    let named = || std::fs::read_to_string(&version_file).unwrap();
    std::fs::write(&version_file, format!("v{OLD}\n")).unwrap();

    let tampered = serve("v0.9.11", false, &key, true);
    update(&tampered, &bin, &key, false).unwrap_err();
    assert_eq!((version_of(&bin).as_str(), named()), (OLD, format!("v{OLD}\n")));

    let release = serve("v0.9.11", false, &key, false);
    update(&release, &bin, &key, false).expect("the release installs");
    assert_eq!((version_of(&bin).as_str(), named().as_str()), ("0.9.11", "v0.9.11\n"));
    assert_eq!(staged_versions(root.path()), [""; 0]);
}

#[test]
fn an_update_stopped_after_the_launcher_is_finished_by_the_next_one() {
    let key = SigningKey::from_bytes(&[7; 32]);
    let (_root, bin) = installed_old();
    let host = bin.join(CODE_MODE_HOST);
    std::fs::create_dir(&host).unwrap();
    let release = serve("v0.9.11", false, &key, false);
    update(&release, &bin, &key, false).unwrap_err();

    // Remove the obstruction and simulate the remaining old sibling.
    std::fs::remove_dir(&host).unwrap();
    std::fs::write(&host, b"old host").unwrap();
    let running = version_of(&bin);
    let running = match running.as_str() {
        OLD => OLD,
        "0.9.11" => "0.9.11",
        other => panic!("unexpected launcher release: {other}"),
    };
    update_from(node_source(&release, &bin, &key, running, false)).unwrap();
    assert_eq!(version_of(&bin), "0.9.11");
    assert_eq!(
        std::fs::read(&host).unwrap(),
        program("code mode host from the release"),
    );
}

#[cfg(target_os = "linux")]
#[test]
fn same_release_retry_repairs_delegate_after_older_updater() {
    use std::os::unix::fs::MetadataExt;

    const RELEASE: &str = "0.9.12";
    let key = SigningKey::from_bytes(&[7; 32]);
    let (root, bin) = installed_old();
    let launcher = bin.join("ragon");
    std::fs::write(&launcher, program("ragon 0.9.12")).unwrap();
    for command in [AUTOMATIONS_RUNNER_COMMAND, AUTOMATIONS_CLI_COMMAND, MONITOR_COMMAND] {
        std::fs::copy(&launcher, bin.join(command)).unwrap();
    }
    let mirror = root.path().join(PLUGIN_MIRROR_ASSET);
    std::fs::write(&mirror, b"existing mirror").unwrap();

    let delegate = bin.join(DELEGATE_COMMAND);
    assert!(!delegate.exists());
    let bytes = program("ragon-delegate 0.9.12");
    let archive = gz(&bytes);
    let name = format!("{DELEGATE_COMMAND}-{}.gz", target().unwrap());
    let checksum = format!("{}  {name}\n", hex_sha256(&archive));
    let release = serve_listed("v0.9.12", false, &key, None, [(name, archive)], &checksum);

    update_node(&release, &bin, &key, RELEASE, false).unwrap();
    assert_eq!(
        std::fs::read(&delegate).expect("same-release update should restore the missing delegate"),
        bytes,
    );
    assert!(delegate_is_of(&bin, RELEASE));
    assert_eq!(version_of(&bin), RELEASE);
    assert_eq!(std::fs::read(&mirror).unwrap(), b"existing mirror");

    let installed = std::fs::File::open(&delegate).unwrap();
    update_node(&release, &bin, &key, RELEASE, false).unwrap();
    assert_eq!(std::fs::metadata(&delegate).unwrap().ino(), installed.metadata().unwrap().ino());
}

/// Has another `ragon update`, to `tag`, run over `bin` once the update on this thread gets to the place
/// where one can still come in before `VERSION` is written.
fn update_in_between(bin: &Path, signer: &SigningKey, tag: &'static str) {
    let (bin, signer) = (bin.to_path_buf(), signer.clone());
    TEST_BEFORE_VERSION.with(|run| {
        *run.borrow_mut() = Some(Box::new(move || {
            std::thread::spawn(move || {
                update(&serve(tag, false, &signer, false), &bin, &signer, false).expect("the other update installs")
            })
            .join()
            .unwrap();
        }));
    });
}

/// Tracker #2571: the older of two updates of one folder writes last and must not take `VERSION` back.
#[test]
fn an_older_update_that_finishes_last_leaves_version_at_the_newer_release() {
    let key = SigningKey::from_bytes(&[7; 32]);
    let (root, bin) = installed_by_install_sh();
    let version_file = root.path().join("VERSION");
    std::fs::write(&version_file, format!("v{OLD}\n")).unwrap();
    update_in_between(&bin, &key, "v0.9.12");
    update(&serve("v0.9.11", false, &key, false), &bin, &key, false).expect("the older release installs");
    let named = std::fs::read_to_string(&version_file).unwrap();
    assert_eq!((version_of(&bin).as_str(), named.as_str()), ("0.9.12", "v0.9.12\n"));
}

/// Tracker #2571: the same with nothing due, which mends `VERSION` without installing anything.
#[test]
fn an_update_with_nothing_due_leaves_version_to_a_newer_release_that_got_in_first() {
    let key = SigningKey::from_bytes(&[7; 32]);
    let (root, bin) = installed_by_install_sh();
    let version_file = root.path().join("VERSION");
    std::fs::write(&version_file, "v0.0.1\n").unwrap();
    update_in_between(&bin, &key, "v0.9.11");
    update(&serve(&format!("v{OLD}"), false, &key, false), &bin, &key, false).expect("nothing is due");
    let named = std::fs::read_to_string(&version_file).unwrap();
    assert_eq!((version_of(&bin).as_str(), named.as_str()), ("0.9.11", "v0.9.11\n"));
}

/// Release [`OLD`] with `ragon-delegate`, or without it.
#[cfg(target_os = "linux")]
fn serve_delegate(signer: &SigningKey, carried: bool) -> Served {
    let asset = format!("{DELEGATE_COMMAND}-{}.gz", target().unwrap());
    let release = format!("#!/bin/sh\n# delegate from the release\necho 'ragon-delegate {OLD}'\n");
    let archive = gz(release.as_bytes());
    let line = format!("{}  {asset}\n", hex_sha256(&archive));
    let (more, first) = if carried { (vec![(asset, archive)], line.as_str()) } else { (Vec::new(), "") };
    serve_listed(&format!("v{OLD}"), false, signer, None, more, first)
}

/// Tracker #1905: an updater that did not know `ragon-delegate` left the current release without it, or beside
/// the one of an earlier release. `ragon update` on that release brings the right one, once.
#[cfg(target_os = "linux")]
#[test]
fn an_update_with_nothing_due_brings_a_delegate_that_is_missing_or_was_left_behind() {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let key = SigningKey::from_bytes(&[7; 32]);
    let with = serve_delegate(&key, true);
    let without = serve_delegate(&key, false);
    // None at all; one from before it said its release, placed before, with and after the launcher; and one
    // that names another release and lies there newer than the launcher.
    let silent = "#!/bin/sh\n# delegate of an earlier release\nexit 2\n";
    let other = "#!/bin/sh\necho 'ragon-delegate 0.0.1'\n";
    let day = 24 * 3600;
    for left_behind in [None, Some((silent, -day)), Some((silent, 0)), Some((silent, day)), Some((other, day))] {
        let (_root, bin) = installed_old();
        let (ragon, delegate) = (bin.join("ragon"), bin.join(DELEGATE_COMMAND));
        let set_modified = |file: &Path, seconds: i64| {
            let of_ragon = std::fs::metadata(&ragon).unwrap().modified().unwrap();
            let by = std::time::Duration::from_secs(seconds.unsigned_abs());
            let then = if seconds < 0 { of_ragon - by } else { of_ragon + by };
            std::fs::File::options().write(true).open(file).unwrap().set_modified(then).unwrap();
        };
        if let Some((text, age)) = left_behind {
            std::fs::write(&delegate, text).unwrap();
            std::fs::set_permissions(&delegate, std::fs::Permissions::from_mode(0o755)).unwrap();
            set_modified(&delegate, age);
        }
        let inode = || std::fs::metadata(&ragon).unwrap().ino();
        // A release that has none changes nothing.
        let before = (inode(), std::fs::read(&delegate).ok());
        update(&without, &bin, &key, false).expect("nothing is due");
        assert_eq!((inode(), std::fs::read(&delegate).ok()), before, "left behind: {left_behind:?}");

        update(&with, &bin, &key, false).expect("the delegate is due");
        let now = std::fs::read_to_string(&delegate).expect("the delegate came");
        assert!(now.contains("delegate from the release"), "left behind: {left_behind:?}: {now}");
        let installed = inode();
        // The right one stays, however much older than the launcher it looks.
        set_modified(&delegate, -day);
        update(&with, &bin, &key, false).expect("nothing is due any more");
        assert_eq!(inode(), installed, "the second run installed again");
    }
}

/// Tracker #2037: an older updater left `VERSION` behind; `ragon update` on the current release mends it.
#[test]
fn an_update_with_nothing_due_mends_a_version_file_left_behind() {
    let key = SigningKey::from_bytes(&[7; 32]);
    let (root, bin) = installed_by_install_sh();
    let version_file = root.path().join("VERSION");
    std::fs::write(&version_file, "v0.0.1\n").unwrap();
    update(&serve(&format!("v{OLD}"), false, &key, false), &bin, &key, false).expect("nothing is due");
    assert_eq!(std::fs::read_to_string(&version_file).unwrap(), format!("v{OLD}\n"));
}

#[test]
fn an_update_writes_no_version_file_where_none_was_and_survives_one_it_cannot_write() {
    let key = SigningKey::from_bytes(&[7; 32]);
    let release = serve("v0.9.11", false, &key, false);
    let (root, bin) = installed_old();
    update(&release, &bin, &key, false).expect("the release installs");
    assert!(!root.path().join("VERSION").exists());

    // The update cannot make a file in the install folder; `bin` below it takes the programs.
    let (root, bin) = installed_old();
    std::fs::write(root.path().join("VERSION"), format!("v{OLD}\n")).unwrap();
    let mode = |mode| std::fs::set_permissions(root.path(), std::os::unix::fs::PermissionsExt::from_mode(mode)).unwrap();
    mode(0o555);
    let updated = update(&release, &bin, &key, false);
    mode(0o755);
    updated.expect("the programs are in place, so the update succeeded");
    assert_eq!(version_of(&bin), "0.9.11");
    // Not install.sh's place and no record (#2558): the `VERSION` is another package's, whoever runs this.
    assert_eq!(std::fs::read_to_string(root.path().join("VERSION")).unwrap(), format!("v{OLD}\n"));
}

/// What is staged for `VERSION` in the install folder, or was left there.
fn staged_versions(dir: &Path) -> Vec<String> {
    let names = std::fs::read_dir(dir).unwrap().map(|entry| entry.unwrap().file_name().into_string().unwrap());
    names.filter(|name| name.contains("VERSION.")).collect()
}

/// A client as install.sh leaves it: its programs, `VERSION`, and the record that names them by checksum.
fn recorded_client(version: &str) -> (tempfile::TempDir, PathBuf) {
    let (root, bin) = installed_old();
    std::fs::write(root.path().join("VERSION"), version).unwrap();
    let noted: String = ["bin/ragon", "VERSION"]
        .iter()
        .map(|file| format!("file\t{}\t{file}\n", crate::install_record::sha256(&root.path().join(file)).unwrap()))
        .collect();
    let record = root.path().join(crate::install_record::NAME);
    std::fs::write(record, format!("{}\n{noted}", crate::install_record::HEADER)).unwrap();
    (root, bin)
}

/// What `ragon uninstall --yes` leaves of the install folder; `None` when the folder is gone.
fn left_by_uninstall(root: &Path, bin: &Path) -> Option<Vec<String>> {
    let home = tempfile::tempdir().unwrap();
    let options = crate::uninstall::Options { yes: true, ..Default::default() };
    assert_eq!(crate::uninstall::run_at(Some(home.path()), &options, bin, None), 0);
    let entries = std::fs::read_dir(root).ok()?;
    Some(entries.map(|entry| entry.unwrap().file_name().into_string().unwrap()).collect())
}

/// Tracker #2523: the record knows the `VERSION` that the update wrote, also over one that a person changed.
#[test]
fn an_uninstall_after_an_update_removes_version_and_the_install_folder() {
    let key = SigningKey::from_bytes(&[7; 32]);
    let release = serve("v0.9.11", false, &key, false);
    for changed in [None, Some("mine\n")] {
        let (root, bin) = recorded_client(&format!("v{OLD}\n"));
        if let Some(text) = changed {
            std::fs::write(root.path().join("VERSION"), text).unwrap();
        }
        update(&release, &bin, &key, false).expect("the release installs");
        assert_eq!(std::fs::read_to_string(root.path().join("VERSION")).unwrap(), "v0.9.11\n");
        assert_eq!(left_by_uninstall(root.path(), &bin), None, "changed by hand: {changed:?}");
    }
}

/// Tracker #2523: the same for the `VERSION` that an update with nothing due mended.
#[test]
fn an_uninstall_after_a_mended_version_removes_it_and_the_install_folder() {
    let key = SigningKey::from_bytes(&[7; 32]);
    let (root, bin) = recorded_client("v0.0.1\n");
    update(&serve(&format!("v{OLD}"), false, &key, false), &bin, &key, false).expect("nothing is due");
    assert_eq!(std::fs::read_to_string(root.path().join("VERSION")).unwrap(), format!("v{OLD}\n"));
    assert_eq!(left_by_uninstall(root.path(), &bin), None);
}

/// Tracker #2523: a `VERSION` that a whole record does not name is another package's, in a shared folder.
#[test]
fn an_update_leaves_a_version_file_that_the_record_does_not_name() {
    let key = SigningKey::from_bytes(&[7; 32]);
    let (root, bin) = recorded_client("4.2.0\n");
    let record = root.path().join(crate::install_record::NAME);
    let text = std::fs::read_to_string(&record).unwrap();
    let without: String = text.split_inclusive('\n').filter(|line| !line.ends_with("\tVERSION\n")).collect();
    std::fs::write(&record, without).unwrap();
    update(&serve("v0.9.11", false, &key, false), &bin, &key, false).expect("the release installs");
    assert_eq!(version_of(&bin), "0.9.11");
    // The uninstall keeps it too.
    assert!(left_by_uninstall(root.path(), &bin).is_some());
    assert!(!bin.join("ragon").exists());
    assert_eq!(std::fs::read_to_string(root.path().join("VERSION")).unwrap(), "4.2.0\n");
}

/// Tracker #2725: the install record is noted before `VERSION` is replaced. With a folder that takes no new file
/// neither is changed whole: the update succeeds, and the uninstall still knows the `VERSION` that stayed.
#[test]
fn an_update_that_cannot_write_beside_bin_keeps_a_version_that_the_uninstall_knows() {
    // SAFETY: no pointers; root writes into any folder, so there is nothing to see.
    if unsafe { libc::geteuid() } == 0 {
        eprintln!("skipped: root writes into any folder");
        return;
    }
    let key = SigningKey::from_bytes(&[7; 32]);
    let (root, bin) = recorded_client(&format!("v{OLD}\n"));
    let mode = |mode| std::fs::set_permissions(root.path(), std::os::unix::fs::PermissionsExt::from_mode(mode)).unwrap();
    mode(0o555);
    let updated = update(&serve("v0.9.11", false, &key, false), &bin, &key, false);
    mode(0o755);
    updated.expect("the programs are in place, so the update succeeded");
    assert_eq!(version_of(&bin), "0.9.11");
    let version = root.path().join("VERSION");
    assert_eq!(std::fs::read_to_string(&version).unwrap(), format!("v{OLD}\n"));
    assert!(staged_versions(root.path()).is_empty());
    let record = std::fs::read_to_string(root.path().join(crate::install_record::NAME)).unwrap();
    let made = crate::install_record::Record::parse(&record).unwrap().made(Path::new(""));
    let new = crate::install_record::sha256(&bin.join("ragon")).unwrap();
    for (name, sums) in [("VERSION", vec![crate::install_record::sha256(&version).unwrap()]), ("bin/ragon", vec![new])] {
        assert!(
            matches!(&made[Path::new(name)], crate::install_record::Made::File(noted) if sums.iter().all(|sum| noted.contains(sum))),
            "{name}: {record}"
        );
    }
    // The next update, with a folder that takes files again, names the release.
    update(&serve("v0.9.12", false, &key, false), &bin, &key, false).expect("the next one installs");
    assert_eq!(std::fs::read_to_string(&version).unwrap(), "v0.9.12\n");
}

/// Tracker #2524: the tag is read before any signature is checked, so `VERSION` gets the running version.
#[test]
fn an_update_with_nothing_due_writes_the_running_version_not_the_tag() {
    let key = SigningKey::from_bytes(&[7; 32]);
    for tag in [format!("vvvv{OLD}"), format!("v{OLD}.0"), OLD.to_string()] {
        let (root, bin) = installed_by_install_sh();
        std::fs::write(root.path().join("VERSION"), "v0.0.1\n").unwrap();
        update(&serve(&tag, false, &key, false), &bin, &key, false).expect("nothing is due");
        assert_eq!(std::fs::read_to_string(root.path().join("VERSION")).unwrap(), format!("v{OLD}\n"), "{tag}");
    }
}

/// Tracker #2700: a kept version is what a rollback goes back to. An update that was started from one and does
/// not go through the record, because that does not count or is gone, leaves it as it is.
#[test]
fn an_update_started_from_a_kept_version_does_not_change_it() {
    let key = SigningKey::from_bytes(&[7; 32]);
    let release = serve("v0.9.11", false, &key, false);
    for (name, has_folders) in [
        ("the record does not count", false),
        ("the record is gone", true),
    ] {
        let (root, bin) = installed_old();
        let root = root.path().canonicalize().unwrap();
        let folders = ragon_update_rollback::Folders {
            generations: root.join("generations"),
            state: root.join("state"),
        };
        let kept = folders.generations.join("501/0.9.10/client");
        std::fs::create_dir_all(kept.parent().unwrap()).unwrap();
        std::fs::rename(&bin, &kept).unwrap();
        let generations = Some(folders.generations.clone());
        let installed = ragon_update_rollback::Installed {
            user: Some("501".into()),
            ..Default::default()
        };
        let place = ragon_update_rollback::machine::Place::new(installed, None);
        let here = has_folders.then(|| crate::update_rollback::Here::new(folders, place));
        let updated = update_from(ReleaseSource {
            api: release.api.clone(),
            install_dir: Some(kept.clone()),
            extra_keys: parse_keys_for_test(&key),
            offer_prerelease: false,
            running: Some(OLD),
            here,
            generations,
            app_running: || AppProbe::NotRunning,
            spark_node: || false,
            target: None,
            mac_node: None,
            windows_node: None,
        });
        assert_eq!(version_of(&kept), OLD, "{name}");
        let files = std::fs::read_dir(&kept).unwrap().count();
        assert_eq!(files, 1, "{name}: nothing was added");
        let why = format!("{:#}", updated.unwrap_err());
        assert!(
            why.contains("kept version") && why.contains("nothing was changed"),
            "{name}: {why}"
        );
    }
}

/// Tracker #2524: the install folder may be shared. What is at `.VERSION.new` is not the update's, and
/// neither is what a link leads to.
#[test]
fn an_update_writes_version_over_no_other_file_and_through_no_link() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let key = SigningKey::from_bytes(&[7; 32]);
    let release = serve("v0.9.11", false, &key, false);
    for link in [false, true] {
        let (root, bin) = installed_by_install_sh();
        let at = |name: &str| root.path().join(name);
        std::fs::write(at("VERSION"), format!("v{OLD}\n")).unwrap();
        let theirs = if link { "theirs" } else { ".VERSION.new" };
        std::fs::write(at(theirs), "a person's").unwrap();
        if link {
            symlink(at(theirs), at(".VERSION.new")).unwrap();
        }
        update(&release, &bin, &key, false).expect("the release installs");
        assert_eq!(std::fs::read_to_string(at("VERSION")).unwrap(), "v0.9.11\n");
        assert_eq!(std::fs::metadata(at("VERSION")).unwrap().permissions().mode() & 0o777, 0o644);
        assert_eq!(std::fs::read_to_string(at(theirs)).unwrap(), "a person's", "link: {link}");
        assert_eq!(std::fs::symlink_metadata(at(".VERSION.new")).unwrap().is_symlink(), link);
        assert_eq!(staged_versions(root.path()), [".VERSION.new"]);
    }

    let (root, bin) = installed_old();
    let at = |name: &str| root.path().join(name);
    std::fs::write(at("theirs"), "4.2.0\n").unwrap();
    symlink(at("theirs"), at("VERSION")).unwrap();
    update(&release, &bin, &key, false).expect("the release installs");
    assert!(std::fs::symlink_metadata(at("VERSION")).unwrap().is_symlink());
    assert_eq!(std::fs::read_to_string(at("theirs")).unwrap(), "4.2.0\n");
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
        fn trusted(&self, _: &Path) -> Answer<()> {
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
        fn stores(&self) -> Answer<BTreeMap<String, Vec<String>>> {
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
                installation_of(&self.ragon(), folders, Some(self.at("config.toml")), Some(self.at("bin/ragon-admin")), |_| Ok(())).unwrap().unwrap();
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

    /// A DGX Spark whose rollback was set up before any release had the advisor's program. The old path never
    /// gets it; `ragon-rescue --which` tells setup which kept version has it.
    #[test]
    fn the_advisors_program_is_the_one_of_the_version_in_use() {
        // One candidate, or two of one version number; a rollback brings back what was there before the last.
        for builds in [&["candidate 1"][..], &["candidate 1", "candidate 2"]] {
            let node = Node::set_up();
            node.write_place();
            let (bin, name) = (node.at("share/ragon/bin"), format!("share/ragon/bin/{ADVISOR_COMMAND}"));
            let in_use = |build: Option<&str>| {
                assert!(!node.at(&name).exists(), "the old path stays as it was");
                match (build, node.which(&name)) {
                    (Some(build), Ok(line)) => {
                        let program = Path::new(line.last().unwrap());
                        assert!(program.starts_with(node.at("generations")), "{line:?}");
                        assert!(says(program).contains(&format!("advisor {build}")), "{line:?}, not {build}");
                    }
                    (None, Err(why)) => assert!(why.contains(ADVISOR_COMMAND) && why.contains("is missing"), "{why}"),
                    (_, found) => panic!("{build:?}: {found:?}"),
                }
            };
            in_use(None);
            let mut running = OLD;
            for build in builds {
                let release = serve_advisor_build(&format!("v{CANDIDATE}"), build, &node.key, None);
                let here = Some(node.here());
                update_from(ReleaseSource { here, ..node_source(&release, &bin, &node.key, running, true) }).expect("the release installs");
                in_use(Some(build));
                running = CANDIDATE;
            }
            assert_eq!(node.roll_back(node.here(), &["--rollback", "--yes"]).0, 0);
            in_use(builds.iter().rev().nth(1).copied());
        }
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

    /// A Mac node on the client's own release without its telemetry exporter, on a machine that keeps its
    /// previous version: the update changes the copy, so it is the copy's node that is looked at (#3731).
    #[test]
    fn a_mac_node_in_the_copy_gets_the_exporter_its_release_has() {
        const MAC: &str = "aarch64-apple-darwin";
        let mut node = Node::installed();
        let prefix = node.at("node");
        for folder in ["bin", "engine-0.9.10"] {
            std::fs::create_dir_all(prefix.join(folder)).unwrap();
        }
        std::fs::write(prefix.join("bin/ragon"), program(&format!("ragon {OLD}"))).unwrap();
        std::fs::set_permissions(prefix.join("bin/ragon"), std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::write(prefix.join("engine-0.9.10/server"), OLD).unwrap();
        symlink("engine-0.9.10", prefix.join("engine")).unwrap();
        node.node = Some(prefix);
        node.adopt();

        let folder = tempfile::tempdir().unwrap();
        std::fs::write(folder.path().join("server"), OLD).unwrap();
        let tar = std::process::Command::new("tar").args(["-czf", "-", "-C"]).arg(folder.path()).arg("server").output().unwrap();
        let tag = format!("v{OLD}");
        let release = |exporter: bool| {
            let mut assets: Vec<(String, Vec<u8>)> = vec![
                (format!("ragon-{MAC}.gz"), gz(&program(&format!("ragon {OLD}")))),
                (format!("{CODE_MODE_HOST}-{MAC}.gz"), gz(&program("code mode host"))),
                (format!("{RESCUE_COMMAND}-{MAC}.gz"), gz(&rescue_program())),
            ];
            if exporter {
                assets.push((format!("{EXPORT_COMMAND}-{MAC}.gz"), gz(&program("the release's exporter"))));
            }
            let sums = |assets: &[(String, Vec<u8>)]| -> String { assets.iter().map(|(name, body)| format!("{}  {name}\n", hex_sha256(body))).collect() };
            let of_target = sums(&assets);
            assets.push((format!("ragon-{MAC}.sha256sums"), of_target.into_bytes()));
            assets.push((crate::mac_node_update::engine_asset(&tag), tar.stdout.clone()));
            let signed = sums(&assets);
            publish(&tag, false, &node.key, assets, signed)
        };
        let update = |release: Served| {
            let source = ReleaseSource {
                api: release.api,
                install_dir: Some(node.at("share/ragon/bin")),
                extra_keys: parse_keys_for_test(&node.key),
                offer_prerelease: false,
                running: Some(OLD),
                here: Some(node.here()),
                generations: None,
                app_running: || AppProbe::NotRunning,
                spark_node: || false,
                target: Some(MAC.into()),
                mac_node: None,
                windows_node: None,
            };
            tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(update_release_from(source))
        };

        // A release without the exporter changes nothing.
        let before = node.files();
        update(release(false)).unwrap();
        assert_eq!(node.files(), before);

        update(release(true)).unwrap();
        let again = node.at("generations").join(format!("{OLD}-2"));
        assert_eq!(std::fs::read(again.join("node").join(EXPORT_COMMAND)).unwrap(), program("the release's exporter"));
        let kept = node.kept();
        update(release(true)).unwrap();
        assert_eq!(node.kept(), kept, "the second run found something due");
    }

    const WINDOWS: &str = "x86_64-pc-windows-msvc";

    /// A Windows node on [`OLD`] with these files in `bin`, on a machine that keeps its previous version.
    fn windows_node(files: &[(&str, &str)]) -> Node {
        let mut node = Node::installed();
        // The folder `bin` of a node is its part of a version here; on Windows that is `current`, which
        // holds `bin` and `engine`.
        let tree = node.at("node/bin");
        let own = [("bin/ragon.exe", OLD), ("bin/ragon-telemetry-export.exe", OLD), ("engine/server.exe", OLD)];
        for (file, text) in own.iter().chain(files) {
            let path = tree.join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        node.node = Some(node.at("node"));
        node.adopt();
        node
    }

    /// The Windows release [`OLD`], with the archive of its sidecar `voice` or without one.
    fn windows_release(key: &SigningKey, sidecars: bool) -> Served {
        let tag = format!("v{OLD}");
        let mut assets: Vec<(String, Vec<u8>)> = ["ragon", CODE_MODE_HOST, EXPORT_COMMAND]
            .map(|name| (format!("{name}-{WINDOWS}.gz"), gz(&program(&format!("ragon {OLD}")))))
            .into();
        assets.push((format!("{RESCUE_COMMAND}-{WINDOWS}.gz"), gz(&rescue_program())));
        let sums = |assets: &[(String, Vec<u8>)]| -> String { assets.iter().map(|(name, body)| format!("{}  {name}\n", hex_sha256(body))).collect() };
        let of_target = sums(&assets);
        assets.push((format!("ragon-{WINDOWS}.sha256sums"), of_target.into_bytes()));
        let folder = tempfile::tempdir().unwrap();
        let input = folder.path().join("in/bin");
        for (file, text) in [
            ("sidecars/voice.json", r#"{"schema":1,"id":"voice","label":"Voice","program":"voice\\ragon-voice.exe"}"#),
            ("sidecars/policy.json", "{}"),
            ("voice/ragon-voice.exe", "the release's voice"),
        ] {
            let path = input.join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        // The system's `tar` unpacks the engine. That of Windows reads a zip, this one only its own format.
        std::fs::write(folder.path().join("server.exe"), "the release's engine").unwrap();
        let engine = std::process::Command::new("tar").args(["-cf", "-", "-C"]).arg(folder.path()).arg("server.exe").output().unwrap();
        assets.push((crate::node_update::engine_asset(&tag), engine.stdout));
        if sidecars {
            let archive = folder.path().join("sidecars.zip");
            ragon_node_package::pack::pack(&ragon_node_package::pack::Inputs::new(&tag, "windows-x86_64", &input), &archive).unwrap();
            assets.push((crate::node_update::sidecar_asset(&tag), std::fs::read(archive).unwrap()));
        }
        let signed = sums(&assets);
        publish(&tag, false, key, assets, signed)
    }

    fn update_windows(node: &Node, release: &Served) -> anyhow::Result<()> {
        let record = format!("tag=v{OLD}\nservice=ragon-node\nport=8000\nstate={}\n", node.at("node-state").display());
        let source = ReleaseSource {
            api: release.api.clone(),
            install_dir: Some(node.at("share/ragon/bin")),
            extra_keys: parse_keys_for_test(&node.key),
            offer_prerelease: false,
            running: Some(OLD),
            here: Some(node.here()),
            generations: None,
            app_running: || AppProbe::NotRunning,
            spark_node: || false,
            target: Some(WINDOWS.into()),
            mac_node: None,
            windows_node: crate::node_update::parse_record(&record, &node.at("node")),
        };
        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(update_release_from(source))
    }

    /// Tracker #2454: on a machine that keeps its previous version, `VERSION` names the version that starts.
    #[test]
    fn version_names_the_version_that_starts_after_an_update_and_a_rollback() {
        let node = Node::installed();
        let version = node.at("share/ragon/VERSION");
        std::fs::write(&version, format!("v{OLD}\n")).unwrap();
        let record = format!("{}\nfile\taa\tVERSION\n", crate::install_record::HEADER);
        std::fs::write(version.with_file_name(crate::install_record::NAME), record).unwrap();
        node.adopt();
        node.update_to(CANDIDATE).expect("the candidate installs");
        assert_eq!(std::fs::read_to_string(&version).unwrap(), format!("v{}\n", node.starts()));
        assert_eq!(node.starts(), CANDIDATE);
        assert_eq!(node.roll_back(node.here(), &["--rollback", "--yes"]).0, 0);
        assert_eq!(node.starts(), OLD);
        assert_eq!(std::fs::read_to_string(&version).unwrap(), format!("v{OLD}\n"));
    }

    /// A sidecar that is described but whose program is gone is not a whole one (#3731).
    #[test]
    fn a_windows_node_in_the_copy_gets_the_sidecar_program_its_release_has() {
        let node = windows_node(&[("bin/sidecars/voice.json", r#"{"schema":1,"id":"voice","program":"voice/ragon-voice.exe"}"#)]);
        // A release without sidecars changes nothing.
        let before = node.files();
        update_windows(&node, &windows_release(&node.key, false)).unwrap();
        assert_eq!(node.files(), before);

        let release = windows_release(&node.key, true);
        update_windows(&node, &release).unwrap();
        let again = node.at("generations").join(format!("{OLD}-2")).join("node");
        let read = |file: &str| std::fs::read_to_string(again.join(file)).unwrap();
        assert_eq!(read("bin/voice/ragon-voice.exe"), "the release's voice");
        assert_eq!(read("engine/server.exe"), "the release's engine");
        assert_eq!(read("bin/ragon.exe").into_bytes(), program(&format!("ragon {OLD}")));
        let kept = node.kept();
        update_windows(&node, &release).unwrap();
        assert_eq!(node.kept(), kept, "the second run found something due");
    }

    /// What cannot be read is not taken for missing: the update ends, and the installed version stays (#3731).
    #[test]
    fn a_windows_node_in_the_copy_with_an_unreadable_descriptor_stops_the_update() {
        let node = windows_node(&[("bin/sidecars/voice.json", "not json"), ("bin/voice/ragon-voice.exe", "voice")]);
        let (before, kept) = (node.files(), node.kept());
        let error = format!("{:#}", update_windows(&node, &windows_release(&node.key, true)).unwrap_err());
        assert!(error.contains("voice.json is not JSON") && error.contains("nothing was installed"), "{error}");
        assert_eq!((node.files(), node.kept()), (before, kept));
        assert_eq!(node.starts(), OLD);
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
        assert!(Machine::new(&folders, &place).can_set_up().unwrap_err().contains(ragon_update_rollback::machine::MISSING));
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
        let here = installation_of(&node.ragon(), folders, None, Some(node.at("bin/ragon-admin")), |_| Ok(())).unwrap().unwrap();
        let user = std::fs::metadata(node.ragon()).unwrap().uid().to_string();
        assert_eq!(here.layout.state, node.at("state").join(&user));
        assert_eq!(here.layout.generations, node.at("generations").join(user));
        assert!(here.layout.old.iter().all(|old| old.name != "venv"));
    }
}

/// An isolated process named `Ragon` so `app_is_running()` sees a live desktop app on the host.
#[cfg(unix)]
struct RunningRagon {
    child: std::process::Child,
    _dir: tempfile::TempDir,
}

#[cfg(unix)]
impl RunningRagon {
    fn start() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("Ragon");
        // A link, not a copy: macOS kills a copied system program as it starts.
        std::os::unix::fs::symlink("/bin/sleep", &exe).unwrap();
        let child = std::process::Command::new(&exe).arg("60").spawn().unwrap();
        let running = Self { child, _dir: dir };
        assert_eq!(app_is_running(), AppProbe::Running, "the host process probe sees the running Ragon process");
        running
    }
}

#[cfg(unix)]
impl Drop for RunningRagon {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[cfg(target_os = "linux")]
#[test]
fn another_running_ragon_app_does_not_stop_the_app_update_tests() {
    use std::os::unix::fs::PermissionsExt;
    use std::process::Command;

    const NEW: &str = "0.9.11";
    let _running = RunningRagon::start();
    let deb_arch = match std::env::consts::ARCH {
        "x86_64" => "amd64",
        "aarch64" => "arm64",
        other => panic!("unsupported Linux architecture: {other}"),
    };
    let scratch = tempfile::tempdir().unwrap();
    let pkg_root = scratch.path().join("pkg");
    let debian = pkg_root.join("DEBIAN");
    let usr_app = pkg_root.join("usr/lib/ragon");
    std::fs::create_dir_all(&debian).unwrap();
    std::fs::create_dir_all(&usr_app).unwrap();
    std::fs::set_permissions(&debian, std::fs::Permissions::from_mode(0o755)).unwrap();
    let control = format!(
        "Package: ragon\nVersion: {NEW}\nSection: devel\nPriority: optional\n\
         Architecture: all\nMaintainer: test <test@example.invalid>\n\
         Description: test desktop app\n"
    );
    std::fs::write(debian.join("control"), control).unwrap();
    std::fs::write(usr_app.join("Ragon"), program(&format!("Ragon {NEW}"))).unwrap();
    std::fs::set_permissions(usr_app.join("Ragon"), std::fs::Permissions::from_mode(0o755)).unwrap();
    let deb_name = format!("ragon_{NEW}_{deb_arch}.deb");
    let out_deb = scratch.path().join(&deb_name);
    let built = Command::new("/usr/bin/dpkg-deb")
        .args(["--root-owner-group", "-Zgzip", "-b"])
        .args([&pkg_root, &out_deb])
        .output()
        .unwrap();
    assert!(built.status.success(), "dpkg-deb: {}", String::from_utf8_lossy(&built.stderr));

    let key = SigningKey::from_bytes(&[7; 32]);
    let release = serve_with(&format!("v{NEW}"), false, &key, None, Some((deb_name, std::fs::read(out_deb).unwrap())));
    let make_client = || {
        let (root, bin) = installed_old();
        let app = root.path().join("app");
        std::fs::create_dir_all(&app).unwrap();
        std::fs::write(app.join("Ragon"), program(&format!("Ragon {OLD}"))).unwrap();
        std::fs::set_permissions(app.join("Ragon"), std::fs::Permissions::from_mode(0o755)).unwrap();
        let record = AppRecord { path: app.clone(), version: format!("v{OLD}") };
        std::fs::write(root.path().join(APP_RECORD), format_app_record(&record)).unwrap();
        (root, bin, app)
    };
    let app_version = |app: &Path| {
        let out = Command::new(app.join("Ragon")).output().unwrap();
        String::from_utf8(out.stdout).unwrap().trim().to_string()
    };
    let recorded_version = |root: &Path| {
        parse_app_record(&std::fs::read_to_string(root.join(APP_RECORD)).unwrap()).unwrap().version
    };

    let (root, bin, app) = make_client();
    update_with_probe(&release, &bin, &key, false, None, app_is_running).expect("ragon updates while its app stays");
    assert_eq!(version_of(&bin), NEW);
    assert_eq!(app_version(&app), format!("Ragon {OLD}"));
    assert_eq!(recorded_version(root.path()), format!("v{OLD}"));

    assert_eq!(app_is_running(), AppProbe::Running);
    let (root, bin, app) = make_client();
    update(&release, &bin, &key, false).expect("the release installs with the stand-in probe");
    assert_eq!(version_of(&bin), NEW);
    assert_eq!(app_version(&app), format!("Ragon {NEW}"));
    assert_eq!(recorded_version(root.path()), format!("v{NEW}"));
}

/// #6908: an app that is open and a probe that failed (Windows refuses `tasklist` over ssh) both leave
/// the app as it is, and `ragon update` says which of the two it was.
#[cfg(target_os = "linux")]
#[test]
fn an_update_tells_a_failed_look_for_the_app_from_an_open_app() {
    const TEST: &str = "update::e2e::an_update_tells_a_failed_look_for_the_app_from_an_open_app";
    const CHILD: &str = "RAGON_UPDATE_APP_PROBE_CHILD";
    const NEW: &str = "0.9.11";
    const SECOND: &str = "-- the probe that failed --";
    // The update's own words, read from a run of this same test: `println!` is captured in a test.
    if std::env::var_os(CHILD).is_none() {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", TEST, "--nocapture", "--include-ignored"])
            .env(CHILD, "1")
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&output.stdout);
        assert!(output.status.success(), "{said}\n{}", String::from_utf8_lossy(&output.stderr));
        assert!(said.contains("1 passed;"), "the child ran no test: {said}");
        let (open, failed) = said.split_once(SECOND).expect("both updates ran");
        let warning = |said: &str| {
            let lines: Vec<&str> = said.lines().filter(|line| line.contains("The desktop app")).collect();
            assert_eq!(lines.len(), 1, "one line about the app: {said}");
            // The mark by which Ragon Admin keeps a warning of the update.
            assert!(lines[0].starts_with("⚠️"), "{}", lines[0]);
            assert!(lines[0].contains("not updated"), "{}", lines[0]);
            lines[0].to_string()
        };
        let (open, failed) = (warning(open), warning(failed));
        assert!(open.contains("is running"), "{open}");
        assert!(!open.contains("could not be looked for"), "an open app is named as such: {open}");
        assert!(failed.contains("could not be looked for"), "{failed}");
        assert!(!failed.contains("is running"), "a failed look is not an open app: {failed}");
        return;
    }

    let arch = if cfg!(target_arch = "x86_64") { "amd64" } else { "arm64" };
    let key = SigningKey::from_bytes(&[7; 32]);
    let deb = (format!("ragon_{NEW}_{arch}.deb"), b"never installed".to_vec());
    let release = serve_with(&format!("v{NEW}"), false, &key, None, Some(deb));
    let update_beside_app = |app_running| {
        let (root, bin) = installed_old();
        let app = root.path().join("app");
        std::fs::create_dir_all(&app).unwrap();
        std::fs::write(app.join("Ragon"), program(&format!("Ragon {OLD}"))).unwrap();
        let record = format_app_record(&AppRecord { path: app.clone(), version: format!("v{OLD}") });
        std::fs::write(root.path().join(APP_RECORD), &record).unwrap();
        update_with_probe(&release, &bin, &key, false, None, app_running).expect("ragon updates while its app stays");
        assert_eq!(version_of(&bin), NEW);
        assert_eq!(std::fs::read(app.join("Ragon")).unwrap(), program(&format!("Ragon {OLD}")));
        assert_eq!(std::fs::read_to_string(root.path().join(APP_RECORD)).unwrap(), record);
    };
    update_beside_app(|| said_running(true, Some((Some(0), "Ragon.exe   4242 Console   1   90,000 K".into()))));
    println!("{SECOND}");
    update_beside_app(|| said_running(true, Some((Some(1), String::new()))));
}

/// The desktop app of a Mac client: a real disk image, mounted and copied by the system's own tools.
#[cfg(target_os = "macos")]
mod mac_app {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::process::Command;

    const NEW: &str = "0.9.11";

    /// Serialize disk-image attach and detach across the Mac app tests.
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
        app_in(&dir.path().join("image"), version);
        image_of(dir, version)
    }

    /// The disk image of the folder `image` in `dir`.
    fn image_of(dir: tempfile::TempDir, version: &str) -> (String, Vec<u8>) {
        let folder = dir.path().join("image");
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

    /// An app as the build makes it, whose `ragon` is `launcher`, with a seal that anybody can make.
    fn sealed_app_in(dir: &Path, version: &str, launcher: &str) -> PathBuf {
        let app = dir.join("Ragon.app");
        for folder in ["MacOS", "Resources"] {
            std::fs::create_dir_all(app.join("Contents").join(folder)).unwrap();
        }
        std::fs::copy("/usr/bin/true", app.join("Contents/MacOS/Ragon")).unwrap();
        let plist = "<plist version=\"1.0\"><dict><key>CFBundleExecutable</key><string>Ragon</string><key>CFBundleIdentifier</key><string>test.ragon</string></dict></plist>";
        std::fs::write(app.join("Contents/Info.plist"), plist).unwrap();
        std::fs::write(app.join("Contents/Resources/app.version"), format!("{version}\n")).unwrap();
        std::fs::write(app.join("Contents/Resources/ragon"), program(launcher)).unwrap();
        let signed = Command::new("/usr/bin/codesign").args(["--force", "--sign", "-"]).arg(&app).output().unwrap();
        assert!(signed.status.success(), "codesign: {}", String::from_utf8_lossy(&signed.stderr));
        app
    }

    /// Tracker #1858: another app can have the stamp of the release and a whole seal. Only the disk image that
    /// the signed sums name shows which one is the release's.
    #[test]
    fn a_sealed_app_that_is_not_the_one_in_the_disk_image_is_refused() {
        let _turn = ONE_AT_A_TIME.lock().unwrap_or_else(|broken| broken.into_inner());
        let key = SigningKey::from_bytes(&[7; 32]);
        let dir = tempfile::tempdir().unwrap();
        sealed_app_in(&dir.path().join("image"), CANDIDATE, "of the release");
        let release = serve_with(&format!("v{CANDIDATE}"), true, &key, None, Some(image_of(dir, CANDIDATE)));
        let (root, bin) = installed_old();
        update(&release, &bin, &key, true).expect("the candidate installs");
        let folders = ragon_update_rollback::Folders {
            generations: root.path().join("generations"),
            state: root.path().join("state"),
        };
        for (launcher, accepted) in [("of the release", true), ("of somebody else", false)] {
            let applications = tempfile::tempdir().unwrap();
            let app = sealed_app_in(applications.path(), CANDIDATE, launcher);
            let installed = Installed { client: Some(bin.clone()), app: Some(app), ..Installed::default() };
            let fetched = installed_release(&release, &key, ragon_airgapped::Level::Off, &installed, CANDIDATE).unwrap();
            let answer = fetched.check_old(&ragon_update_rollback::Layout::unix(&folders, &installed));
            assert_eq!(answer.is_ok(), accepted, "{launcher}: {answer:?}");
            assert!(accepted || answer.unwrap_err().ends_with(&format!("is not of version {CANDIDATE}")));
        }
    }

    /// Release 0.9.10 as the installer leaves it on a Mac: `ragon`, the app and the app's record.
    fn installed_client() -> (tempfile::TempDir, PathBuf, PathBuf) {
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

    #[test]
    fn another_running_ragon_app_does_not_stop_the_mac_app_update_tests() {
        let _turn = ONE_AT_A_TIME.lock().unwrap_or_else(|broken| broken.into_inner());
        let _running = RunningRagon::start();
        let key = SigningKey::from_bytes(&[7; 32]);
        let release = serve_with(&format!("v{NEW}"), false, &key, None, Some(disk_image(NEW)));

        let (root, bin, app) = installed_client();
        update_with_probe(&release, &bin, &key, false, None, app_is_running).expect("ragon updates while its app stays");
        assert_eq!(version_of(&bin), NEW);
        assert_eq!(app_version(&app), format!("Ragon {OLD}"));
        assert_eq!(recorded_version(root.path()), format!("v{OLD}"));

        assert_eq!(app_is_running(), AppProbe::Running);
        let (root, bin, app) = installed_client();
        update(&release, &bin, &key, false).expect("the release installs with the stand-in probe");
        assert_eq!(version_of(&bin), NEW);
        assert_eq!(app_version(&app), format!("Ragon {NEW}"));
        assert_eq!(recorded_version(root.path()), format!("v{NEW}"));
    }
}

/// #2640: `ragon update` on a Mac node that is on the release without the telemetry exporter. The updater of
/// 0.9.11 leaves that. The release is a Mac's whatever machine runs the tests; the node's `ragon` is a script.
mod mac_node_exporter {
    use super::*;
    use crate::mac_node_update::tests::serve_canary_at;
    use crate::mac_node_update::{MacNode, engine_asset, node_at};
    use std::collections::BTreeMap;
    use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};

    const TARGET: &str = "aarch64-apple-darwin";
    const TAG: &str = "v0.9.12";

    /// Where the release's exporter is named: its asset list, the target's sums and the signed SHA256SUMS.
    struct Named {
        list: bool,
        target_sums: bool,
        signed_sums: bool,
    }

    const EVERYWHERE: Named = Named {
        list: true,
        target_sums: true,
        signed_sums: true,
    };
    const NOWHERE: Named = Named {
        list: false,
        target_sums: false,
        signed_sums: false,
    };

    struct Mac {
        root: tempfile::TempDir,
        key: SigningKey,
        node: MacNode,
    }

    fn write(path: &Path, bytes: &[u8]) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, bytes).unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    impl Mac {
        /// A client on 0.9.12 with all that belongs beside it, and a node on `version` without the exporter.
        fn on(version: &str) -> Self {
            let root = tempfile::tempdir().unwrap();
            let client = root.path().join("client/bin");
            write(&client.join("ragon"), &program("ragon 0.9.12"));
            for sibling in [
                AUTOMATIONS_RUNNER_COMMAND,
                AUTOMATIONS_CLI_COMMAND,
                MONITOR_COMMAND,
            ] {
                write(&client.join(sibling), &program(sibling));
            }
            write(
                &root.path().join("client").join(PLUGIN_MIRROR_ASSET),
                b"mirror",
            );
            let prefix = root.path().join("node");
            write(&prefix.join("bin/ragon"), &daemon(root.path(), "old"));
            write(
                &prefix.join(format!("engine-{version}/bin/ragon-serve")),
                b"old",
            );
            symlink(format!("engine-{version}"), prefix.join("engine")).unwrap();
            // Only root can give files to root.
            let me = std::fs::metadata(root.path()).unwrap();
            let node = MacNode {
                owner: format!("{}:{}", me.uid(), me.gid()),
                ..node_at(&prefix).unwrap()
            };
            Self {
                root,
                key: SigningKey::from_bytes(&[7; 32]),
                node,
            }
        }

        fn release(&self, exporter: &Named) -> Served {
            let engine = tempfile::tempdir().unwrap();
            write(&engine.path().join("bin/ragon-serve"), b"new");
            let engine = std::process::Command::new("tar")
                .args(["-czf", "-", "-C"])
                .arg(engine.path())
                .arg("bin")
                .output()
                .unwrap()
                .stdout;
            let exporter_asset = format!("{EXPORT_COMMAND}-{TARGET}.gz");
            let sums = |assets: &[(String, Vec<u8>)], named: bool| -> String {
                let listed = assets
                    .iter()
                    .filter(|(name, _)| named || *name != exporter_asset);
                listed
                    .map(|(name, body)| format!("{}  {name}\n", hex_sha256(body)))
                    .collect()
            };
            let mut assets = vec![
                (
                    format!("ragon-{TARGET}.gz"),
                    gz(&daemon(self.root.path(), "new")),
                ),
                (format!("{CODE_MODE_HOST}-{TARGET}.gz"), gz(b"host")),
                (exporter_asset.clone(), gz(b"the release's exporter")),
            ];
            let of_target = sums(&assets, exporter.target_sums);
            assets.push((format!("ragon-{TARGET}.sha256sums"), of_target.into_bytes()));
            assets.push((engine_asset(TAG), engine));
            let signed = sums(&assets, exporter.signed_sums);
            assets.retain(|(name, _)| exporter.list || *name != exporter_asset);
            publish(TAG, false, &self.key, assets, signed)
        }

        /// The real update by a client on `running`: the version it installed, or `None` when nothing was due.
        fn update(
            &self,
            running: &'static str,
            exporter: &Named,
        ) -> anyhow::Result<Option<String>> {
            let source = ReleaseSource {
                api: self.release(exporter).api,
                install_dir: Some(self.root.path().join("client/bin")),
                extra_keys: parse_keys_for_test(&self.key),
                offer_prerelease: false,
                running: Some(running),
                here: None,
                generations: None,
                app_running: || AppProbe::NotRunning,
                spark_node: || false,
                target: Some(TARGET.into()),
                // Looked up again in every run, as the product does.
                mac_node: node_at(&self.node.prefix).map(|found| MacNode {
                    owner: self.node.owner.clone(),
                    ..found
                }),
                windows_node: None,
            };
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            serve_canary_at(&canary_url(self.root.path()), true, || {
                runtime.block_on(install_release(&source, None))
            })
            .0
        }

        /// What the node's `ragon` was asked, but for the question whether a job runs.
        fn asked(&self) -> Vec<String> {
            let log = std::fs::read_to_string(self.root.path().join("asked")).unwrap_or_default();
            log.lines()
                .filter(|line| !line.ends_with("job list"))
                .map(str::to_string)
                .collect()
        }

        /// Every file of the client and the node.
        fn files(&self) -> BTreeMap<PathBuf, Vec<u8>> {
            let (mut found, mut folders) = (
                BTreeMap::new(),
                vec![self.root.path().join("client"), self.node.prefix.clone()],
            );
            while let Some(folder) = folders.pop() {
                for entry in std::fs::read_dir(folder).unwrap() {
                    let path = entry.unwrap().path();
                    if path.is_symlink() {
                        found.insert(
                            path.clone(),
                            std::fs::read_link(&path)
                                .unwrap()
                                .into_os_string()
                                .into_encoded_bytes(),
                        );
                    } else if path.is_dir() {
                        folders.push(path);
                    } else {
                        found.insert(path.clone(), std::fs::read(&path).unwrap());
                    }
                }
            }
            found
        }
    }

    /// Where the engine's address is while an update runs: outside the client and the node.
    fn canary_url(root: &Path) -> PathBuf {
        root.join("canary-url")
    }

    /// The node's `ragon`: healthy, with no job, and it writes down what it is asked.
    fn daemon(root: &Path, name: &str) -> Vec<u8> {
        let log = root.join("asked");
        format!("#!/bin/sh\nshift\necho \"{name} $*\" >> '{}'\n[ \"$1 $2\" != 'job list' ] || echo '[]'\n[ \"$1\" != status ] || cat '{}'\n", log.display(), canary_url(root).display()).into_bytes()
    }

    #[test]
    fn retry_completes_after_interruption_before_start() {
        use crate::mac_node_update::{MacHost, swap};

        struct CutBeforeStart;
        impl MacHost for CutBeforeStart {
            fn jobs_in_flight(&self) -> anyhow::Result<usize> { Ok(0) }
            fn stop(&self) -> anyhow::Result<()> { Ok(()) }
            fn start_healthy(&self) -> anyhow::Result<()> { unreachable!("interrupted before start") }
            fn engine_installed(&self, _: &Path) -> anyhow::Result<()> {
                std::panic::panic_any("cut after link publication")
            }
        }

        let mac = Mac::on("0.9.11");
        let old_ragon = std::fs::read(mac.node.ragon()).unwrap();
        let started = mac.root.path().join("started");
        let program = format!(
            "#!/bin/sh\ncase \"$2 $3\" in\n'job list') echo '[]';;\n'start --wait') touch '{}' ;;\n'status ') test -f '{}' && cat '{}' ;;\nesac\n",
            started.display(), started.display(), canary_url(mac.root.path()).display(),
        );
        write(&mac.node.staged_ragon(), program.as_bytes());
        write(&mac.node.staged_exporter(), b"new exporter");
        write(&mac.node.staged_engine("0.9.12").join("bin/ragon-serve"), b"new engine");

        let cut = std::panic::catch_unwind(|| swap(&mac.node, &CutBeforeStart, "0.9.12")).unwrap_err();
        assert_eq!(cut.downcast_ref::<&str>(), Some(&"cut after link publication"));
        assert_eq!(node_at(&mac.node.prefix).unwrap().version, "0.9.12");
        assert!(mac.node.exporter().is_file());
        assert!(!started.exists());

        mac.update("0.9.12", &EVERYWHERE).unwrap();
        assert!(started.is_file(), "retry reported current with the node still down");
        assert_eq!(std::fs::read(mac.node.previous_ragon()).unwrap(), old_ragon);
        assert_eq!(std::fs::read(mac.node.engine_dir("0.9.11").join("bin/ragon-serve")).unwrap(), b"old");
    }

    #[test]
    fn an_update_brings_the_exporter_once() {
        let mac = Mac::on("0.9.12");
        let client = std::fs::read(mac.root.path().join("client/bin/ragon")).unwrap();
        assert_eq!(
            mac.update("0.9.12", &EVERYWHERE).unwrap().as_deref(),
            Some("0.9.12")
        );
        assert_eq!(
            std::fs::read_to_string(mac.node.exporter()).unwrap(),
            "the release's exporter"
        );
        let asked = mac.asked();
        assert!(
            asked[0] == "old stop" && asked[1].starts_with("new start"),
            "{asked:?}"
        );
        assert_eq!(
            std::fs::read(mac.root.path().join("client/bin/ragon")).unwrap(),
            client,
            "the client was current"
        );
        let after = mac.files();
        assert_eq!(mac.update("0.9.12", &EVERYWHERE).unwrap(), None);
        assert!(
            mac.files() == after && mac.asked() == asked,
            "the second run found something due"
        );
    }

    #[test]
    fn a_release_without_the_exporter_leaves_the_node_alone() {
        let mac = Mac::on("0.9.12");
        let before = mac.files();
        assert_eq!(mac.update("0.9.12", &NOWHERE).unwrap(), None);
        assert!(mac.files() == before && mac.asked().is_empty());
    }

    #[test]
    fn a_newer_node_is_not_moved_back_for_it_and_an_older_one_is_updated_without_it() {
        let newer = Mac::on("0.9.13");
        let before = newer.files();
        assert_eq!(newer.update("0.9.12", &EVERYWHERE).unwrap(), None);
        assert!(newer.files() == before && newer.asked().is_empty());
        let older = Mac::on("0.9.11");
        assert_eq!(
            older.update("0.9.12", &NOWHERE).unwrap().as_deref(),
            Some("0.9.12")
        );
        assert_eq!(
            std::fs::read_link(older.node.engine_link()).unwrap(),
            Path::new("engine-0.9.12")
        );
        assert!(!older.node.exporter().exists());
    }

    /// Whether the release has the exporter is what its signed files say. A list that says otherwise, either
    /// way, ends the update with nothing changed.
    #[test]
    fn a_release_list_that_differs_from_the_signed_manifest_stops_the_update() {
        for (case, named, why) in [
            (
                "signed, not in the list",
                Named {
                    list: false,
                    ..EVERYWHERE
                },
                "is missing ragon-telemetry-export-aarch64-apple-darwin.gz",
            ),
            (
                "in the list, not signed",
                Named {
                    list: true,
                    ..NOWHERE
                },
                "SHA256SUMS has no checksum for ragon-telemetry-export-aarch64-apple-darwin.gz",
            ),
            (
                "in SHA256SUMS alone",
                Named {
                    signed_sums: true,
                    ..NOWHERE
                },
                "SHA256SUMS lists ragon-telemetry-export-aarch64-apple-darwin.gz",
            ),
        ] {
            let mac = Mac::on("0.9.12");
            let before = mac.files();
            let error = match mac.update("0.9.12", &named) {
                Ok(done) => panic!("{case}: the update said nothing of it and ended with {done:?}"),
                Err(error) => format!("{error:#}"),
            };
            assert!(
                error.contains(why) && error.contains("nothing was installed"),
                "{case}: {error}"
            );
            assert!(
                mac.files() == before && mac.asked().is_empty(),
                "{case}: something changed"
            );
        }
    }

    /// The same for the update of the client and an older node: not "carries none; keeping the installed one".
    #[test]
    fn an_update_to_a_release_whose_list_hides_the_exporter_is_refused() {
        let mac = Mac::on("0.9.11");
        let before = mac.files();
        let error = format!(
            "{:#}",
            mac.update(
                "0.9.11",
                &Named {
                    list: false,
                    ..EVERYWHERE
                }
            )
            .expect_err("the list hides the exporter")
        );
        assert!(
            error.contains("is missing ragon-telemetry-export-aarch64-apple-darwin.gz"),
            "{error}"
        );
        let mut after = mac.files();
        after.retain(|path, _| !path.ends_with(DESTINATION_LOCK_FILE));
        assert!(after == before && mac.asked().is_empty());
    }
}
