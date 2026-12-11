//! `ragon desk setup`: installs the desk environment from a bundle or from the release, and the
//! first-use fetch that does the same once, under a lock, when a desk tool is missing.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use crate::bundle::{self, Limits};
use crate::env::{Env, NOT_INSTALLED_AIRGAPPED};
use crate::fetch::{self, Fetched};
use crate::office::{self, OfficeSource};

/// The largest bundle the release download accepts.
pub const MAX_ARCHIVE_BYTES: u64 = 4 * 1024 * 1024 * 1024;
/// The largest checksum file or signature the download accepts.
pub const MAX_SMALL_BYTES: u64 = 1024 * 1024;
const MIN_CAP_BYTES: u64 = 64 * 1024 * 1024;
const LINUX_MAX_CAP_BYTES: u64 = 4 * 1024 * 1024 * 1024;

/// The usage line of `ragon desk setup`.
pub const USAGE: &str = "Usage: ragon desk setup [--from <bundle file or folder>] [--sha256 <hex>] [--office [--yes]] [--memory-cap <size>]";

/// Parsed `ragon desk setup` arguments.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct SetupArgs {
    pub from: Option<PathBuf>,
    pub sha256: Option<String>,
    pub office: bool,
    /// `--yes`: the user already agreed to the office download (only with `--office`).
    pub yes: bool,
    pub memory_cap: Option<String>,
}

/// Parses the arguments after `setup`; every unknown argument is an error.
pub fn parse_args(args: &[String]) -> Result<SetupArgs, String> {
    let mut parsed = SetupArgs::default();
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        let (flag, inline) = match arg.split_once('=') {
            Some((flag, value)) if flag.starts_with("--") => (flag, Some(value.to_string())),
            _ => (arg.as_str(), None),
        };
        let mut value = |name: &str| {
            inline
                .clone()
                .or_else(|| iter.next().cloned())
                .ok_or_else(|| format!("{name} needs a value"))
        };
        match flag {
            "--from" => parsed.from = Some(PathBuf::from(value("--from")?)),
            "--sha256" => {
                let digest = value("--sha256")?.to_ascii_lowercase();
                if !fetch::is_sha256(&digest) {
                    return Err("--sha256 needs 64 hexadecimal digits".to_string());
                }
                parsed.sha256 = Some(digest);
            }
            "--memory-cap" => parsed.memory_cap = Some(parse_memory_cap(&value("--memory-cap")?, cfg!(target_os = "linux"))?),
            "--office" if inline.is_none() => parsed.office = true,
            "--yes" if inline.is_none() => parsed.yes = true,
            _ => return Err(format!("unknown argument {arg}")),
        }
    }
    if parsed.yes && !parsed.office {
        return Err("--yes goes with --office".to_string());
    }
    if parsed.sha256.is_some() && parsed.from.is_none() {
        return Err("--sha256 goes with --from".to_string());
    }
    Ok(parsed)
}

/// Validates a memory cap as the desk dispatcher reads it (a number with an optional K, M or G
/// and an optional `B`/`iB`) and returns the text to store. At least 64 MiB; on Linux at most
/// 4 GiB, the limit the dispatcher enforces there.
pub fn parse_memory_cap(text: &str, linux: bool) -> Result<String, String> {
    let text = text.trim();
    let digits = text.chars().take_while(char::is_ascii_digit).count();
    let (number, rest) = text.split_at(digits);
    let rest = rest.to_ascii_uppercase();
    let (unit, tail) = match rest.chars().next() {
        Some(unit @ ('K' | 'M' | 'G')) => (Some(unit), &rest[1..]),
        _ => (None, rest.as_str()),
    };
    if number.is_empty() || number.len() > 12 || !matches!(tail, "" | "B" | "IB") {
        return Err("a memory cap looks like 512M or 4G".to_string());
    }
    let factor: u64 = match unit {
        None => 1,
        Some('K') => 1 << 10,
        Some('M') => 1 << 20,
        _ => 1 << 30,
    };
    let bytes = number
        .parse::<u64>()
        .ok()
        .and_then(|count| count.checked_mul(factor))
        .ok_or("that memory cap is too large")?;
    if bytes < MIN_CAP_BYTES {
        return Err("a memory cap must be at least 64M".to_string());
    }
    if linux && bytes > LINUX_MAX_CAP_BYTES {
        return Err("on Linux the memory cap is at most 4G".to_string());
    }
    Ok(format!("{number}{}", unit.map(String::from).unwrap_or_default()))
}

/// Whether the desk environment is installed: its Python and its dispatcher are there.
pub fn is_installed(desk_root: &Path) -> bool {
    let python = desk_root.join(if cfg!(windows) { "python/python.exe" } else { "python/bin/python3" });
    python.is_file() && desk_root.join("bin/desk_tool.py").is_file()
}

/// Writes the memory-cap file atomically.
pub fn write_memory_cap(desk_root: &Path, cap: &str) -> Result<(), String> {
    let temp = desk_root.join(".memory-cap.tmp");
    let write = || -> std::io::Result<()> {
        // A stale or planted temp file (or link) is removed, then the new one is created
        // exclusively and without following a link, so the write never lands elsewhere.
        let _ = fs::remove_file(&temp);
        let mut options = fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o644).custom_flags(libc::O_NOFOLLOW);
        }
        let mut file = options.open(&temp)?;
        file.write_all(format!("{cap}\n").as_bytes())?;
        file.sync_all()?;
        fs::rename(&temp, desk_root.join("memory-cap"))
    };
    write().map_err(|error| {
        let _ = fs::remove_file(&temp);
        format!("could not write the memory cap: {error}")
    })
}

/// Holds an exclusive lock on `<codex home>/.desk-setup.lock` until dropped.
pub(crate) struct SetupLock(fs::File);

impl SetupLock {
    pub(crate) fn take(home: &Path) -> Result<SetupLock, String> {
        fs::create_dir_all(home).map_err(|error| format!("{}: {error}", home.display()))?;
        let file = fs::OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(false)
            .open(home.join(".desk-setup.lock"))
            .map_err(|error| format!("could not open the setup lock: {error}"))?;
        file.lock().map_err(|error| format!("could not take the setup lock: {error}"))?;
        Ok(SetupLock(file))
    }
}

impl Drop for SetupLock {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

/// Finds the archive and its expected digest for `--from`.
fn resolve_local(env: &Env, from: &Path, explicit: Option<&str>) -> Result<(PathBuf, String), String> {
    let archive = if from.is_dir() { from.join(env.archive_name()) } else { from.to_path_buf() };
    if !archive.is_file() {
        return Err(format!("{} is not a desk bundle (looked for {})", from.display(), env.archive_name()));
    }
    let name = archive.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
    let folder = archive.parent().unwrap_or(Path::new("."));
    let mut listed = None;
    for sums in [env.sums_name(), format!("{}.sha256", name.trim_end_matches(".tar.zst"))] {
        if let Ok(text) = fs::read_to_string(folder.join(&sums))
            && let Some(digest) = fetch::parse_sums(&text).get(&name)
        {
            listed = Some(digest.clone());
            break;
        }
    }
    match (explicit, listed) {
        (Some(given), Some(found)) if given != found => {
            Err("--sha256 disagrees with the checksum file beside the bundle".to_string())
        }
        (Some(given), _) => Ok((archive, given.to_string())),
        (None, Some(found)) => Ok((archive, found)),
        (None, None) => Err(format!(
            "no checksum for {name}: put ragon-{}.sha256sums beside it or pass --sha256 <hex>",
            env.target
        )),
    }
}

/// Downloads the bundle named by the release's checksum file into `into`, after the signature
/// check, and returns its path.
fn download_release(env: &Env, into: &Path) -> Result<PathBuf, String> {
    if env.airgapped {
        return Err(format!("/airgapped is on, so nothing is downloaded: {NOT_INSTALLED_AIRGAPPED}"));
    }
    let verifier = env.verifier.ok_or("the release signature check is not available, so nothing is downloaded")?;
    let sums_name = env.sums_name();
    let sums = fetch::fetch_bytes(env.fetcher.as_ref(), &format!("{}/{sums_name}", env.release_base), MAX_SMALL_BYTES)?
        .ok_or_else(|| format!("the release has no {sums_name}"))?;
    verifier(env.fetcher.as_ref(), &env.release_base, &sums_name, &sums)
        .map_err(|error| format!("the release failed its signature check: {error}"))?;
    let archive_name = env.archive_name();
    let expected = fetch::parse_sums(&String::from_utf8_lossy(&sums))
        .remove(&archive_name)
        .ok_or_else(|| format!("{sums_name} lists no {archive_name}; this release has no desk bundle"))?;
    bundle::create_private_dir_all(into).map_err(|error| error.to_string())?;
    let path = into.join(&archive_name);
    let mut file = fs::File::create(&path).map_err(|error| format!("{}: {error}", path.display()))?;
    let url = format!("{}/{archive_name}", env.release_base);
    match env.fetcher.fetch(&url, &mut file, MAX_ARCHIVE_BYTES)? {
        Fetched::Missing => Err(format!("the release has no {archive_name}")),
        Fetched::Done { sha256, .. } if sha256 == expected => Ok(path),
        Fetched::Done { .. } => Err(format!("{archive_name} does not match its checksum; nothing was installed")),
    }
}

/// Where a bundle comes from.
enum Source<'a> {
    Local { from: &'a Path, sha256: Option<&'a str> },
    Release,
}

/// Unpacks and swaps in the environment. The caller holds the setup lock.
fn install_locked(env: &Env, source: Source, memory_cap: Option<&str>) -> Result<(), String> {
    let home = &env.codex_home;
    let (staging, download, old) = (home.join("desk.staging"), home.join("desk.download"), home.join("desk.old"));
    let clean = || {
        let _ = fs::remove_dir_all(&staging);
        let _ = fs::remove_dir_all(&download);
    };
    clean();
    let result = (|| {
        let archive = match source {
            Source::Local { from, sha256 } => {
                let (archive, expected) = resolve_local(env, from, sha256)?;
                let actual = fetch::sha256_file(&archive).map_err(|error| format!("{}: {error}", archive.display()))?;
                if actual != expected {
                    return Err(format!("{} does not match its checksum; nothing was installed", archive.display()));
                }
                archive
            }
            Source::Release => download_release(env, &download)?,
        };
        bundle::unpack(&archive, &staging, Limits::default())?;
        bundle::finish_staging(&staging)?;
        if let Some(cap) = memory_cap {
            write_memory_cap(&staging, cap)?;
        }
        bundle::swap_in(&staging, &env.desk_root(), &old)
    })();
    clean();
    result
}

/// Installs from `from` (a bundle file, or a folder holding it) or, with `None`, from the release.
pub fn install(env: &Env, from: Option<&Path>, sha256: Option<&str>, memory_cap: Option<&str>) -> Result<(), String> {
    let _lock = SetupLock::take(&env.codex_home)?;
    let source = match from {
        Some(from) => Source::Local { from, sha256 },
        None => Source::Release,
    };
    install_locked(env, source, memory_cap)
}

/// The first-use install: does nothing when the tools are there, refuses at `/airgapped on` with
/// the §4.2 sentence (without touching the network), and otherwise fetches once under the lock,
/// so threads that start together do not race.
pub fn ensure_installed(env: &Env) -> Result<(), String> {
    if is_installed(&env.desk_root()) {
        return Ok(());
    }
    if env.airgapped {
        return Err(NOT_INSTALLED_AIRGAPPED.to_string());
    }
    if !env.auto_fetch {
        return Err("the desk tools are not installed; run `ragon desk setup` (or `ragon desk setup --from <bundle>`)".to_string());
    }
    let _lock = SetupLock::take(&env.codex_home)?;
    if is_installed(&env.desk_root()) {
        return Ok(());
    }
    eprintln!("Installing the desk tools (one time; checksummed)...");
    install_locked(env, Source::Release, None)
}

/// `ragon desk setup`; returns the exit code.
pub fn run_setup(env: &Env, args: &[String], office_source: &dyn OfficeSource) -> i32 {
    run_setup_with(env, args, |env, _| office::setup_office(env, office_source, &env.office_host_paths))
}

pub(crate) fn run_setup_with(env: &Env, args: &[String], setup_office: impl FnOnce(&Env, bool) -> i32) -> i32 {
    let parsed = match parse_args(args) {
        Ok(parsed) => parsed,
        Err(error) => {
            eprintln!("{error}\n{USAGE}");
            return 2;
        }
    };
    let root = env.desk_root();
    let additions_only = parsed.from.is_none() && (parsed.office || parsed.memory_cap.is_some()) && is_installed(&root);
    if additions_only {
        if let Some(cap) = &parsed.memory_cap
            && let Err(error) = write_memory_cap(&root, cap)
        {
            eprintln!("❌ {error}");
            return 1;
        }
    } else if env.airgapped && parsed.from.is_none() && is_installed(&root) {
        // Nothing to download and nothing missing: say so instead of the "not installed" sentence.
        println!("✅ The desk tools are already installed in {}; /airgapped is on, so nothing is downloaded.", root.display());
    } else if env.airgapped && parsed.from.is_none() {
        eprintln!(
            "❌ /airgapped is on, so nothing is downloaded: {NOT_INSTALLED_AIRGAPPED}.\n   Run: ragon desk setup --from <bundle>"
        );
        return 2;
    } else {
        match install(env, parsed.from.as_deref(), parsed.sha256.as_deref(), parsed.memory_cap.as_deref()) {
            Ok(()) => println!("✅ The desk tools are installed in {}", root.display()),
            Err(error) => {
                eprintln!("❌ {error}");
                return 1;
            }
        }
    }
    if parsed.memory_cap.is_some() {
        println!("✅ Memory cap set.");
    }
    if parsed.office {
        return setup_office(env, parsed.yes);
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bundle::testing::{Item, build, good_bundle};
    use crate::env::testing::{env, env_without_network, sums_line};
    use crate::fetch::testserver::serve;
    use crate::office::NotYetAvailable;
    use std::collections::HashMap;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|text| text.to_string()).collect()
    }

    /// A bundle file `ragon-desk-x86_64-unknown-linux-gnu.tar.zst` plus its sums in a new folder.
    fn bundle_dir(bytes: &[u8]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let name = "ragon-desk-x86_64-unknown-linux-gnu.tar.zst";
        fs::write(dir.path().join(name), bytes).unwrap();
        fs::write(
            dir.path().join("ragon-x86_64-unknown-linux-gnu.sha256sums"),
            sums_line(bytes, name),
        )
        .unwrap();
        dir
    }

    /// A good bundle with a Python the install check finds.
    fn installable() -> Vec<u8> {
        build(&[
            Item::Dir("bin"),
            Item::File("bin/desk_tool.py", b"x", 0o644),
            Item::Dir("python"),
            Item::Dir("python/bin"),
            Item::File("python/bin/python3", b"x", 0o755),
            Item::Dir("extra"),
            Item::File(".conversion.lock", b"", 0o644),
        ])
    }

    #[cfg(unix)]
    #[test]
    fn office_setup_uses_the_installed_bundle_and_only_parsed_consent() {
        use std::process::Command;

        // A separate working directory lets --yes be a real bundle filename.
        const CHILD: &str = "RAGON_DESK_OFFICE_TEST_CHILD";
        if std::env::var_os(CHILD).is_none() {
            let folder = tempfile::tempdir().unwrap();
            let output = Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "setup::tests::office_setup_uses_the_installed_bundle_and_only_parsed_consent", "--nocapture"])
                .env(CHILD, "1").current_dir(folder.path()).output().unwrap();
            assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
            let out = String::from_utf8(output.stdout).unwrap();
            let binary = folder.path().canonicalize().unwrap().join("per-user-soffice");
            assert!(out.contains(&format!("installed at {}", binary.display())), "{out}");
            return;
        }

        struct Declines(std::cell::Cell<usize>);
        impl crate::office_tool::Asker for Declines {
            fn ask(&self, _: &str) -> Option<String> {
                self.0.set(self.0.get() + 1);
                Some("no".into())
            }
        }
        let dir = std::env::current_dir().unwrap();
        let env = env_without_network(&dir, false);
        let asker = Declines(std::cell::Cell::new(0));
        let setup = |flags: &[&str], platform: &str| {
            run_setup_with(&env, &args(flags), |env, yes| crate::office_tool::setup(env, yes, platform, &asker))
        };
        let python = br#"#!/bin/sh
root="${0%/desk/python/bin/python3}"
binary="$root/per-user-soffice"
case "$5" in
_office_find) if test -f "$binary"; then printf '"%s"\n' "$binary"; else echo null; fi ;;
_office_consent) echo 'Install LibreOffice?' ;;
_office_setup) test "$6" = --yes || exit 1; echo installed >> "$binary" ;;
*) exit 1 ;;
esac
"#;
        let bundle = build(&[
            Item::Dir("bin"), Item::File("bin/desk_tool.py", b"", 0o644),
            Item::Dir("python"), Item::Dir("python/bin"), Item::File("python/bin/python3", python, 0o755),
        ]);
        fs::write("--yes", &bundle).unwrap();
        let digest = fetch::sha256_hex(&bundle);
        let from = ["--from", "--yes", "--sha256", &digest, "--office"];
        assert_eq!(setup(&from, "macos"), 1);
        assert_eq!(asker.0.get(), 1);
        assert!(!dir.join("per-user-soffice").exists());

        assert_eq!(setup(&["--office"], "linux"), 1);
        assert_eq!(asker.0.get(), 1);
        assert!(!dir.join("per-user-soffice").exists());

        // Start clean again and install both tools in one invocation.
        fs::remove_dir_all(env.desk_root()).unwrap();
        let mut consent = from.to_vec();
        consent.push("--yes");
        assert_eq!(setup(&consent, "macos"), 0);
        assert_eq!(setup(&["--office"], "macos"), 0);
        assert_eq!(asker.0.get(), 1);
        assert_eq!(fs::read_to_string(dir.join("per-user-soffice")).unwrap(), "installed\n");
    }

    #[test]
    fn arguments_parse_and_unknown_ones_are_refused() {
        let parsed = parse_args(&args(&["--from", "/b", "--office", "--memory-cap=2G"])).unwrap();
        assert_eq!(parsed.from, Some(PathBuf::from("/b")));
        assert!(parsed.office);
        assert_eq!(parsed.memory_cap.as_deref(), Some("2G"));
        assert!(parse_args(&args(&["--bogus"])).is_err());
        assert!(parse_args(&args(&["--from"])).is_err());
        assert!(parse_args(&args(&["--sha256", "abc", "--from", "x"])).is_err());
        assert!(parse_args(&args(&["--sha256", &"a".repeat(64)])).is_err());
        assert!(parse_args(&args(&["--office=1"])).is_err());
        assert!(parse_args(&args(&["--office", "--yes"])).unwrap().yes);
        assert!(parse_args(&args(&["--yes"])).is_err(), "--yes alone has nothing to agree to");
        assert!(parse_args(&args(&["--office", "--yes=1"])).is_err());
    }

    #[test]
    fn memory_caps_are_validated_as_the_dispatcher_reads_them() {
        assert_eq!(parse_memory_cap("512M", true).unwrap(), "512M");
        assert_eq!(parse_memory_cap(" 2g ", true).unwrap(), "2G");
        assert_eq!(parse_memory_cap("4GiB", true).unwrap(), "4G");
        assert_eq!(parse_memory_cap("100000K", true).unwrap(), "100000K");
        assert!(parse_memory_cap("5G", true).is_err());
        assert!(parse_memory_cap("5G", false).is_ok());
        assert!(parse_memory_cap("1M", true).is_err());
        for bad in ["", "G", "-1G", "1.5G", "12X", "1GBB", "99999999999999G"] {
            assert!(parse_memory_cap(bad, false).is_err(), "{bad}");
        }
    }

    #[test]
    fn setup_from_a_folder_verifies_installs_and_creates_the_lock() {
        let home = tempfile::tempdir().unwrap();
        let dir = bundle_dir(&installable());
        let env = env_without_network(home.path(), true); // works offline and at /airgapped on
        let code = run_setup(&env, &args(&["--from", dir.path().to_str().unwrap(), "--memory-cap", "512M"]), &NotYetAvailable);
        assert_eq!(code, 0);
        let root = home.path().join("desk");
        assert!(is_installed(&root));
        assert_eq!(fs::read_to_string(root.join("memory-cap")).unwrap(), "512M\n");
        assert!(root.join(".conversion.lock").is_file());
        assert!(root.join("extra").is_dir());
        assert!(!home.path().join("desk.staging").exists());
    }

    #[test]
    fn setup_from_a_file_needs_a_matching_digest() {
        let home = tempfile::tempdir().unwrap();
        let dir = bundle_dir(&installable());
        let file = dir.path().join("ragon-desk-x86_64-unknown-linux-gnu.tar.zst");
        let env = env_without_network(home.path(), true);
        assert_eq!(run_setup(&env, &args(&["--from", file.to_str().unwrap()]), &NotYetAvailable), 0);
        // Tampered archive: its digest no longer matches the sums beside it.
        let bad = bundle_dir(&installable());
        let tampered = bad.path().join("ragon-desk-x86_64-unknown-linux-gnu.tar.zst");
        let mut bytes = fs::read(&tampered).unwrap();
        let last = bytes.len() - 3;
        bytes[last] ^= 0xff;
        fs::write(&tampered, bytes).unwrap();
        let other = tempfile::tempdir().unwrap();
        let env = env_without_network(other.path(), true);
        assert_eq!(run_setup(&env, &args(&["--from", tampered.to_str().unwrap()]), &NotYetAvailable), 1);
        assert!(!other.path().join("desk").exists());
        // No digest anywhere: refused; an explicit --sha256 is accepted.
        let loose = tempfile::tempdir().unwrap();
        let bytes = installable();
        let path = loose.path().join("bundle.tar.zst");
        fs::write(&path, &bytes).unwrap();
        assert_eq!(run_setup(&env, &args(&["--from", path.to_str().unwrap()]), &NotYetAvailable), 1);
        let digest = fetch::sha256_hex(&bytes);
        assert_eq!(run_setup(&env, &args(&["--from", path.to_str().unwrap(), "--sha256", &digest]), &NotYetAvailable), 0);
        let wrong = "0".repeat(64);
        let third = tempfile::tempdir().unwrap();
        let env3 = env_without_network(third.path(), true);
        assert_eq!(run_setup(&env3, &args(&["--from", path.to_str().unwrap(), "--sha256", &wrong]), &NotYetAvailable), 1);
    }

    #[test]
    fn a_hostile_bundle_with_a_good_digest_installs_nothing() {
        let home = tempfile::tempdir().unwrap();
        let dir = bundle_dir(&build(&[Item::Dir("bin"), Item::File("../escape", b"x", 0o644)]));
        let env = env_without_network(home.path(), false);
        assert_eq!(run_setup(&env, &args(&["--from", dir.path().to_str().unwrap()]), &NotYetAvailable), 1);
        assert!(!home.path().join("desk").exists());
        assert!(!home.path().join("escape").exists());
        assert!(!home.path().join("desk.staging").exists());
    }

    #[test]
    fn an_update_keeps_extra_office_and_the_memory_cap() {
        let home = tempfile::tempdir().unwrap();
        let dir = bundle_dir(&installable());
        let env = env_without_network(home.path(), true);
        let from = args(&["--from", dir.path().to_str().unwrap()]);
        assert_eq!(run_setup(&env, &from, &NotYetAvailable), 0);
        let root = home.path().join("desk");
        fs::create_dir_all(root.join("extra/mypkg")).unwrap();
        fs::write(root.join("extra/mypkg/__init__.py"), b"1").unwrap();
        fs::create_dir_all(root.join("office")).unwrap();
        fs::write(root.join("office/soffice"), b"").unwrap();
        write_memory_cap(&root, "2G").unwrap();
        assert_eq!(run_setup(&env, &from, &NotYetAvailable), 0);
        assert!(root.join("extra/mypkg/__init__.py").is_file());
        assert!(root.join("office/soffice").is_file());
        assert_eq!(fs::read_to_string(root.join("memory-cap")).unwrap(), "2G\n");
        assert!(root.join(".conversion.lock").is_file());
    }

    #[test]
    fn a_cap_or_office_alone_does_not_reinstall_an_installed_environment() {
        let home = tempfile::tempdir().unwrap();
        let dir = bundle_dir(&installable());
        let env = env_without_network(home.path(), true);
        assert_eq!(run_setup(&env, &args(&["--from", dir.path().to_str().unwrap()]), &NotYetAvailable), 0);
        assert_eq!(run_setup(&env, &args(&["--memory-cap", "1G"]), &NotYetAvailable), 0);
        assert_eq!(fs::read_to_string(home.path().join("desk/memory-cap")).unwrap(), "1G\n");
        // --office at /airgapped on with nothing installed: refused, with no network.
        assert_eq!(run_setup(&env, &args(&["--office"]), &NotYetAvailable), 2);
    }

    #[test]
    fn network_setup_is_refused_at_airgapped_on_without_touching_the_network() {
        let home = tempfile::tempdir().unwrap();
        let env = env_without_network(home.path(), true);
        assert_eq!(run_setup(&env, &[], &NotYetAvailable), 2);
        assert!(!home.path().join("desk").exists());
        let message = ensure_installed(&env).unwrap_err();
        assert!(message.contains("ragon desk setup --from <bundle>"), "{message}");
        assert!(message.contains("without the internet"));
    }

    fn release_routes(bundle: &[u8]) -> HashMap<String, Vec<u8>> {
        let name = "ragon-desk-x86_64-unknown-linux-gnu.tar.zst";
        let mut routes = HashMap::new();
        routes.insert("/ragon-x86_64-unknown-linux-gnu.sha256sums".to_string(), sums_line(bundle, name).into_bytes());
        routes.insert(format!("/{name}"), bundle.to_vec());
        routes
    }

    #[test]
    fn setup_fetches_from_the_release_and_checks_the_digest_first() {
        let bundle = installable();
        let server = serve(release_routes(&bundle));
        let home = tempfile::tempdir().unwrap();
        let env = env(home.path(), false, &server.base);
        assert_eq!(run_setup(&env, &[], &NotYetAvailable), 0);
        assert!(is_installed(&home.path().join("desk")));
        assert!(!home.path().join("desk.download").exists());
        // A server whose bundle differs from the sums is refused before anything is unpacked.
        let mut routes = release_routes(&bundle);
        routes.insert("/ragon-desk-x86_64-unknown-linux-gnu.tar.zst".into(), good_bundle());
        let evil = serve(routes);
        let other = tempfile::tempdir().unwrap();
        assert_eq!(run_setup(&crate::env::testing::env(other.path(), false, &evil.base), &[], &NotYetAvailable), 1);
        assert!(!other.path().join("desk").exists());
    }

    #[test]
    fn a_release_without_a_verifier_or_with_a_failing_one_installs_nothing() {
        let server = serve(release_routes(&installable()));
        let home = tempfile::tempdir().unwrap();
        let mut unverified = env(home.path(), false, &server.base);
        unverified.verifier = None;
        assert_eq!(run_setup(&unverified, &[], &NotYetAvailable), 1);
        let mut failing = env(home.path(), false, &server.base);
        failing.verifier = Some(|_, _, _, _| Err("bad signature".to_string()));
        assert_eq!(run_setup(&failing, &[], &NotYetAvailable), 1);
        assert!(!home.path().join("desk").exists());
        assert_eq!(server.hits(), 1, "only the checksum file was fetched, once");
    }

    #[test]
    fn setup_without_flags_at_airgapped_on_with_the_tools_present_is_not_an_error() {
        let home = tempfile::tempdir().unwrap();
        let dir = bundle_dir(&installable());
        let env = env_without_network(home.path(), true);
        assert_eq!(run_setup(&env, &args(&["--from", dir.path().to_str().unwrap()]), &NotYetAvailable), 0);
        assert_eq!(run_setup(&env, &[], &NotYetAvailable), 0);
        let other = tempfile::tempdir().unwrap();
        assert_eq!(run_setup(&env_without_network(other.path(), true), &[], &NotYetAvailable), 2);
    }

    #[test]
    fn an_update_keeps_the_undo_store_and_the_desk_folder_stays_private() {
        let home = tempfile::tempdir().unwrap();
        let dir = bundle_dir(&installable());
        let env = env_without_network(home.path(), true);
        let from = dir.path().to_str().unwrap();
        assert_eq!(run_setup(&env, &args(&["--from", from]), &NotYetAvailable), 0);
        let snapshot = home.path().join("desk/undo/folder1/snap");
        fs::create_dir_all(&snapshot).unwrap();
        fs::write(snapshot.join("file"), b"before").unwrap();
        assert_eq!(run_setup(&env, &args(&["--from", from, "--memory-cap", "512M"]), &NotYetAvailable), 0);
        assert_eq!(fs::read(snapshot.join("file")).unwrap(), b"before");
        assert_eq!(fs::read_to_string(home.path().join("desk/memory-cap")).unwrap(), "512M\n");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(fs::metadata(home.path().join("desk")).unwrap().permissions().mode() & 0o777, 0o700);
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_bundle_with_a_linked_extra_or_memory_cap_installs_nothing() {
        for slot in ["extra", "memory-cap", "undo"] {
            let home = tempfile::tempdir().unwrap();
            let bytes = build(&[
                Item::Dir("bin"),
                Item::File("bin/desk_tool.py", b"x", 0o644),
                Item::Dir("outside"),
                Item::Link(slot, "outside"),
            ]);
            let dir = bundle_dir(&bytes);
            let env = env_without_network(home.path(), true);
            assert_eq!(run_setup(&env, &args(&["--from", dir.path().to_str().unwrap()]), &NotYetAvailable), 1, "{slot}");
            assert!(!home.path().join("desk").exists());
        }
    }

    #[test]
    fn first_use_keeps_an_undo_store_that_was_there_before_the_tools() {
        let server = serve(release_routes(&installable()));
        let home = tempfile::tempdir().unwrap();
        let snapshot = home.path().join("desk/undo/folder1/snap");
        fs::create_dir_all(&snapshot).unwrap();
        fs::write(snapshot.join("file"), b"before").unwrap();
        ensure_installed(&env(home.path(), false, &server.base)).unwrap();
        assert!(is_installed(&home.path().join("desk")));
        assert_eq!(fs::read(snapshot.join("file")).unwrap(), b"before");
    }

    #[test]
    fn first_use_fetches_once_and_concurrent_starts_do_not_race() {
        let server = serve(release_routes(&installable()));
        let home = tempfile::tempdir().unwrap();
        let env = env(home.path(), false, &server.base);
        std::thread::scope(|scope| {
            let handles: Vec<_> = (0..4).map(|_| scope.spawn(|| ensure_installed(&env))).collect();
            for handle in handles {
                handle.join().unwrap().unwrap();
            }
        });
        assert!(is_installed(&home.path().join("desk")));
        let archive_hits = server.requests.lock().unwrap().iter().filter(|path| path.ends_with(".tar.zst")).count();
        assert_eq!(archive_hits, 1);
        let mut off = env;
        off.auto_fetch = false;
        let other = tempfile::tempdir().unwrap();
        off.codex_home = other.path().to_path_buf();
        assert!(ensure_installed(&off).is_err());
    }
}
