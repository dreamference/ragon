//! Forgejo's own command line, run on the node (the Linux nodes run the same commands with
//! `docker exec`, dreamference/forge/forge_container.py), and the accounts the setup makes
//! (dreamference/forge/forge_accounts.py: `forge-admin` with an all-scope token, then `owner`).

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use crate::settings::{Paths, write_private};

pub const OWNER: &str = "owner";
pub const ADMIN: &str = "forge-admin";
pub const EMAIL_DOMAIN: &str = "forge.invalid";
pub const PASSWORD_LENGTH: u32 = 24;

/// The forge binary with the node's config, work path, environment and PATH.
#[derive(Clone, Debug)]
pub struct Forgejo {
    pub program: PathBuf,
    pub paths: Paths,
    pub env: Vec<(String, String)>,
    pub path_prefix: Vec<PathBuf>,
}

impl Forgejo {
    pub fn new(paths: &Paths, install: &Path) -> Forgejo {
        let program = install.join(if cfg!(windows) { "forgejo.exe" } else { "forgejo" });
        let data = paths.data().to_string_lossy().into_owned();
        // The node's git config never reaches the forge's git (core.autocrlf=true in MinGit's).
        let env = vec![
            ("GIT_CONFIG_NOSYSTEM".to_string(), "1".to_string()),
            ("FORGEJO_WORK_DIR".to_string(), data.clone()),
            // Forgejo ends at once without a home, and Windows sets no HOME. It gets the data
            // folder, as in macOS's launchd job, and never the profile of the person who starts it.
            ("HOME".to_string(), data),
        ];
        // MinGit-busybox's git, then busybox as sh and awk for the repository hooks.
        let path_prefix = vec![install.join("git").join("cmd"), install.join("bin")];
        Forgejo { program, paths: paths.clone(), env, path_prefix }
    }

    /// The command for `forgejo <args>` against this node's config and work path.
    pub fn command(&self, args: &[&str]) -> Command {
        let mut cmd = Command::new(&self.program);
        cmd.args(args)
            .arg("--config")
            .arg(self.paths.app_ini())
            .arg("--work-path")
            .arg(self.paths.data())
            .current_dir(self.paths.data());
        for (k, v) in &self.env {
            cmd.env(k, v);
        }
        let old = std::env::var_os("PATH").unwrap_or_default();
        let mut dirs: Vec<PathBuf> = self.path_prefix.clone();
        dirs.extend(std::env::split_paths(&old));
        if let Ok(joined) = std::env::join_paths(dirs) {
            cmd.env("PATH", joined);
        }
        cmd
    }

    pub fn run(&self, args: &[&str]) -> std::io::Result<Output> {
        self.command(args).output()
    }

    /// `forgejo admin user create` with a generated password; the password, or None.
    pub fn create_user(&self, username: &str, admin: bool) -> Option<String> {
        let email = format!("{username}@{EMAIL_DOMAIN}");
        let length = PASSWORD_LENGTH.to_string();
        let mut args = vec![
            "admin",
            "user",
            "create",
            "--username",
            username,
            "--email",
            &email,
            "--random-password",
            "--random-password-length",
            &length,
            "--must-change-password=false",
        ];
        if admin {
            args.push("--admin");
        }
        let out = self.run(&args).ok().filter(|o| o.status.success())?;
        generated_password(&String::from_utf8_lossy(&out.stdout))
    }

    /// `forgejo admin user generate-access-token --raw`; the token, or None.
    pub fn generate_token(&self, username: &str, name: &str, scopes: &str) -> Option<String> {
        let args = [
            "admin",
            "user",
            "generate-access-token",
            "--username",
            username,
            "--token-name",
            name,
            "--scopes",
            scopes,
            "--raw",
        ];
        let out = self.run(&args).ok().filter(|o| o.status.success())?;
        let text = String::from_utf8_lossy(&out.stdout);
        let last = text.trim().lines().last()?.trim().to_string();
        (last.len() == 40 && last.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))).then_some(last)
    }

    /// Rewrites every repository's hooks for this binary and config (after a restore or a move:
    /// the hooks name the forge binary's path).
    pub fn regenerate_hooks(&self) -> bool {
        self.run(&["admin", "regenerate", "hooks"]).map(|o| o.status.success()).unwrap_or(false)
    }
}

/// The password in `admin user create --random-password`'s output.
pub fn generated_password(stdout: &str) -> Option<String> {
    let start = stdout.find("generated random password is '")? + "generated random password is '".len();
    let rest = &stdout[start..];
    let end = rest.find('\'')?;
    (end > 0).then(|| rest[..end].to_string())
}

/// A secret file's value; None when the file is absent or empty. A file that is there but does
/// not read is an error, never "absent": a backup would leave it out and prune the set that has
/// it, and the account setup would make a new one over it.
pub fn read_secret(paths: &Paths, name: &str) -> Result<Option<String>, String> {
    let path = paths.secrets().join(name);
    match std::fs::read_to_string(&path) {
        Ok(text) => Ok(Some(text.trim().to_string()).filter(|s| !s.is_empty())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("{} is there but does not read: {e}", path.display())),
    }
}

pub fn write_secret(paths: &Paths, name: &str, value: &str) -> std::io::Result<()> {
    write_private(&paths.secrets().join(name), value)
}

/// Makes `forge-admin` and its token, then `owner`, when they do not exist yet; resumable after an
/// interrupted run, as on Linux. Returns the owner's password when this call made it (shown once).
pub fn ensure_accounts(forgejo: &Forgejo) -> Result<Option<String>, String> {
    let paths = &forgejo.paths;
    if read_secret(paths, "admin-token")?.is_none() {
        if read_secret(paths, "admin-password")?.is_none() {
            if let Some(password) = forgejo.create_user(ADMIN, true) {
                write_secret(paths, "admin-password", &password).map_err(|e| e.to_string())?;
            }
        }
        let token = forgejo
            .generate_token(ADMIN, "ragon-admin", "all")
            .ok_or_else(|| format!("could not create the forge's `{ADMIN}` account or its access token"))?;
        write_secret(paths, "admin-token", &token).map_err(|e| e.to_string())?;
    }
    if read_secret(paths, "owner-password")?.is_some() {
        return Ok(None);
    }
    let password =
        forgejo.create_user(OWNER, false).ok_or_else(|| format!("could not create the forge's `{OWNER}` account"))?;
    write_secret(paths, "owner-password", &password).map_err(|e| e.to_string())?;
    Ok(Some(password))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_generated_password_is_read_from_forgejos_line() {
        let out = "2026/12/15 ... generated random password is 'abc DEF-123'\nNew user 'owner' has been successfully created!\n";
        assert_eq!(generated_password(out).as_deref(), Some("abc DEF-123"));
        assert_eq!(generated_password("no password here"), None);
    }

    #[test]
    fn every_command_names_the_config_and_work_path() {
        let f = Forgejo::new(&Paths::at("/f"), Path::new("/i/forge"));
        let cmd = f.command(&["dump"]);
        let args: Vec<String> = cmd.get_args().map(|a| a.to_string_lossy().replace('\\', "/")).collect();
        assert_eq!(args, ["dump", "--config", "/f/data/custom/conf/app.ini", "--work-path", "/f/data"]);
        assert!(cmd.get_envs().any(|(k, v)| k == "GIT_CONFIG_NOSYSTEM" && v.is_some_and(|v| v == "1")));
    }

    #[test]
    fn every_command_has_the_forges_own_folder_as_its_home() {
        let paths = Paths::at("/f");
        let f = Forgejo::new(&paths, Path::new("/i/forge"));
        for cmd in [f.command(&["admin", "user", "list"]), crate::serve::web_command(&f)] {
            let home = cmd.get_envs().find(|(k, _)| *k == "HOME").and_then(|(_, v)| v);
            assert_eq!(home, Some(paths.data().as_os_str()));
        }
    }
}
