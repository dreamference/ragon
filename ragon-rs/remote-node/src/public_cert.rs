//! The control plane's public certificate (specs/DREAMFERENCE_RAGON_REMOTE_ACCESS.md §15), in Rust:
//! the port of dreamference/remote/remote_public_certificate.py for a node without Python.
//!
//! Android's NetBird app trusts only the system store, so the box's public name gets a Let's
//! Encrypt certificate for the control plane alone (the owner's decision). It is issued and renewed
//! on the node by lego (pinned by release and SHA-256), with a DNS-01 challenge in the owner's
//! Cloudflare zone: the key never leaves the node, and the box keeps passing TLS through by server
//! name, unopened. A CAA record on the box's name lets only this node's ACME account issue for it,
//! and only by DNS-01: the box, which answers for the name on 443, could otherwise prove control of
//! it to any public CA.
//!
//! Kept as the Linux design: lego 5.5.2 (the Windows zip pinned from the release's checksums
//! file, beside the Linux archives the Python pins), `--key-type EC256`, account id `ragon-node`,
//! `--renew-days 30`, the files under `<state>/acme` (`acme-staging` for a test), the CAA set
//! (`issue "letsencrypt.org; validationmethods=dns-01; accounturi=<url>"` per account and
//! `issuewild ";"`), the copy into the control plane's `tls.crt`/`tls.key`, the restart and the
//! wait for the new certificate to be served. Only the renewal moves: a daily Task Scheduler task
//! on Windows instead of the systemd timer ([`crate::public_cert_task`]).
//!
//! The outside world goes through four seams the caller supplies, so the tests use recorded
//! answers and nothing here ever reaches lego's servers, Cloudflare or a CA: [`Fetch`] (the
//! download), [`Run`] (lego), [`Cloudflare`] (its API, holding the token) and [`ControlPlane`]
//! (restart and the served certificate). [`SystemRun`] is the real [`Run`]; the launcher supplies
//! the HTTPS ones.

use std::fs;
use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant, SystemTime};

use ragon_supervisor::json::{self, Value};
use sha2::{Digest, Sha256};
use x509_parser::prelude::{FromDer, X509Certificate};

use crate::ca::{pem_der, private_folder, replace, write_private};
use crate::paths::RemoteDirs;

/// lego, the ACME client, by release (`LEGO_VERSION` of remote_settings.py).
pub const LEGO_VERSION: &str = "5.5.2";
/// Let's Encrypt's directories.
pub const ACME_PRODUCTION: &str = "https://acme-v02.api.letsencrypt.org/directory";
pub const ACME_STAGING: &str = "https://acme-staging-v02.api.letsencrypt.org/directory";
/// The node's ACME account and key type.
pub const ACCOUNT_ID: &str = "ragon-node";
pub const KEY_TYPE: &str = "EC256";
/// Renewed when fewer days remain (or earlier when the CA's renewal information asks).
pub const PUBLIC_RENEW_DAYS: u32 = 30;
/// The only CA the CAA record names.
pub const CAA_ISSUER: &str = "letsencrypt.org";
/// How long lego may run, and how long the control plane may take to serve the new certificate.
pub const LEGO_TIMEOUT: Duration = Duration::from_secs(600);
pub const RELOAD_WAIT: Duration = Duration::from_secs(90);
pub const RELOAD_POLL: Duration = Duration::from_secs(2);
/// A lego output line holding this word is never shown.
const SECRET_WORD: &str = "token";
const PEM_END: &str = "-----END CERTIFICATE-----";

/// One pinned lego release archive.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LegoArchive {
    pub os: &'static str,
    pub arch: &'static str,
    pub sha256: &'static str,
    /// The binary's name inside the archive.
    pub member: &'static str,
    /// `zip` (Windows) or `tar.gz`.
    pub zip: bool,
}

/// The pins, from lego_5.5.2_checksums.txt (the Linux ones are remote_settings.py's).
pub const LEGO_ARCHIVES: [LegoArchive; 4] = [
    LegoArchive {
        os: "windows",
        arch: "amd64",
        sha256: "fc544130a2716329cad73a47b674e3aeea019c4753c3963d259bd45d946bbd34",
        member: "lego.exe",
        zip: true,
    },
    LegoArchive {
        os: "windows",
        arch: "arm64",
        sha256: "0eec94ec6834db18d537646a2c2a72fa9dc1e503f65e59ab574caae358a31982",
        member: "lego.exe",
        zip: true,
    },
    LegoArchive {
        os: "linux",
        arch: "amd64",
        sha256: "2a35505089e7772c92e1e9ac144df91151ef2eca8568630db0ff91fca06d9bef",
        member: "lego",
        zip: false,
    },
    LegoArchive {
        os: "linux",
        arch: "arm64",
        sha256: "15b14ec2ab14fde69cc8396eb0204c5ce4327e31a486953225a6059b26db3e8c",
        member: "lego",
        zip: false,
    },
];

impl LegoArchive {
    /// The pin for a platform (`std::env::consts` names: `windows`/`linux`, `x86_64`/`aarch64`).
    pub fn for_platform(os: &str, arch: &str) -> Option<LegoArchive> {
        let arch = match arch {
            "x86_64" | "amd64" => "amd64",
            "aarch64" | "arm64" => "arm64",
            _ => return None,
        };
        LEGO_ARCHIVES.iter().copied().find(|pin| pin.os == os && pin.arch == arch)
    }

    /// The release asset's address.
    pub fn url(&self) -> String {
        let extension = if self.zip { "zip" } else { "tar.gz" };
        format!(
            "https://github.com/go-acme/lego/releases/download/v{LEGO_VERSION}/lego_v{LEGO_VERSION}_{}_{}.{extension}",
            self.os, self.arch
        )
    }
}

/// Downloads a URL (the launcher's HTTPS client).
pub trait Fetch {
    fn fetch(&mut self, url: &str) -> Result<Vec<u8>, String>;
}

/// What a program returned. `code` is 127 when it could not start or ran out of time.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RunOutput {
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
}

/// Runs a program with exactly the environment given (lego).
pub trait Run {
    fn run(&mut self, argv: &[String], env: &[(String, String)], timeout: Duration) -> RunOutput;
}

/// Cloudflare's API v4: `call("GET", "/zones?name=…", None)`. The implementation holds the token
/// and sends it as a bearer; it returns the HTTP status (0 when nothing answered) and the body.
pub trait Cloudflare {
    fn call(&mut self, method: &str, path: &str, body: Option<&str>) -> (u16, String);
}

/// The running control plane (the `netbird-server` sidecar).
pub trait ControlPlane {
    fn running(&mut self) -> bool;
    /// Restarts it (`ragon server sidecar stop|start netbird-server`).
    fn restart(&mut self) -> bool;
    /// The certificate it serves on loopback for `server_name`, DER, unverified.
    fn served_der(&mut self, server_name: &str) -> Option<Vec<u8>>;
}

/// The real [`Run`]: the program with a clean environment and a deadline.
pub struct SystemRun;

impl Run for SystemRun {
    fn run(&mut self, argv: &[String], env: &[(String, String)], timeout: Duration) -> RunOutput {
        let Some((program, args)) = argv.split_first() else { return RunOutput { code: 127, ..Default::default() } };
        let mut command = Command::new(program);
        command.args(args).env_clear().envs(env.iter().map(|(k, v)| (k, v)));
        command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
        let mut child = match command.spawn() {
            Ok(child) => child,
            Err(error) => return RunOutput { code: 127, stdout: String::new(), stderr: error.to_string() },
        };
        let (out_reader, err_reader) = (Drained::start(child.stdout.take()), Drained::start(child.stderr.take()));
        let deadline = Instant::now() + timeout;
        let code = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status.code().unwrap_or(127),
                Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(100)),
                _ => {
                    let _ = child.kill();
                    let _ = child.wait();
                    // A process it left behind may hold the pipes open: the readers are not waited for.
                    return RunOutput { code: 127, stdout: String::new(), stderr: format!("{program} ran out of time") };
                }
            }
        };
        RunOutput {
            code,
            stdout: out_reader.finish(),
            stderr: err_reader.finish(),
        }
    }
}

/// How long a program's output is waited for after it has exited: a process it left behind (an ssh
/// master kept by `ControlPersist`) may hold the pipes open for good.
const OUTPUT_GRACE: Duration = Duration::from_secs(2);

/// A program's output being read on a thread; `finish` never waits longer than [`OUTPUT_GRACE`].
pub(crate) struct Drained {
    bytes: std::sync::Arc<std::sync::Mutex<Vec<u8>>>,
    done: std::sync::mpsc::Receiver<()>,
}

impl Drained {
    pub(crate) fn start(stream: Option<impl Read + Send + 'static>) -> Drained {
        let bytes = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let (sent, done) = std::sync::mpsc::channel();
        let shared = bytes.clone();
        std::thread::spawn(move || {
            if let Some(mut stream) = stream {
                let mut chunk = [0u8; 8192];
                while let Ok(n) = stream.read(&mut chunk) {
                    if n == 0 {
                        break;
                    }
                    shared.lock().unwrap_or_else(|p| p.into_inner()).extend_from_slice(&chunk[..n]);
                }
            }
            let _ = sent.send(());
        });
        Drained { bytes, done }
    }

    pub(crate) fn finish(self) -> String {
        let _ = self.done.recv_timeout(OUTPUT_GRACE);
        let bytes = self.bytes.lock().unwrap_or_else(|p| p.into_inner());
        String::from_utf8_lossy(&bytes).into_owned()
    }
}

/// lego's folder: `<state>/acme`, or `<state>/acme-staging` for a test against the staging CA.
pub fn folder(dirs: &RemoteDirs, staging: bool) -> PathBuf {
    dirs.state.join(if staging { "acme-staging" } else { "acme" })
}

/// The certificate (with its chain) and key lego keeps for a name.
pub fn files(dirs: &RemoteDirs, dns_name: &str, staging: bool) -> (PathBuf, PathBuf) {
    let base = folder(dirs, staging).join("certificates");
    (base.join(format!("{dns_name}.crt")), base.join(format!("{dns_name}.key")))
}

/// The files the control plane serves.
pub fn served_files(dirs: &RemoteDirs) -> (PathBuf, PathBuf) {
    (dirs.server_certificate(), dirs.server_key())
}

/// The Cloudflare API token file (DNS edit on the zone; the owner's, never printed). On Linux and
/// macOS `~/.config/dreamference/cloudflare-token`, as the Python; on Windows `cloudflare-token`
/// in the remote state folder, which the installer closes to ordinary users (I2), because the
/// service account has no home folder.
pub fn token_file(dirs: &RemoteDirs, windows: bool) -> PathBuf {
    if windows {
        return dirs.state.join("cloudflare-token");
    }
    dirs.state.parent().map(Path::to_path_buf).unwrap_or_else(|| dirs.state.clone()).join("cloudflare-token")
}

/// The token, or why there is none. On Unix a file others may read is refused, as in the Python.
pub fn token(path: &Path) -> Result<String, String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(path).map_err(|_| format!("No Cloudflare token in {}.", path.display()))?.permissions().mode();
        if mode & 0o077 != 0 {
            return Err(format!("{} may be read by others: chmod 600 {}", path.display(), path.display()));
        }
    }
    let text = fs::read_to_string(path).map_err(|_| format!("No Cloudflare token in {}.", path.display()))?;
    let text = text.trim();
    if text.is_empty() { Err(format!("No Cloudflare token in {}.", path.display())) } else { Ok(text.to_string()) }
}

/// The SHA-256 fingerprint (lower-case hex) of a certificate: the first of a PEM chain, or DER.
pub fn fingerprint(pem_or_der: &[u8]) -> Option<String> {
    let der = if pem_or_der.starts_with(b"-----") || std::str::from_utf8(pem_or_der).is_ok_and(|t| t.contains(PEM_END)) {
        pem_der(pem_or_der, "CERTIFICATE")?
    } else {
        pem_or_der.to_vec()
    };
    Some(hex(&Sha256::digest(&der)))
}

/// [`fingerprint`] of a file.
pub fn fingerprint_file(path: &Path) -> Option<String> {
    fingerprint(&fs::read(path).ok()?)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Who issued a certificate file (its issuer's organisation and common name) and how many whole
/// days it has left.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Described {
    pub issuer: String,
    pub days: i64,
}

pub fn describe(certificate: &Path, now: SystemTime) -> Option<Described> {
    let der = pem_der(&fs::read(certificate).ok()?, "CERTIFICATE")?;
    let (_, parsed) = X509Certificate::from_der(&der).ok()?;
    let issuer = parsed.issuer();
    let parts: Vec<&str> = issuer
        .iter_organization()
        .chain(issuer.iter_common_name())
        .filter_map(|attribute| attribute.as_str().ok())
        .collect();
    let now = now.duration_since(SystemTime::UNIX_EPOCH).ok()?.as_secs() as i64;
    let left = parsed.validity().not_after.timestamp() - now;
    Some(Described {
        issuer: if parts.is_empty() { "unknown".into() } else { parts.join(" ") },
        days: left.div_euclid(86_400),
    })
}

/// The pinned lego binary under `<state>/acme/bin`, downloaded, checked and unpacked once.
pub fn lego(dirs: &RemoteDirs, pin: &LegoArchive, fetch: &mut dyn Fetch) -> Result<PathBuf, String> {
    let name = if pin.zip { format!("lego-{LEGO_VERSION}.exe") } else { format!("lego-{LEGO_VERSION}") };
    let target = folder(dirs, false).join("bin").join(name);
    if target.is_file() {
        return Ok(target);
    }
    let url = pin.url();
    let data = fetch.fetch(&url).map_err(|why| format!("Could not download {url}: {why}"))?;
    let digest = hex(&Sha256::digest(&data));
    if digest != pin.sha256 {
        return Err(format!("{url} has SHA-256 {digest}, not the pinned {}.", pin.sha256));
    }
    let binary = unpack(&data, pin).ok_or_else(|| format!("{url} holds no `{}` binary.", pin.member))?;
    for dir in [dirs.state.clone(), folder(dirs, false), folder(dirs, false).join("bin")] {
        private_folder(&dirs.state, &dir).map_err(|e| e.to_string())?;
    }
    let partial = target.with_extension("part");
    fs::write(&partial, &binary).map_err(|e| format!("Could not write {}: {e}", partial.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&partial, fs::Permissions::from_mode(0o700)).map_err(|e| e.to_string())?;
    }
    fs::rename(&partial, &target).map_err(|e| format!("Could not write {}: {e}", target.display()))?;
    Ok(target)
}

/// The archive's top-level binary, or None.
pub fn unpack(data: &[u8], pin: &LegoArchive) -> Option<Vec<u8>> {
    let mut binary = Vec::new();
    if pin.zip {
        let mut archive = zip::ZipArchive::new(Cursor::new(data)).ok()?;
        let mut member = archive.by_name(pin.member).ok()?;
        if !member.is_file() {
            return None;
        }
        member.read_to_end(&mut binary).ok()?;
    } else {
        let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(data));
        let mut member = archive
            .entries()
            .ok()?
            .filter_map(Result::ok)
            .find(|entry| entry.header().entry_type().is_file() && entry.path().is_ok_and(|p| p == Path::new(pin.member)))?;
        member.read_to_end(&mut binary).ok()?;
    }
    (!binary.is_empty()).then_some(binary)
}

/// lego's environment: the node's own without any `CF_`, `CLOUDFLARE_` or `LEGO_` variable, plus
/// the token file (never the token itself) and plain-text logs.
pub fn lego_env(base: impl IntoIterator<Item = (String, String)>, token_file: &Path) -> Vec<(String, String)> {
    let mut env: Vec<(String, String)> = base
        .into_iter()
        .filter(|(key, _)| !["CF_", "CLOUDFLARE_", "LEGO_"].iter().any(|prefix| key.to_ascii_uppercase().starts_with(prefix)))
        .collect();
    env.push(("CF_DNS_API_TOKEN_FILE".into(), token_file.to_string_lossy().into_owned()));
    env.push(("LEGO_LOG_FORMAT".into(), "text".into()));
    env
}

/// lego's command line for `command` (`accounts register`, `run …`).
pub fn lego_argv(binary: &Path, command: &[&str], dirs: &RemoteDirs, staging: bool, account_id: &str) -> Vec<String> {
    let mut argv = vec![binary.to_string_lossy().into_owned()];
    argv.extend(command.iter().map(|part| part.to_string()));
    for part in [
        "--accept-tos",
        "--server",
        if staging { ACME_STAGING } else { ACME_PRODUCTION },
        "--path",
        &folder(dirs, staging).to_string_lossy(),
        "--account-id",
        account_id,
        "--key-type",
        KEY_TYPE,
    ] {
        argv.push(part.to_string());
    }
    argv
}

/// The ACME account's URL from lego's `accounts/<host>/<id>/account.json`: None when there is no
/// account, Err when the record is there and cannot be used (a new account would lose the old one).
pub fn account_url(dirs: &RemoteDirs, staging: bool, account_id: &str) -> Result<Option<String>, String> {
    let directory = if staging { ACME_STAGING } else { ACME_PRODUCTION };
    let host = directory.trim_start_matches("https://").split('/').next().unwrap_or_default();
    let path = folder(dirs, staging).join("accounts").join(host).join(account_id).join("account.json");
    let Some(record) = crate::record_fault::object(&path)? else {
        return Ok(None);
    };
    let url = record.get("registration").and_then(|r| r.get("accountURL")).and_then(Value::as_str);
    match url.filter(|url| url.starts_with("https://")) {
        Some(url) => Ok(Some(url.to_string())),
        None => Err(format!("{} names no ACME account", path.display())),
    }
}

/// lego's last three output lines, without any line that names a token.
pub fn tail(output: &RunOutput) -> String {
    let text = if output.stderr.trim().is_empty() { &output.stdout } else { &output.stderr };
    let lines: Vec<&str> = text.trim().lines().collect();
    let start = lines.len().saturating_sub(3);
    let kept: Vec<&str> = lines[start..].iter().copied().filter(|line| !line.to_ascii_lowercase().contains(SECRET_WORD)).collect();
    kept.join(" | ").chars().take(600).collect()
}

/// Registers the ACME account once; its URL.
pub fn register(dirs: &RemoteDirs, binary: &Path, staging: bool, account_id: &str, env: &[(String, String)], run: &mut dyn Run) -> Result<String, String> {
    if let Some(url) = account_url(dirs, staging, account_id)? {
        return Ok(url);
    }
    let output = run.run(&lego_argv(binary, &["accounts", "register"], dirs, staging, account_id), env, LEGO_TIMEOUT);
    if output.code != 0 {
        return Err(format!("lego could not register the ACME account: {}", tail(&output)));
    }
    account_url(dirs, staging, account_id)?.ok_or_else(|| "lego registered no ACME account.".to_string())
}

/// Everything [`obtain`] needs from outside.
pub struct Seams<'a> {
    pub fetch: &'a mut dyn Fetch,
    pub run: &'a mut dyn Run,
    pub cloudflare: &'a mut dyn Cloudflare,
}

/// Gets (or renews, when due) the public certificate for the box's name: the token, lego, the
/// account, the CAA record, then `lego run` by DNS-01.
pub fn obtain(
    dirs: &RemoteDirs,
    dns_name: &str,
    staging: bool,
    pin: &LegoArchive,
    token_path: &Path,
    base_env: impl IntoIterator<Item = (String, String)>,
    seams: Seams<'_>,
) -> Result<(), String> {
    token(token_path)?;
    let binary = lego(dirs, pin, seams.fetch)?;
    let env = lego_env(base_env, token_path);
    // Both accounts before lego registers one or the CAA set changes.
    for staging in [false, true] {
        account_url(dirs, staging, ACCOUNT_ID)?;
    }
    register(dirs, &binary, staging, ACCOUNT_ID, &env, seams.run)?;
    let accounts: Vec<String> = [account_url(dirs, false, ACCOUNT_ID)?, account_url(dirs, true, ACCOUNT_ID)?].into_iter().flatten().collect();
    ensure_caa(dns_name, &accounts, seams.cloudflare)?;
    let renew_days = PUBLIC_RENEW_DAYS.to_string();
    let command = ["run", "--dns", "cloudflare", "--domains", dns_name, "--renew-days", &renew_days, "--no-random-sleep"];
    let output = seams.run.run(&lego_argv(&binary, &command, dirs, staging, ACCOUNT_ID), &env, LEGO_TIMEOUT);
    if output.code != 0 || !files(dirs, dns_name, staging).0.is_file() {
        return Err(format!("lego could not get the certificate: {}", tail(&output)));
    }
    Ok(())
}

/// One CAA record's data: flags, tag, value.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Caa {
    pub flags: u64,
    pub tag: String,
    pub value: String,
}

impl Caa {
    /// A listed record's data; Err is the field that cannot be read.
    fn from_data(data: Option<&Value>) -> Result<Caa, &'static str> {
        let data = data.filter(|d| matches!(d, Value::Object(_))).ok_or("data")?;
        let flags = data.get("flags").and_then(Value::as_u64).filter(|flags| *flags <= 255).ok_or("data.flags")?;
        let tag = data.get("tag").and_then(Value::as_str).filter(|tag| !tag.is_empty() && tag.bytes().all(|b| b.is_ascii_alphanumeric()));
        let value = data.get("value").and_then(Value::as_str).ok_or("data.value")?;
        Ok(Caa { flags, tag: tag.ok_or("data.tag")?.to_string(), value: value.to_string() })
    }

    fn to_data(&self) -> Value {
        Value::Object(vec![
            ("flags".into(), Value::num(self.flags as f64)),
            ("tag".into(), Value::str(&self.tag)),
            ("value".into(), Value::str(&self.value)),
        ])
    }
}

/// The CAA set: Let's Encrypt only, DNS-01 only, these accounts only; no wildcard from anyone.
pub fn caa_records(account_urls: &[String]) -> Vec<Caa> {
    let mut urls: Vec<&String> = account_urls.iter().collect();
    urls.sort();
    urls.dedup();
    let mut records: Vec<Caa> = urls
        .into_iter()
        .map(|url| Caa { flags: 0, tag: "issue".into(), value: format!("{CAA_ISSUER}; validationmethods=dns-01; accounturi={url}") })
        .collect();
    records.push(Caa { flags: 0, tag: "issuewild".into(), value: ";".into() });
    records
}

fn call(cloudflare: &mut dyn Cloudflare, method: &str, path: &str, body: Option<&str>) -> (u16, Value) {
    let (status, text) = cloudflare.call(method, path, body);
    let parsed = json::parse(&text).ok().filter(|v| matches!(v, Value::Object(_))).unwrap_or(Value::Object(Vec::new()));
    (status, parsed)
}

fn query_value(text: &str) -> String {
    text.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// The Cloudflare zone holding a name: the longest suffix Cloudflare knows.
pub fn zone_id(dns_name: &str, cloudflare: &mut dyn Cloudflare) -> Option<String> {
    let name = dns_name.trim_matches('.').to_ascii_lowercase();
    let labels: Vec<&str> = name.split('.').collect();
    for start in 0..labels.len().saturating_sub(1) {
        let candidate = labels[start..].join(".");
        let (status, body) = call(cloudflare, "GET", &format!("/zones?name={}", query_value(&candidate)), None);
        if status != 200 {
            continue;
        }
        if let Some(first) = body.get("result").and_then(Value::as_array).and_then(|zones| zones.first()) {
            return match first.get("id") {
                Some(Value::String(id)) => Some(id.clone()),
                Some(Value::Number(n)) => Some(format!("{n}")),
                Some(Value::Precise(n)) => Some(n.clone()),
                _ => None,
            };
        }
    }
    None
}

/// The records of a listing that says it holds all of them, or None. Only a total that equals the
/// records received shows that no page is missing: Cloudflare leaves the total out when it pages by
/// cursor.
fn whole_listing(body: &Value) -> Option<&Vec<Value>> {
    let records = body.get("result").and_then(Value::as_array)?;
    let info = body.get("result_info")?;
    let is = |field: Option<&Value>, number: usize| field.is_some_and(|v| *v == Value::num(number as f64));
    let agrees = |key: &str, number: usize| info.get(key).is_none() || is(info.get(key), number);
    let whole = is(info.get("total_count"), records.len())
        && agrees("count", records.len())
        && agrees("page", 1)
        && (agrees("total_pages", 1) || agrees("total_pages", 0))
        && body.get("success").is_none_or(|v| *v == Value::Bool(true));
    whole.then_some(records)
}

/// A listed CAA record's id and data; Err is the field that cannot be read.
fn listed_caa(record: &Value, dns_name: &str) -> Result<(String, Caa), &'static str> {
    if !matches!(record, Value::Object(_)) {
        return Err("the entry");
    }
    let id = record.get("id").and_then(Value::as_str).filter(|id| !id.is_empty()).ok_or("id")?;
    if record.get("type").is_some_and(|v| v.as_str() != Some("CAA")) {
        return Err("type");
    }
    let same_name = |v: &Value| v.as_str().is_some_and(|name| name.trim_matches('.').eq_ignore_ascii_case(dns_name.trim_matches('.')));
    if record.get("name").is_some_and(|v| !same_name(v)) {
        return Err("name");
    }
    Ok((id.to_string(), Caa::from_data(record.get("data"))?))
}

/// Makes the name's CAA records exactly [`caa_records`]: adds the missing ones first, then deletes
/// the others, so the name is never without a CAA set on the way. A listing that is not known to be
/// whole, or holds a record that cannot be read, ends it before any change.
pub fn ensure_caa(dns_name: &str, account_urls: &[String], cloudflare: &mut dyn Cloudflare) -> Result<(), String> {
    let zone = zone_id(dns_name, cloudflare).ok_or_else(|| format!("Cloudflare holds no zone for {dns_name} that the token may read."))?;
    let wanted = caa_records(account_urls);
    let query = format!("type=CAA&name={}", query_value(dns_name));
    let (status, body) = call(cloudflare, "GET", &format!("/zones/{zone}/dns_records?{query}"), None);
    let listed = whole_listing(&body)
        .filter(|_| status == 200)
        .ok_or_else(|| format!("Cloudflare did not list all the CAA records of {dns_name} ({status}); nothing was changed."))?;
    let existing: Vec<(String, Caa)> = listed.iter().map(|record| listed_caa(record, dns_name)).collect::<Result<_, _>>().map_err(|field| {
        format!("Cloudflare lists a CAA record of {dns_name} that cannot be read ({field}); nothing was changed. Correct or delete it in Cloudflare by hand.")
    })?;
    let mut present: Vec<Caa> = existing.iter().map(|(_, caa)| caa.clone()).collect();
    let mut sorted_wanted = wanted.clone();
    present.sort();
    sorted_wanted.sort();
    if present == sorted_wanted {
        return Ok(());
    }
    for record in &wanted {
        if present.contains(record) {
            continue;
        }
        let body = Value::Object(vec![
            ("type".into(), Value::str("CAA")),
            ("name".into(), Value::str(dns_name)),
            ("data".into(), record.to_data()),
            ("ttl".into(), Value::num(300)),
        ])
        .to_json();
        let (status, answer) = call(cloudflare, "POST", &format!("/zones/{zone}/dns_records"), Some(&body));
        if status != 200 {
            let errors: Vec<String> = answer
                .get("errors")
                .and_then(Value::as_array)
                .map(|list| list.iter().filter_map(|e| e.get("message").and_then(Value::as_str).map(str::to_string)).collect())
                .unwrap_or_default();
            return Err(format!("Cloudflare refused a CAA record for {dns_name} ({status}): {errors:?}"));
        }
    }
    for (id, caa) in &existing {
        if wanted.contains(caa) {
            continue;
        }
        let (status, _) = call(cloudflare, "DELETE", &format!("/zones/{zone}/dns_records/{id}"), None);
        if status != 200 {
            return Err(format!("Cloudflare kept an old CAA record of {dns_name} ({status})."));
        }
    }
    Ok(())
}

/// Puts a certificate and key in the control plane's files and, when it runs, restarts it and
/// waits (up to `wait`, asking every `poll`) until it serves that certificate.
pub fn serve(
    dirs: &RemoteDirs,
    dns_name: &str,
    certificate: &[u8],
    key: &[u8],
    control: &mut dyn ControlPlane,
    wait: Duration,
    poll: Duration,
) -> Result<(), String> {
    let (served_certificate, served_key) = served_files(dirs);
    private_folder(&dirs.server, &dirs.server).map_err(|e| e.to_string())?;
    let staged = |path: &Path| path.with_file_name(format!("{}.new", path.file_name().unwrap_or_default().to_string_lossy()));
    let (new_certificate, new_key) = (staged(&served_certificate), staged(&served_key));
    // The reload is pending from before the first file moves until the control plane is seen
    // serving the new certificate (or is stopped, and reads the files when it starts): while the
    // marker is there [`due`] stays true, so a restart that fails or a leaf that never comes back
    // is tried again by the next renewal even though the files on disk already match lego's.
    let pending = reload_pending(dirs);
    write_private(&pending, fingerprint(certificate).unwrap_or_default().as_bytes()).map_err(|e| e.to_string())?;
    // Both files are written in full before either replaces the pair in use; the key goes first.
    // If the certificate then cannot replace the old one, the served certificate is not lego's,
    // so [`due`] stays true and the next renewal installs the pair again.
    let ready = write_private(&new_key, key)
        .and_then(|()| write_private(&new_certificate, certificate))
        .and_then(|()| replace(&new_key, &served_key));
    if let Err(error) = ready {
        let _ = fs::remove_file(&new_key);
        let _ = fs::remove_file(&new_certificate);
        return Err(error.to_string());
    }
    if let Err(error) = replace(&new_certificate, &served_certificate) {
        let _ = fs::remove_file(&new_certificate);
        return Err(format!("{error}; the next renewal installs the certificate again"));
    }
    let done = || fs::remove_file(&pending).map_err(|e| format!("Could not clear {}: {e}", pending.display()));
    if !control.running() {
        return done();
    }
    if !control.restart() {
        return Err("The control plane did not restart; the next renewal reloads it again.".into());
    }
    let expected = fingerprint(certificate);
    let deadline = Instant::now() + wait;
    loop {
        if let Some(der) = control.served_der(dns_name) {
            if fingerprint(&der) == expected {
                return done();
            }
        }
        if Instant::now() >= deadline {
            return Err("The control plane did not come back with the new certificate.".into());
        }
        std::thread::sleep(poll);
    }
}

/// Serves lego's certificate for the name.
pub fn install(dirs: &RemoteDirs, dns_name: &str, control: &mut dyn ControlPlane) -> Result<(), String> {
    let (certificate, key) = files(dirs, dns_name, false);
    let read = |path: &Path| fs::read(path).map_err(|e| format!("Could not read {}: {e}", path.display()));
    serve(dirs, dns_name, &read(&certificate)?, &read(&key)?, control, RELOAD_WAIT, RELOAD_POLL)
}

/// Whether lego holds a certificate the control plane does not serve yet: the served pair is not
/// lego's pair (an install interrupted between the key and the certificate), or the files are but
/// the running control plane was never seen presenting them ([`reload_pending`]).
pub fn due(dirs: &RemoteDirs, dns_name: &str) -> bool {
    let (held_certificate, held_key) = files(dirs, dns_name, false);
    let (served_certificate, served_key) = served_files(dirs);
    fingerprint_file(&held_certificate) != fingerprint_file(&served_certificate)
        || fs::read(held_key).ok() != fs::read(served_key).ok()
        || reload_pending(dirs).exists()
}

/// [`due`], or a control plane that runs without presenting the certificate on disk: a version before
/// the marker left none after a reload that failed. One that is stopped reads the files at its start.
fn reload_due(dirs: &RemoteDirs, dns_name: &str, control: &mut dyn ControlPlane) -> bool {
    let presents = |der: Option<Vec<u8>>| der.is_some_and(|der| fingerprint(&der) == fingerprint_file(&served_files(dirs).0));
    due(dirs, dns_name) || (control.running() && !presents(control.served_der(dns_name)))
}

/// The marker [`serve`] keeps beside the served pair while a reload is not confirmed (it holds the
/// expected certificate's SHA-256).
pub fn reload_pending(dirs: &RemoteDirs) -> PathBuf {
    dirs.server.join("tls.reload-pending")
}

/// What a renewal did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Renewal {
    /// Nothing new: the served certificate has this many days left (None when unreadable).
    NotDue(Option<i64>),
    /// A new certificate is served.
    Renewed,
}

/// The daily renewal of the control plane's certificate (`_renew_control_plane` of the Python):
/// lego renews when due, and a new certificate is served.
pub fn renew_control_plane(
    dirs: &RemoteDirs,
    dns_name: &str,
    pin: &LegoArchive,
    token_path: &Path,
    base_env: impl IntoIterator<Item = (String, String)>,
    seams: Seams<'_>,
    control: &mut dyn ControlPlane,
) -> Result<Renewal, String> {
    obtain(dirs, dns_name, false, pin, token_path, base_env, seams)?;
    if !reload_due(dirs, dns_name, control) {
        let days = describe(&files(dirs, dns_name, false).0, SystemTime::now()).map(|d| d.days);
        return Ok(Renewal::NotDue(days));
    }
    install(dirs, dns_name, control)?;
    Ok(Renewal::Renewed)
}

#[cfg(test)]
#[path = "public_cert_tests.rs"]
mod tests;
