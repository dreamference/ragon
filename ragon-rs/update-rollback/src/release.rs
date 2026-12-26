//! Whether everything that is installed is of one release (§7 of the spec, "Setting rollback up").
//!
//! What a program says about itself proves nothing for the one beside it, and an updater replaces them one
//! by one. So the files are compared with those of the signed release, by content. `ragon-rescue` has no
//! network; the launcher fetches the release and hands it over ([`crate::machine::Machine::release`]).

use crate::files::{self, at};
use crate::platform::MIRROR;
use crate::{Layout, Result};
use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

const APP: &str = "app";
/// The installer of Windows makes it, so the release cannot list it with the other files of the app.
const UNINSTALLER: &str = "Uninstall Ragon.exe";
/// Under these names an updater leaves the program that it replaced, and nothing starts it.
const REPLACED: [&str; 2] = [".old", ".previous"];

/// What a release puts on this machine.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Release {
    pub version: String,
    /// The SHA-256 of each file by its path in a generation, as `client/ragon`. Of the desktop app only
    /// those of Windows are among them: on a Mac it is signed again, and its seal shows the same.
    files: BTreeMap<String, String>,
}

impl Release {
    pub fn new(version: &str) -> Self {
        Self {
            version: version.into(),
            files: BTreeMap::new(),
        }
    }

    pub fn add(&mut self, name: &str, sha256: &str) {
        self.files.insert(name.into(), sha256.into());
    }

    pub fn add_bytes(&mut self, name: &str, bytes: &[u8]) {
        self.add(name, &files::hash(bytes));
    }

    /// Every file below `folder`, which is unpacked as the part `name` of a generation.
    pub fn add_folder(&mut self, name: &str, folder: &Path) -> Result<()> {
        for (path, inside) in below(folder, name).map_err(|error| at(folder, error))? {
            let content = content(&path).map_err(|error| at(&path, error))?;
            self.files.insert(inside, content);
        }
        Ok(())
    }

    /// The programs at the old paths are those of this release.
    pub fn check_old(&self, layout: &Layout) -> Result<()> {
        let parts = layout.old.iter();
        self.check(parts.map(|old| (&*old.name, old.path.clone())))
    }

    /// The same for `folder`, their copy: everything that is in it, whatever is at the old paths by now.
    pub(crate) fn check_copy(&self, folder: &Path) -> Result<()> {
        let mut parts = Vec::new();
        for item in fs::read_dir(folder).map_err(|error| at(folder, error))? {
            let path = item.map_err(|error| at(folder, error))?.path();
            let name = path.file_name().and_then(OsStr::to_str);
            let name = name.ok_or_else(|| at(&path, "the name is not UTF-8"))?;
            parts.push((name.to_owned(), path));
        }
        parts.sort();
        self.check(parts.iter().map(|(name, path)| (&**name, path.clone())))
    }

    fn check<'a>(&self, parts: impl Iterator<Item = (&'a str, PathBuf)>) -> Result<()> {
        // An installation from before the plugin mirrors has none, and the next update adds it.
        let mut missing: Vec<_> = self.files.keys().collect();
        missing.retain(|name| !name.ends_with(MIRROR));
        for (name, path) in parts {
            // As `sidecar-models\one` on Windows.
            let name = name.replace('\\', "/");
            missing.retain(|file| !is_of(file, &name));
            if name == APP {
                self.check_app(&path)?;
            } else {
                self.check_part(&name, &path)?;
            }
        }
        // The layout has only the parts that it finds.
        match missing.first() {
            None => Ok(()),
            Some(name) => Err(format!("{name} of version {} is missing", self.version)),
        }
    }

    fn check_part(&self, part: &str, path: &Path) -> Result<()> {
        let mut missing: BTreeMap<_, _> = self
            .files
            .iter()
            .filter(|(name, _)| is_of(name, part))
            .collect();
        // The part itself may be a link, as the engine of a Mac.
        let root = path.canonicalize().map_err(|error| at(path, error))?;
        for (file, name) in below(&root, part).map_err(|error| at(&root, error))? {
            // As the person knows it, not as it is resolved.
            let shown = match file.strip_prefix(&root) {
                Ok(rest) if rest != Path::new("") => path.join(rest),
                _ => path.to_path_buf(),
            };
            let same = match missing.remove(&name) {
                Some(expected) => content(&file).map(|found| found == *expected),
                None if name == format!("{APP}/{UNINSTALLER}") => Ok(true),
                // No program, so it says nothing about a version: a lock, a record, a setting.
                None => is_program(&file).map(|program| !program),
            };
            if !same.map_err(|error| at(&shown, error))? {
                return Err(self.other(&shown));
            }
        }
        match missing.keys().next() {
            None => Ok(()),
            Some(name) => Err(format!(
                "{name} of version {} is missing in {}",
                self.version,
                path.display()
            )),
        }
    }

    /// The build wrote its version into the app. On a Mac the seal shows that everything else is of the
    /// same build; Windows has no seal, so there the release lists the files.
    fn check_app(&self, path: &Path) -> Result<()> {
        let resources = if cfg!(target_os = "macos") {
            "Contents/Resources"
        } else {
            "resources"
        };
        let app = &path.canonicalize().map_err(|error| at(path, error))?;
        let stamp = app.join(resources).join("app.version");
        let version = files::read_foreign(&stamp, 100).map_err(|error| at(&stamp, error))?;
        if version.trim() != self.version {
            return Err(self.other(path));
        }
        whole(app)?;
        if self.files.keys().any(|file| is_of(file, APP)) {
            return self.check_part(APP, path);
        }
        if cfg!(windows) {
            return Err(format!(
                "the release {} does not say which files its desktop app has",
                self.version
            ));
        }
        Ok(())
    }

    fn other(&self, path: &Path) -> String {
        format!("{} is not of version {}", path.display(), self.version)
    }
}

/// Whether `file` is `part` or below it.
fn is_of(file: &str, part: &str) -> bool {
    let rest = file.strip_prefix(part);
    rest.is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

/// The seal of the app covers each of its files, that with the version too.
#[cfg(target_os = "macos")]
fn whole(app: &Path) -> Result<()> {
    let seal = std::process::Command::new("/usr/bin/codesign")
        .args(["--verify", "--deep", "--strict"])
        .arg(app)
        .output();
    match seal {
        Ok(done) if done.status.success() => Ok(()),
        Ok(done) => Err(format!(
            "the desktop app is not whole: {}",
            String::from_utf8_lossy(&done.stderr).trim()
        )),
        Err(error) => Err(format!("codesign: {error}")),
    }
}

/// The installer writes its uninstaller last.
#[cfg(windows)]
fn whole(app: &Path) -> Result<()> {
    if app.join(UNINSTALLER).is_file() {
        Ok(())
    } else {
        Err(at(app, "the desktop app was not installed completely"))
    }
}

#[cfg(not(any(target_os = "macos", windows)))]
#[expect(clippy::unnecessary_wraps, reason = "elsewhere it can fail")]
fn whole(_app: &Path) -> Result<()> {
    Ok(())
}

/// Each file below `root`, or `root` itself, and its path in a generation.
fn below(root: &Path, part: &str) -> io::Result<Vec<(PathBuf, String)>> {
    if !fs::metadata(root)?.is_dir() {
        return Ok(vec![(root.into(), part.into())]);
    }
    let files = files::walk(root)?.into_iter();
    let files = files.filter(|(name, data)| {
        // The set-up itself holds the lock, and no copy has it.
        !data.is_dir()
            && name != files::INSTALL_LOCK
            && !REPLACED.iter().any(|replaced| name.ends_with(replaced))
    });
    Ok(files
        .map(|(name, _)| {
            let inside = format!("{part}/{}", name.replace('\\', "/"));
            (root.join(name), inside)
        })
        .collect())
}

/// The digest of a file, also through a link. A link to anything else is what it says.
fn content(path: &Path) -> io::Result<String> {
    if path.is_file() {
        return files::hash_file(&path.canonicalize()?);
    }
    let to = fs::read_link(path)?;
    Ok(format!("link to {}", to.display()))
}

/// Whether a system would run this file: by its first bytes, because Windows has no right for that and a
/// Mac gives it to any file. A link to a folder may lead to programs.
fn is_program(path: &Path) -> io::Result<bool> {
    if !path.is_file() {
        return Ok(path.is_dir());
    }
    let mut first = Vec::new();
    fs::File::open(path)?.take(4).read_to_end(&mut first)?;
    Ok(first.starts_with(b"MZ")
        || first.starts_with(b"#!")
        || matches!(
            first[..],
            [0x7f, b'E', b'L', b'F']
                | [0xca, 0xfe, 0xba, 0xbe]
                | [0xcf | 0xce, 0xfa, 0xed, 0xfe]
                | [0xfe, 0xed, 0xfa, 0xcf | 0xce]
        ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Folders, Installed, Old};

    const FILES: [(&str, &str); 5] = [
        ("client/ragon", "#!launcher"),
        ("client/ragon-search", "#!search"),
        ("node/bin/ragon", "#!launcher"),
        ("engine/lib/one", "library"),
        ("plugins-mirror.tar.zst", "mirror"),
    ];

    fn put(root: &Path, name: &str, text: &str) {
        let path = root.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn installed(root: &Path) -> (Release, Layout) {
        let mut release = Release::new("0.9.12");
        for (name, text) in FILES {
            put(root, name, text);
            release.add_bytes(name, text.as_bytes());
        }
        let folders = Folders {
            generations: root.join("generations"),
            state: root.join("state"),
        };
        let old = ["client", "node", "engine", "plugins-mirror.tar.zst"];
        let layout = Layout {
            old: old.map(|name| Old::new(root.join(name), name)).into(),
            ..Layout::unix(&folders, &Installed::default())
        };
        (release, layout)
    }

    /// The same answer at the old paths and in a copy.
    fn answer(release: &Release, layout: &Layout, root: &Path) -> Result<()> {
        let old = release.check_old(layout);
        assert_eq!(release.check_copy(root), old);
        old
    }

    #[test]
    fn an_installation_of_one_release_is_accepted_with_what_belongs_to_no_version() {
        let root = tempfile::tempdir().unwrap();
        let (release, layout) = installed(root.path());
        for (name, text) in [
            ("client/.install.lock", ""),
            ("client/desktop-app", "path=/one\n"),
            ("client/ragon.exe.old", "MZ of before"),
            ("node/bin/ragon.previous", "#!of before"),
        ] {
            put(root.path(), name, text);
        }
        assert_eq!(answer(&release, &layout, root.path()), Ok(()));
    }

    #[test]
    fn every_file_of_another_version_is_named() {
        for (name, text) in FILES {
            let root = tempfile::tempdir().unwrap();
            let (release, layout) = installed(root.path());
            put(root.path(), name, &format!("{text} of before"));
            let why = answer(&release, &layout, root.path()).unwrap_err();
            let file = Path::new(name).file_name().unwrap().to_str().unwrap();
            assert!(
                why.contains(file) && why.ends_with("is not of version 0.9.12"),
                "{why}"
            );
        }
    }

    /// The layout has only what it finds, so a part that is gone is not in it.
    #[test]
    fn a_part_that_is_gone_is_named_and_a_plugin_mirror_may_be() {
        for part in ["client", "node", "engine", "plugins-mirror.tar.zst"] {
            let root = tempfile::tempdir().unwrap();
            let (release, mut layout) = installed(root.path());
            layout.old.retain(|old| old.name != part);
            let path = root.path().join(part);
            if path.is_dir() {
                fs::remove_dir_all(path).unwrap();
            } else {
                fs::remove_file(path).unwrap();
            }
            let answer = answer(&release, &layout, root.path());
            if part == "plugins-mirror.tar.zst" {
                assert_eq!(answer, Ok(()), "an update adds one that is missing");
                continue;
            }
            let why = answer.unwrap_err();
            assert!(
                why.contains(&format!("{part}/")) && why.contains("is missing"),
                "{why}"
            );
        }
    }

    #[test]
    fn a_missing_program_and_one_that_the_release_does_not_have_are_named() {
        let root = tempfile::tempdir().unwrap();
        let (release, layout) = installed(root.path());
        fs::remove_file(root.path().join("client/ragon-search")).unwrap();
        let why = answer(&release, &layout, root.path()).unwrap_err();
        assert!(why.contains("client/ragon-search of version"), "{why}");
        put(root.path(), "client/ragon-search", "#!search");
        for start in [&b"MZ"[..], b"#!", b"\x7fELF", b"\xcf\xfa\xed\xfe"] {
            fs::write(root.path().join("client/ragon-later"), start).unwrap();
            let why = answer(&release, &layout, root.path()).unwrap_err();
            assert!(why.contains("ragon-later is not of version"), "{why}");
        }
    }

    #[test]
    fn an_app_is_of_the_version_that_its_build_wrote_into_it() {
        let root = tempfile::tempdir().unwrap();
        let (mut release, mut layout) = installed(root.path());
        layout.old.push(Old::new(root.path().join(APP), APP));
        let resources = if cfg!(target_os = "macos") {
            put(root.path(), "app/Contents/MacOS/Ragon", "#!/bin/sh\n");
            let plist = "<plist version=\"1.0\"><dict><key>CFBundleExecutable</key><string>Ragon</string><key>CFBundleIdentifier</key><string>test.ragon</string></dict></plist>";
            put(root.path(), "app/Contents/Info.plist", plist);
            "app/Contents/Resources"
        } else {
            put(root.path(), "app/Uninstall Ragon.exe", "MZ");
            put(root.path(), "app/Ragon.exe", "MZ of 0.9.12");
            if cfg!(windows) {
                release.add_bytes("app/Ragon.exe", b"MZ of 0.9.12");
                release.add_bytes("app/resources/app.version", b"0.9.12\n");
            }
            "app/resources"
        };
        let stamp = format!("{resources}/app.version");
        let seal = || {
            if cfg!(target_os = "macos") {
                let signed = std::process::Command::new("/usr/bin/codesign")
                    .args(["--force", "--sign", "-"])
                    .arg(root.path().join(APP))
                    .output();
                assert!(signed.unwrap().status.success());
            }
        };
        let why = answer(&release, &layout, root.path()).unwrap_err();
        assert!(why.contains("app.version"), "{why}");
        put(root.path(), &stamp, "0.9.11\n");
        seal();
        let why = answer(&release, &layout, root.path()).unwrap_err();
        assert!(why.ends_with("app is not of version 0.9.12"), "{why}");
        put(root.path(), &stamp, "0.9.12\n");
        if cfg!(target_os = "macos") {
            let why = answer(&release, &layout, root.path()).unwrap_err();
            assert!(why.contains("not whole"), "{why}");
        }
        seal();
        assert_eq!(answer(&release, &layout, root.path()), Ok(()));
        if cfg!(windows) {
            fs::remove_file(root.path().join("app/Uninstall Ragon.exe")).unwrap();
            let why = answer(&release, &layout, root.path()).unwrap_err();
            assert!(why.contains("not installed completely"), "{why}");
        }
    }

    /// Tracker #1979. The stamp and the uninstaller are of this version all the time.
    #[cfg(not(target_os = "macos"))]
    #[test]
    fn a_missing_or_older_program_of_the_app_is_refused() {
        let root = tempfile::tempdir().unwrap();
        let (mut release, mut layout) = installed(root.path());
        layout.old.push(Old::new(root.path().join(APP), APP));
        put(root.path(), "app/Uninstall Ragon.exe", "MZ");
        put(root.path(), "app/debug.log", "of no version");
        let files = [
            ("app/Ragon.exe", "MZ app"),
            ("app/ffmpeg.dll", "MZ library"),
            ("app/resources/app.version", "0.9.12\n"),
            ("app/resources/ragon.exe", "MZ launcher"),
        ];
        for (name, text) in files {
            put(root.path(), name, text);
            release.add_bytes(name, text.as_bytes());
        }
        assert_eq!(answer(&release, &layout, root.path()), Ok(()));
        for (name, text) in files {
            if name.ends_with("app.version") {
                continue;
            }
            let file = name.rsplit('/').next().unwrap();
            put(root.path(), name, "MZ of 0.9.11");
            let why = answer(&release, &layout, root.path()).unwrap_err();
            assert!(
                why.ends_with(&format!("{file} is not of version 0.9.12")),
                "{why}"
            );
            fs::remove_file(root.path().join(name)).unwrap();
            let why = answer(&release, &layout, root.path()).unwrap_err();
            assert!(
                why.contains(&format!("{name} of version 0.9.12 is missing")),
                "{why}"
            );
            put(root.path(), name, text);
        }
        put(root.path(), "app/Later.exe", "MZ");
        let why = answer(&release, &layout, root.path()).unwrap_err();
        assert!(why.ends_with("Later.exe is not of version 0.9.12"), "{why}");
    }

    /// Without the digests nothing shows that its programs are of the version that its stamp names.
    #[cfg(windows)]
    #[test]
    fn an_app_that_the_release_does_not_describe_is_refused() {
        let root = tempfile::tempdir().unwrap();
        let (release, mut layout) = installed(root.path());
        layout.old.push(Old::new(root.path().join(APP), APP));
        for (name, text) in [
            ("app/Ragon.exe", "MZ"),
            ("app/Uninstall Ragon.exe", "MZ"),
            ("app/resources/app.version", "0.9.12\n"),
        ] {
            put(root.path(), name, text);
        }
        let why = answer(&release, &layout, root.path()).unwrap_err();
        assert!(why.contains("does not say which files"), "{why}");
    }

    /// The seal of a Mac app covers its program too.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_missing_or_older_program_of_the_app_is_refused() {
        let root = tempfile::tempdir().unwrap();
        let (release, mut layout) = installed(root.path());
        layout.old.push(Old::new(root.path().join(APP), APP));
        let make = |root: &Path, app: &str, version: &str| {
            fs::create_dir_all(root.join(app).join("Contents/MacOS")).unwrap();
            fs::copy("/usr/bin/true", root.join(app).join("Contents/MacOS/Ragon")).unwrap();
            let plist = format!(
                "<plist version=\"1.0\"><dict><key>CFBundleExecutable</key><string>Ragon</string><key>CFBundleIdentifier</key><string>test.ragon</string><key>CFBundleShortVersionString</key><string>{version}</string></dict></plist>"
            );
            put(root, &format!("{app}/Contents/Info.plist"), &plist);
            let stamp = format!("{app}/Contents/Resources/app.version");
            put(root, &stamp, &format!("{version}\n"));
            let signed = std::process::Command::new("/usr/bin/codesign")
                .args(["--force", "--sign", "-"])
                .arg(root.join(app))
                .output();
            assert!(signed.unwrap().status.success());
            root.join(app).join("Contents/MacOS/Ragon")
        };
        let before = tempfile::tempdir().unwrap();
        let program = make(root.path(), APP, "0.9.12");
        let older = make(before.path(), APP, "0.9.11");
        assert_eq!(answer(&release, &layout, root.path()), Ok(()));
        fs::remove_file(&program).unwrap();
        let why = answer(&release, &layout, root.path()).unwrap_err();
        assert!(why.contains("not whole"), "{why}");
        fs::copy(older, &program).unwrap();
        let why = answer(&release, &layout, root.path()).unwrap_err();
        assert!(why.contains("not whole"), "{why}");
    }

    /// Tracker #1980. A layout has only what is still at the old paths, so the copy is asked without one.
    #[test]
    fn a_part_of_the_copy_is_compared_when_its_old_path_is_gone() {
        for (part, file) in [
            ("plugins-mirror.tar.zst", ""),
            ("node-plugins-mirror.tar.zst", ""),
            ("sidecar-models/one", ""),
            ("app", "/resources/app.version"),
            ("app", "/Contents/Resources/app.version"),
            ("venv", "/bin/python"),
        ] {
            let root = tempfile::tempdir().unwrap();
            let (mut release, _) = installed(root.path());
            release.add_bytes("node-plugins-mirror.tar.zst", b"mirror");
            release.add_bytes("plugins-mirror.tar.zst", b"mirror");
            if part == "sidecar-models/one" {
                release.add_bytes(part, b"model");
            }
            put(root.path(), &format!("{part}{file}"), "#!of before");
            let why = release.check_copy(root.path()).unwrap_err();
            let last = part.rsplit('/').next().unwrap();
            assert!(why.contains(last), "{part}: {why}");
            if part.ends_with(MIRROR) {
                fs::remove_file(root.path().join(part)).unwrap();
                assert_eq!(release.check_copy(root.path()), Ok(()), "{part}");
            }
        }
    }
}
