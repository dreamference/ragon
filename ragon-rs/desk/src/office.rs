//! `ragon desk setup --office`: the office suite (LibreOffice) the converters use, kept apart from
//! the bundle so the platform acquisition (an AppImage on Linux, the `.dmg` on macOS, the
//! installer on Windows; P1.4) plugs in behind [`OfficeSource`] without touching the setup flow.

use std::path::{Path, PathBuf};

use crate::env::Env;

/// Fetches and installs the office suite under `<desk>/office/`. P1.4 supplies the real one.
pub trait OfficeSource {
    /// Installs LibreOffice into `desk_root/office`. Called only at `/airgapped off`, when no
    /// install was found.
    fn acquire(&self, env: &Env, desk_root: &Path) -> Result<(), String>;
}

/// The source of this build: no download exists yet.
pub struct NotYetAvailable;

impl OfficeSource for NotYetAvailable {
    fn acquire(&self, _env: &Env, _desk_root: &Path) -> Result<(), String> {
        Err("downloading the office suite is not available in this build yet; install LibreOffice yourself (it is found on its usual path) or place its AppImage in the desk tools' office/ folder".to_string())
    }
}

/// Where a LibreOffice the user installed usually is (absolute paths only, never PATH).
pub fn host_candidates() -> Vec<PathBuf> {
    [
        "/usr/bin/soffice",
        "/usr/lib/libreoffice/program/soffice",
        "/opt/libreoffice/program/soffice",
        "/snap/bin/libreoffice",
        "/Applications/LibreOffice.app/Contents/MacOS/soffice",
        "C:\\Program Files\\LibreOffice\\program\\soffice.exe",
    ]
    .iter()
    .map(PathBuf::from)
    .collect()
}

/// The office suite found under the desk tools, else on the host.
pub fn detect(desk_root: &Path, host: &[PathBuf]) -> Option<PathBuf> {
    ["office/soffice", "office/soffice.exe", "office/LibreOffice.AppImage"]
        .iter()
        .map(|name| desk_root.join(name))
        .chain(host.iter().cloned())
        .find(|path| path.is_file())
}

/// Runs `--office`; returns the exit code.
pub fn setup_office(env: &Env, source: &dyn OfficeSource, host: &[PathBuf]) -> i32 {
    setup_with_discovery(env, source, || Ok(detect(&env.desk_root(), host)))
}

pub(crate) fn setup_with_discovery(
    env: &Env,
    source: &dyn OfficeSource,
    discover: impl Fn() -> Result<Option<PathBuf>, String>,
) -> i32 {
    let root = env.desk_root();
    let found = match discover() {
        Ok(found) => found,
        Err(error) => {
            eprintln!("❌ {error}");
            return 1;
        }
    };
    if let Some(found) = found {
        println!("✅ The office suite is already there: {}", found.display());
        return 0;
    }
    if env.airgapped {
        eprintln!(
            "❌ LibreOffice is not installed, and /airgapped is on, so nothing is downloaded. Put its AppImage or its soffice folder in {} (or install LibreOffice on this machine), then run `ragon desk setup --office` again.",
            root.join("office").display()
        );
        return 2;
    }
    match source.acquire(env, &root).and_then(|()| {
        discover()?.ok_or_else(|| "could not find LibreOffice after installation".to_string())
    }) {
        Ok(found) => {
            println!("✅ The office suite is installed at {}", found.display());
            0
        }
        Err(error) => {
            eprintln!("❌ {error}");
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::env::testing::{env, env_without_network};
    use std::cell::Cell;

    struct Counting(Cell<u32>);
    impl OfficeSource for Counting {
        fn acquire(&self, _: &Env, root: &Path) -> Result<(), String> {
            self.0.set(self.0.get() + 1);
            std::fs::create_dir_all(root.join("office")).unwrap();
            std::fs::write(root.join("office/soffice"), b"").unwrap();
            Ok(())
        }
    }

    #[test]
    fn successful_installer_without_a_discoverable_suite_is_an_error() {
        let home = tempfile::tempdir().unwrap();
        let env = env_without_network(home.path(), false);
        let source = Counting(Cell::new(0));
        assert_eq!(setup_with_discovery(&env, &source, || Ok(None)), 1);
        assert_eq!(source.0.get(), 1);
    }

    #[test]
    fn an_installed_office_suite_needs_no_download() {
        let home = tempfile::tempdir().unwrap();
        let host = home.path().join("host-soffice");
        std::fs::write(&host, b"").unwrap();
        let source = Counting(Cell::new(0));
        assert_eq!(setup_office(&env(home.path(), false, "http://127.0.0.1:9"), &source, &[host]), 0);
        assert_eq!(source.0.get(), 0);
    }

    #[test]
    fn air_gapped_refuses_the_download_but_accepts_a_placed_install() {
        let home = tempfile::tempdir().unwrap();
        let source = Counting(Cell::new(0));
        let off_network = env_without_network(home.path(), true);
        assert_eq!(setup_office(&off_network, &source, &[]), 2);
        assert_eq!(source.0.get(), 0);
        std::fs::create_dir_all(home.path().join("desk/office")).unwrap();
        std::fs::write(home.path().join("desk/office/LibreOffice.AppImage"), b"").unwrap();
        assert_eq!(setup_office(&off_network, &source, &[]), 0);
    }

    #[test]
    fn the_seam_is_called_at_airgapped_off_and_the_default_reports_not_yet() {
        let home = tempfile::tempdir().unwrap();
        let source = Counting(Cell::new(0));
        let on_network = env(home.path(), false, "http://127.0.0.1:9");
        assert_eq!(setup_office(&on_network, &source, &[]), 0);
        assert_eq!(source.0.get(), 1);
        let other = tempfile::tempdir().unwrap();
        assert_eq!(setup_office(&env(other.path(), false, "http://127.0.0.1:9"), &NotYetAvailable, &[]), 1);
    }
}
