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
/// What no build of the app lacks. A list without one of them is not whole, so it is no measure for the app
/// (release/windows-app-files.ps1 refuses to write such a list).
const APP_FILES: &[&str] = if cfg!(target_os = "macos") {
    &[
        "Contents/Info.plist",
        "Contents/MacOS/Ragon",
        "Contents/Resources/app.version",
        "Contents/Resources/ragon",
        "Contents/_CodeSignature/CodeResources",
    ]
} else {
    &["Ragon.exe", "resources/ragon.exe", "resources/app.version"]
};
/// Under these names an updater leaves the program that it replaced, beside the new one in one of these
/// folders, and nothing starts it. Anywhere else such a name says nothing (tracker #1979).
const REPLACED: [&str; 2] = [".old", ".previous"];
const REPLACED_IN: [&str; 3] = ["client", "node", "node/bin"];

/// What a release puts on this machine.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Release {
    pub version: String,
    /// The SHA-256 of each file by its path in a generation, as `client/ragon`.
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
        // An update adds a plugin mirror that is missing; one that is there needs its digest too.
        if missing.is_empty() {
            return Err(format!(
                "the release {} does not say what belongs in {}",
                self.version,
                path.display()
            ));
        }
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
                // The app runs scripts from there, and they do not begin as a program does.
                None if is_loaded_by_the_app(&name) => Ok(false),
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

    /// The build wrote its version into the app, and whoever changes the app can write it too. So the
    /// release has to name its files, all that no app lacks among them.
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
        let known = |name: &&&str| self.files.contains_key(&format!("{APP}/{name}"));
        if let Some(name) = APP_FILES.iter().find(|name| !known(name)) {
            return Err(format!(
                "the release {} does not say which files its desktop app has: {name} is not among them",
                self.version
            ));
        }
        self.check_part(APP, path)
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

/// Whether the app `name` is in reads its own files from the same folder: all of a Mac's app.
fn is_loaded_by_the_app(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    ["contents", "resources"]
        .map(|folder| format!("{APP}/{folder}"))
        .iter()
        .any(|folder| is_of(&name, folder))
}

/// The seal of the app covers each of its files, also one that the release does not have. Anybody can seal
/// an app, so it does not show whose this is.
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
    // The set-up itself holds the lock, and no copy has it.
    let files = files::walk(root)?.into_iter();
    let files = files.filter(|(name, data)| !data.is_dir() && name != files::INSTALL_LOCK);
    let files = files.map(|(name, _)| {
        let inside = format!("{part}/{}", name.replace('\\', "/"));
        (root.join(name), inside)
    });
    Ok(files.filter(|(_, inside)| !is_replaced(inside)).collect())
}

/// Whether an updater left this file, by its path in a generation.
fn is_replaced(inside: &str) -> bool {
    let folder = inside.rsplit_once('/').map(|(folder, _)| folder);
    folder.is_some_and(|folder| REPLACED_IN.contains(&folder))
        && REPLACED.iter().any(|replaced| inside.ends_with(replaced))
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

    /// Tracker #1979: only an updater leaves a program that it replaced, and only beside the new one.
    #[test]
    fn a_replaced_program_counts_as_one_only_where_an_updater_leaves_it() {
        for (name, is_left) in [
            ("client/ragon.exe.old", true),
            ("client/ragon.exe.2.old", true),
            ("node/ragon.previous", true),
            ("node/bin/ragon.previous", true),
            ("client/more/ragon.old", false),
            ("node/lib/ragon.previous", false),
            ("engine/server.old", false),
            ("engine/lib/two.previous", false),
        ] {
            let root = tempfile::tempdir().unwrap();
            let (release, layout) = installed(root.path());
            put(root.path(), name, "MZ of before");
            let answer = answer(&release, &layout, root.path());
            assert_eq!(answer.is_ok(), is_left, "{name}: {answer:?}");
        }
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
            put(root.path(), "app/Contents/Resources/ragon", "#!launcher");
            "app/Contents/Resources"
        } else {
            put(root.path(), "app/Uninstall Ragon.exe", "MZ");
            for (name, text) in [
                ("app/Ragon.exe", "MZ of 0.9.12"),
                ("app/resources/ragon.exe", "MZ launcher"),
            ] {
                put(root.path(), name, text);
                release.add_bytes(name, text.as_bytes());
            }
            release.add_bytes("app/resources/app.version", b"0.9.12\n");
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
        if cfg!(target_os = "macos") {
            release.add_folder(APP, &root.path().join(APP)).unwrap();
        }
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
        for (name, text) in [
            ("Later.exe", "MZ"),
            ("Later.exe.old", "MZ"),
            ("resources/app/later.js", "run()"),
            // The copy has them, whatever they are called.
            ("resources/app/later.js.old", "run()"),
            ("resources/later.previous", "run()"),
        ] {
            let path = root.path().join(APP).join(name);
            put(root.path(), &format!("{APP}/{name}"), text);
            let why = answer(&release, &layout, root.path()).unwrap_err();
            assert!(why.ends_with("is not of version 0.9.12"), "{why}");
            assert!(why.to_lowercase().contains("later."), "{why}");
            fs::remove_file(path).unwrap();
        }
    }

    /// Without the digests nothing shows that its programs are of the version that its stamp names. Tracker
    /// #1979: a list is no measure either as long as it lacks a file that every app has.
    #[test]
    fn an_app_that_the_release_does_not_describe_completely_is_refused() {
        let version = "0.9.12\n";
        let text = |name: &str| match name.rsplit('/').next() {
            Some("app.version") => version,
            _ => "MZ",
        };
        for lacks in std::iter::once(None).chain(APP_FILES.iter().map(Some)) {
            let root = tempfile::tempdir().unwrap();
            let (mut release, mut layout) = installed(root.path());
            layout.old.push(Old::new(root.path().join(APP), APP));
            for name in APP_FILES {
                // The file that the list lacks is not installed either, but for the stamp.
                if lacks != Some(name) || name.ends_with("app.version") {
                    put(root.path(), &format!("{APP}/{name}"), text(name));
                }
                if lacks.is_some_and(|lacks| lacks != name) {
                    release.add_bytes(&format!("{APP}/{name}"), text(name).as_bytes());
                }
            }
            if cfg!(target_os = "macos") {
                // A Mac app that is whole and sealed, so that the seal does not refuse first.
                let plist = "<plist version=\"1.0\"><dict><key>CFBundleExecutable</key><string>Ragon</string><key>CFBundleIdentifier</key><string>test.ragon</string></dict></plist>";
                put(root.path(), "app/Contents/Info.plist", plist);
                let program = root.path().join("app/Contents/MacOS/Ragon");
                fs::create_dir_all(program.parent().unwrap()).unwrap();
                fs::copy("/usr/bin/true", program).unwrap();
                put(root.path(), "app/Contents/Resources/ragon", "#!launcher");
                let sealed = std::process::Command::new("/usr/bin/codesign")
                    .args(["--force", "--sign", "-"])
                    .arg(root.path().join(APP))
                    .output()
                    .unwrap();
                assert!(sealed.status.success(), "{sealed:?}");
            } else {
                put(root.path(), "app/Uninstall Ragon.exe", "MZ");
            }
            let why = answer(&release, &layout, root.path()).unwrap_err();
            let first = lacks.copied().unwrap_or(APP_FILES[0]);
            assert!(
                why.contains("does not say which files")
                    && why.ends_with(&format!("{first} is not among them")),
                "{lacks:?}: {why}"
            );
        }
    }

    /// The seal of a Mac app covers its program too, and anybody can make one (tracker #1858): only the
    /// files of the release show that the app is the release's.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_missing_or_older_program_of_the_app_is_refused() {
        let root = tempfile::tempdir().unwrap();
        let (mut release, mut layout) = installed(root.path());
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
            put(
                root,
                &format!("{app}/Contents/Resources/ragon"),
                "#!launcher",
            );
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
        let why = answer(&release, &layout, root.path()).unwrap_err();
        assert!(why.contains("does not say which files"), "{why}");
        let app = root.path().join(APP);
        release.add_folder(APP, &app).unwrap();
        assert_eq!(answer(&release, &layout, root.path()), Ok(()));
        // Another app with the same stamp, whole and sealed.
        let own = before.path().join("own");
        fs::rename(&app, &own).unwrap();
        make(root.path(), APP, "0.9.12");
        put(root.path(), "app/Contents/Resources/ragon", "#!another");
        let sealed = std::process::Command::new("/usr/bin/codesign")
            .args(["--force", "--sign", "-"])
            .arg(&app)
            .output();
        assert!(sealed.unwrap().status.success());
        whole(&app).unwrap();
        let why = answer(&release, &layout, root.path()).unwrap_err();
        assert!(why.ends_with("is not of version 0.9.12"), "{why}");
        fs::remove_dir_all(&app).unwrap();
        // The release's own, with one more file under the name of a replaced one, and sealed again.
        let copied = std::process::Command::new("/bin/cp")
            .arg("-R")
            .args([&own, &app])
            .status();
        assert!(copied.unwrap().success());
        put(root.path(), "app/Contents/Resources/later.old", "run()");
        let sealed = std::process::Command::new("/usr/bin/codesign")
            .args(["--force", "--sign", "-"])
            .arg(&app)
            .output();
        assert!(sealed.unwrap().status.success());
        let why = answer(&release, &layout, root.path()).unwrap_err();
        assert!(why.ends_with("is not of version 0.9.12"), "{why}");
        fs::remove_dir_all(&app).unwrap();
        fs::rename(&own, &app).unwrap();
        assert_eq!(answer(&release, &layout, root.path()), Ok(()));
        fs::remove_file(&program).unwrap();
        let why = answer(&release, &layout, root.path()).unwrap_err();
        assert!(why.contains("not whole"), "{why}");
        fs::copy(older, &program).unwrap();
        let why = answer(&release, &layout, root.path()).unwrap_err();
        assert!(why.contains("not whole"), "{why}");
    }

    /// Tracker #1979: an app without its own program is refused for that, also when it was sealed again as
    /// it stands. Its seal then passes, and the release has every other file of the app as it is now, so
    /// only the program that is not there can refuse it.
    #[cfg(target_os = "macos")]
    #[test]
    fn an_app_sealed_again_without_its_program_is_refused_for_the_missing_program() {
        let root = tempfile::tempdir().unwrap();
        let (mut release, mut layout) = installed(root.path());
        layout.old.push(Old::new(root.path().join(APP), APP));
        let app = root.path().join(APP);
        let program = app.join("Contents/MacOS/Ragon");
        let seal = || {
            let sealed = std::process::Command::new("/usr/bin/codesign")
                .args(["--force", "--sign", "-"])
                .arg(&app)
                .output()
                .unwrap();
            assert!(sealed.status.success(), "{sealed:?}");
        };
        fs::create_dir_all(program.parent().unwrap()).unwrap();
        fs::copy("/usr/bin/true", &program).unwrap();
        let plist = "<plist version=\"1.0\"><dict><key>CFBundleExecutable</key><string>Ragon</string><key>CFBundleIdentifier</key><string>test.ragon</string></dict></plist>";
        put(root.path(), "app/Contents/Info.plist", plist);
        put(
            root.path(),
            "app/Contents/Resources/app.version",
            "0.9.12\n",
        );
        put(root.path(), "app/Contents/Resources/ragon", "#!launcher");
        seal();
        release.add_folder(APP, &app).unwrap();
        assert_eq!(answer(&release, &layout, root.path()), Ok(()));
        let own = release.files[&format!("{APP}/Contents/MacOS/Ragon")].clone();
        fs::remove_file(&program).unwrap();
        seal();
        assert_eq!(whole(&app), Ok(()), "the seal passes");
        release.files.retain(|name, _| !is_of(name, APP));
        release.add_folder(APP, &app).unwrap();
        release.add(&format!("{APP}/Contents/MacOS/Ragon"), &own);
        let why = answer(&release, &layout, root.path()).unwrap_err();
        assert!(
            why.starts_with("app/Contents/MacOS/Ragon of version 0.9.12 is missing in"),
            "{why}"
        );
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

    /// Tracker #1980: a mirror is data, so only its digest shows whose it is. An update adds one that is
    /// missing.
    #[test]
    fn a_mirror_without_a_digest_in_the_release_is_refused_wherever_it_is() {
        for mirror in ["plugins-mirror.tar.zst", "node-plugins-mirror.tar.zst"] {
            let root = tempfile::tempdir().unwrap();
            let (mut release, mut layout) = installed(root.path());
            release.files.retain(|name, _| !name.ends_with(MIRROR));
            layout.old.retain(|old| !old.name.ends_with(MIRROR));
            fs::remove_file(root.path().join(MIRROR)).unwrap();
            assert_eq!(answer(&release, &layout, root.path()), Ok(()), "{mirror}");
            put(root.path(), mirror, "\u{28}\u{b5}compressed");
            // The live path is gone, so only the copy has it.
            let why = release.check_copy(root.path()).unwrap_err();
            assert!(
                why.contains("does not say") && why.contains(mirror),
                "{why}"
            );
            assert_eq!(release.check_old(&layout), Ok(()), "{mirror}");
            layout.old.push(Old::new(root.path().join(mirror), mirror));
            let why = answer(&release, &layout, root.path()).unwrap_err();
            assert!(why.contains("does not say"), "{why}");
        }
    }

    #[test]
    fn a_part_that_the_release_does_not_name_is_refused_also_without_a_program() {
        let root = tempfile::tempdir().unwrap();
        let (release, layout) = installed(root.path());
        put(root.path(), "sidecar-models/one", "weights");
        assert_eq!(release.check_old(&layout), Ok(()));
        let why = release.check_copy(root.path()).unwrap_err();
        assert!(why.contains("does not say what belongs in"), "{why}");
    }
}
