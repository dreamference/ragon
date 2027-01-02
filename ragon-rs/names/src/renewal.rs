//! Cloudflare DNS-01 for the standalone listener. The service owns both the ACME
//! state and a single-file generation. The original TLS paths remain the bootstrap.
use crate::tls::{Leaf, PEM_LIMIT, Pems, openssl_date};
use ragon_node_locator::find_program;
use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

const LEGO: &str = "5.5.2";
const SERVER: &str = "https://acme-v02.api.letsencrypt.org/directory";
const HOUR: i64 = 3600;
const DAY: i64 = 24 * HOUR;
const OUTPUT_LIMIT: usize = 64 * 1024;

pub(crate) struct Renewal {
    state: PathBuf,
    token: PathBuf,
    lego: PathBuf,
    name: String,
}

impl Renewal {
    pub(crate) fn configured(data: &Path) -> Option<Self> {
        let token = PathBuf::from(std::env::var_os("RAGON_NAMES_CLOUDFLARE_TOKEN_FILE")?);
        let lego = std::env::var_os("RAGON_NAMES_LEGO").map(PathBuf::from);
        let name = std::env::var("RAGON_NAMES_CERT_NAME").ok();
        match (lego, name) {
            (Some(lego), Some(name))
                if lego.is_absolute() && token.is_absolute() && dns_name(&name) =>
            {
                let config = Self {
                    state: data.join("acme"),
                    token,
                    lego,
                    name,
                };
                if config.private_state().is_ok() {
                    Some(config)
                } else {
                    eprintln!("TLS: cannot open a private ACME state directory");
                    None
                }
            }
            _ => {
                eprintln!(
                    "TLS: certificate renewal needs absolute lego and credential paths and a DNS name"
                );
                None
            }
        }
    }

    pub(crate) fn generation(&self) -> PathBuf {
        self.state.join(format!("live-{}.pem", self.name))
    }

    pub(crate) fn start(self, live: Arc<RwLock<Option<Leaf>>>) {
        if std::thread::Builder::new()
            .name("names-acme".into())
            .spawn(move || {
                let mut next = 0;
                loop {
                    let now = crate::http::now_secs() as i64;
                    if now >= next {
                        next = self.tick(&live, now).unwrap_or(now + 1);
                    }
                    std::thread::sleep(Duration::from_secs(1));
                }
            })
            .is_err()
        {
            eprintln!("TLS: cannot start automatic certificate renewal");
        }
    }

    fn tick(&self, live: &RwLock<Option<Leaf>>, now: i64) -> Option<i64> {
        let old = live.read().unwrap().clone().filter(|leaf| {
            leaf.expires_at - now <= (30 * DAY).min((leaf.expires_at - leaf.starts_at) / 3)
        })?;
        // Open and lock the private directory before reading the deadline or calling lego.
        let Ok(dir) = self.private_state() else {
            failure("cannot open the private ACME state");
            return Some(now + HOUR);
        };
        if dir.try_lock().is_err() {
            return None;
        }
        let deadline = self.state.join(format!("next-at-{}", self.name));
        let next = match fs::read_to_string(&deadline) {
            Ok(value) => value.parse::<i64>().ok(),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Some(0),
            Err(_) => None,
        };
        let Some(next) = next else {
            failure("cannot read the saved renewal deadline");
            return Some(now + HOUR);
        };
        if next > now {
            return Some(next);
        }
        // Persist the next attempt before invoking the CA, including across service restarts.
        if save(&deadline, (now + HOUR).to_string().as_bytes()).is_err() {
            failure("cannot write the renewal deadline");
            return Some(now + HOUR);
        }
        let (error, retry) = match self.order(&old) {
            Ok(leaf) => {
                let until = Instant::now() + Duration::from_secs(5);
                while Instant::now() < until {
                    if live.read().unwrap().as_ref() == Some(&leaf) {
                        return Some(now + HOUR);
                    }
                    std::thread::sleep(Duration::from_millis(100));
                }
                ("replacement was not taken up by the listener", None)
            }
            Err(error) => error,
        };
        let retry = retry.unwrap_or(0).max(now + HOUR);
        if retry > now + HOUR && save(&deadline, retry.to_string().as_bytes()).is_err() {
            eprintln!("TLS: could not persist the authority's retry time");
        }
        failure(error);
        Some(retry)
    }

    fn private_state(&self) -> std::io::Result<File> {
        match DirBuilder::new().mode(0o700).create(&self.state) {
            Ok(()) => (),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => (),
            Err(e) => return Err(e),
        }
        let dir = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_DIRECTORY)
            .open(&self.state)?;
        if !private(&dir.metadata()?) {
            return Err(std::io::Error::other("ACME state is not private"));
        }
        Ok(dir)
    }

    fn order(&self, old: &Leaf) -> Result<Leaf, (&'static str, Option<i64>)> {
        let token = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(&self.token)
            .ok()
            .filter(|f| f.metadata().is_ok_and(|m| m.is_file() && private(&m)))
            .ok_or((
                "Cloudflare credential must be a private service-owned file",
                None,
            ))?;
        let mut version = Command::new(&self.lego);
        version.env_clear().arg("--version");
        if !bounded(&mut version, 5, |_| false).is_some_and(|(ok, output)| {
            ok && String::from_utf8_lossy(&output).split_whitespace().nth(2) == Some(LEGO)
        }) {
            return Err(("the configured lego is not the pinned version", None));
        }

        let fd = token.as_raw_fd();
        let mut order = self.lego_argv("run");
        order.env(
            "CLOUDFLARE_DNS_API_TOKEN_FILE",
            format!("/proc/self/fd/{fd}"),
        );
        // lego reads the checked inode even if the configured path is replaced meanwhile.
        let parent = std::process::id();
        unsafe {
            order.pre_exec(move || {
                if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) < 0
                    || libc::fcntl(fd, libc::F_SETFD, 0) < 0
                {
                    return Err(std::io::Error::last_os_error());
                }
                if libc::getppid() as u32 != parent {
                    return Err(std::io::Error::other("renewal service stopped"));
                }
                Ok(())
            });
        }
        let observed_at = crate::http::now_secs() as i64;
        let (ok, output) = bounded(&mut order, 180, |output| {
            output.ends_with(b"\n") && retry_time(output, observed_at).is_some()
        })
        .ok_or(("lego did not complete", None))?;
        let now = crate::http::now_secs() as i64;
        if !ok {
            return Err((
                "lego could not complete DNS-01 issuance",
                retry_time(&output, now),
            ));
        }

        let cert = self
            .state
            .join("certificates")
            .join(format!("{}.crt", self.name));
        let key = cert.with_extension("key");
        let invalid = ("lego supplied an unusable certificate pair", None);
        let pems = Pems::read(&cert, &key).map_err(|_| invalid)?;
        let parsed = pems.certified_key().map_err(|_| invalid)?;
        let leaf = Leaf::read(&parsed.cert[0]).map_err(|_| invalid)?;
        if leaf.starts_at > now || leaf.expires_at <= old.expires_at {
            return Err(invalid);
        }
        let program = find_program("openssl").ok_or(invalid)?;
        let mut verify = Command::new(program);
        verify
            .args([
                "verify",
                "-purpose",
                "sslserver",
                "-verify_hostname",
                &self.name,
                "-attime",
            ])
            .arg(now.to_string())
            .arg("-untrusted")
            .arg(&cert)
            .arg(&cert);
        if !bounded(&mut verify, 5, |_| false).is_some_and(|(ok, _)| ok) {
            return Err(invalid);
        }
        if (pems.cert.len() + pems.key.len() + 1) as u64 > PEM_LIMIT {
            return Err(invalid);
        }
        let mut bundle = pems.cert;
        bundle.push(b'\n');
        bundle.extend(pems.key);
        save(&self.generation(), &bundle).map_err(|_| ("cannot store the renewed pair", None))?;
        Ok(leaf)
    }

    fn lego_argv(&self, action: &str) -> Command {
        let mut command = Command::new(&self.lego);
        command
            .env_clear()
            .arg(action)
            .args([
                "--server",
                SERVER,
                "--dns",
                "cloudflare",
                "--accept-tos",
                "--account-id",
                "names",
            ])
            .args(["--domains", &self.name])
            .arg("--path")
            .arg(&self.state)
            .args(["--renew-force", "--no-random-sleep"]);
        command
    }
}

fn failure(error: &str) {
    eprintln!("TLS: certificate renewal failed: {error}; keeping the certificate in use");
}

fn dns_name(name: &str) -> bool {
    name.len() <= 253
        && name.contains('.')
        && name.split('.').all(|label| {
            let alnum = |c: u8| c.is_ascii_lowercase() || c.is_ascii_digit();
            label.len() <= 63
                && label.as_bytes().first().copied().is_some_and(alnum)
                && label.as_bytes().last().copied().is_some_and(alnum)
                && label.bytes().all(|c| alnum(c) || c == b'-')
        })
}

fn private(metadata: &fs::Metadata) -> bool {
    metadata.uid() == unsafe { libc::geteuid() } && metadata.mode() & 0o077 == 0
}

fn save(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let dir = path.parent().unwrap();
    let mut stage = tempfile::NamedTempFile::new_in(dir)?;
    stage.write_all(bytes)?;
    stage.as_file().sync_all()?;
    stage.persist(path)?;
    File::open(dir)?.sync_all()
}

// lego's CLI keeps the Let's Encrypt rate-limit detail, which includes the exact UTC
// reset time. Its CLI error discards the HTTP header. Never publish the raw detail.
fn retry_time(output: &[u8], now: i64) -> Option<i64> {
    let text = std::str::from_utf8(output).ok()?;
    if !text.contains("urn:ietf:params:acme:error:rateLimited") {
        return None;
    }
    text.match_indices("retry after ")
        .filter_map(|(at, marker)| {
            let date = text.get(at + marker.len()..)?.get(..23)?;
            if date.get(19..)? != " UTC" {
                return None;
            }
            let year = date.get(..4)?;
            let month = date.get(5..7)?.parse::<usize>().ok()?.checked_sub(1)?;
            let month = [
                "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
            ]
            .get(month)?;
            openssl_date(&format!(
                "{month} {} {} {year} GMT",
                date.get(8..10)?,
                date.get(11..19)?
            ))
        })
        .max()
        .or(Some(now + DAY))
}

fn bounded(
    command: &mut Command,
    seconds: u64,
    stop: impl Fn(&[u8]) -> bool,
) -> Option<(bool, Vec<u8>)> {
    let until = Instant::now() + Duration::from_secs(seconds);
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let result = (|| {
        let mut stdout = child.stdout.take()?;
        if unsafe { libc::fcntl(stdout.as_raw_fd(), libc::F_SETFL, libc::O_NONBLOCK) } < 0 {
            return None;
        }
        let mut kept = Vec::new();
        let mut chunk = [0; 4096];
        loop {
            let status = child.try_wait().ok()?;
            match stdout.read(&mut chunk) {
                Ok(0) if status.is_some() => return Some((status?.success(), kept)),
                Ok(n) if kept.len() + n <= OUTPUT_LIMIT => kept.extend_from_slice(&chunk[..n]),
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => (),
                _ => return None,
            }
            if stop(&kept) || Instant::now() >= until {
                // In particular, do not stay inside lego's automatic retry sleep
                // after it has reported a rate-limit deadline.
                let _ = child.kill();
                let _ = child.wait();
                return Some((false, kept));
            }
            std::thread::sleep(Duration::from_millis(25));
        }
    })();
    if result.is_none() {
        let _ = child.kill();
        let _ = child.wait();
    }
    result
}
