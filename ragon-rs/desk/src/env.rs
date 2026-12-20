//! What `ragon desk setup`, `add` and the first-use fetch need from the machine, in one value the
//! tests build by hand: the data directory, the air-gap level, where releases and wheels come from
//! and how to download them.

use std::path::{Path, PathBuf};

use crate::fetch::{Fetcher, HttpFetcher};

/// Where releases are published; `RAGON_RELEASE_REPO` overrides it, as for `ragon update`.
pub const RELEASE_REPO: &str = "dreamference/ragon";

/// Checks the signature chain of a per-target checksum file (`ragon update` runs the same check):
/// `(fetcher, release base URL, the checksum file's name, its bytes)`.
pub type SumsVerifier = fn(&dyn Fetcher, &str, &str, &[u8]) -> Result<(), String>;

/// The context of one desk command.
pub struct Env {
    /// `$CODEX_HOME`; the environment lives in its `desk/` directory.
    pub codex_home: PathBuf,
    /// Whether `/airgapped` is on: no command here then touches the network.
    pub airgapped: bool,
    /// The release assets' folder URL (no trailing slash).
    pub release_base: String,
    /// The Python package index's JSON API base (no trailing slash).
    pub index_base: String,
    /// The release target triple the assets are named after.
    pub target: String,
    /// The transport.
    pub fetcher: Box<dyn Fetcher>,
    /// The signature check; without one a network install is refused (fail closed).
    pub verifier: Option<SumsVerifier>,
    /// Whether a missing environment is fetched on first use (at `/airgapped off`).
    pub auto_fetch: bool,
    /// Where an office suite the user installed may be (absolute paths; the tests leave it empty).
    pub office_host_paths: Vec<PathBuf>,
}

impl Env {
    /// The `desk/` directory.
    pub fn desk_root(&self) -> PathBuf {
        self.codex_home.join("desk")
    }

    /// The environment of this process: the air-gap level of its session, the release repository
    /// from `RAGON_RELEASE_REPO` (`RAGON_DESK_RELEASE_BASE` and `RAGON_DESK_INDEX_BASE` name a
    /// mirror), and `RAGON_DESK_AUTOFETCH=0` to switch the first-use fetch off.
    pub fn from_process(codex_home: &Path, verifier: Option<SumsVerifier>) -> Result<Env, String> {
        let target = host_target().ok_or("there is no desk bundle for this platform")?;
        let nonempty = |name: &str| std::env::var(name).ok().filter(|value| !value.is_empty());
        let release_base = nonempty("RAGON_DESK_RELEASE_BASE").unwrap_or_else(|| {
            let repo = nonempty("RAGON_RELEASE_REPO").unwrap_or_else(|| RELEASE_REPO.to_string());
            format!("https://github.com/{repo}/releases/latest/download")
        });
        let index_base = nonempty("RAGON_DESK_INDEX_BASE").unwrap_or_else(|| "https://pypi.org/pypi".to_string());
        Ok(Env {
            codex_home: codex_home.to_path_buf(),
            airgapped: ragon_airgapped::resolve_for_command().level == ragon_airgapped::Level::On,
            release_base: release_base.trim_end_matches('/').to_string(),
            index_base: index_base.trim_end_matches('/').to_string(),
            target,
            fetcher: Box::new(HttpFetcher),
            verifier,
            auto_fetch: nonempty("RAGON_DESK_AUTOFETCH").as_deref() != Some("0"),
            office_host_paths: crate::office::host_candidates(),
        })
    }

    /// The bundle's file name.
    pub fn archive_name(&self) -> String {
        format!("ragon-desk-{}.tar.zst", self.target)
    }

    /// The per-target checksum file's name.
    pub fn sums_name(&self) -> String {
        format!("ragon-{}.sha256sums", self.target)
    }
}

/// The target triple of this machine, named as `ragon update` names it.
pub fn host_target() -> Option<String> {
    let system = match std::env::consts::OS {
        "linux" => "unknown-linux-gnu",
        "macos" => "apple-darwin",
        "windows" => "pc-windows-msvc",
        _ => return None,
    };
    matches!(std::env::consts::ARCH, "aarch64" | "x86_64").then(|| format!("{}-{system}", std::env::consts::ARCH))
}

/// The sentence every refusal at `/airgapped on` uses (specs/DREAMFERENCE_RAGON_DESK_WORK.md §4.2).
pub const NOT_INSTALLED_AIRGAPPED: &str = "the desk tools are not installed on this machine; `ragon desk setup --from <bundle>` installs them without the internet";

#[cfg(test)]
pub(crate) mod testing {
    use super::*;
    use crate::fetch::{self, Fetched};
    use std::io::Write;

    /// A transport that must never be reached (the air-gap tests).
    pub struct NoNetwork;

    impl Fetcher for NoNetwork {
        fn fetch(&self, url: &str, _: &mut (dyn Write + Send), _: u64) -> Result<Fetched, String> {
            panic!("the network was touched: {url}");
        }
    }

    /// A verifier that accepts the checksum file (the signature check has its own tests in the
    /// launcher, where `check_signed_sums` lives).
    pub fn accept_all(_: &dyn Fetcher, _: &str, _: &str, _: &[u8]) -> Result<(), String> {
        Ok(())
    }

    pub fn env(home: &Path, airgapped: bool, base: &str) -> Env {
        Env {
            codex_home: home.to_path_buf(),
            airgapped,
            release_base: base.to_string(),
            index_base: format!("{base}/pypi"),
            target: "x86_64-unknown-linux-gnu".to_string(),
            fetcher: Box::new(HttpFetcher),
            verifier: Some(accept_all),
            auto_fetch: true,
            office_host_paths: Vec::new(),
        }
    }

    pub fn env_without_network(home: &Path, airgapped: bool) -> Env {
        let mut env = env(home, airgapped, "http://127.0.0.1:9");
        env.fetcher = Box::new(NoNetwork);
        env
    }

    pub fn sums_line(bytes: &[u8], name: &str) -> String {
        format!("{}  {name}\n", fetch::sha256_hex(bytes))
    }
}

#[cfg(test)]
mod tests {
    use super::testing::env_without_network;
    use super::*;

    #[test]
    fn names_and_root_follow_the_target_and_codex_home() {
        let home = Path::new("codex-home");
        let mut env = env_without_network(home, false);
        assert_eq!(env.desk_root(), home.join("desk"));
        assert_eq!(env.archive_name(), "ragon-desk-x86_64-unknown-linux-gnu.tar.zst");
        assert_eq!(env.sums_name(), "ragon-x86_64-unknown-linux-gnu.sha256sums");
        env.target = "aarch64-apple-darwin".to_string();
        assert_eq!(env.archive_name(), "ragon-desk-aarch64-apple-darwin.tar.zst");
        assert_eq!(env.sums_name(), "ragon-aarch64-apple-darwin.sha256sums");
    }

    #[test]
    fn host_target_is_named_as_ragon_update_names_it() {
        let target = host_target();
        let supported = matches!(std::env::consts::OS, "linux" | "macos" | "windows")
            && matches!(std::env::consts::ARCH, "aarch64" | "x86_64");
        assert_eq!(target.is_some(), supported);
        if let Some(target) = target {
            let (arch, system) = target.split_once('-').unwrap();
            assert_eq!(arch, std::env::consts::ARCH);
            let expected = match std::env::consts::OS {
                "linux" => "unknown-linux-gnu",
                "macos" => "apple-darwin",
                _ => "pc-windows-msvc",
            };
            assert_eq!(system, expected);
        }
    }
}
