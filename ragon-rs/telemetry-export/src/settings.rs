//! The one collector: its address, how it is authenticated and that its owner confirmed it. Written
//! only by `ragon-telemetry-export enable`, which the admin action behind the second step runs.

use std::fs;
use std::io::{self, Read, Write};
use std::net::IpAddr;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

/// `[features]` in the user's `config.toml`; off by default. `telemetry` has to be on as well.
pub const SWITCH: &str = "telemetry_export";
pub const FILE: &str = "settings.json";
pub const STATUS_FILE: &str = "status.json";
/// Holds the approval whose collector answered with another address than the approved ones.
pub const MOVED_FILE: &str = "moved";
/// `ended` asks here how the next export reads the air gap, and a waiting `run` answers beside it.
pub const ASKED_FILE: &str = "air-gap-asked";
pub const ANSWER_FILE: &str = "air-gap-answer.json";
/// Why the air gap was refused as not confirmed. While it is there nothing is exported, also not after a
/// restart; the next export's own "on" or the admin's "off" removes it.
pub const NOT_CONFIRMED_FILE: &str = "air-gap-not-confirmed";
/// The air gap was set on and no export has answered yet, also because none could: a switch was off or no
/// collector was set. The next export answers before it may connect, whenever that is. It names the policy
/// file that the admin's setting is in: when that says off again, there is nothing to answer.
pub const UNANSWERED_FILE: &str = "air-gap-unanswered";
/// Locked by the process that may connect, for as long as it may. The system lets go when it ends.
const RUNNING_FILE: &str = "running.lock";

/// The file whose lock says that an export runs.
pub fn running(dir: &Path) -> io::Result<std::fs::File> {
    let mut options = std::fs::OpenOptions::new();
    options.create(true).truncate(false).write(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(dir.join(RUNNING_FILE))
}

/// Whether an export that may connect runs now.
pub fn is_running(dir: &Path) -> bool {
    dir.join(RUNNING_FILE).exists() && running(dir).is_ok_and(|lock| lock.try_lock().is_err())
}

/// What [`NOT_CONFIRMED_FILE`] says, if it is there.
pub fn not_confirmed(dir: &Path) -> Option<String> {
    match fs::read_to_string(dir.join(NOT_CONFIRMED_FILE)) {
        Ok(why) => Some(why),
        Err(e) if e.kind() == io::ErrorKind::NotFound => None,
        Err(_) => Some("the note about it cannot be read".into()),
    }
}

/// Whether [`UNANSWERED_FILE`] is there. One that cannot be looked at counts as there.
pub fn unanswered(dir: &Path) -> bool {
    dir.join(UNANSWERED_FILE).try_exists().unwrap_or(true)
}

const MAX_BYTES: u64 = 256 * 1024;

/// `https://host[:port]` and nothing else.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Collector {
    /// A lower-case DNS name or an address, without brackets.
    pub host: String,
    pub port: u16,
}

impl Collector {
    pub fn parse(url: &str) -> Result<Collector, String> {
        if url.starts_with("http://") {
            return Err("an unencrypted collector (http://) is refused; use https://".into());
        }
        let rest = url
            .strip_prefix("https://")
            .ok_or("the collector's address must start with https://")?;
        let rest = rest.strip_suffix('/').unwrap_or(rest);
        if rest.contains(['/', '?', '#', '@', '\\', '%']) {
            return Err(
                "the collector's address is https://host:port, without a path, query or sign-in"
                    .into(),
            );
        }
        let (host, port) = if let Some(v6) = rest.strip_prefix('[') {
            let (host, port) = v6.split_once(']').ok_or("the address lacks a ]")?;
            host.parse::<std::net::Ipv6Addr>()
                .map_err(|_| "not an IPv6 address between [ and ]")?;
            let port = match port {
                "" => None,
                port => Some(port.strip_prefix(':').ok_or("not a port after the ]")?),
            };
            (host, port)
        } else {
            match rest.split_once(':') {
                Some((host, port)) => (host, Some(port)),
                None => (rest, None),
            }
        };
        let port = match port {
            None => 443,
            // Digits only: `parse` alone would take "+443".
            Some(p) if p.bytes().all(|b| b.is_ascii_digit()) => p
                .parse()
                .ok()
                .filter(|p| *p != 0)
                .ok_or("not a port number")?,
            Some(_) => return Err("not a port number".into()),
        };
        let host = host.to_ascii_lowercase();
        let named = !host.is_empty()
            && host.len() <= 253
            && host.split('.').all(|label| {
                (1..=63).contains(&label.len())
                    && !label.starts_with('-')
                    && !label.ends_with('-')
                    && label
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'-')
            });
        if host.parse::<std::net::IpAddr>().is_err() {
            // "2130706433", "127.1" and "0x7f.1" are addresses to a resolver.
            let last = host.rsplit('.').next().unwrap_or_default();
            if !named || last.starts_with(|c: char| c.is_ascii_digit()) {
                return Err("not a host name or an address".into());
            }
        }
        Ok(Collector { host, port })
    }

    /// `host:port` as it stands in the `Host` header.
    pub fn authority(&self) -> String {
        if self.host.contains(':') {
            format!("[{}]:{}", self.host, self.port)
        } else {
            format!("{}:{}", self.host, self.port)
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct Settings {
    pub collector: Collector,
    /// Sent as `Authorization: Bearer`.
    pub token: String,
    /// The collector's own certificate authority; without it the machine's list decides.
    pub ca_pem: Option<String>,
    /// What the collector's name stood for when its owner approved it. Nothing else is connected to.
    pub approved: Vec<IpAddr>,
    /// Which approval this is; a new one lifts what the last one held.
    pub approval: String,
}

// By hand, so that no log line can hold the token.
impl std::fmt::Debug for Settings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Settings({})", self.collector.authority())
    }
}

impl Settings {
    /// Reads what `enable` is given; an unknown field is refused. Nothing is approved yet.
    pub fn from_json(text: &str) -> Result<Settings, String> {
        let value: Value = serde_json::from_str(text).map_err(|_| "not JSON".to_string())?;
        let fields = value.as_object().ok_or("not a JSON object")?;
        if let Some(key) = fields
            .keys()
            .find(|k| !["collector", "token", "ca_pem", "owner_confirmed"].contains(&k.as_str()))
        {
            return Err(format!("unknown field {key}"));
        }
        let text = |key: &str| fields.get(key).and_then(Value::as_str);
        if fields.get("owner_confirmed") != Some(&Value::Bool(true)) {
            return Err("nobody confirmed that the collector is their own".into());
        }
        let collector = Collector::parse(text("collector").ok_or("no collector")?)?;
        let token = text("token").ok_or("no token")?.to_string();
        if !(16..=4096).contains(&token.len()) || !token.bytes().all(|b| (0x21..=0x7e).contains(&b))
        {
            return Err("the token must be 16 to 4096 printable characters without spaces".into());
        }
        let ca_pem = match fields.get("ca_pem") {
            None | Some(Value::Null) => None,
            Some(Value::String(pem)) => Some(pem.clone()),
            Some(_) => return Err("ca_pem is not text".into()),
        };
        let settings = Settings {
            collector,
            token,
            ca_pem,
            approved: Vec::new(),
            approval: String::new(),
        };
        if settings.ca_pem.is_some() {
            crate::wire::tls_config(&settings)?;
        }
        Ok(settings)
    }

    /// Reads what [`Settings::write`] wrote: what `enable` was given, and what was approved with it.
    fn from_file(text: &str) -> Result<Settings, String> {
        const AGAIN: &str = "no address was approved; set the collector again";
        let mut value: Value = serde_json::from_str(text).map_err(|_| "not JSON".to_string())?;
        let fields = value.as_object_mut().ok_or("not a JSON object")?;
        let approval = fields.remove("approval");
        let approved = fields.remove("approved");
        let mut settings = Settings::from_json(&value.to_string())?;
        settings.approval = approval
            .as_ref()
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty())
            .ok_or(AGAIN)?
            .to_string();
        let addresses = approved.as_ref().and_then(Value::as_array).ok_or(AGAIN)?;
        for address in addresses {
            let ip = address.as_str().and_then(|ip| ip.parse().ok());
            settings.approved.push(ip.ok_or(AGAIN)?);
        }
        if settings.approved.is_empty() {
            return Err(AGAIN.into());
        }
        Ok(settings)
    }

    /// The settings in `dir`, or why there are none. Only a private file of this account counts.
    pub fn read(dir: &Path) -> Result<Settings, String> {
        let path = dir.join(FILE);
        let said = |e: io::Error| match e.kind() {
            io::ErrorKind::NotFound => "no collector is set".to_string(),
            _ => format!("the collector's settings cannot be read: {e}"),
        };
        for place in [dir, path.as_path()] {
            private(place).map_err(said)?;
        }
        let mut text = String::new();
        let file = fs::File::open(&path).map_err(said)?;
        file.take(MAX_BYTES)
            .read_to_string(&mut text)
            .map_err(said)?;
        Settings::from_file(&text).map_err(|e| format!("the collector's settings: {e}"))
    }

    pub fn write(&self, dir: &Path) -> io::Result<()> {
        let value = json!({
            "collector": format!("https://{}", self.collector.authority()),
            "token": self.token,
            "ca_pem": self.ca_pem,
            "owner_confirmed": true,
            "approved": self.approved.iter().map(IpAddr::to_string).collect::<Vec<_>>(),
            "approval": self.approval,
        });
        replace(dir, FILE, &value.to_string())
    }
}

/// `telemetry-export` beside the writer's own directory.
pub fn default_dir() -> Option<PathBuf> {
    Some(ragon_log::telemetry::default_dir()?.with_file_name("telemetry-export"))
}

/// Writes a private file whole or not at all.
pub fn replace(dir: &Path, name: &str, text: &str) -> io::Result<()> {
    make_private_dir(dir)?;
    private(dir)?;
    let fresh = dir.join(format!("{name}.{}.new", std::process::id()));
    let _ = fs::remove_file(&fresh);
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options.open(&fresh)?;
    // Before the token is in it.
    let written = private(&fresh)
        .and_then(|()| file.write_all(text.as_bytes()))
        .and_then(|()| file.sync_all())
        .and_then(|()| fs::rename(&fresh, dir.join(name)));
    if written.is_err() {
        let _ = fs::remove_file(&fresh);
    }
    written
}

fn make_private_dir(dir: &Path) -> io::Result<()> {
    if let Some(parent) = dir.parent() {
        fs::create_dir_all(parent)?;
    }
    ragon_log::telemetry::private_dir(dir)
}

#[cfg(unix)]
fn private(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::MetadataExt;
    let meta = fs::symlink_metadata(path)?;
    // SAFETY: geteuid has no preconditions and cannot fail.
    let me = unsafe { libc::geteuid() };
    if meta.file_type().is_symlink() || meta.uid() != me || meta.mode() & 0o077 != 0 {
        return Err(io::Error::other(
            "they are not private to this account (mode 0600 in a 0700 folder)",
        ));
    }
    Ok(())
}

/// By the access list in force: what the folder above hands down may let others in.
#[cfg(windows)]
fn private(path: &Path) -> io::Result<()> {
    if fs::symlink_metadata(path)?.file_type().is_symlink() {
        return Err(io::Error::other("they are a link"));
    }
    ragon_log::telemetry::only_this_account(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    const GOOD: &str = r#"{"collector":"https://otel.example.org:4318","token":"0123456789abcdef","owner_confirmed":true}"#;

    #[test]
    fn a_collector_is_a_scheme_a_host_and_a_port_and_nothing_else() {
        let at = |host: &str, port| {
            Ok(Collector {
                host: host.into(),
                port,
            })
        };
        assert_eq!(
            Collector::parse("https://Otel.Example.org:4318/"),
            at("otel.example.org", 4318)
        );
        assert_eq!(Collector::parse("https://192.0.2.7"), at("192.0.2.7", 443));
        assert_eq!(
            Collector::parse("https://[2001:db8::7]:4318"),
            at("2001:db8::7", 4318)
        );
        for bad in [
            "",
            "otel.example.org",
            "http://otel.example.org:4318",
            "HTTPS://otel.example.org",
            "ftp://otel.example.org",
            "https://",
            "https://:4318",
            "https://user:pw@otel.example.org",
            "https://otel.example.org/v1/traces",
            "https://otel.example.org?x=1",
            "https://otel.example.org#x",
            "https://otel.example.org:0",
            "https://otel.example.org:+443",
            "https://otel.example.org:65536",
            "https://otel.example.org:1:2",
            "https://otel example.org",
            "https://otel.example.org\r\nX: 1",
            "https://2130706433",
            "https://127.1",
            "https://0x7f.0x1",
            "https://[::1",
            "https://[otel]",
            "https://[2001:db8::7]4318",
        ] {
            assert!(Collector::parse(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn settings_need_an_owner_a_token_and_no_unknown_field() {
        assert!(Settings::from_json(GOOD).is_ok());
        for bad in [
            GOOD.replace(",\"owner_confirmed\":true", ""),
            GOOD.replace("true", "false"),
            GOOD.replace("true", "\"true\""),
            GOOD.replace("0123456789abcdef", "short"),
            GOOD.replace("0123456789abcdef", "0123456789abcdef\\r\\nX: 1"),
            GOOD.replace("\"token\"", "\"proxy\":\"x\",\"token\""),
            // Only the lookup of `enable` approves an address.
            GOOD.replace("\"token\"", "\"approved\":[\"192.0.2.7\"],\"token\""),
            GOOD.replace("\"token\"", "\"ca_pem\":\"not a certificate\",\"token\""),
        ] {
            assert!(Settings::from_json(&bad).is_err(), "{bad}");
        }
        let shown = format!("{:?}", Settings::from_json(GOOD).unwrap());
        assert!(!shown.contains("0123456789abcdef"), "{shown}");
    }

    #[test]
    fn settings_read_back_and_only_from_a_private_place() {
        let home = tempfile::tempdir().unwrap();
        let dir = home.path().join("a/telemetry-export");
        assert_eq!(Settings::read(&dir), Err("no collector is set".into()));
        let mut settings = Settings::from_json(GOOD).unwrap();
        settings.write(&dir).unwrap();
        assert!(
            Settings::read(&dir)
                .unwrap_err()
                .contains("set the collector again")
        );
        settings.approval = "1".into();
        settings.approved = vec!["192.0.2.7".parse().unwrap(), "2001:db8::7".parse().unwrap()];
        settings.write(&dir).unwrap();
        assert_eq!(Settings::read(&dir), Ok(settings.clone()));
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = |path: &Path, mode| {
                fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap()
            };
            mode(&dir.join(FILE), 0o640);
            assert!(Settings::read(&dir).unwrap_err().contains("not private"));
            mode(&dir.join(FILE), 0o600);
            mode(&dir, 0o755);
            assert!(Settings::read(&dir).unwrap_err().contains("not private"));
        }
        #[cfg(windows)]
        {
            // Everybody may read what is in the folder.
            let open = std::process::Command::new("icacls")
                .arg(&dir)
                .args(["/grant", "*S-1-1-0:(OI)(CI)R"])
                .output()
                .unwrap();
            assert!(open.status.success());
            let before = fs::read(dir.join(FILE)).unwrap();
            assert!(Settings::read(&dir).unwrap_err().contains("other accounts"));
            settings.token = "another-token-0123456789".into();
            assert!(
                settings.write(&dir).is_err(),
                "the token was saved in an open folder"
            );
            assert_eq!(fs::read(dir.join(FILE)).unwrap(), before);
            assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
        }
    }
}
