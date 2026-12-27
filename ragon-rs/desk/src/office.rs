//! `ragon desk setup --office`: the office suite (LibreOffice) the converters use, kept apart from
//! the bundle so the platform acquisition (an AppImage on Linux, the `.dmg` on macOS, the
//! installer on Windows; P1.4) plugs in behind [`OfficeSource`] without touching the setup flow.

use std::path::{Path, PathBuf};

use crate::env::Env;

const SYSTEM_MAC_PROGRAM: &str = "/Applications/LibreOffice.app/Contents/MacOS/soffice";
const SYSTEM_WINDOWS_PROGRAM: &str = r"C:\Program Files\LibreOffice\program\soffice.exe";
const MAC_PROGRAM: &str = "LibreOffice.app/Contents/MacOS/soffice";
const WINDOWS_PROGRAM: &str = "LibreOffice/program/soffice.exe";

/// The user's opt-in to additional discovery layouts in the Desk runtime.
pub(crate) fn extended_discovery(codex_home: &Path) -> bool {
    std::fs::read_to_string(codex_home.join("config.toml"))
        .ok()
        .and_then(|text| text.parse::<toml::Table>().ok())
        .and_then(|config| config.get("features")?.get("desk_office")?.as_bool())
        == Some(true)
}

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
    host_candidates_with_layouts(false)
}

pub(crate) fn host_candidates_with_layouts(extended: bool) -> Vec<PathBuf> {
    host_candidates_for(extended, std::env::consts::OS, |name| {
        std::env::var_os(name).filter(|value| !value.is_empty()).map(PathBuf::from)
    })
}

fn host_candidates_for(extended: bool, os: &str, var: impl Fn(&str) -> Option<PathBuf>) -> Vec<PathBuf> {
    // As `ragon_airgapped::home_dir`, for a given system.
    let (first, second) = if os == "windows" { ("USERPROFILE", "HOME") } else { ("HOME", "USERPROFILE") };
    let home = var(first).or_else(|| var(second));
    let local = var("LOCALAPPDATA");
    if extended && os == "macos" {
        return home
            .into_iter()
            .map(|base| base.join("Applications").join(MAC_PROGRAM))
            .chain(std::iter::once(PathBuf::from(SYSTEM_MAC_PROGRAM)))
            .collect();
    }
    if extended && os == "windows" {
        let local = local.filter(|base| local_absolute(base));
        return [var("ProgramFiles"), var("ProgramFiles(x86)"), local.clone()]
            .into_iter()
            .flatten()
            .filter(|base| local_absolute(base))
            .map(|base| base.join(WINDOWS_PROGRAM))
            .chain(local.map(|base| base.join("Programs").join(WINDOWS_PROGRAM)))
            .chain(std::iter::once(PathBuf::from(SYSTEM_WINDOWS_PROGRAM)))
            .collect();
    }
    let mut paths: Vec<PathBuf> = [
        "/usr/bin/soffice",
        "/usr/lib/libreoffice/program/soffice",
        "/opt/libreoffice/program/soffice",
        "/snap/bin/libreoffice",
        SYSTEM_MAC_PROGRAM,
        SYSTEM_WINDOWS_PROGRAM,
    ]
    .iter()
    .map(PathBuf::from)
    .collect();
    if let Some(home) = home {
        paths.push(home.join("Applications").join(MAC_PROGRAM));
    }
    if let Some(base) = local.filter(|base| base.is_absolute()) {
        paths.push(base.join(WINDOWS_PROGRAM));
    }
    paths
}

fn local_absolute(path: &Path) -> bool {
    let raw = path.as_os_str().to_string_lossy();
    path.is_absolute() && !raw.starts_with("//") && !raw.starts_with(r"\\")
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

pub(crate) fn detect_for_env(env: &Env, host: &[PathBuf]) -> Option<PathBuf> {
    detect_for(&env.desk_root(), host, env.office_layout)
}

fn detect_for(desk_root: &Path, host: &[PathBuf], layout_os: Option<&str>) -> Option<PathBuf> {
    let names = match layout_os {
        Some("macos") => ["soffice", MAC_PROGRAM],
        Some("windows") => ["soffice.exe", "program/soffice.exe"],
        _ => return detect(desk_root, host),
    };
    names
        .into_iter()
        .map(|name| desk_root.join("office").join(name))
        .chain(host.iter().cloned())
        .find(|path| executable(path))
}

fn executable(path: &Path) -> bool {
    if !path.is_file() {
        return false;
    }
    #[cfg(unix)]
    return rustix::fs::access(path, rustix::fs::Access::EXEC_OK).is_ok();
    #[cfg(not(unix))]
    true
}

/// Runs `--office`; returns the exit code.
pub fn setup_office(env: &Env, source: &dyn OfficeSource, host: &[PathBuf], request: &OfficeRequest) -> i32 {
    let root = env.desk_root();
    if let Some(found) = detect_for_env(env, host)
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
    extended_discovery(&env.codex_home)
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
    fn extended_layouts_require_a_true_office_feature() {
        use std::fs;

        let home = tempfile::tempdir().unwrap();
        let config_path = home.path().join("config.toml");
        let root = home.path().join("desk");
        let local = home.path().join("LocalAppData");
        let program_files = home.path().join("Program Files");
        let candidates = |name: &str| match name {
            "LOCALAPPDATA" => Some(local.clone()),
            "ProgramFiles" => Some(program_files.clone()),
            "ProgramFiles(x86)" => Some(PathBuf::from("relative")),
            _ => None,
        };
        let fixtures = [
            ("macos", root.join("office").join(MAC_PROGRAM)),
            ("windows", root.join("office/program/soffice.exe")),
            ("windows", local.join("Programs").join(WINDOWS_PROGRAM)),
            ("windows", program_files.join(WINDOWS_PROGRAM)),
        ];
        for (os, path) in fixtures {
            fs::create_dir_all(&path).unwrap();
            let fixture_hosts = |enabled| {
                host_candidates_for(enabled, os, candidates)
                    .into_iter()
                    .filter(|path| path.starts_with(home.path()))
                    .collect::<Vec<_>>()
            };
            assert_eq!(detect_for(&root, &fixture_hosts(true), Some(os)), None, "{path:?}");
            fs::remove_dir(&path).unwrap();
            fs::write(&path, b"").unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
            }
            for (config, enabled) in [
                (None, false),
                (Some("[features]\ndesk_office = false\n"), false),
                (Some("[features]\ndesk_office = \"true\"\n"), false),
                (Some("[features]\ndesk_office = true\n["), false),
                (Some("[features]\ndesk_office = true\n"), true),
                (Some("[features]\ndesk_office = true\nother = { enabled = true, }\n"), true),
            ] {
                if let Some(text) = config {
                    fs::write(&config_path, text).unwrap();
                }
                let actual = extended_discovery(home.path());
                assert_eq!(
                    detect_for(&root, &fixture_hosts(actual), actual.then_some(os)),
                    enabled.then(|| path.clone()),
                    "{config:?}: {path:?}",
                );
            }
            fs::remove_file(&path).unwrap();
            fs::remove_file(&config_path).unwrap();
        }
    }

    #[test]
    fn setup_finds_an_extended_layout_only_when_the_environment_enables_it() {
        for (os, program) in [("macos", MAC_PROGRAM), ("windows", "program/soffice.exe")] {
            for enabled in [false, true] {
                let home = tempfile::tempdir().unwrap();
                let mut env = env_without_network(home.path(), false);
                env.office_layout = enabled.then_some(os);
                let path = env.desk_root().join("office").join(program);
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                std::fs::write(&path, b"").unwrap();
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
                }
                assert_eq!(detect_for_env(&env, &[]), enabled.then(|| path.clone()), "{os}");
                let source = Counting(Cell::new(0));
                assert_eq!(setup_office(&env, &source, &[], &OfficeRequest::default()), 0, "{os}");
                assert_eq!(source.0.get(), u32::from(!enabled), "{os}: an install that is found is not fetched again");
            }
        }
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
    fn the_applications_folder_is_in_the_profile_folder_on_windows_when_home_names_another_one() {
        let var = |name: &str| match name {
            "HOME" => Some(PathBuf::from("/shell-home")),
            "USERPROFILE" => Some(PathBuf::from("/profile")),
            _ => None,
        };
        let has = |os, home: &str| {
            host_candidates_for(false, os, var).contains(&Path::new(home).join("Applications").join(MAC_PROGRAM))
        };
        assert!(has("windows", "/profile") && !has("windows", "/shell-home"));
        assert!(has("linux", "/shell-home") && !has("linux", "/profile"));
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
