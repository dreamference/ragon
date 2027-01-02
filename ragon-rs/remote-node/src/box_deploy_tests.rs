use std::collections::HashMap;
use std::io::Read;
use std::sync::atomic::{AtomicUsize, Ordering};

use super::*;

/// The folder the Python rendered the fixtures with.
const F: &str = "/tmp/ragon-remote-stage-00112233445566778899aabbccddeeff";
const DNS: &str = "remote.example.org";
const KEY: &str = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIExampleExampleExampleExampleExampleExample ragon-remote-tunnel";

fn fixture(name: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/box").join(name);
    fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

static NEXT: AtomicUsize = AtomicUsize::new(0);

fn scratch() -> (PathBuf, RemoteDirs) {
    let n = NEXT.fetch_add(1, Ordering::SeqCst);
    let root = std::env::temp_dir().join(format!("ragon-remote-box-{}-{n}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).unwrap();
    let dirs = RemoteDirs::unix(&root);
    // The installer's private state folder (on Windows the code refuses to make it).
    fs::create_dir_all(&dirs.state).unwrap();
    (root, dirs)
}

#[test]
fn the_box_texts_are_the_pythons_byte_for_byte() {
    assert_eq!(haproxy_config(DNS), fixture("haproxy.cfg"));
    assert_eq!(relay_unit(DNS), fixture("ragon-relay.service"));
    assert_eq!(relay_unit("relay.example.org"), fixture("ragon-relay-named.service"));
    assert_eq!(sshd_drop_in(), fixture("sshd-tunnel.conf"));
    assert_eq!(install_script("amd64", "apt", F).unwrap(), fixture("install-amd64-apt.sh"));
    assert_eq!(install_script("arm64", "dnf", F).unwrap(), fixture("install-arm64-dnf.sh"));
    assert_eq!(update_relay_script(F), fixture("update-relay.sh"));
    assert_eq!(remove_script(), fixture("remove.sh"));
    assert_eq!(former_relay::look_script(false), fixture("look.sh"));
    assert_eq!(former_relay::look_script(true), fixture("look-removal.sh"));
    assert_eq!(upload_command(F), fixture("upload.sh"));
    assert_eq!(AS_ROOT, fixture("as-root.sh"));
    assert_eq!(authorized_line(KEY), fixture("authorized_keys"));
    assert!(install_script("riscv64", "apt", F).is_none(), "no pin, no script");
}

#[test]
fn words_are_quoted_as_shlex_quotes_them() {
    assert_eq!(shell_quote(F), F);
    assert_eq!(shell_quote("a b"), "'a b'");
    assert_eq!(shell_quote(""), "''");
    assert_eq!(shell_quote("it's"), r#"'it'"'"'s'"#);
    assert_eq!(shell_quote("$(reboot)"), "'$(reboot)'");
}

#[test]
fn architectures_and_pins() {
    assert_eq!(architecture("x86_64\n"), Some("amd64"));
    assert_eq!(architecture("aarch64"), Some("arm64"));
    assert_eq!(architecture("armv7l"), None);
    let (digest, sha) = relay_pin("amd64").unwrap();
    assert!(digest.starts_with("sha256:") && digest.len() == 71);
    assert_eq!(sha.len(), 64);
    assert!(relay_pin("arm64").is_some());
    assert!(relay_pin("s390x").is_none());
}

#[test]
fn staging_folders_are_random_and_under_the_prefix() {
    let (a, b) = (stage_folder().unwrap(), stage_folder().unwrap());
    assert_ne!(a, b);
    assert!(a.starts_with(STAGE_PREFIX));
    assert_eq!(a.len(), STAGE_PREFIX.len() + 32);
    assert!(a[STAGE_PREFIX.len()..].bytes().all(|b| b.is_ascii_hexdigit()));
}

#[test]
fn the_probe_is_parsed_like_the_pythons() {
    let facts = parse_probe("arch=aarch64\nroot=yes\npackages=dnf\nhost_key=ssh-ed25519 AAAAhost root@box\n");
    let get = |k: &str| facts.iter().find(|(key, _)| key == k).map(|(_, v)| v.as_str());
    assert_eq!(get("arch"), Some("arm64"));
    assert_eq!(get("root"), Some("yes"));
    assert_eq!(get("packages"), Some("dnf"));
    assert_eq!(get("host_key"), Some("ssh-ed25519 AAAAhost root@box"));
    let odd = parse_probe("arch=mips\npackages=\n");
    assert!(odd.contains(&("arch".to_string(), String::new())));
    assert!(odd.contains(&("packages".to_string(), String::new())));
}

fn unpack(archive: &[u8]) -> Vec<(String, u32, Vec<u8>)> {
    let mut tar = tar::Archive::new(flate2::read::GzDecoder::new(archive));
    tar.entries()
        .unwrap()
        .map(|e| {
            let mut e = e.unwrap();
            let mut data = Vec::new();
            e.read_to_end(&mut data).unwrap();
            (e.path().unwrap().to_string_lossy().into_owned(), e.header().mode().unwrap(), data)
        })
        .collect()
}

#[test]
fn the_stage_is_sorted_and_private() {
    let entries = unpack(&stage(&[("b", b"2".to_vec()), ("a", b"1".to_vec())]));
    assert_eq!(entries, [("a".to_string(), 0o600, b"1".to_vec()), ("b".to_string(), 0o600, b"2".to_vec())]);
}

/// Records every call and answers from a queue.
struct FakeSsh {
    calls: Vec<(Vec<String>, Option<Vec<u8>>)>,
    answers: Vec<RunOutput>,
}

impl Ssh for FakeSsh {
    fn run(&mut self, argv: &[String], input: Option<&[u8]>, _timeout: Duration) -> RunOutput {
        self.calls.push((argv.to_vec(), input.map(<[u8]>::to_vec)));
        if self.answers.is_empty() { RunOutput::default() } else { self.answers.remove(0) }
    }
}

fn ok(stdout: &str) -> RunOutput {
    RunOutput { code: 0, stdout: stdout.into(), stderr: String::new() }
}

fn files<'a>() -> BoxFiles<'a> {
    BoxFiles {
        dns_name: DNS,
        relay_name: DNS,
        arch: "amd64",
        packages: "apt",
        secret: "s3cret",
        relay_certificate: b"CERT",
        relay_key: b"KEY",
        tunnel_public_key: KEY,
        relay_binary: b"RELAY",
    }
}

#[test]
fn deploy_copies_to_a_random_folder_then_runs_the_install_as_root() {
    let ssh = Path::new("ssh");
    let mut fake = FakeSsh { calls: Vec::new(), answers: vec![ok(""), ok("...\nragon-box-ready\n")] };
    deploy(ssh, "mybox", &files(), &mut fake).unwrap();
    assert_eq!(fake.calls.len(), 2);

    let (upload, archive) = &fake.calls[0];
    assert_eq!(&upload[..7], ["ssh", "-o", "BatchMode=yes", "-o", "ConnectTimeout=20", "--", "mybox"]);
    let command = &upload[7];
    let folder = command.strip_prefix("umask 077; mkdir ").unwrap().split(' ').next().unwrap();
    assert!(folder.starts_with(STAGE_PREFIX) && folder != F);
    assert_eq!(command, &upload_command(folder));
    let entries = unpack(archive.as_ref().unwrap());
    let names: Vec<&str> = entries.iter().map(|(n, _, _)| n.as_str()).collect();
    assert_eq!(
        names,
        ["authorized_keys", "haproxy.cfg", "netbird-relay", "ragon-relay.service", "relay.crt", "relay.env", "relay.key", "sshd-tunnel.conf"]
    );
    let by_name: HashMap<&str, &Vec<u8>> = entries.iter().map(|(n, _, d)| (n.as_str(), d)).collect();
    assert_eq!(by_name["relay.env"].as_slice(), b"NB_AUTH_SECRET=s3cret\n");
    assert_eq!(String::from_utf8_lossy(by_name["authorized_keys"]), fixture("authorized_keys") + "\n");
    assert_eq!(String::from_utf8_lossy(by_name["haproxy.cfg"]), fixture("haproxy.cfg"));
    assert_eq!(by_name["netbird-relay"].as_slice(), b"RELAY");

    let (root, script) = &fake.calls[1];
    assert_eq!(root.last().unwrap(), AS_ROOT);
    let script = String::from_utf8(script.clone().unwrap()).unwrap();
    assert_eq!(script, fixture("install-amd64-apt.sh").replace(F, folder), "the same script, in the fresh folder");
}

#[test]
fn deploy_fails_without_the_mark_or_on_a_failed_copy() {
    let ssh = Path::new("ssh");
    let mut fake = FakeSsh { calls: Vec::new(), answers: vec![ok(""), ok("installed but no mark")] };
    assert!(deploy(ssh, "mybox", &files(), &mut fake).unwrap_err().to_string().contains("did not finish"));
    let mut fake =
        FakeSsh { calls: Vec::new(), answers: vec![RunOutput { code: 1, stdout: String::new(), stderr: "disk full".into() }] };
    let error = deploy(ssh, "mybox", &files(), &mut fake).unwrap_err().to_string();
    assert!(error.contains("Could not copy") && error.contains("disk full"));
    assert_eq!(fake.calls.len(), 1, "no root script after a failed copy");
    let mut unpinned = files();
    unpinned.arch = "s390x";
    let mut fake = FakeSsh { calls: Vec::new(), answers: Vec::new() };
    assert!(deploy(ssh, "mybox", &unpinned, &mut fake).is_err());
    assert!(fake.calls.is_empty());
}

#[test]
fn update_relay_and_remove() {
    let ssh = Path::new("ssh");
    let mut fake = FakeSsh { calls: Vec::new(), answers: vec![ok(""), ok("ragon-box-ready\n")] };
    update_relay(ssh, "mybox", "relay.example.org", b"C", b"K", &mut fake).unwrap();
    let names: Vec<String> = unpack(fake.calls[0].1.as_ref().unwrap()).into_iter().map(|(n, _, _)| n).collect();
    assert_eq!(names, ["ragon-relay.service", "relay.crt", "relay.key"]);
    let folder = fake.calls[0].0[7].strip_prefix("umask 077; mkdir ").unwrap().split(' ').next().unwrap().to_string();
    let script = String::from_utf8(fake.calls[1].1.clone().unwrap()).unwrap();
    assert_eq!(script, fixture("update-relay.sh").replace(F, &folder));

    let mut fake = FakeSsh { calls: Vec::new(), answers: vec![ok("ragon-box-removed\n")] };
    remove(ssh, "mybox", &mut fake).unwrap();
    assert_eq!(fake.calls[0].1.as_deref(), Some(fixture("remove.sh").as_bytes()));
    let mut fake = FakeSsh { calls: Vec::new(), answers: vec![ok("")] };
    assert!(remove(ssh, "mybox", &mut fake).is_err());
}

#[test]
fn probe_and_unit_states_over_ssh() {
    let ssh = Path::new("ssh");
    let mut fake = FakeSsh { calls: Vec::new(), answers: vec![ok("arch=x86_64\nroot=no\npackages=apt\nhost_key=\n")] };
    let facts = probe(ssh, "mybox", &mut fake);
    assert_eq!(fake.calls[0].0[7], PROBE);
    assert!(facts.contains(&("root".to_string(), "no".to_string())));
    assert!(facts.contains(&("arch".to_string(), "amd64".to_string())));
    let mut fake =
        FakeSsh { calls: Vec::new(), answers: vec![RunOutput { code: 255, stdout: String::new(), stderr: "refused".into() }] };
    assert_eq!(probe(ssh, "mybox", &mut fake), [("error".to_string(), "refused".to_string())]);

    let mut fake = FakeSsh { calls: Vec::new(), answers: vec![ok("active\ninactive\n")] };
    assert_eq!(unit_states(ssh, "mybox", &mut fake), Some(vec![("haproxy".into(), "active".into()), ("relay".into(), "inactive".into())]));
    let mut fake = FakeSsh { calls: Vec::new(), answers: vec![ok("")] };
    assert_eq!(unit_states(ssh, "mybox", &mut fake), None);
}

fn layer(files: &[(&str, &[u8])]) -> Vec<u8> {
    let encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    let mut builder = tar::Builder::new(encoder);
    for (name, data) in files {
        let mut header = tar::Header::new_gnu();
        header.set_size(data.len() as u64);
        header.set_mode(0o755);
        header.set_cksum();
        builder.append_data(&mut header, name, *data).unwrap();
    }
    builder.into_inner().unwrap().finish().unwrap()
}

fn digest(data: &[u8]) -> String {
    format!("sha256:{}", sha256_hex(data))
}

/// A registry with one image: the token, the manifest and its blobs, by URL.
struct FakeRegistry {
    answers: HashMap<String, Vec<u8>>,
    asked: Vec<(String, Option<String>)>,
}

impl FakeRegistry {
    fn image(layers: &[Vec<u8>]) -> (FakeRegistry, String) {
        let mut answers = HashMap::new();
        answers.insert(REGISTRY_TOKEN.to_string(), br#"{"token":"T"}"#.to_vec());
        let listed: Vec<String> = layers
            .iter()
            .map(|l| {
                let d = digest(l);
                answers.insert(format!("{REGISTRY}/v2/{RELAY_REPOSITORY}/blobs/{d}"), l.clone());
                format!(r#"{{"mediaType":"application/vnd.oci.image.layer.v1.tar+gzip","digest":"{d}","size":{}}}"#, l.len())
            })
            .collect();
        let manifest = format!(r#"{{"schemaVersion":2,"layers":[{}]}}"#, listed.join(",")).into_bytes();
        let manifest_digest = digest(&manifest);
        answers.insert(format!("{REGISTRY}/v2/{RELAY_REPOSITORY}/manifests/{manifest_digest}"), manifest);
        (FakeRegistry { answers, asked: Vec::new() }, manifest_digest)
    }
}

impl Registry for FakeRegistry {
    fn get(&mut self, url: &str, _accept: &str, bearer: Option<&str>) -> Result<Vec<u8>, String> {
        self.asked.push((url.to_string(), bearer.map(str::to_string)));
        self.answers.get(url).cloned().ok_or_else(|| format!("404 {url}"))
    }
}

#[test]
fn a_file_is_pulled_from_the_top_layer_that_holds_it() {
    let lower = layer(&[("go/bin/netbird-relay", b"old"), ("etc/passwd", b"x")]);
    let upper = layer(&[("./go/bin/netbird-relay", b"new")]);
    let (mut registry, manifest) = FakeRegistry::image(&[lower, upper]);
    let data = pull_file(&mut registry, RELAY_REPOSITORY, &manifest, RELAY_BINARY_IN_IMAGE).unwrap();
    assert_eq!(data, b"new");
    assert_eq!(registry.asked[0], (REGISTRY_TOKEN.to_string(), None), "the token is asked without one");
    assert!(registry.asked[1..].iter().all(|(_, bearer)| bearer.as_deref() == Some("T")));
    assert_eq!(registry.asked.len(), 3, "the lower layer is not fetched");
    assert!(pull_file(&mut registry, RELAY_REPOSITORY, &manifest, "/missing").unwrap_err().contains("holds no"));
}

#[test]
fn every_byte_is_checked_against_its_digest() {
    let one = layer(&[("go/bin/netbird-relay", b"bin")]);
    let (mut registry, manifest) = FakeRegistry::image(&[one.clone()]);
    let wrong = format!("sha256:{}", "0".repeat(64));
    registry.answers.insert(format!("{REGISTRY}/v2/{RELAY_REPOSITORY}/manifests/{wrong}"), b"{}".to_vec());
    assert!(pull_file(&mut registry, RELAY_REPOSITORY, &wrong, RELAY_BINARY_IN_IMAGE).unwrap_err().contains("manifest"));

    registry.answers.insert(format!("{REGISTRY}/v2/{RELAY_REPOSITORY}/blobs/{}", digest(&one)), layer(&[("go/bin/netbird-relay", b"evil")]));
    let error = pull_file(&mut registry, RELAY_REPOSITORY, &manifest, RELAY_BINARY_IN_IMAGE).unwrap_err();
    assert!(error.contains("layer"), "{error}");
    assert!(pull_file(&mut registry, RELAY_REPOSITORY, "md5:abc", RELAY_BINARY_IN_IMAGE).is_err());
}

#[test]
fn the_relay_binary_must_match_its_pin_and_is_kept() {
    let (root, dirs) = scratch();
    // A registry that has nothing: the pinned image is never reachable in a test.
    let (mut empty, _) = FakeRegistry::image(&[]);
    assert!(relay_binary(&dirs, "amd64", &mut empty).is_err());
    assert!(!relay_cache(&dirs, "amd64").exists());
    assert!(relay_binary(&dirs, "s390x", &mut empty).unwrap_err().contains("not pinned"));

    // A kept copy with the wrong content is not used.
    fs::create_dir_all(relay_cache(&dirs, "amd64").parent().unwrap()).unwrap();
    fs::write(relay_cache(&dirs, "amd64"), b"tampered").unwrap();
    empty.asked.clear();
    assert!(relay_binary(&dirs, "amd64", &mut empty).is_err());
    assert_eq!(empty.asked.len(), 2, "a wrong kept copy goes back to the registry (token, manifest)");
    let _ = fs::remove_dir_all(root);
}

#[test]
fn a_destination_that_is_an_option_or_an_address_never_reaches_ssh() {
    for (destination, why) in [
        ("-oProxyCommand=calc.exe", "is not an SSH destination"),
        ("", "is not an SSH destination"),
        ("my box", "is not an SSH destination"),
        ("root@192.0.2.10", "is an address"),
        ("[2001:db8::1]", "is an address"),
        ("admin@fe80::1%eth0", "is an address"),
    ] {
        assert!(ssh_destination_problem(destination).is_some_and(|p| p.contains(why)), "{destination}");
        let mut fake = FakeSsh { calls: Vec::new(), answers: Vec::new() };
        let ssh = Path::new("ssh");
        assert_eq!(probe(ssh, destination, &mut fake)[0].0, "error");
        assert!(remove(ssh, destination, &mut fake).unwrap_err().to_string().contains(why));
        assert!(update_relay(ssh, destination, "relay.example.org", b"c", b"k", &mut fake).unwrap_err().to_string().contains(why));
        assert!(unit_states(ssh, destination, &mut fake).is_none());
        assert!(fake.calls.is_empty(), "{destination}: ssh was run");
    }
    for fine in ["mybox", "admin@mybox", "box.example.org", "ops@box-1.example.org"] {
        assert_eq!(ssh_destination_problem(fine), None, "{fine}");
    }
    let argv = ssh_argv(Path::new("ssh"), "mybox", "true");
    assert_eq!(argv[argv.len() - 3..], ["--", "mybox", "true"]);
    assert!(valid_dns_name("box-1.example.org") && !valid_dns_name("-x.example.org") && !valid_dns_name(&"a".repeat(254)));
}

#[cfg(unix)]
#[test]
fn system_ssh_does_not_wait_for_a_process_left_holding_the_pipes() {
    // An ssh master kept by ControlPersist outlives the client and holds its output pipes.
    let argv = vec!["/bin/sh".to_string(), "-c".to_string(), "echo done; sleep 30 & exit 0".to_string()];
    let started = std::time::Instant::now();
    let output = SystemSsh.run(&argv, None, Duration::from_secs(60));
    assert_eq!(output.code, 0);
    assert_eq!(output.stdout, "done\n");
    assert!(started.elapsed() < Duration::from_secs(15), "waited {:?}", started.elapsed());
}

#[cfg(target_os = "linux")]
#[test]
fn remove_keeps_the_manifest_when_the_package_purge_fails() {
    use std::os::unix::fs::PermissionsExt;
    let (scratch, _) = scratch();
    let (root, stubs) = (scratch.join("box"), scratch.join("bin"));
    let relay = root.join("opt/ragon-relay");
    for folder in [&relay, &stubs, &root.join("etc/haproxy"), &root.join("etc/systemd/system")] {
        fs::create_dir_all(folder).unwrap();
    }
    fs::write(relay.join("MANIFEST"), "haproxy=installed\n").unwrap();
    fs::write(relay.join("netbird-relay"), "binary").unwrap();
    // The real tools the script needs; every other command is a stub, so nothing touches the machine.
    for name in ["grep", "mv", "rm", "find", "flock", "sed"] {
        let real = ["/usr/bin", "/bin"].iter().map(|at| Path::new(at).join(name)).find(|at| at.is_file()).unwrap();
        std::os::unix::fs::symlink(real, stubs.join(name)).unwrap();
    }
    let stub = |name: &str, code: u8| {
        fs::write(stubs.join(name), format!("#!/bin/sh\nexit {code}\n")).unwrap();
        fs::set_permissions(stubs.join(name), fs::Permissions::from_mode(0o755)).unwrap();
    };
    for name in ["systemctl", "sshd", "pkill", "userdel", "ufw", "firewall-cmd"] {
        stub(name, 0);
    }
    let script = ["/opt/", "/etc/", "/var/lib/"]
        .iter()
        .fold(remove_script(), |script, folder| script.replace(folder, &format!("{}{folder}", root.display())));
    let remove = || {
        let done = std::process::Command::new("/bin/bash").args(["-c", &script]).env_clear().env("PATH", &stubs).output().unwrap();
        (done.status.success(), String::from_utf8_lossy(&done.stdout).contains(REMOVED_MARK))
    };
    stub("apt-get", 100);
    assert_eq!(remove(), (false, false));
    assert_eq!(fs::read_to_string(relay.join("MANIFEST")).unwrap(), "haproxy=installed\n");
    assert!(!relay.join("netbird-relay").exists());
    stub("apt-get", 0);
    assert_eq!(remove(), (true, true));
    assert!(!relay.exists());
    let _ = fs::remove_dir_all(&scratch);
}

#[cfg(target_os = "linux")]
#[test]
fn remove_keeps_the_manifest_when_the_config_or_sshd_is_not_restored() {
    use std::os::unix::fs::PermissionsExt;
    for (tool, fails) in [("mv", "exit 1"), ("sshd", "exit 1"), ("systemctl", r#"[ "$1" = reload ] && exit 1; exit 0"#)] {
        let (scratch, _) = scratch();
        let (root, stubs) = (scratch.join("box"), scratch.join("bin"));
        let relay = root.join("opt/ragon-relay");
        let saved = root.join("etc/haproxy/haproxy.cfg.ragon-orig");
        for folder in [&relay, &stubs, &root.join("etc/haproxy"), &root.join("etc/systemd/system")] {
            fs::create_dir_all(folder).unwrap();
        }
        fs::write(relay.join("MANIFEST"), "haproxy=present\n").unwrap();
        fs::write(&saved, "the box's own").unwrap();
        let real = |name: &str| ["/usr/bin", "/bin"].iter().map(|at| Path::new(at).join(name)).find(|at| at.is_file()).unwrap();
        for name in ["grep", "mv", "rm", "find", "flock", "sed"] {
            std::os::unix::fs::symlink(real(name), stubs.join(name)).unwrap();
        }
        let stub = |name: &str, body: &str| {
            let _ = fs::remove_file(stubs.join(name));
            fs::write(stubs.join(name), format!("#!/bin/sh\n{body}\n")).unwrap();
            fs::set_permissions(stubs.join(name), fs::Permissions::from_mode(0o755)).unwrap();
        };
        for name in ["systemctl", "sshd", "pkill", "userdel", "ufw", "firewall-cmd"] {
            stub(name, "exit 0");
        }
        let script = ["/opt/", "/etc/", "/var/lib/"]
            .iter()
            .fold(remove_script(), |script, folder| script.replace(folder, &format!("{}{folder}", root.display())));
        let remove = || {
            let done = std::process::Command::new("/bin/bash").args(["-c", &script]).env_clear().env("PATH", &stubs).output().unwrap();
            (done.status.success(), String::from_utf8_lossy(&done.stdout).contains(REMOVED_MARK))
        };
        stub(tool, fails);
        assert_eq!(remove(), (false, false), "{tool}");
        assert!(relay.join("MANIFEST").is_file(), "{tool}");
        if tool == "mv" {
            fs::remove_file(stubs.join("mv")).unwrap();
            std::os::unix::fs::symlink(real("mv"), stubs.join("mv")).unwrap();
        } else {
            stub(tool, "exit 0");
        }
        assert_eq!(remove(), (true, true), "{tool}");
        assert!(!relay.exists() && !saved.exists(), "{tool}");
        let _ = fs::remove_dir_all(&scratch);
    }
}

/// A stand-in box in a folder of its own whose relay was set up before the product's rename (tracker
/// #7184), under a made-up name. The box's own scripts run on it; only the copying is left out.
#[cfg(target_os = "linux")]
struct FormerBox {
    scratch: PathBuf,
    root: PathBuf,
}

#[cfg(target_os = "linux")]
impl FormerBox {
    fn new() -> FormerBox {
        use std::os::unix::fs::PermissionsExt;
        let (scratch, _) = scratch();
        let root = scratch.join("box");
        for folder in ["bin", "active", "enabled", "etc/systemd/system", "etc/haproxy", "etc/ssh/sshd_config.d", "opt", "var/lib"] {
            fs::create_dir_all(root.join(folder)).unwrap();
        }
        let real = |name: &str| ["/usr/bin", "/bin"].iter().map(|at| Path::new(at).join(name)).find(|at| at.is_file()).unwrap();
        for name in ["cat", "chmod", "cp", "cut", "find", "flock", "grep", "mkdir", "mktemp", "mv", "rm", "sed", "sort"] {
            std::os::unix::fs::symlink(real(name), root.join("bin").join(name)).unwrap();
        }
        let states = r#"at=${0%/bin/*}; verb=$1; shift; status=0
case $verb in is-active) yes=active no=inactive;; is-enabled) yes=enabled no=disabled;; *) exit 0;; esac
[ "$1" != --quiet ] || { shift; exec >/dev/null; }
for unit in "$@"; do
  if [ -e "$at/$yes/${unit%.service}" ]; then echo "$yes"; else echo "$no"; status=3; fi
done
exit $status"#;
        let nothing = ["apt-get", "dnf", "firewall-cmd", "haproxy", "id", "install", "pkill", "sha256sum", "sleep", "sshd", "tar", "ufw", "useradd", "userdel"];
        for (name, body) in nothing.map(|name| (name, "exit 0")).into_iter().chain([("systemctl", states)]) {
            let path = root.join("bin").join(name);
            fs::write(&path, format!("#!/bin/bash\n{body}\n")).unwrap();
            fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
        }
        fs::write(root.join("active/haproxy"), "").unwrap();
        FormerBox { scratch, root }
    }

    fn here(&self, text: &str) -> String {
        ["/opt/", "/etc/", "/var/lib/"].iter().fold(text.to_string(), |text, folder| text.replace(folder, &format!("{}{folder}", self.root.display())))
    }

    /// One relay as a setup leaves it; every name but today's with the service of October 2026.
    fn relay(&self, name: &str, runs: bool) {
        let folder = self.root.join("opt").join(name);
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join("MANIFEST"), "haproxy=installed\nfirewall=ufw\n").unwrap();
        fs::write(folder.join("relay.key"), name).unwrap();
        let mut unit = relay_unit(DNS);
        if name != "ragon-relay" {
            let later = ["SyslogIdentifier=", "EnvironmentFile=-/etc/dreamference/", "LogExtraFields=", "LogRateLimit"];
            let lines: Vec<String> = unit.replace("ragon-relay", name).lines().filter(|line| !later.iter().any(|start| line.starts_with(start))).map(String::from).collect();
            unit = lines.join("\n").replace("`ragon-admin", "`formername-admin").replace("the Ragon node", "the Formername node").replace("Description=Ragon ", "Description=Formername ") + "\n";
        }
        fs::write(self.root.join(format!("etc/systemd/system/{name}.service")), self.here(&unit)).unwrap();
        for state in ["active", "enabled"] {
            if runs {
                fs::write(self.root.join(state).join(name), "").unwrap();
            }
        }
    }

    /// What a move by hand leaves with this word in its state file.
    fn moved(&self, state: &str) {
        self.relay("ragon-relay", true);
        self.relay("formername-relay", false);
        fs::create_dir_all(self.root.join("var/lib/ragon-relay-move")).unwrap();
        fs::write(self.root.join("var/lib/ragon-relay-move/state"), format!("{state}\n")).unwrap();
    }

    fn files(&self) -> Vec<(PathBuf, Vec<u8>)> {
        let (mut folders, mut found) = (vec![self.root.clone()], Vec::new());
        while let Some(folder) = folders.pop() {
            for entry in fs::read_dir(folder).unwrap().flatten() {
                if entry.file_type().unwrap().is_dir() { folders.push(entry.path()) } else { found.push((entry.path(), fs::read(entry.path()).unwrap_or_default())) }
            }
        }
        found.sort();
        found
    }
}

#[cfg(target_os = "linux")]
impl Ssh for FormerBox {
    fn run(&mut self, argv: &[String], input: Option<&[u8]>, _timeout: Duration) -> RunOutput {
        let script = match argv.last().unwrap() {
            command if command == AS_ROOT => String::from_utf8(input.unwrap().to_vec()).unwrap(),
            command if command.starts_with("umask 077; mkdir ") => return ok(""),
            command => command.clone(),
        };
        let done = std::process::Command::new("/bin/bash").args(["-c", &self.here(&script)]).env_clear().env("PATH", self.root.join("bin")).output().unwrap();
        RunOutput {
            code: done.status.code().unwrap_or(-1),
            stdout: String::from_utf8_lossy(&done.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&done.stderr).into_owned(),
        }
    }
}

#[cfg(target_os = "linux")]
#[test]
fn a_box_that_was_not_moved_is_refused_and_unchanged() {
    type Situation = (fn(&FormerBox), &'static str);
    let situations: [Situation; 3] = [
        (|at| at.relay("formername-relay", true), "its former service, formername-relay.service"),
        (
            |at| {
                at.relay("formername-relay", true);
                at.relay("othername-relay", false);
            },
            "formername-relay.service othername-relay.service",
        ),
        (|at| at.moved("want-new"), "is not finished"),
    ];
    let ssh = Path::new("ssh");
    for (lay, sentence) in situations {
        for what in ["deploy", "update", "remove"] {
            let mut at = FormerBox::new();
            lay(&at);
            let before = at.files();
            let done = match what {
                "deploy" => deploy(ssh, "mybox", &files(), &mut at),
                "update" => update_relay(ssh, "mybox", DNS, b"C", b"K", &mut at),
                _ => remove(ssh, "mybox", &mut at),
            };
            let BoxError::Refused(why) = done.expect_err(what) else { panic!("{what}: told as a failed change") };
            assert!(why.contains(sentence) && why.contains("ask the administrator of the relay box"), "{what}: {why}");
            assert!(!why.contains("remote setup") && !why.contains("did not finish"), "{what}: {why}");
            assert!(at.files() == before, "{what}: {sentence}");
            let _ = fs::remove_dir_all(&at.scratch);
        }
    }
}

/// What the three changes of a box say, each on a box of its own that `lay` made; an Ok is "".
#[cfg(target_os = "linux")]
fn each_change(lay: fn(&FormerBox), held: bool) -> Vec<(&'static str, String, bool)> {
    let ssh = Path::new("ssh");
    ["deploy", "update", "remove"]
        .into_iter()
        .map(|what| {
            let mut at = FormerBox::new();
            lay(&at);
            let before = at.files();
            let lock = fs::File::open(at.root.join("etc/systemd/system")).unwrap();
            if held {
                lock.lock().unwrap();
            }
            let said = match what {
                "deploy" => deploy(ssh, "mybox", &files(), &mut at).map_err(|why| why.to_string()),
                "update" => update_relay(ssh, "mybox", DNS, b"C", b"K", &mut at).map_err(|why| why.to_string()),
                _ => remove(ssh, "mybox", &mut at).map_err(|why| why.to_string()),
            };
            let same = at.files() == before;
            let _ = fs::remove_dir_all(&at.scratch);
            (what, said.err().unwrap_or_default(), same)
        })
        .collect()
}

#[cfg(target_os = "linux")]
#[test]
fn a_former_service_that_is_off_counts_until_a_finished_move_says_so() {
    let put_back: fn(&FormerBox) = |at| {
        at.relay("formername-relay", false);
        fs::create_dir_all(at.root.join("var/lib/ragon-relay-move")).unwrap();
        fs::write(at.root.join("var/lib/ragon-relay-move/state"), "back\n").unwrap();
    };
    for lay in [|at: &FormerBox| at.relay("formername-relay", false), put_back] {
        for (what, said, same) in each_change(lay, false) {
            assert!(said.contains("its former service, formername-relay.service") && same, "{what}: {said}");
        }
    }
}

/// The way back needs the new relay's service, folder and keys as well as the old ones.
#[cfg(target_os = "linux")]
#[test]
fn after_a_finished_move_only_a_removal_is_refused() {
    for (what, said, same) in each_change(|at| at.moved("moved"), false) {
        if what == "remove" {
            assert!(said.contains("way back") && same, "{said}");
        } else {
            assert_eq!(said, "", "{what}");
        }
    }
}

#[cfg(target_os = "linux")]
#[test]
fn each_refusal_is_one_sentence_with_the_next_step() {
    let situations: [(fn(&FormerBox), bool, &str); 4] = [
        (|at| at.relay("formername-relay", true), false, "formername-relay.service"),
        (
            |at| {
                at.relay("formername-relay", true);
                at.relay("othername-relay", false);
            },
            false,
            "more than one",
        ),
        (|at| at.moved("want-new"), false, "not finished"),
        (|at| at.relay("ragon-relay", true), true, "at work"),
    ];
    for (lay, held, named) in situations {
        for (what, said, same) in each_change(lay, held) {
            let inner = [". ", "! ", "? ", "; ", "\n"].iter().any(|end| said.contains(end));
            assert!(said.ends_with('.') && !inner && same, "{what}: {said}");
            assert!(said.contains(named) && said.contains("ask the administrator of the relay box"), "{what}: {said}");
        }
    }
}

#[cfg(target_os = "linux")]
#[test]
fn a_finished_move_with_the_former_service_back_on_is_refused() {
    let expected = concat!(
        "The relay on the box was left as it is because it was moved but its former service ",
        "(formername-relay.service) is running or enabled at boot: ",
        "ask the administrator of the relay box to switch the former service off.",
    );
    let ssh = Path::new("ssh");
    let mut sentences = Vec::new();
    for state in ["active", "enabled"] {
        for what in ["deploy", "update"] {
            let mut at = FormerBox::new();
            at.moved("moved");
            fs::write(at.root.join(state).join("formername-relay"), "").unwrap();
            let before = at.files();
            let result = if what == "deploy" {
                deploy(ssh, "mybox", &files(), &mut at)
            } else {
                update_relay(ssh, "mybox", DNS, b"C", b"K", &mut at)
            };
            assert!(at.files() == before, "{what} changed the box with the former service {state}");
            let _ = fs::remove_dir_all(&at.scratch);
            sentences.push(result.unwrap_err().to_string());
        }
    }
    assert_eq!(sentences, [expected; 4]);
}

/// What the box's command answers, and what status is to know of each relay service.
#[cfg(target_os = "linux")]
#[test]
fn each_relay_service_of_the_box_is_told_with_its_state() {
    let old = "formername-relay.service";
    let cases: [(fn(&FormerBox), [&str; 2]); 2] =
        [(|at| at.relay("formername-relay", true), ["inactive", "active"]), (|at| at.moved("moved"), ["active", "inactive"])];
    for (lay, [new, former]) in cases {
        let mut at = FormerBox::new();
        lay(&at);
        let states = unit_states(Path::new("ssh"), "mybox", &mut at).expect("the box answered");
        let states: Vec<(String, String)> = states.into_iter().map(|(name, state)| (name.to_string(), state)).collect();
        let expected = [("haproxy", "active"), ("relay", new), (old, former)].map(|(name, state)| (name.to_string(), state.to_string()));
        assert_eq!(states, expected);
        let _ = fs::remove_dir_all(&at.scratch);
    }
    for answer in ["active\ninactive\nformername-relay.service\n", "active\n", "active\ninactive\na b c\n"] {
        let mut fake = FakeSsh { calls: Vec::new(), answers: vec![ok(answer)] };
        assert!(unit_states(Path::new("ssh"), "mybox", &mut fake).is_none(), "{answer}");
    }
}
