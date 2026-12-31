//! The clean browser on a Mac whose administrator forces Chromium's `UserDataDir`. runs/586.sh copies this
//! file into the tests of ragon-browser and names the browser and the folder of the policy.
#![cfg(target_os = "macos")]

use ragon_browser::clean::{CleanBrowser, Mode};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

fn named(variable: &str) -> PathBuf {
    std::env::var_os(variable).unwrap_or_else(|| panic!("set {variable}")).into()
}

/// A home with the switch on, below a folder that no other account may write to.
fn home() -> (tempfile::TempDir, PathBuf) {
    let root = tempfile::Builder::new()
        .permissions(std::fs::Permissions::from_mode(0o700))
        .tempdir_in(std::env::temp_dir().canonicalize().unwrap())
        .unwrap();
    let home = root.path().join("home");
    std::fs::create_dir(&home).unwrap();
    std::fs::set_permissions(&home, std::fs::Permissions::from_mode(0o700)).unwrap();
    std::fs::write(home.join("config.toml"), "[features]\nbrowser_airgap_layers = true\n").unwrap();
    (root, home)
}

fn entries(folder: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(folder).unwrap().map(|entry| entry.unwrap().path()).collect()
}

#[test]
fn without_the_policy_the_browser_opens_the_prepared_profile() {
    let (_root, home) = home();
    CleanBrowser::launch(&named("PROOF_BROWSER"), &home, Mode::Headless)
        .unwrap_or_else(|error| panic!("the browser did not start: {error}"))
        .close()
        .unwrap();
    assert!(home.join("browser/profile-background-off/Local State").is_file());
}

#[test]
fn a_forced_profile_folder_is_refused_before_the_browser_starts() {
    let policy = named("PROOF_POLICY_FOLDER");
    assert_eq!(entries(&policy), Vec::<PathBuf>::new());
    let (_root, home) = home();
    let start = Instant::now();
    let Err(error) = CleanBrowser::launch(&named("PROOF_BROWSER"), &home, Mode::Headless) else {
        panic!("the browser started under the policy");
    };
    eprintln!("refused after {:?}: {error}", start.elapsed());
    assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied);
    assert!(error.to_string().contains("the policy UserDataDir"), "{error}");
    // A browser that had started would write there within this time.
    std::thread::sleep(Duration::from_secs(5));
    assert_eq!(entries(&policy), Vec::<PathBuf>::new());
}
