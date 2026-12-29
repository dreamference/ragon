//! Forgejo's `app.ini` on a native node: the Linux nodes' file (dreamference/forge/forge_app_ini.py)
//! with the native paths, the host port in place of the container's, and two native-only settings.
//!
//! The differences are a closed list ([`NATIVE_KEYS`], [`NATIVE_ADDED`]); tests/app_ini_parity.rs
//! compares a render with the Linux render recorded in tests/fixtures/linux-record-app.ini, and
//! tests/test_forge_native.py keeps that fixture equal to what Python renders today. The secrets are
//! read back from the current file before it is rewritten, as on Linux: the database's sealed fields
//! need them, and a restored set brings its own.

use std::collections::BTreeMap;
use std::path::Path;

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;

use crate::settings::{
    ARTEFACT_DAYS_MIRROR, ARTEFACT_DAYS_RECORD, HTTP_PORT, Paths, ROLE_RECORD, SSH_PORT, WEB_PATH, WEB_PORT, ini_path,
    write_private,
};

/// The secrets Forgejo seals data with, by `section.KEY`.
pub const SECRET_KEYS: [(&str, &str); 4] = [
    ("security", "SECRET_KEY"),
    ("security", "INTERNAL_TOKEN"),
    ("oauth2", "JWT_SECRET"),
    ("server", "LFS_JWT_SECRET"),
];

/// Keys whose native value differs from the Linux file's (`section.KEY`; "" is the top section).
pub const NATIVE_KEYS: [&str; 7] = [
    ".RUN_USER",
    ".WORK_PATH",
    "server.HTTP_PORT",
    "server.APP_DATA_PATH",
    "database.PATH",
    "repository.ROOT",
    // The header comment names the writer.
    "#header",
];

/// Settings only the native file has: hooks run through the shell the node ships (busybox `sh` on
/// Windows; the default, bash, is not there), and git never rewrites line endings in the forge's
/// own checkouts (merges, web edits) whatever the system git config says.
pub const NATIVE_ADDED: [(&str, &str, &str); 2] =
    [("repository", "SCRIPT_TYPE", "sh"), ("git.config", "core.autocrlf", "false")];

pub const HEADER: &str = "; Written by `ragon-forge prepare` at every start; edits are overwritten.";

/// Renders the file's text.
/// The forge's two ports: the node's defaults, or what the node's settings file moved them to
/// (the framework passes them; Q83: never a silent fallback).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ports {
    pub http: u16,
    pub ssh: u16,
}

impl Default for Ports {
    fn default() -> Ports {
        Ports { http: HTTP_PORT, ssh: SSH_PORT }
    }
}

pub fn render(paths: &Paths, host: &str, role: &str, run_user: &str, secrets: &BTreeMap<String, String>) -> String {
    render_with(paths, host, role, run_user, secrets, Ports::default())
}

pub fn render_with(
    paths: &Paths,
    host: &str,
    role: &str,
    run_user: &str,
    secrets: &BTreeMap<String, String>,
    ports: Ports,
) -> String {
    let domain = format!("{host}.local");
    let record = role == ROLE_RECORD;
    let days = if record { ARTEFACT_DAYS_RECORD } else { ARTEFACT_DAYS_MIRROR };
    let secret = |key: &str| secrets.get(key).cloned().unwrap_or_default();
    let work = ini_path(&paths.data());
    let s = |v: &str| v.to_string();
    let sections: Vec<(&str, Vec<(&str, String)>)> = vec![
        (
            "",
            vec![
                ("APP_NAME", s("Ragon forge")),
                ("RUN_MODE", s("prod")),
                ("RUN_USER", s(run_user)),
                ("WORK_PATH", work.clone()),
            ],
        ),
        (
            "server",
            vec![
                ("PROTOCOL", s("http")),
                ("DOMAIN", domain.clone()),
                ("ROOT_URL", format!("https://{domain}:{WEB_PORT}{WEB_PATH}")),
                // Reachable on the LAN as on Linux (C2's declared ports); the firewall rules for the
                // program allow the Private and Domain profiles only.
                ("HTTP_ADDR", s("0.0.0.0")),
                ("HTTP_PORT", ports.http.to_string()),
                ("DISABLE_SSH", s("false")),
                ("START_SSH_SERVER", s("true")),
                ("SSH_DOMAIN", domain.clone()),
                ("SSH_PORT", ports.ssh.to_string()),
                ("SSH_LISTEN_HOST", s("0.0.0.0")),
                ("SSH_LISTEN_PORT", ports.ssh.to_string()),
                ("BUILTIN_SSH_SERVER_USER", s("git")),
                ("LFS_START_SERVER", s("false")),
                ("OFFLINE_MODE", s("true")),
                ("APP_DATA_PATH", format!("{work}/data")),
                ("LANDING_PAGE", s("login")),
                ("LFS_JWT_SECRET", secret("server.LFS_JWT_SECRET")),
            ],
        ),
        (
            "database",
            vec![("DB_TYPE", s("sqlite3")), ("PATH", ini_path(&paths.database())), ("SQLITE_JOURNAL_MODE", s("WAL"))],
        ),
        (
            "repository",
            vec![
                ("ROOT", ini_path(&paths.repositories())),
                ("DEFAULT_PRIVATE", s("private")),
                ("DEFAULT_BRANCH", s("main")),
                ("DISABLE_STARS", s("true")),
                ("SCRIPT_TYPE", s("sh")),
            ],
        ),
        (
            "security",
            vec![
                ("INSTALL_LOCK", s("true")),
                ("SECRET_KEY", secret("security.SECRET_KEY")),
                ("INTERNAL_TOKEN", secret("security.INTERNAL_TOKEN")),
                ("DISABLE_GIT_HOOKS", s("true")),
                ("MIN_PASSWORD_LENGTH", s("12")),
            ],
        ),
        (
            "service",
            vec![
                ("DISABLE_REGISTRATION", s("true")),
                ("REQUIRE_SIGNIN_VIEW", s("true")),
                ("DEFAULT_KEEP_EMAIL_PRIVATE", s("true")),
                ("ENABLE_NOTIFY_MAIL", s("false")),
                ("DEFAULT_ALLOW_CREATE_ORGANIZATION", s("true")),
                ("DEFAULT_ORG_VISIBILITY", s("limited")),
                ("DEFAULT_USER_VISIBILITY", s("limited")),
            ],
        ),
        ("oauth2", vec![("JWT_SECRET", secret("oauth2.JWT_SECRET"))]),
        (
            "oauth2_client",
            vec![
                ("ENABLE_AUTO_REGISTRATION", s("true")),
                ("ACCOUNT_LINKING", s("auto")),
                ("USERNAME", s("nickname")),
                ("UPDATE_AVATAR", s("false")),
            ],
        ),
        ("openid", vec![("ENABLE_OPENID_SIGNIN", s("false")), ("ENABLE_OPENID_SIGNUP", s("false"))]),
        ("mailer", vec![("ENABLED", s("false"))]),
        ("picture", vec![("DISABLE_GRAVATAR", s("true")), ("ENABLE_FEDERATED_AVATAR", s("false"))]),
        ("cron.update_checker", vec![("ENABLED", s("false"))]),
        ("federation", vec![("ENABLED", s("false"))]),
        ("packages", vec![("ENABLED", s("false"))]),
        ("indexer", vec![("REPO_INDEXER_ENABLED", s("false"))]),
        ("other", vec![("SHOW_FOOTER_VERSION", s("false"))]),
        ("log", vec![("MODE", s("console")), ("LEVEL", s("Warn"))]),
        (
            "mirror",
            vec![
                ("ENABLED", s(if record { "false" } else { "true" })),
                ("DISABLE_NEW_PUSH", s("true")),
                ("DEFAULT_INTERVAL", s("10m")),
                ("MIN_INTERVAL", s("10m")),
            ],
        ),
        (
            "migrations",
            vec![
                ("ALLOW_LOCALNETWORKS", s(if record { "false" } else { "true" })),
                ("ALLOWED_DOMAINS", s(if record { "" } else { "forge-record" })),
            ],
        ),
        (
            "actions",
            vec![
                ("ENABLED", s(if record { "true" } else { "false" })),
                ("ARTIFACT_RETENTION_DAYS", days.to_string()),
                ("LOG_RETENTION_DAYS", days.to_string()),
            ],
        ),
        ("git.config", vec![("core.autocrlf", s("false"))]),
    ];
    let mut lines = vec![HEADER.to_string()];
    for (name, values) in sections {
        if !name.is_empty() {
            lines.push(String::new());
            lines.push(format!("[{name}]"));
        }
        lines.extend(values.into_iter().map(|(k, v)| format!("{k} = {v}")));
    }
    lines.join("\n") + "\n"
}

/// Parses an `app.ini` into `section.KEY` -> value ("" is the top section). Lines that do not
/// parse are skipped, so a stray line does not cost the secrets.
pub fn parse(text: &str) -> BTreeMap<String, String> {
    let mut section = String::new();
    let mut found = BTreeMap::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with(';') || line.starts_with('#') {
            continue;
        }
        if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            section = name.trim().to_string();
            continue;
        }
        if let Some((key, value)) = line.split_once('=') {
            found.insert(format!("{section}.{}", key.trim()), value.trim().to_string());
        }
    }
    found
}

/// The secrets the current file holds; none when there is no file (a fresh install). A file that
/// is there but does not read (permissions, bytes that are not UTF-8) is an error, never "no
/// secrets": the caller would otherwise write fresh keys over the ones the database is sealed with.
pub fn read_secrets(path: &Path) -> std::io::Result<BTreeMap<String, String>> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(BTreeMap::new()),
        Err(e) => {
            return Err(std::io::Error::new(
                e.kind(),
                format!(
                    "{} is there but does not read ({e}); its sealing keys are kept, nothing was written",
                    path.display()
                ),
            ));
        }
    };
    let all = parse(&text);
    Ok(SECRET_KEYS
        .iter()
        .filter_map(|(section, key)| {
            let name = format!("{section}.{key}");
            all.get(&name).filter(|v| !v.is_empty()).map(|v| (name, v.clone()))
        })
        .collect())
}

fn random(n: usize) -> String {
    let mut bytes = vec![0u8; n];
    getrandom::fill(&mut bytes).expect("the system's random source");
    URL_SAFE_NO_PAD.encode(bytes)
}

/// Fresh secrets in the forms the Linux side makes (`secrets.token_urlsafe(48)`, `(64)`, and 32
/// random bytes in unpadded base64url for the JWT ones, the form Forgejo itself generates).
pub fn new_secrets() -> BTreeMap<String, String> {
    BTreeMap::from([
        ("security.SECRET_KEY".to_string(), random(48)),
        ("security.INTERNAL_TOKEN".to_string(), random(64)),
        ("oauth2.JWT_SECRET".to_string(), random(32)),
        ("server.LFS_JWT_SECRET".to_string(), random(32)),
    ])
}

/// Writes the file, keeping the secrets the previous one held.
pub fn write(paths: &Paths, host: &str, role: &str, run_user: &str) -> std::io::Result<()> {
    write_with(paths, host, role, run_user, Ports::default())
}

pub fn write_with(paths: &Paths, host: &str, role: &str, run_user: &str, ports: Ports) -> std::io::Result<()> {
    let kept = read_secrets(&paths.app_ini())?;
    let mut secrets = new_secrets();
    secrets.extend(kept);
    write_private(&paths.app_ini(), &render_with(paths, host, role, run_user, &secrets, ports))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixed() -> BTreeMap<String, String> {
        SECRET_KEYS.iter().map(|(s, k)| (format!("{s}.{k}"), format!("{k}-value"))).collect()
    }

    #[test]
    fn the_native_file_points_forgejo_at_the_native_folders() {
        let text = render(&Paths::at(r"C:\ProgramData\Ragon\forge"), "winnode", "record", "ragon", &fixed());
        let ini = parse(&text);
        assert_eq!(ini[".WORK_PATH"], "C:/ProgramData/Ragon/forge/data");
        assert_eq!(ini["database.PATH"], "C:/ProgramData/Ragon/forge/data/data/forgejo.db");
        assert_eq!(ini["server.HTTP_PORT"], "3200");
        assert_eq!(ini["server.SSH_LISTEN_PORT"], "2222");
        assert_eq!(ini["server.ROOT_URL"], "https://winnode.local:3100/forge/");
        assert_eq!(ini["repository.SCRIPT_TYPE"], "sh");
        assert_eq!(ini["git.config.core.autocrlf"], "false");
    }

    #[test]
    fn a_mirror_pulls_and_runs_no_actions() {
        let ini = parse(&render(&Paths::at("/f"), "n", "mirror", "u", &fixed()));
        assert_eq!((ini["mirror.ENABLED"].as_str(), ini["actions.ENABLED"].as_str()), ("true", "false"));
        assert_eq!(ini["migrations.ALLOWED_DOMAINS"], "forge-record");
        assert_eq!(ini["actions.LOG_RETENTION_DAYS"], "14");
    }

    #[test]
    fn a_file_that_does_not_read_is_not_rewritten() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::at(dir.path());
        write(&paths, "a", "record", "u").unwrap();
        let mut bytes = std::fs::read(paths.app_ini()).unwrap();
        bytes.extend(b"; caf\xe9\n");
        std::fs::write(paths.app_ini(), &bytes).unwrap();
        assert!(read_secrets(&paths.app_ini()).is_err());
        assert!(write(&paths, "b", "record", "u").is_err());
        assert_eq!(std::fs::read(paths.app_ini()).unwrap(), bytes, "the original bytes stay");
        assert!(read_secrets(&dir.path().join("none.ini")).unwrap().is_empty(), "no file is a fresh install");
    }

    #[test]
    fn a_rewrite_keeps_the_secrets_and_new_ones_have_the_linux_lengths() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::at(dir.path());
        write(&paths, "a", "record", "u").unwrap();
        let first = read_secrets(&paths.app_ini()).unwrap();
        assert_eq!(first.len(), 4);
        assert_eq!(first["security.SECRET_KEY"].len(), 64);
        assert_eq!(first["security.INTERNAL_TOKEN"].len(), 86);
        assert_eq!(first["oauth2.JWT_SECRET"].len(), 43);
        write(&paths, "b", "record", "u").unwrap();
        assert_eq!(read_secrets(&paths.app_ini()).unwrap(), first);
        assert!(std::fs::read_to_string(paths.app_ini()).unwrap().contains("DOMAIN = b.local"));
    }

    #[test]
    fn a_stray_line_does_not_cost_the_secrets() {
        let ini = parse("garbage\n[security]\nSECRET_KEY = k\n= =\n");
        assert_eq!(ini["security.SECRET_KEY"], "k");
    }
}
