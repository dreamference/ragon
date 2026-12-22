//! `ragon desk setup --office`: the office suite (LibreOffice) the converters use, kept apart from
//! the bundle so the platform acquisition (an AppImage on Linux, the `.dmg` on macOS, the
//! installer on Windows; P1.4) plugs in behind [`OfficeSource`] without touching the setup flow.

use std::path::{Path, PathBuf};

use crate::env::Env;

/// What the user asked of `ragon desk setup --office`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OfficeRequest {
    /// `--yes`: consent given on the command line, no question asked.
    pub yes: bool,
    /// `--from <file>`: an installer the user already has (works at `/airgapped on`).
    pub from: Option<PathBuf>,
    /// `--sha256 <hex>` for that file.
    pub sha256: Option<String>,
}

/// Fetches and installs the office suite under `<desk>/office/` (or where the platform's own
/// installer puts it). [`crate::office_install::OfficeInstaller`] is the real one.
pub trait OfficeSource {
    /// Installs LibreOffice with consent. At `/airgapped on`, only a local installer is allowed.
    fn acquire(&self, env: &Env, desk_root: &Path, request: &OfficeRequest) -> Result<(), String>;
}

/// A source that installs nothing (tests, and builds with no installer).
pub struct NotYetAvailable;

impl OfficeSource for NotYetAvailable {
    fn acquire(&self, _env: &Env, _desk_root: &Path, _request: &OfficeRequest) -> Result<(), String> {
        Err("downloading the office suite is not available in this build; install LibreOffice yourself (it is found on its usual path) or place its AppImage in the desk tools' office/ folder".to_string())
    }
}

/// Where a LibreOffice the user installed usually is (absolute paths only, never PATH).
pub fn host_candidates() -> Vec<PathBuf> {
    let mut paths: Vec<PathBuf> = [
        "/usr/bin/soffice",
        "/usr/lib/libreoffice/program/soffice",
        "/opt/libreoffice/program/soffice",
        "/snap/bin/libreoffice",
        "/Applications/LibreOffice.app/Contents/MacOS/soffice",
        "C:\\Program Files\\LibreOffice\\program\\soffice.exe",
    ]
    .iter()
    .map(PathBuf::from)
    .collect();
    let var = |name: &str| std::env::var_os(name).filter(|value| !value.is_empty()).map(PathBuf::from);
    if let Some(home) = var("HOME").or_else(|| var("USERPROFILE")) {
        paths.push(home.join("Applications/LibreOffice.app/Contents/MacOS/soffice"));
    }
    if let Some(local) = var("LOCALAPPDATA") {
        paths.push(local.join("LibreOffice/program/soffice.exe"));
    }
    paths
}

/// Whether `--from <path>` names a LibreOffice installer (not a desk bundle).
pub fn looks_like_installer(path: &Path) -> bool {
    path.is_file()
        && path
            .file_name()
            .is_some_and(|name| name.to_string_lossy().to_ascii_lowercase().contains("libreoffice"))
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
pub fn setup_office(env: &Env, source: &dyn OfficeSource, host: &[PathBuf], request: &OfficeRequest) -> i32 {
    let root = env.desk_root();
    if let Some(found) = detect(&root, host)
        && !allows_mac_replacement(env, request)
    {
        println!("✅ The office suite is already there: {} (it is never updated silently)", found.display());
        return 0;
    }
    if env.airgapped && request.from.is_none() {
        eprintln!(
            "❌ LibreOffice is not installed, and /airgapped is on, so nothing is downloaded. Give an installer you already have with `ragon desk setup --office --from <file> --sha256 <hex>`, or install LibreOffice on this machine, then run `ragon desk setup --office` again. {}",
            TEXT_ONLY_NOTE
        );
        return 2;
    }
    match source.acquire(env, &root, request) {
        Ok(()) => {
            println!("✅ The office suite is installed.");
            0
        }
        Err(error) => {
            eprintln!("❌ {error}\n   {TEXT_ONLY_NOTE}");
            1
        }
    }
}

/// An explicit local DMG can replace the per-user app when the user has opted in.
fn allows_mac_replacement(env: &Env, request: &OfficeRequest) -> bool {
    let local_dmg = request.from.as_deref().and_then(Path::extension).is_some_and(|ext| ext.eq_ignore_ascii_case("dmg"));
    if !local_dmg || !env.target.ends_with("-apple-darwin") {
        return false;
    }
    std::fs::read_to_string(env.codex_home.join("config.toml"))
        .ok()
        .and_then(|text| text.parse::<toml::Table>().ok())
        .and_then(|config| config.get("features")?.get("desk_office")?.as_bool())
        == Some(true)
}

/// What every refusal says checks do without the suite (§5.3).
pub const TEXT_ONLY_NOTE: &str = "Until then, checks say \"Looked at as text only: LibreOffice is not installed\".";

#[cfg(test)]
mod tests {
    use super::*;
    use crate::env::testing::{env, env_without_network};
    use std::cell::Cell;

    struct Counting(Cell<u32>);
    impl OfficeSource for Counting {
        fn acquire(&self, _: &Env, root: &Path, _: &OfficeRequest) -> Result<(), String> {
            self.0.set(self.0.get() + 1);
            std::fs::create_dir_all(root.join("office")).unwrap();
            std::fs::write(root.join("office/soffice"), b"").unwrap();
            Ok(())
        }
    }

    #[test]
    fn detect_prefers_the_desk_copy_then_the_host_and_skips_directories() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path();
        let host = root.join("host-soffice");
        assert_eq!(detect(root, &[host.clone()]), None);
        std::fs::write(&host, b"").unwrap();
        assert_eq!(detect(root, &[root.join("nope"), host.clone()]), Some(host.clone()));
        std::fs::create_dir_all(root.join("office/soffice")).unwrap();
        assert_eq!(detect(root, &[host.clone()]), Some(host.clone()), "a directory is no program");
        std::fs::write(root.join("office/LibreOffice.AppImage"), b"").unwrap();
        assert_eq!(detect(root, &[host.clone()]), Some(root.join("office/LibreOffice.AppImage")));
        std::fs::write(root.join("office/soffice.exe"), b"").unwrap();
        assert_eq!(detect(root, &[host]), Some(root.join("office/soffice.exe")));
    }

    #[test]
    fn an_installer_is_a_file_named_libreoffice_in_any_case() {
        let dir = tempfile::tempdir().unwrap();
        let named = dir.path().join("LibreOffice_24.2_Win_x86-64.msi");
        let other = dir.path().join("ragon-desk-x86_64.tar.zst");
        let folder = dir.path().join("libreoffice-dir");
        std::fs::write(&named, b"").unwrap();
        std::fs::write(&other, b"").unwrap();
        std::fs::create_dir(&folder).unwrap();
        assert!(looks_like_installer(&named));
        assert!(!looks_like_installer(&other));
        assert!(!looks_like_installer(&folder), "a folder is not an installer");
        assert!(!looks_like_installer(&dir.path().join("libreoffice-missing.msi")));
    }

    #[test]
    fn host_candidates_are_the_usual_paths_only_and_never_a_path_search() {
        let paths = host_candidates();
        for usual in ["/usr/bin/soffice", "/Applications/LibreOffice.app/Contents/MacOS/soffice"] {
            assert!(paths.contains(&PathBuf::from(usual)), "{usual}");
        }
        assert!(paths.iter().all(|path| path.to_string_lossy().to_ascii_lowercase().contains("soffice") || path.to_string_lossy().to_ascii_lowercase().contains("libreoffice")));
    }

    #[test]
    fn an_installed_office_suite_needs_no_download() {
        let home = tempfile::tempdir().unwrap();
        let host = home.path().join("host-soffice");
        std::fs::write(&host, b"").unwrap();
        let source = Counting(Cell::new(0));
        assert_eq!(setup_office(&env(home.path(), false, "http://127.0.0.1:9"), &source, &[host], &OfficeRequest::default()), 0);
        assert_eq!(source.0.get(), 0);
    }

    #[test]
    fn air_gapped_refuses_the_download_but_accepts_a_placed_install() {
        let home = tempfile::tempdir().unwrap();
        let source = Counting(Cell::new(0));
        let off_network = env_without_network(home.path(), true);
        assert_eq!(setup_office(&off_network, &source, &[], &OfficeRequest::default()), 2);
        assert_eq!(source.0.get(), 0);
        std::fs::create_dir_all(home.path().join("desk/office")).unwrap();
        std::fs::write(home.path().join("desk/office/LibreOffice.AppImage"), b"").unwrap();
        assert_eq!(setup_office(&off_network, &source, &[], &OfficeRequest::default()), 0);
    }

    #[test]
    fn the_seam_is_called_at_airgapped_off_and_the_default_reports_not_yet() {
        let home = tempfile::tempdir().unwrap();
        let source = Counting(Cell::new(0));
        let on_network = env(home.path(), false, "http://127.0.0.1:9");
        assert_eq!(setup_office(&on_network, &source, &[], &OfficeRequest::default()), 0);
        assert_eq!(source.0.get(), 1);
        let other = tempfile::tempdir().unwrap();
        assert_eq!(setup_office(&env(other.path(), false, "http://127.0.0.1:9"), &NotYetAvailable, &[], &OfficeRequest::default()), 1);
    }

    #[test]
    fn an_installer_is_a_file_with_libreoffice_in_its_name_in_any_case() {
        let dir = tempfile::tempdir().unwrap();
        let named = dir.path().join("LibreOffice_24.8_Win_x64.msi");
        let other = dir.path().join("desk-bundle.tar.zst");
        let folder = dir.path().join("libreoffice-folder");
        std::fs::write(&named, b"").unwrap();
        std::fs::write(&other, b"").unwrap();
        std::fs::create_dir(&folder).unwrap();
        assert!(looks_like_installer(&named));
        assert!(!looks_like_installer(&other), "a desk bundle is not an installer");
        assert!(!looks_like_installer(&folder), "a folder is not an installer");
        assert!(!looks_like_installer(&dir.path().join("libreoffice-missing.msi")));
    }

    #[test]
    fn detect_prefers_the_desk_copy_and_ignores_folders_and_missing_files() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("desk");
        let host = dir.path().join("host-soffice");
        assert_eq!(detect(&root, std::slice::from_ref(&host)), None, "nothing anywhere");
        std::fs::create_dir_all(root.join("office/soffice")).unwrap();
        assert_eq!(detect(&root, &[]), None, "a folder named soffice is not the suite");
        std::fs::write(&host, b"").unwrap();
        assert_eq!(detect(&root, &[dir.path().join("absent"), host.clone()]), Some(host.clone()), "the first host file that exists");
        std::fs::write(root.join("office/soffice.exe"), b"").unwrap();
        assert_eq!(detect(&root, &[host]), Some(root.join("office/soffice.exe")), "the desk copy wins over the host's");
    }

    #[test]
    fn host_candidates_are_the_known_soffice_places_without_the_path() {
        let paths = host_candidates();
        assert!(paths.iter().any(|path| path.ends_with("LibreOffice.app/Contents/MacOS/soffice")));
        assert!(paths.contains(&PathBuf::from("/usr/bin/soffice")));
        assert!(paths.len() >= 6);
    }
}
