//! The rented box, deployed, updated and removed over SSH from a node without Python
//! (specs/DREAMFERENCE_RAGON_REMOTE_ACCESS.md §2, §3): the port of dreamference/remote/remote_box.py.
//!
//! The box is untrusted and does two jobs: NetBird's relay (with its embedded STUN) under its own
//! account, and haproxy passing 443 through by TLS server name to the reverse tunnel's loopback
//! listener. Everything on the box is done exactly as on Linux: the same staged files, the same
//! generated root scripts (byte for byte; tests/fixtures/box holds the Python's own output and the
//! tests compare), the same manifest that `remove` reads, the same marks printed last. Two steps,
//! through the user's own `ssh <name>` (their key and configuration; `ssh.exe` from Windows'
//! OpenSSH on Windows): the staged archive is copied into a fresh folder with a random name, then
//! one root script installs it.
//!
//! One thing cannot be done as on Linux: the relay binary. The Python pulls the relay image by its
//! pinned per-architecture digest with `docker` and copies `/go/bin/netbird-relay` out. A Windows
//! node has no Docker, so [`relay_binary`] reads the same image digest from the registry over
//! HTTPS (the manifest, checked against its digest; each layer, checked against its digest) and
//! takes the same file, checked against the same SHA-256 pin, which the box checks again before
//! it installs it.
//!
//! SSH goes through [`Ssh`] and the registry through [`Registry`], the seams the tests replace.

use std::fs;
use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};
use std::time::Duration;

use ragon_supervisor::json::{self, Value};
use sha2::{Digest, Sha256};

use crate::paths::RemoteDirs;
use crate::public_cert::{Drained, RunOutput};

/// Each upload stages in a new folder under this prefix with a random name: a fixed name in /tmp
/// would let another user on the box plant or swap what root installs.
pub const STAGE_PREFIX: &str = "/tmp/ragon-remote-stage-";
pub const RELAY_USER: &str = "ragon-relay";
pub const RELAY_UNIT: &str = "ragon-relay.service";
pub const BOX_RELAY_DIR: &str = "/opt/ragon-relay";
pub const RELAY_PORT: u16 = 33080;
pub const STUN_PORT: u16 = 3478;
/// What the box's scripts print last, so a script that stopped half-way is not taken for done.
pub const READY_MARK: &str = "ragon-box-ready";
pub const REMOVED_MARK: &str = "ragon-box-removed";
/// Runs the script on standard input as root, or through passwordless sudo.
pub const AS_ROOT: &str = r#"if [ "$(id -u)" -eq 0 ]; then exec bash -s; else exec sudo -n bash -s; fi"#;
/// The two units `unit_states` reports, in `systemctl is-active` order.
pub const BOX_UNITS: [&str; 2] = ["haproxy", "relay"];

/// The relay image, pinned per architecture by manifest digest, and its binary's SHA-256
/// (`RELAY_IMAGES`, `RELAY_BINARY_SHA256` of remote_settings.py).
pub const RELAY_REPOSITORY: &str = "netbirdio/relay";
pub const RELAY_BINARY_IN_IMAGE: &str = "/go/bin/netbird-relay";
pub const RELAY_PINS: [(&str, &str, &str); 2] = [
    (
        "amd64",
        "sha256:0ca78fc0d47d8534e3c23e679ba46d0d6dc95ac777a4ae3c3a56013799232fad",
        "8fbaf4085cb98db91e5538b443941c3b097b56441c7d150e8c92618bf3b62c92",
    ),
    (
        "arm64",
        "sha256:fc86b094604812d8c97e082aa25c2bd959b25265582b75691f687b63eadb52ea",
        "394997a910bb256d4f8f86f215a9ff086927fae6e69f8cdbdcf43d9e4382a3f7",
    ),
];
/// The registry the image names (Docker Hub) and its token service.
pub const REGISTRY: &str = "https://registry-1.docker.io";
pub const REGISTRY_TOKEN: &str = "https://auth.docker.io/token?service=registry.docker.io&scope=repository:netbirdio/relay:pull";
const MANIFEST_TYPES: &str = "application/vnd.oci.image.manifest.v1+json, application/vnd.docker.distribution.manifest.v2+json";

/// The box's architecture, as `uname -m` prints it, in the pins' words.
pub fn architecture(uname: &str) -> Option<&'static str> {
    match uname.trim() {
        "x86_64" | "amd64" => Some("amd64"),
        "aarch64" | "arm64" => Some("arm64"),
        _ => None,
    }
}

/// The image digest and binary SHA-256 for an architecture.
pub fn relay_pin(arch: &str) -> Option<(&'static str, &'static str)> {
    RELAY_PINS.iter().find(|(a, _, _)| *a == arch).map(|(_, digest, sha)| (*digest, *sha))
}

/// Quotes one word for a POSIX shell, as Python's `shlex.quote`.
pub fn shell_quote(word: &str) -> String {
    if !word.is_empty() && word.bytes().all(|b| b.is_ascii_alphanumeric() || b"@%+=:,./-_".contains(&b)) {
        return word.to_string();
    }
    format!("'{}'", word.replace('\'', r#"'"'"'"#))
}

/// haproxy's configuration: TCP only, the box's own server name to the tunnel, anything else refused.
pub fn haproxy_config(dns_name: &str) -> String {
    HAPROXY.replace("@DNS@", dns_name)
}

/// The relay's system unit. `relay_name` is the relay's own public name once it has a certificate
/// of its own (spec §15.5, `relay_name` in remote.json), else the box's name.
pub fn relay_unit(relay_name: &str) -> String {
    RELAY_UNIT_TEXT.replace("@RELAY_ADDRESS@", &format!("rels://{relay_name}:{RELAY_PORT}"))
}

/// The sshd drop-in: the tunnel account may only forward remotely.
pub fn sshd_drop_in() -> String {
    SSHD_DROP_IN.to_string()
}

/// A new staging folder name, 16 random bytes in hex.
pub fn stage_folder() -> Result<String, String> {
    use aws_lc_rs::rand::{SecureRandom, SystemRandom};
    let mut bytes = [0u8; 16];
    SystemRandom::new().fill(&mut bytes).map_err(|_| "no randomness for the staging folder".to_string())?;
    Ok(format!("{STAGE_PREFIX}{}", hex(&bytes)))
}

/// The command that receives the staged archive on standard input.
pub fn upload_command(folder: &str) -> String {
    let folder = shell_quote(folder);
    format!("umask 077; mkdir {folder} && cat > {folder}/stage.tgz")
}

/// The root script that installs the staged files (`install_script` of the Python).
pub fn install_script(arch: &str, packages: &str, folder: &str) -> Option<String> {
    let (_, sha) = relay_pin(arch)?;
    let install_haproxy = if packages == "apt" {
        "DEBIAN_FRONTEND=noninteractive apt-get update -q && DEBIAN_FRONTEND=noninteractive apt-get install -y -q haproxy"
    } else {
        "dnf install -y -q haproxy"
    };
    Some(
        INSTALL
            .replace("@FOLDER@", &shell_quote(folder))
            .replace("@RELAY_SHA@", sha)
            .replace("@INSTALL_HAPROXY@", install_haproxy)
            .replace("@ADOPT@", &adopt_former())
            .replace("@MOVE@", MOVE_FORMER),
    )
}

/// The root script behind [`update_relay`]: the relay's certificate, key and unit only.
pub fn update_relay_script(folder: &str) -> String {
    UPDATE_RELAY
        .replace("@FOLDER@", &shell_quote(folder))
        .replace("@ADOPT@", &adopt_former())
        .replace("@MOVE@", MOVE_FORMER)
}

fn adopt_former() -> String {
    format!("{FIND_FORMER}\n{ADOPT_FORMER}")
}

/// The root script that undoes [`install_script`] by its manifest.
pub fn remove_script() -> String {
    REMOVE.to_string()
}

/// The tunnel account's `authorized_keys` line: it may only listen on the box's loopback port.
pub fn authorized_line(public_key: &str) -> String {
    format!(
        r#"restrict,port-forwarding,permitlisten="127.0.0.1:{}",command="/usr/sbin/nologin" {public_key}"#,
        crate::tunnel::BOX_TUNNEL_PORT
    )
}

/// The staged archive: the files sorted by name, each 0600, as a gzip'd tar.
pub fn stage(files: &[(&str, Vec<u8>)]) -> Vec<u8> {
    let mut sorted: Vec<&(&str, Vec<u8>)> = files.iter().collect();
    sorted.sort_by(|a, b| a.0.cmp(b.0));
    let encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    let mut builder = tar::Builder::new(encoder);
    for (name, data) in sorted {
        let mut header = tar::Header::new_ustar();
        header.set_size(data.len() as u64);
        header.set_mode(0o600);
        header.set_mtime(0);
        header.set_cksum();
        builder.append_data(&mut header, name, data.as_slice()).expect("a tar entry in memory");
    }
    builder.into_inner().and_then(|gz| gz.finish()).expect("a tar archive in memory")
}

/// Runs `ssh` with a command line, standard input and a deadline.
pub trait Ssh {
    fn run(&mut self, argv: &[String], input: Option<&[u8]>, timeout: Duration) -> RunOutput;
}

/// The `ssh` command line to the box: the user's own client and configuration, never a prompt.
/// `--` ends ssh's options, so a destination can never be read as one (callers also refuse such a
/// destination first, [`ssh_destination_problem`]).
pub fn ssh_argv(ssh: &Path, destination: &str, command: &str) -> Vec<String> {
    vec![
        ssh.to_string_lossy().into_owned(),
        "-o".into(),
        "BatchMode=yes".into(),
        "-o".into(),
        "ConnectTimeout=20".into(),
        "--".into(),
        destination.into(),
        command.into(),
    ]
}

/// Why a destination cannot name the box, if it cannot (`RemoteAccess.ssh_destination_problem`):
/// empty, holding white space or starting with `-` it is no destination, and an address is refused
/// because remote access writes no address down (the user names the box by a `Host` alias).
pub fn ssh_destination_problem(destination: &str) -> Option<String> {
    if destination.is_empty() || destination.chars().any(char::is_whitespace) || destination.starts_with('-') {
        return Some(format!("{destination:?} is not an SSH destination."));
    }
    let host = destination.rsplit('@').next().unwrap_or_default().trim_matches(|c| c == '[' || c == ']');
    let host = host.split('%').next().unwrap_or_default();
    host.parse::<std::net::IpAddr>().is_ok().then(|| {
        format!(
            "{destination:?} is an address, and remote access writes no address down. Give the box a Host alias in ~/.ssh/config and name that."
        )
    })
}

/// A DNS host name of at most 253 characters whose labels are letters, digits and inner hyphens
/// (`DNS_LABEL` and `MAX_NAME` of remote_relay_certificate.py).
pub fn valid_dns_name(name: &str) -> bool {
    name.len() <= 253
        && name.split('.').all(|label| {
            let bytes = label.as_bytes();
            (1..=63).contains(&bytes.len())
                && bytes[0].is_ascii_alphanumeric()
                && bytes[bytes.len() - 1].is_ascii_alphanumeric()
                && bytes.iter().all(|b| b.is_ascii_alphanumeric() || *b == b'-')
        })
}

/// What `probe` reads from the box over the user's SSH.
pub const PROBE: &str = concat!(
    "printf 'arch=%s\\n' \"$(uname -m)\"; ",
    "if [ \"$(id -u)\" -eq 0 ] || sudo -n true 2>/dev/null; then echo root=yes; else echo root=no; fi; ",
    "if command -v apt-get >/dev/null; then echo packages=apt; elif command -v dnf >/dev/null; then echo ",
    "packages=dnf; else echo packages=; fi; ",
    "printf 'host_key=%s\\n' \"$(cat /etc/ssh/ssh_host_ed25519_key.pub 2>/dev/null)\""
);

/// The box's facts: `arch` (amd64, arm64 or empty), `root` (yes/no), `packages` (apt, dnf or
/// empty), `host_key` (its ed25519 public key line), or `error`.
pub fn probe(ssh: &Path, destination: &str, runner: &mut dyn Ssh) -> Vec<(String, String)> {
    if let Some(problem) = ssh_destination_problem(destination) {
        return vec![("error".into(), problem)];
    }
    let output = runner.run(&ssh_argv(ssh, destination, PROBE), None, Duration::from_secs(60));
    if output.code != 0 {
        let text = if output.stderr.trim().is_empty() { output.stdout.trim() } else { output.stderr.trim() };
        let error: String = text.chars().take(300).collect();
        let error = if error.is_empty() { format!("ssh exited {}", output.code) } else { error };
        return vec![("error".into(), error)];
    }
    parse_probe(&output.stdout)
}

/// [`probe`]'s parse of the script's output.
pub fn parse_probe(stdout: &str) -> Vec<(String, String)> {
    let mut facts: Vec<(String, String)> = Vec::new();
    for line in stdout.lines() {
        let (key, value) = line.split_once('=').unwrap_or((line, ""));
        let (key, value) = (key.trim().to_string(), value.trim().to_string());
        facts.retain(|(k, _)| *k != key);
        facts.push((key, value));
    }
    let arch = facts.iter().find(|(k, _)| k == "arch").and_then(|(_, v)| architecture(v)).unwrap_or("");
    facts.retain(|(k, _)| k != "arch");
    facts.push(("arch".into(), arch.into()));
    facts
}

/// What the box gets at setup.
pub struct BoxFiles<'a> {
    pub dns_name: &'a str,
    /// The relay's public name (remote.json `relay_name`), or the box's name.
    pub relay_name: &'a str,
    pub arch: &'a str,
    /// `apt` or `dnf`, from [`probe`].
    pub packages: &'a str,
    /// The relay's shared secret (NB_AUTH_SECRET), the same as the control plane's.
    pub secret: &'a str,
    pub relay_certificate: &'a [u8],
    pub relay_key: &'a [u8],
    pub tunnel_public_key: &'a str,
    pub relay_binary: &'a [u8],
}

/// The staged files of a deploy, as the Python's `deploy` stages them.
pub fn deploy_files(files: &BoxFiles<'_>) -> Vec<(&'static str, Vec<u8>)> {
    vec![
        ("netbird-relay", files.relay_binary.to_vec()),
        ("relay.crt", files.relay_certificate.to_vec()),
        ("relay.key", files.relay_key.to_vec()),
        ("relay.env", format!("NB_AUTH_SECRET={}\n", files.secret).into_bytes()),
        ("haproxy.cfg", haproxy_config(files.dns_name).into_bytes()),
        (RELAY_UNIT, relay_unit(files.relay_name).into_bytes()),
        ("authorized_keys", (authorized_line(files.tunnel_public_key) + "\n").into_bytes()),
        ("sshd-tunnel.conf", sshd_drop_in().into_bytes()),
    ]
}

fn tail_of(output: &RunOutput, chars: usize) -> String {
    let text = if output.stderr.trim().is_empty() { output.stdout.trim() } else { output.stderr.trim() };
    let count = text.chars().count();
    text.chars().skip(count.saturating_sub(chars)).collect()
}

fn copy_then_run(
    ssh: &Path,
    destination: &str,
    archive: &[u8],
    script: &str,
    mark: &str,
    runner: &mut dyn Ssh,
) -> Result<(), String> {
    if let Some(problem) = ssh_destination_problem(destination) {
        return Err(problem);
    }
    let folder = stage_folder()?;
    let copied = runner.run(&ssh_argv(ssh, destination, &upload_command(&folder)), Some(archive), Duration::from_secs(600));
    if copied.code != 0 {
        return Err(format!("Could not copy the files to {destination}: {}", tail_of(&copied, 300)));
    }
    let script = script.replace(PLACEHOLDER_FOLDER, &shell_quote(&folder));
    let done = runner.run(&ssh_argv(ssh, destination, AS_ROOT), Some(script.as_bytes()), Duration::from_secs(600));
    if done.code != 0 || !done.stdout.contains(mark) {
        return Err(format!("The box's script on {destination} did not finish:\n{}", tail_of(&done, 800)));
    }
    Ok(())
}

/// The folder in a script before the random one is known.
const PLACEHOLDER_FOLDER: &str = "@FOLDER@";

/// Deploys the box: the staged files, then the install script as root (`deploy` of the Python).
pub fn deploy(ssh: &Path, destination: &str, files: &BoxFiles<'_>, runner: &mut dyn Ssh) -> Result<(), String> {
    let script = install_script(files.arch, files.packages, PLACEHOLDER_FOLDER)
        .ok_or_else(|| format!("The relay is not pinned for {}.", files.arch))?;
    copy_then_run(ssh, destination, &stage(&deploy_files(files)), &script, READY_MARK, runner)
}

/// Replaces the relay's certificate, key and unit on the box and restarts the relay; nothing else
/// on the box is touched.
pub fn update_relay(
    ssh: &Path,
    destination: &str,
    relay_name: &str,
    certificate: &[u8],
    key: &[u8],
    runner: &mut dyn Ssh,
) -> Result<(), String> {
    let archive = stage(&[
        ("relay.crt", certificate.to_vec()),
        ("relay.key", key.to_vec()),
        (RELAY_UNIT, relay_unit(relay_name).into_bytes()),
    ]);
    copy_then_run(ssh, destination, &archive, &update_relay_script(PLACEHOLDER_FOLDER), READY_MARK, runner)
}

/// Removes everything the install made, by its manifest.
pub fn remove(ssh: &Path, destination: &str, runner: &mut dyn Ssh) -> Result<(), String> {
    if let Some(problem) = ssh_destination_problem(destination) {
        return Err(problem);
    }
    let done = runner.run(&ssh_argv(ssh, destination, AS_ROOT), Some(remove_script().as_bytes()), Duration::from_secs(600));
    if done.code != 0 || !done.stdout.contains(REMOVED_MARK) {
        return Err(format!("Removing from {destination} did not finish:\n{}", tail_of(&done, 600)));
    }
    Ok(())
}

/// `systemctl is-active` of haproxy and the relay on the box, or None.
pub fn unit_states(ssh: &Path, destination: &str, runner: &mut dyn Ssh) -> Option<Vec<(&'static str, String)>> {
    ssh_destination_problem(destination).is_none().then_some(())?;
    let output = runner.run(
        &ssh_argv(ssh, destination, &UNIT_STATES.replace("@FIND@", FIND_FORMER)),
        None,
        Duration::from_secs(60),
    );
    let words: Vec<&str> = output.stdout.split_whitespace().collect();
    let (haproxy, relay) = match words[..] {
        [haproxy, relay] => (haproxy, relay.to_string()),
        [haproxy, _, former, state] => {
            (haproxy, format!("{state} (old service {former}; `ragon node remote setup` moves it)"))
        }
        _ => return None,
    };
    Some(BOX_UNITS.into_iter().zip([haproxy.to_string(), relay]).collect())
}

/// The real [`Ssh`]: the program with the node's environment, standard input written then closed.
pub struct SystemSsh;

impl Ssh for SystemSsh {
    fn run(&mut self, argv: &[String], input: Option<&[u8]>, timeout: Duration) -> RunOutput {
        use std::io::Write;
        use std::process::{Command, Stdio};
        let Some((program, args)) = argv.split_first() else { return RunOutput { code: 127, ..Default::default() } };
        let mut child = match Command::new(program)
            .args(args)
            .stdin(if input.is_some() { Stdio::piped() } else { Stdio::null() })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
        {
            Ok(child) => child,
            Err(error) => return RunOutput { code: 127, stdout: String::new(), stderr: error.to_string() },
        };
        if let (Some(bytes), Some(mut stdin)) = (input, child.stdin.take()) {
            let bytes = bytes.to_vec();
            std::thread::spawn(move || {
                let _ = stdin.write_all(&bytes);
            });
        }
        let (out_reader, err_reader) = (Drained::start(child.stdout.take()), Drained::start(child.stderr.take()));
        let deadline = std::time::Instant::now() + timeout;
        let code = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status.code().unwrap_or(127),
                Ok(None) if std::time::Instant::now() < deadline => std::thread::sleep(Duration::from_millis(100)),
                _ => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return RunOutput { code: 127, stdout: String::new(), stderr: format!("{program} ran out of time") };
                }
            }
        };
        RunOutput { code, stdout: out_reader.finish(), stderr: err_reader.finish() }
    }
}

/// An HTTPS GET with an `Accept` header and an optional bearer token. The implementation (the
/// launcher's client) follows redirects and never forwards the token to another host: blobs are
/// served from a CDN.
pub trait Registry {
    fn get(&mut self, url: &str, accept: &str, bearer: Option<&str>) -> Result<Vec<u8>, String>;
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn sha256_hex(data: &[u8]) -> String {
    hex(&Sha256::digest(data))
}

/// Where the checked relay binary is kept on the node: `<state>/box/netbird-relay-<arch>`.
pub fn relay_cache(dirs: &RemoteDirs, arch: &str) -> PathBuf {
    dirs.state.join("box").join(format!("netbird-relay-{arch}"))
}

/// The relay binary for the box's architecture: the pinned image's file, checked against the pin.
/// A copy already kept with the pinned SHA-256 is used as it is.
pub fn relay_binary(dirs: &RemoteDirs, arch: &str, registry: &mut dyn Registry) -> Result<Vec<u8>, String> {
    let (digest, sha) = relay_pin(arch).ok_or_else(|| format!("The relay is not pinned for {arch}."))?;
    let cache = relay_cache(dirs, arch);
    if let Ok(data) = fs::read(&cache) {
        if sha256_hex(&data) == sha {
            return Ok(data);
        }
    }
    let data = pull_file(registry, RELAY_REPOSITORY, digest, RELAY_BINARY_IN_IMAGE)?;
    let found = sha256_hex(&data);
    if found != sha {
        return Err(format!("The relay binary's SHA-256 is {found}, not the pinned {sha}; nothing is installed."));
    }
    crate::ca::private_folder(&dirs.state, cache.parent().unwrap()).map_err(|e| e.to_string())?;
    fs::write(&cache, &data).map_err(|e| format!("Could not keep {}: {e}", cache.display()))?;
    Ok(data)
}

/// One file from an image, by manifest digest: every byte checked against the digests that name it.
pub fn pull_file(registry: &mut dyn Registry, repository: &str, digest: &str, path: &str) -> Result<Vec<u8>, String> {
    let token_answer = registry.get(REGISTRY_TOKEN, "application/json", None)?;
    let token = json::parse(&String::from_utf8_lossy(&token_answer))
        .ok()
        .and_then(|v| v.get("token").or_else(|| v.get("access_token")).and_then(Value::as_str).map(str::to_string))
        .ok_or_else(|| "The registry gave no pull token.".to_string())?;
    let manifest = registry.get(&format!("{REGISTRY}/v2/{repository}/manifests/{digest}"), MANIFEST_TYPES, Some(&token))?;
    check_digest(&manifest, digest, "manifest")?;
    let parsed = json::parse(&String::from_utf8_lossy(&manifest)).map_err(|_| "The image manifest is not JSON.".to_string())?;
    let layers = parsed
        .get("layers")
        .and_then(Value::as_array)
        .ok_or_else(|| "The pinned digest is not a single-platform image manifest.".to_string())?;
    let wanted = path.trim_start_matches('/');
    // The top layer that holds the file wins, as in the image's own file system.
    for layer in layers.iter().rev() {
        let layer_digest = layer.get("digest").and_then(Value::as_str).ok_or_else(|| "A layer has no digest.".to_string())?;
        let blob = registry.get(&format!("{REGISTRY}/v2/{repository}/blobs/{layer_digest}"), "*/*", Some(&token))?;
        check_digest(&blob, layer_digest, "layer")?;
        if let Some(data) = file_in_layer(&blob, wanted)? {
            return Ok(data);
        }
    }
    Err(format!("The image holds no {path}."))
}

fn check_digest(data: &[u8], digest: &str, what: &str) -> Result<(), String> {
    let expected = digest.strip_prefix("sha256:").ok_or_else(|| format!("The {what} digest {digest} is not SHA-256."))?;
    let found = sha256_hex(data);
    if found != expected {
        return Err(format!("The registry's {what} has SHA-256 {found}, not {expected}."));
    }
    Ok(())
}

fn file_in_layer(blob: &[u8], wanted: &str) -> Result<Option<Vec<u8>>, String> {
    let gzip = blob.starts_with(&[0x1f, 0x8b]);
    let reader: Box<dyn Read> =
        if gzip { Box::new(flate2::read::GzDecoder::new(Cursor::new(blob))) } else { Box::new(Cursor::new(blob)) };
    let mut archive = tar::Archive::new(reader);
    let entries = archive.entries().map_err(|e| format!("A layer is not a tar archive: {e}"))?;
    for entry in entries {
        let mut entry = entry.map_err(|e| format!("A layer is not a tar archive: {e}"))?;
        let name = entry.path().map(|p| p.to_string_lossy().trim_start_matches("./").to_string()).unwrap_or_default();
        if name == wanted && entry.header().entry_type().is_file() {
            let mut data = Vec::new();
            entry.read_to_end(&mut data).map_err(|e| format!("Could not read {wanted} from a layer: {e}"))?;
            return Ok(Some(data));
        }
    }
    Ok(None)
}

const HAPROXY: &str = "# Written by `ragon-admin remote setup` on the Ragon node (REMOTE_ACCESS §3).
# TCP only: TLS ends on the node; this box reads the server name and nothing else.
global
    log /dev/log local0
    maxconn 2000
    user haproxy
    group haproxy
defaults
    mode tcp
    log global
    option tcplog
    timeout connect 10s
    timeout client 1h
    timeout server 1h
frontend ragon_tls
    bind :443
    tcp-request inspect-delay 5s
    tcp-request content accept if { req.ssl_hello_type 1 }
    use_backend node if { req.ssl_sni -i @DNS@ }
    default_backend refuse
backend node
    server tunnel 127.0.0.1:8443
backend refuse
    tcp-request content reject
";

const RELAY_UNIT_TEXT: &str = "# Written by `ragon-admin remote setup` on the Ragon node (REMOTE_ACCESS §3).
[Unit]
Description=Ragon remote access: NetBird relay and STUN
After=network-online.target
Wants=network-online.target

[Service]
SyslogIdentifier=ragon-relay
EnvironmentFile=-/etc/dreamference/log.env
LogExtraFields=RAGON_COMPONENT=relay
LogRateLimitIntervalSec=30s
LogRateLimitBurst=20000
User=ragon-relay
EnvironmentFile=/opt/ragon-relay/relay.env
ExecStart=/opt/ragon-relay/netbird-relay --listen-address :33080 --exposed-address @RELAY_ADDRESS@ --tls-cert-file /opt/ragon-relay/relay.crt --tls-key-file /opt/ragon-relay/relay.key --enable-stun --stun-ports 3478 --health-listen-address 127.0.0.1:9000
Restart=always
RestartSec=5
NoNewPrivileges=yes
ProtectSystem=strict
ProtectHome=yes
PrivateTmp=yes

[Install]
WantedBy=multi-user.target
";

const SSHD_DROP_IN: &str = "# Written by `ragon-admin remote setup` on the Ragon node (REMOTE_ACCESS §3).
Match User ragon-tunnel
    AllowTcpForwarding remote
    GatewayPorts no
    PermitTTY no
    X11Forwarding no
    AllowAgentForwarding no
    PermitTunnel no
";

const INSTALL: &str = r#"set -eu
stage=$(mktemp -d)
tar -xzf @FOLDER@/stage.tgz -C "$stage" && rm -rf @FOLDER@
echo '@RELAY_SHA@  '"$stage"/netbird-relay | sha256sum -c --quiet -
@ADOPT@
install -d -m 0755 /opt/ragon-relay
manifest=/opt/ragon-relay/MANIFEST
ours=$(grep -x 'haproxy=installed' "$manifest" 2>/dev/null || true); : > "$manifest"
if [ -n "$ours" ] && command -v haproxy >/dev/null; then echo 'haproxy=installed' >> "$manifest"
elif command -v haproxy >/dev/null; then echo 'haproxy=present' >> "$manifest"; else
  @INSTALL_HAPROXY@
  echo 'haproxy=installed' >> "$manifest"
fi
[ -f /etc/haproxy/haproxy.cfg.ragon-orig ] || cp /etc/haproxy/haproxy.cfg /etc/haproxy/haproxy.cfg.ragon-orig 2>/dev/null || true
install -m 0644 "$stage"/haproxy.cfg /etc/haproxy/haproxy.cfg
haproxy -c -q -f /etc/haproxy/haproxy.cfg
id -u ragon-relay >/dev/null 2>&1 || useradd --system --no-create-home --shell /usr/sbin/nologin ragon-relay
install -m 0755 "$stage"/netbird-relay /opt/ragon-relay/netbird-relay
install -m 0644 -o ragon-relay "$stage"/relay.crt /opt/ragon-relay/relay.crt
install -m 0600 -o ragon-relay "$stage"/relay.key /opt/ragon-relay/relay.key
install -m 0600 -o root "$stage"/relay.env /opt/ragon-relay/relay.env
install -m 0644 "$stage"/ragon-relay.service /etc/systemd/system/ragon-relay.service
id -u ragon-tunnel >/dev/null 2>&1 || useradd --system --create-home --home-dir /var/lib/ragon-tunnel --shell /usr/sbin/nologin ragon-tunnel
install -d -m 0700 -o ragon-tunnel /var/lib/ragon-tunnel/.ssh
install -m 0600 -o ragon-tunnel "$stage"/authorized_keys /var/lib/ragon-tunnel/.ssh/authorized_keys
global_before=$(sshd -T -C user=root,host=localhost,addr=127.0.0.1 2>/dev/null | sort)
install -m 0644 "$stage"/sshd-tunnel.conf /etc/ssh/sshd_config.d/ragon-tunnel.conf
sshd -t
global_after=$(sshd -T -C user=root,host=localhost,addr=127.0.0.1 2>/dev/null | sort)
if [ "$global_before" != "$global_after" ]; then rm -f /etc/ssh/sshd_config.d/ragon-tunnel.conf; echo 'the sshd drop-in changed settings beyond the tunnel account; undone' >&2; exit 1; fi
systemctl reload ssh 2>/dev/null || systemctl reload sshd
systemctl daemon-reload
@MOVE@
systemctl enable --now ragon-relay.service
systemctl restart ragon-relay.service
systemctl enable haproxy
systemctl restart haproxy
if command -v ufw >/dev/null && ufw status | grep -q '^Status: active'; then
  ufw allow 443/tcp >/dev/null
  ufw allow 33080/tcp >/dev/null
  ufw allow 33080/udp >/dev/null
  ufw allow 3478/udp >/dev/null
  echo 'firewall=ufw' >> "$manifest"
elif command -v firewall-cmd >/dev/null && firewall-cmd --state >/dev/null 2>&1; then
  firewall-cmd --quiet --permanent --add-port=443/tcp
  firewall-cmd --quiet --permanent --add-port=33080/tcp
  firewall-cmd --quiet --permanent --add-port=33080/udp
  firewall-cmd --quiet --permanent --add-port=3478/udp
  firewall-cmd --quiet --reload
  echo 'firewall=firewalld' >> "$manifest"
fi
rm -rf "$stage"
echo ragon-box-ready
"#;

/// The relay service of a box set up before the product's rename, found by what it runs: the
/// pinned relay on the relay's port from a folder of /opt with this setup's MANIFEST beside it, so
/// a relay the box's owner installed is never taken for it. Leaves `former` (the unit) and
/// `former_folder`, or an empty `former`. The Python has the same texts
/// (`dreamference/remote/remote_former_relay.py`).
const FIND_FORMER: &str = r#"former=
for unit in /etc/systemd/system/*.service; do
  folder=$(sed -n 's|^ExecStart=\(/opt/[a-z-]*\)/netbird-relay --listen-address :33080 .*|\1|p' "$unit" | head -n 1)
  if [ -n "$folder" ] && [ "$folder" != /opt/ragon-relay ] && [ -f "$folder"/MANIFEST ]; then
    former=${unit##*/} former_folder=$folder
  fi
done"#;

/// Before anything is installed: the relay, its secret and the record of what the first setup
/// installed come along, each only where the relay's folder has none yet.
const ADOPT_FORMER: &str = r#"if [ -n "$former" ]; then
  install -d -m 0755 /opt/ragon-relay
  id -u ragon-relay >/dev/null 2>&1 || useradd --system --no-create-home --shell /usr/sbin/nologin ragon-relay
  for file in netbird-relay relay.env MANIFEST; do
    if [ ! -f /opt/ragon-relay/"$file" ]; then
      cp -p "$former_folder/$file" /opt/ragon-relay/"$file".part
      mv /opt/ragon-relay/"$file".part /opt/ragon-relay/"$file"
    fi
  done
fi"#;

/// With the new files in place. Both services want one port, so the former one stops first; it
/// runs again when the new one does not start, and its files go only once the new one runs.
const MOVE_FORMER: &str = r#"if [ -n "$former" ]; then
  systemctl enable ragon-relay.service
  systemctl stop "$former"
  systemctl restart ragon-relay.service || true
  sleep 3
  if ! systemctl is-active --quiet ragon-relay.service; then
    systemctl disable --now ragon-relay.service
    systemctl start "$former"
    echo "ragon-relay.service did not start; $former runs again" >&2
    exit 1
  fi
  systemctl disable "$former"
  rm -f "/etc/systemd/system/${former:?}"
  for file in netbird-relay relay.crt relay.key relay.env MANIFEST; do rm -f "${former_folder:?}/$file"; done
  rmdir "$former_folder" 2>/dev/null || true
  if [ "${former_folder##*/}" = "${former%.service}" ]; then userdel "${former%.service}" 2>/dev/null || true; fi
  systemctl daemon-reload
fi"#;

/// The two states, and with a relay that does not run the former service and its state.
const UNIT_STATES: &str = r#"systemctl is-active haproxy ragon-relay.service
if ! systemctl is-active --quiet ragon-relay.service; then
@FIND@
if [ -n "$former" ]; then echo "$former $(systemctl is-active "$former")"; fi
fi"#;

const UPDATE_RELAY: &str = r#"set -eu
stage=$(mktemp -d)
tar -xzf @FOLDER@/stage.tgz -C "$stage" && rm -rf @FOLDER@
@ADOPT@
install -m 0644 -o ragon-relay "$stage"/relay.crt /opt/ragon-relay/relay.crt
install -m 0600 -o ragon-relay "$stage"/relay.key /opt/ragon-relay/relay.key
install -m 0644 "$stage"/ragon-relay.service /etc/systemd/system/ragon-relay.service
systemctl daemon-reload
@MOVE@
systemctl restart ragon-relay.service
sleep 3
systemctl is-active --quiet ragon-relay.service
rm -rf "$stage"
echo ragon-box-ready
"#;

const REMOVE: &str = r#"set -u
failed=0
manifest=/opt/ragon-relay/MANIFEST
has() { grep -qx "$1" "$manifest" 2>/dev/null; }
systemctl disable --now ragon-relay.service 2>/dev/null
rm -f /etc/systemd/system/ragon-relay.service
systemctl daemon-reload
if [ -f /etc/haproxy/haproxy.cfg.ragon-orig ]; then mv -f /etc/haproxy/haproxy.cfg.ragon-orig /etc/haproxy/haproxy.cfg || failed=1; fi
if has haproxy=installed; then
  systemctl disable --now haproxy 2>/dev/null
  if command -v apt-get >/dev/null; then DEBIAN_FRONTEND=noninteractive apt-get purge -y -q haproxy >/dev/null || failed=1; else dnf remove -y -q haproxy >/dev/null || failed=1; fi
else systemctl restart haproxy 2>/dev/null; fi
if has firewall=ufw; then
  ufw delete allow 443/tcp >/dev/null 2>&1
  ufw delete allow 33080/tcp >/dev/null 2>&1
  ufw delete allow 33080/udp >/dev/null 2>&1
  ufw delete allow 3478/udp >/dev/null 2>&1
elif has firewall=firewalld; then
  firewall-cmd --quiet --permanent --remove-port=443/tcp
  firewall-cmd --quiet --permanent --remove-port=33080/tcp
  firewall-cmd --quiet --permanent --remove-port=33080/udp
  firewall-cmd --quiet --permanent --remove-port=3478/udp
  firewall-cmd --quiet --reload
fi
rm -f /etc/ssh/sshd_config.d/ragon-tunnel.conf
sshd -t && { systemctl reload ssh 2>/dev/null || systemctl reload sshd; } || failed=1
pkill -u ragon-tunnel 2>/dev/null; userdel -r ragon-tunnel 2>/dev/null
userdel ragon-relay 2>/dev/null
if [ "$failed" -ne 0 ]; then
  echo 'the box is not clean yet; run the removal again' >&2
  find /opt/ragon-relay -mindepth 1 ! -name MANIFEST -exec rm -rf {} +
  exit 1
fi
rm -rf /opt/ragon-relay
echo ragon-box-removed
"#;

#[cfg(test)]
#[path = "box_deploy_tests.rs"]
mod tests;
