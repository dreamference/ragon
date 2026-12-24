//! The office suite's first-use install (`ragon desk setup --office`, spec §4.3): LibreOffice from
//! The Document Foundation, one pinned release per platform, installed for this user only (no
//! root, no elevation), after the user's consent and a SHA-256 check of the file.
//!
//! The Document Foundation publishes no AppImage in its stable releases; the official Linux
//! download is the `.deb` archive set (`x86_64` and `aarch64` both). It is unpacked into
//! `~/.ragon/desk/office/` without root, and a small `soffice` launcher beside it is what the desk
//! dispatcher runs. A user who has an AppImage (or any of the other installers) names it with
//! `--from <file>` and its digest, which also works at `/airgapped on`.

use std::ffi::OsString;
use std::fs;
use std::io::{BufRead, IsTerminal, Write};
use std::path::{Path, PathBuf};

use crate::bundle;
use crate::env::Env;
use crate::fetch::{self, Fetched};
use crate::office::{OfficeRequest, OfficeSource};
use crate::setup::SetupLock;

/// The pinned LibreOffice release. A new release is a new pin, never a silent update (§4.3).
pub const LIBREOFFICE_VERSION: &str = "26.8.3";
const MAC_APP: &str = "LibreOffice.app";
const MAC_SOFFICE: &str = "Contents/MacOS/soffice";
const DOWNLOAD_BASE: &str = "https://download.documentfoundation.org/libreoffice/stable/26.8.3";

/// The operating systems with an installer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Os {
    Linux,
    Mac,
    Windows,
}

/// The processor families with an installer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Arch {
    X86_64,
    Aarch64,
}

/// What kind of file an installer is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// The official Linux download: a `.tar.gz` of `.deb` packages.
    DebTarball,
    /// A single-file AppImage (only by `--from`).
    AppImage,
    /// The macOS disk image.
    Dmg,
    /// The Windows installer package.
    Msi,
}

/// One pinned download.
#[derive(Clone, Debug)]
pub struct Pin {
    pub os: Os,
    pub arch: Arch,
    pub kind: Kind,
    pub url: String,
    pub sha256: String,
    pub bytes: u64,
}

impl Pin {
    /// The file name the pin downloads as.
    pub fn file_name(&self) -> String {
        self.url.rsplit('/').next().unwrap_or_default().to_string()
    }
}

/// The pinned downloads (digests are the ones The Document Foundation publishes beside each file).
pub fn official_pins() -> Vec<Pin> {
    let pin = |os, arch, kind, path: &str, sha256: &str, bytes| Pin {
        os,
        arch,
        kind,
        url: format!("{DOWNLOAD_BASE}/{path}"),
        sha256: sha256.to_string(),
        bytes,
    };
    vec![
        pin(Os::Linux, Arch::X86_64, Kind::DebTarball, "deb/x86_64/LibreOffice_26.8.3_Linux_x86-64_deb.tar.gz", "e7cd3538e85818ff9dd9bb65386769fde927011242aace5a144989f4000dcabf", 221_377_373),
        pin(Os::Linux, Arch::Aarch64, Kind::DebTarball, "deb/aarch64/LibreOffice_26.8.3_Linux_aarch64_deb.tar.gz", "378a0766e4a815a5a96fb7473f346d072e23e3cc28606bdc8cd6f834cfaa14db", 209_602_603),
        pin(Os::Mac, Arch::Aarch64, Kind::Dmg, "mac/aarch64/LibreOffice_26.8.3_MacOS_aarch64.dmg", "66524a2350123ab7dfd48c76be86f3e8e371fb2e2acb606cd0e734e9aa455454", 299_927_705),
        pin(Os::Mac, Arch::X86_64, Kind::Dmg, "mac/x86_64/LibreOffice_26.8.3_MacOS_x86-64.dmg", "b9d0061af6f447c2aa3a866a11a77d66e56fe1b7cbd7020442ade7a92a3a6f6b", 309_939_485),
        pin(Os::Windows, Arch::X86_64, Kind::Msi, "win/x86_64/LibreOffice_26.8.3_Win_x86-64.msi", "0e6918c273eabbdbbd800ee0dacbbf130a14c13c2e4cec861b06dd59e015bf94", 376_311_808),
    ]
}

/// This machine, as far as the install needs it.
#[derive(Clone, Debug)]
pub struct Platform {
    pub os: Os,
    pub arch: Arch,
    /// The user's home (`~/Applications` on macOS).
    pub home: PathBuf,
    /// `%LOCALAPPDATA%` on Windows.
    pub local_app_data: Option<PathBuf>,
}

impl Platform {
    /// The platform of this process, or `None` where no installer exists.
    pub fn current() -> Option<Platform> {
        let os = match std::env::consts::OS {
            "linux" => Os::Linux,
            "macos" => Os::Mac,
            "windows" => Os::Windows,
            _ => return None,
        };
        let arch = match std::env::consts::ARCH {
            "x86_64" => Arch::X86_64,
            "aarch64" => Arch::Aarch64,
            _ => return None,
        };
        let var = |name: &str| std::env::var_os(name).filter(|value| !value.is_empty()).map(PathBuf::from);
        Some(Platform {
            os,
            arch,
            home: var("HOME").or_else(|| var("USERPROFILE"))?,
            local_app_data: var("LOCALAPPDATA").filter(|base| base.is_absolute()),
        })
    }
}

/// Runs the system's own tools (`tar`, `dpkg-deb`, `hdiutil`, `ditto`, `msiexec`).
pub trait Commands {
    /// Runs `program` with `args` and waits; an error carries its exit status.
    fn run(&self, program: &str, args: &[OsString]) -> Result<(), String>;
    /// Whether `program` can be run.
    fn has(&self, program: &str) -> bool;
}

/// The real tools.
pub struct SystemCommands;

impl Commands for SystemCommands {
    fn run(&self, program: &str, args: &[OsString]) -> Result<(), String> {
        let mut command = std::process::Command::new(program);
        command.stdin(std::process::Stdio::null());
        for arg in args {
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                // `msiexec` reads a property value with spaces only inside quotes.
                if let Some((name, value)) = arg.to_string_lossy().split_once('=')
                    && name.chars().all(|c| c.is_ascii_uppercase())
                    && value.contains(' ')
                {
                    command.raw_arg(format!("{name}=\"{value}\""));
                    continue;
                }
            }
            command.arg(arg);
        }
        let status = command.status().map_err(|error| format!("could not run {program}: {error}"))?;
        if status.success() {
            Ok(())
        } else {
            Err(format!("{program} failed ({status})"))
        }
    }

    fn has(&self, program: &str) -> bool {
        std::env::var_os("PATH")
            .map(|path| std::env::split_paths(&path).any(|dir| dir.join(program).is_file()))
            .unwrap_or(false)
    }
}

/// Asks the user a yes/no question; `None` when there is no terminal to ask on.
pub type Ask = fn(&str) -> Option<bool>;

/// The terminal prompt: `None` unless both stdin and stderr are a terminal.
pub fn ask_on_terminal(question: &str) -> Option<bool> {
    if !std::io::stdin().is_terminal() || !std::io::stderr().is_terminal() {
        return None;
    }
    eprint!("{question} [y/N] ");
    let _ = std::io::stderr().flush();
    let mut line = String::new();
    std::io::stdin().lock().read_line(&mut line).ok()?;
    Some(matches!(line.trim().to_ascii_lowercase().as_str(), "y" | "yes"))
}

/// The consent text of §4.3, with the source named.
pub fn consent_question(pin: &Pin) -> String {
    format!(
        "To check how your file looks, Ragon needs LibreOffice (about 300 MB, free software). Install it now?\n   Source: {} (The Document Foundation), LibreOffice {LIBREOFFICE_VERSION}; the file is checked against SHA-256 {} before anything is installed.\n  ",
        pin.url, pin.sha256
    )
}

/// The `hdiutil` arguments that mount a disk image read-only, hidden from Finder.
pub fn mac_attach_args(dmg: &Path, mount: &Path) -> Vec<OsString> {
    let mut args: Vec<OsString> = ["attach", "-nobrowse", "-readonly", "-noautoopen", "-mountpoint"].map(OsString::from).into();
    args.push(mount.into());
    args.push(dmg.into());
    args
}

/// The `hdiutil` arguments that unmount it.
pub fn mac_detach_args(mount: &Path) -> Vec<OsString> {
    vec!["detach".into(), mount.into(), "-force".into()]
}

/// The per-user `msiexec` arguments: quiet, no restart, this user only, into `target`.
pub fn msi_args(msi: &Path, target: &Path) -> Vec<OsString> {
    vec![
        "/i".into(),
        msi.into(),
        "/qn".into(),
        "/norestart".into(),
        "ALLUSERS=2".into(),
        "MSIINSTALLPERUSER=1".into(),
        // The MSI can claim unassociated extensions unless registration is explicitly disabled.
        "REGISTER_NO_MSO_TYPES=1".into(),
        format!("INSTALLLOCATION={}", target.display()).into(),
    ]
}

/// What the install should find after it ran, per platform.
pub fn soffice_in(os: Os, root: &Path, home: &Path, local_app_data: Option<&Path>) -> Option<PathBuf> {
    match os {
        Os::Linux => Some(root.join("office/soffice")),
        Os::Mac => Some(home.join("Applications").join(MAC_APP).join(MAC_SOFFICE)),
        Os::Windows => local_app_data.map(|base| base.join("LibreOffice/program/soffice.exe")),
    }
}

/// The real [`OfficeSource`].
pub struct OfficeInstaller {
    pub platform: Platform,
    pub pins: Vec<Pin>,
    pub commands: Box<dyn Commands>,
    pub ask: Ask,
}

impl OfficeInstaller {
    /// The installer of this machine and release.
    pub fn official() -> OfficeInstaller {
        OfficeInstaller::on(Platform::current())
    }

    /// The installer of `platform`; an unknown one has no download, never another platform's.
    fn on(platform: Option<Platform>) -> OfficeInstaller {
        OfficeInstaller {
            pins: if platform.is_some() { official_pins() } else { Vec::new() },
            platform: platform.unwrap_or(Platform {
                os: Os::Linux,
                arch: Arch::X86_64,
                home: PathBuf::new(),
                local_app_data: None,
            }),
            commands: Box::new(SystemCommands),
            ask: ask_on_terminal,
        }
    }

    fn pin(&self) -> Option<&Pin> {
        self.pins.iter().find(|pin| pin.os == self.platform.os && pin.arch == self.platform.arch)
    }

    /// The kind of installer a file name denotes on this platform.
    fn kind_of(&self, name: &str) -> Result<Kind, String> {
        let lower = name.to_ascii_lowercase();
        let kind = if lower.ends_with(".appimage") {
            Kind::AppImage
        } else if lower.ends_with(".tar.gz") || lower.ends_with(".tgz") {
            Kind::DebTarball
        } else if lower.ends_with(".dmg") {
            Kind::Dmg
        } else if lower.ends_with(".msi") {
            Kind::Msi
        } else {
            return Err(format!("{name} is not a LibreOffice installer (an AppImage, .tar.gz, .dmg or .msi)"));
        };
        let fits = matches!(
            (self.platform.os, kind),
            (Os::Linux, Kind::AppImage | Kind::DebTarball) | (Os::Mac, Kind::Dmg) | (Os::Windows, Kind::Msi)
        );
        if fits {
            Ok(kind)
        } else {
            Err(format!("{name} is not an installer for this operating system"))
        }
    }

    /// Copies `--from <file>` into a private directory and verifies the copy used by the installer.
    fn local(&self, home: &Path, file: &Path, sha256: Option<&str>) -> Result<(PathBuf, Kind, tempfile::TempDir), String> {
        if !file.is_file() {
            return Err(format!("{} is not a file", file.display()));
        }
        let name = file.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
        let kind = self.kind_of(&name)?;
        let pinned = self.pins.iter().find(|pin| pin.file_name() == name).map(|pin| pin.sha256.as_str());
        let expected = match (sha256, pinned) {
            (Some(given), Some(found)) if given != found => {
                return Err("--sha256 disagrees with the digest this release pins for that file".to_string());
            }
            (Some(given), _) => given,
            (None, Some(found)) => found,
            (None, None) => return Err(format!("no checksum for {name}: pass --sha256 <hex>")),
        };
        let mut builder = tempfile::Builder::new();
        builder.prefix("office-local-");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            builder.permissions(fs::Permissions::from_mode(0o700));
        }
        let stage = builder.tempdir_in(home)
            .map_err(|error| format!("could not stage the LibreOffice installer: {error}"))?;
        let staged = stage.path().join(file.file_name().unwrap_or_default());
        {
            let mut source = fs::File::open(file).map_err(|error| format!("{}: {error}", file.display()))?;
            let mut copy = fs::File::create_new(&staged).map_err(|error| format!("{}: {error}", staged.display()))?;
            std::io::copy(&mut source, &mut copy)
                .map_err(|error| format!("could not stage {}: {error}", file.display()))?;
        }
        let actual = fetch::sha256_file(&staged).map_err(|error| format!("{}: {error}", staged.display()))?;
        if actual != expected {
            return Err(format!("{} does not match its checksum; nothing was installed", file.display()));
        }
        Ok((staged, kind, stage))
    }

    fn confirm(&self, yes: bool, question: impl FnOnce() -> String) -> Result<(), String> {
        if yes {
            return Ok(());
        }
        match (self.ask)(&question()) {
            Some(true) => Ok(()),
            Some(false) => Err("LibreOffice was not installed (you declined)".to_string()),
            None => Err("installing LibreOffice needs your consent: rerun in a terminal, or add --yes".to_string()),
        }
    }

    /// Downloads the pinned file into `dir` (consent first) and returns it.
    fn download(&self, env: &Env, request: &OfficeRequest, dir: &Path) -> Result<(PathBuf, Kind), String> {
        if env.airgapped {
            return Err("/airgapped is on, so nothing is downloaded".to_string());
        }
        let pin = self
            .pin()
            .ok_or("there is no LibreOffice download for this platform; install LibreOffice yourself")?;
        self.confirm(request.yes, || consent_question(pin))?;
        bundle::create_private_dir_all(dir).map_err(|error| error.to_string())?;
        let path = dir.join(pin.file_name());
        let mut file = fs::File::create(&path).map_err(|error| format!("{}: {error}", path.display()))?;
        println!("Downloading LibreOffice {LIBREOFFICE_VERSION} from {} ...", pin.url);
        match env.fetcher.fetch(&pin.url, &mut file, pin.bytes)? {
            Fetched::Missing => Err(format!("{} is no longer published; nothing was installed", pin.url)),
            Fetched::Done { sha256, .. } if sha256 == pin.sha256 => Ok((path, pin.kind)),
            Fetched::Done { .. } => Err(format!("{} does not match its checksum; nothing was installed", pin.file_name())),
        }
    }

    fn install_linux(&self, root: &Path, file: &Path, kind: Kind) -> Result<(), String> {
        let (staging, office_dir, old) = (root.join("office.staging"), root.join("office"), root.join("office.old"));
        let _ = fs::remove_dir_all(&staging);
        let _ = fs::remove_dir_all(&old);
        bundle::create_private_dir_all(&staging).map_err(|error| error.to_string())?;
        let built = (|| {
            match kind {
                Kind::AppImage => {
                    let target = staging.join("LibreOffice.AppImage");
                    fs::copy(file, &target).map_err(|error| format!("could not copy the AppImage: {error}"))?;
                    #[cfg(unix)]
                    {
                        use std::os::unix::fs::PermissionsExt;
                        fs::set_permissions(&target, fs::Permissions::from_mode(0o755)).map_err(|error| error.to_string())?;
                    }
                }
                _ => {
                    self.unpack_debs(file, &staging)?;
                    // Checked and written before the swap: a bad archive leaves an earlier suite alone.
                    let real = find_soffice(&staging.join("tree")).ok_or("the archive holds no soffice")?;
                    let real = real.strip_prefix(&staging).map_err(|error| error.to_string())?;
                    write_launcher(&staging, &office_dir.join(real))?;
                }
            }
            Ok::<(), String>(())
        })();
        if let Err(error) = built {
            let _ = fs::remove_dir_all(&staging);
            return Err(error);
        }
        if office_dir.exists() {
            fs::rename(&office_dir, &old).map_err(|error| format!("could not replace {}: {error}", office_dir.display()))?;
        }
        if let Err(error) = fs::rename(&staging, &office_dir) {
            let _ = fs::rename(&old, &office_dir);
            return Err(format!("could not put {} in place: {error}", office_dir.display()));
        }
        let _ = fs::remove_dir_all(&old);
        Ok(())
    }

    /// Unpacks the `.deb` set of the official archive into `<staging>/tree`, without root.
    fn unpack_debs(&self, archive: &Path, staging: &Path) -> Result<(), String> {
        let (unpacked, tree) = (staging.join("unpack"), staging.join("tree"));
        fs::create_dir_all(&unpacked).and_then(|()| fs::create_dir_all(&tree)).map_err(|error| error.to_string())?;
        self.commands.run("tar", &["-xzf".into(), archive.into(), "-C".into(), (&unpacked).into()])?;
        let debs = deb_files(&unpacked);
        if debs.is_empty() {
            return Err("the archive holds no packages".to_string());
        }
        for deb in debs {
            if self.commands.has("dpkg-deb") {
                self.commands.run("dpkg-deb", &["-x".into(), (&deb).into(), (&tree).into()])?;
            } else {
                // Without dpkg: a .deb is an `ar` archive whose payload is data.tar.xz.
                self.commands.run(
                    "sh",
                    &[
                        "-c".into(),
                        r#"ar p "$1" data.tar.xz | tar -xJf - -C "$2""#.into(),
                        "sh".into(),
                        (&deb).into(),
                        (&tree).into(),
                    ],
                )?;
            }
        }
        fs::remove_dir_all(&unpacked).map_err(|error| error.to_string())
    }

    fn install_mac(&self, root: &Path, dmg: &Path) -> Result<(), String> {
        let apps = self.platform.home.join("Applications");
        fs::create_dir_all(&apps).map_err(|error| error.to_string())?;
        if !fs::symlink_metadata(&apps).is_ok_and(|metadata| metadata.is_dir()) {
            return Err(format!("{} must be an application directory", apps.display()));
        }
        // Stage beside the destination so promotion is a single same-filesystem operation.
        let stage = tempfile::Builder::new().prefix(".ragon-office-").tempdir_in(&apps)
            .map_err(|error| format!("could not stage LibreOffice in {}: {error}", apps.display()))?;
        let staged = stage.path().join(MAC_APP);
        let mount = tempfile::Builder::new().prefix("office.mount-").tempdir_in(root)
            .map_err(|error| format!("could not prepare a LibreOffice mount point: {error}"))?;
        self.commands.run("hdiutil", &mac_attach_args(dmg, mount.path()))?;
        let copied = self.commands.run("ditto", &[mount.path().join(MAC_APP).into(), (&staged).into()]);
        if let Err(error) = self.commands.run("hdiutil", &mac_detach_args(mount.path())) {
            let mount = mount.keep();
            return Err(format!("could not detach {}: {error}", mount.display()));
        }
        copied?;
        validate_mac_app(&staged)?;
        let dest = apps.join(MAC_APP);
        promote_mac_app(&staged, &dest).map_err(|error| format!("could not put {} in place: {error}", dest.display()))
    }

    fn install_windows(&self, msi: &Path) -> Result<(), String> {
        let base = self.platform.local_app_data.as_ref().ok_or("%LOCALAPPDATA% is not set")?;
        let target = base.join("LibreOffice");
        self.commands.run("msiexec", &msi_args(msi, &target)).map_err(|error| {
            format!("{error}; the installer needs rights this account lacks, so install LibreOffice yourself")
        })
    }
}

impl OfficeSource for OfficeInstaller {
    fn acquire(&self, env: &Env, desk_root: &Path, request: &OfficeRequest) -> Result<(), String> {
        let _lock = SetupLock::take(&env.codex_home)?;
        let download_dir = desk_root.join("office.download");
        let _ = fs::remove_dir_all(&download_dir);
        let outcome = (|| {
            let (file, kind, _local_stage) = match &request.from {
                Some(from) => {
                    self.confirm(request.yes, || {
                        let replacement = if self.platform.os == Os::Mac {
                            " This may replace LibreOffice in your Applications folder."
                        } else {
                            ""
                        };
                        format!("Install LibreOffice from the local installer {from:?}?{replacement}")
                    })?;
                    let (file, kind, stage) = self.local(&env.codex_home, from, request.sha256.as_deref())?;
                    (file, kind, Some(stage))
                }
                None => {
                    let (file, kind) = self.download(env, request, &download_dir)?;
                    (file, kind, None)
                }
            };
            fs::create_dir_all(desk_root).map_err(|error| error.to_string())?;
            match self.platform.os {
                Os::Linux => self.install_linux(desk_root, &file, kind)?,
                Os::Mac => self.install_mac(desk_root, &file)?,
                Os::Windows => self.install_windows(&file)?,
            }
            let installed = if kind == Kind::AppImage {
                Some(desk_root.join("office/LibreOffice.AppImage"))
            } else {
                soffice_in(self.platform.os, desk_root, &self.platform.home, self.platform.local_app_data.as_deref())
            };
            match installed {
                Some(path) if path.is_file() => Ok(()),
                _ => Err("the installer ran, but LibreOffice is not where it should be".to_string()),
            }
        })();
        let _ = fs::remove_dir_all(&download_dir);
        outcome
    }
}

fn validate_mac_app(app: &Path) -> Result<(), String> {
    let usable = || -> std::io::Result<bool> {
        if !fs::symlink_metadata(app)?.is_dir() {
            return Ok(false);
        }
        let program = app.join(MAC_SOFFICE).canonicalize()?;
        let metadata = program.metadata()?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if metadata.permissions().mode() & 0o111 == 0 {
                return Ok(false);
            }
        }
        Ok(metadata.is_file() && program.starts_with(app.canonicalize()?))
    };
    if usable().unwrap_or(false) {
        Ok(())
    } else {
        Err("the staged LibreOffice.app has no usable soffice executable".to_string())
    }
}

fn promote_mac_app(staged: &Path, dest: &Path) -> std::io::Result<()> {
    use std::io::{Error, ErrorKind};
    let replacing = match fs::symlink_metadata(dest) {
        Ok(metadata) if metadata.is_dir() => true,
        Ok(_) => return Err(Error::new(ErrorKind::InvalidInput, "existing app is not a directory")),
        Err(error) if error.kind() == ErrorKind::NotFound => false,
        Err(error) => return Err(error),
    };
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    {
        use rustix::fs::{CWD, RenameFlags, renameat_with};
        // The old app stays at its original path if the exchange fails.
        let flags = if replacing { RenameFlags::EXCHANGE } else { RenameFlags::NOREPLACE };
        Ok(renameat_with(CWD, staged, CWD, dest, flags)?)
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    if replacing {
        Err(Error::new(ErrorKind::Unsupported, "atomic app replacement is unavailable"))
    } else {
        fs::rename(staged, dest)
    }
}

/// The `.deb` files of the unpacked archive (its `DEBS` folder), in name order.
fn deb_files(unpacked: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let Ok(entries) = fs::read_dir(unpacked) else {
        return found;
    };
    for entry in entries.flatten() {
        let debs = entry.path().join("DEBS");
        if let Ok(inner) = fs::read_dir(&debs) {
            found.extend(inner.flatten().map(|deb| deb.path()).filter(|path| path.extension().is_some_and(|ext| ext == "deb")));
        }
    }
    found.sort();
    found
}

/// `<tree>/opt/libreoffice*/program/soffice`.
fn find_soffice(tree: &Path) -> Option<PathBuf> {
    fs::read_dir(tree.join("opt"))
        .ok()?
        .flatten()
        .map(|entry| entry.path().join("program/soffice"))
        .find(|path| path.is_file())
}

/// Writes `office/soffice`, the launcher the desk dispatcher runs.
fn write_launcher(office_dir: &Path, real: &Path) -> Result<(), String> {
    let real_text = real.to_string_lossy();
    if real_text.contains('\'') || real_text.contains('\n') {
        return Err("the desk folder's path holds a character the launcher cannot quote".to_string());
    }
    let temp = office_dir.join(".soffice.tmp");
    fs::write(&temp, format!("#!/bin/sh\nexec '{real_text}' \"$@\"\n")).map_err(|error| error.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&temp, fs::Permissions::from_mode(0o755)).map_err(|error| error.to_string())?;
    }
    fs::rename(&temp, office_dir.join("soffice")).map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests;
