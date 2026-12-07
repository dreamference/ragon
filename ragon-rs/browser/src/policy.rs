//! The gated-category policy of `$CODEX_HOME/browser/policy.toml` (§7.4), as `BU17` and `BU18` need it.
//!
//! Each of `submit`, `purchase`, `send`, `delete` and `download` is `ask` or `deny`; grant access is
//! answered under `submit`. The floor is `ask`: no category can be `allow`. A missing file or
//! key means `ask`; a value or file the server cannot read means `deny`. A managed copy beside
//! the requirements file wins over the user's: a `deny` in either is a `deny`.

use crate::triggers::Category;
use std::io::Read;
use std::path::{Path, PathBuf};

/// A policy file is a few lines; anything larger is refused rather than read.
const MAX_POLICY_FILE_BYTES: u64 = 64 * 1024;

/// The only top-level keys a policy document may carry; any other key is a typo that fails closed.
const KNOWN_KEYS: &[&str] = &[
    "browser", "submit", "purchase", "send", "delete", "download",
];

/// What reading one policy file found.
enum PolicyFile {
    Missing,
    Text(String),
    Unreadable,
}

/// What the policy says about one category.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CategoryPolicy {
    Ask,
    Deny,
}

impl CategoryPolicy {
    fn strictest(self, other: Self) -> Self {
        if self == Self::Deny || other == Self::Deny {
            Self::Deny
        } else {
            Self::Ask
        }
    }
}

/// The five policy keys, resolved across the user and managed copies.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MutationPolicy {
    submit: CategoryPolicy,
    purchase: CategoryPolicy,
    send: CategoryPolicy,
    delete: CategoryPolicy,
    download: CategoryPolicy,
}

impl MutationPolicy {
    const ASK: Self = Self::uniform(CategoryPolicy::Ask);
    const DENY: Self = Self::uniform(CategoryPolicy::Deny);

    const fn uniform(value: CategoryPolicy) -> Self {
        Self {
            submit: value,
            purchase: value,
            send: value,
            delete: value,
            download: value,
        }
    }

    /// The user copy under `codex_home` and the managed copy beside `requirements_file`.
    pub fn load(codex_home: &Path, requirements_file: &Path) -> Self {
        let user = Self::read(&codex_home.join("browser").join("policy.toml"));
        let managed = Self::read(&managed_policy_path(requirements_file));
        user.combine(managed)
    }

    fn combine(self, other: Self) -> Self {
        Self {
            submit: self.submit.strictest(other.submit),
            purchase: self.purchase.strictest(other.purchase),
            send: self.send.strictest(other.send),
            delete: self.delete.strictest(other.delete),
            download: self.download.strictest(other.download),
        }
    }

    /// Read one policy file; only a true absence is `ask`. A symlink (dangling or not), a
    /// non-regular file, an oversized file or any read error denies every category.
    fn read(path: &Path) -> Self {
        match read_policy_file(path) {
            PolicyFile::Missing => Self::ASK,
            PolicyFile::Text(text) => Self::parse(&text),
            PolicyFile::Unreadable => Self::DENY,
        }
    }

    /// Parse one policy document; a malformed document denies every category.
    pub fn parse(text: &str) -> Self {
        let Ok(table) = text.parse::<toml::Table>() else {
            return Self::DENY;
        };
        if table.keys().any(|key| !KNOWN_KEYS.contains(&key.as_str())) {
            return Self::DENY;
        }
        let value = |key: &str| match table.get(key) {
            None => CategoryPolicy::Ask,
            Some(toml::Value::String(s)) if s == "ask" => CategoryPolicy::Ask,
            // The floor is `ask`: `allow` never lowers it.
            Some(toml::Value::String(s)) if s == "allow" => CategoryPolicy::Ask,
            Some(_) => CategoryPolicy::Deny,
        };
        Self {
            submit: value("submit"),
            purchase: value("purchase"),
            send: value("send"),
            delete: value("delete"),
            download: value("download"),
        }
    }

    /// What the policy says about downloads (`BU18`, §7.4).
    pub fn download(&self) -> CategoryPolicy {
        self.download
    }

    pub fn for_category(&self, category: Category) -> CategoryPolicy {
        match category.policy_key() {
            "purchase" => self.purchase,
            "send" => self.send,
            "delete" => self.delete,
            _ => self.submit,
        }
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn read_policy_file(path: &Path) -> PolicyFile {
    use rustix::fs::{openat, Mode, OFlags};
    use rustix::io::Errno;
    use std::fs::File;

    let (Some(dir), Some(name)) = (path.parent(), path.file_name()) else {
        return PolicyFile::Unreadable;
    };
    // The `browser` directory beneath `$CODEX_HOME` must not be a symlink either.
    let mut dir_flags = OFlags::RDONLY
        .union(OFlags::DIRECTORY)
        .union(OFlags::CLOEXEC);
    if dir.file_name().is_some_and(|n| n == "browser") {
        dir_flags = dir_flags.union(OFlags::NOFOLLOW);
    }
    let dir_file = match rustix::fs::open(dir, dir_flags, Mode::empty()) {
        Ok(fd) => File::from(fd),
        Err(Errno::NOENT) => {
            // Absent only when nothing (not even a dangling link) sits at the directory path.
            return match std::fs::symlink_metadata(dir) {
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => PolicyFile::Missing,
                _ => PolicyFile::Unreadable,
            };
        }
        Err(_) => return PolicyFile::Unreadable,
    };
    let flags = OFlags::RDONLY
        .union(OFlags::NOFOLLOW)
        .union(OFlags::CLOEXEC)
        .union(OFlags::NONBLOCK);
    let file = match openat(&dir_file, name, flags, Mode::empty()) {
        Ok(fd) => File::from(fd),
        Err(Errno::NOENT) => return PolicyFile::Missing,
        Err(_) => return PolicyFile::Unreadable,
    };
    read_regular_bounded(file)
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn read_policy_file(path: &Path) -> PolicyFile {
    match std::fs::symlink_metadata(path) {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return PolicyFile::Missing,
        Err(_) => return PolicyFile::Unreadable,
        Ok(meta) if meta.file_type().is_symlink() || !meta.is_file() => {
            return PolicyFile::Unreadable;
        }
        Ok(_) => {}
    }
    match std::fs::File::open(path) {
        Ok(file) => read_regular_bounded(file),
        Err(_) => PolicyFile::Unreadable,
    }
}

fn read_regular_bounded(file: std::fs::File) -> PolicyFile {
    match file.metadata() {
        Ok(meta) if meta.is_file() && meta.len() <= MAX_POLICY_FILE_BYTES => {}
        _ => return PolicyFile::Unreadable,
    }
    let mut text = String::new();
    match file
        .take(MAX_POLICY_FILE_BYTES + 1)
        .read_to_string(&mut text)
    {
        Ok(_) if text.len() as u64 <= MAX_POLICY_FILE_BYTES => PolicyFile::Text(text),
        _ => PolicyFile::Unreadable,
    }
}

/// The managed copy: `browser-policy.toml` beside the requirements file (path fixed in `BU15`).
pub fn managed_policy_path(requirements_file: &Path) -> PathBuf {
    requirements_file.with_file_name("browser-policy.toml")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn missing_means_ask_allow_is_floored_and_unreadable_denies() {
        let none = MutationPolicy::parse("");
        for c in [
            Category::Submit,
            Category::Purchase,
            Category::Send,
            Category::Delete,
        ] {
            assert_eq!(none.for_category(c), CategoryPolicy::Ask);
        }
        let allow =
            MutationPolicy::parse("submit='allow'\npurchase='allow'\nsend='allow'\ndelete='allow'");
        assert_eq!(allow, MutationPolicy::ASK);
        // An unknown key (a typo such as `purchse`) denies every category.
        assert_eq!(
            MutationPolicy::parse("purchse = 'deny'"),
            MutationPolicy::DENY
        );
        assert_eq!(
            MutationPolicy::parse("download = 'ask'\n[browser]\nx = 1"),
            MutationPolicy::ASK
        );
        let junk = MutationPolicy::parse("send = 3\ndelete = 'maybe'");
        assert_eq!(junk.for_category(Category::Send), CategoryPolicy::Deny);
        assert_eq!(junk.for_category(Category::Delete), CategoryPolicy::Deny);
        assert_eq!(junk.for_category(Category::Submit), CategoryPolicy::Ask);
        assert_eq!(MutationPolicy::parse("= broken"), MutationPolicy::DENY);
        let download = MutationPolicy::parse("download='deny'");
        assert_eq!(download.download(), CategoryPolicy::Deny);
        assert_eq!(download.for_category(Category::Submit), CategoryPolicy::Ask);
        assert_eq!(
            MutationPolicy::parse("download='allow'").download(),
            CategoryPolicy::Ask
        );
        assert_eq!(MutationPolicy::parse("").download(), CategoryPolicy::Ask);
        let grant = MutationPolicy::parse("submit='deny'");
        assert_eq!(grant.for_category(Category::Grant), CategoryPolicy::Deny);
    }

    #[test]
    fn the_managed_copy_wins_and_an_unreadable_file_denies() {
        let home = tempfile::tempdir().unwrap();
        let managed = tempfile::tempdir().unwrap();
        let requirements = managed.path().join("requirements.toml");
        fs::create_dir_all(home.path().join("browser")).unwrap();
        fs::write(home.path().join("browser/policy.toml"), "purchase='ask'").unwrap();
        fs::write(managed_policy_path(&requirements), "purchase='deny'").unwrap();
        let loaded = MutationPolicy::load(home.path(), &requirements);
        assert_eq!(
            loaded.for_category(Category::Purchase),
            CategoryPolicy::Deny
        );
        assert_eq!(loaded.for_category(Category::Send), CategoryPolicy::Ask);

        // A policy path that is a directory cannot be read as a file: deny everything.
        fs::remove_file(home.path().join("browser/policy.toml")).unwrap();
        fs::create_dir(home.path().join("browser/policy.toml")).unwrap();
        fs::remove_file(managed_policy_path(&requirements)).unwrap();
        let unreadable = MutationPolicy::load(home.path(), &requirements);
        assert_eq!(unreadable, MutationPolicy::DENY);
    }

    #[cfg(unix)]
    #[test]
    fn symlinks_special_files_and_oversized_files_deny_and_only_absence_asks() {
        use std::os::unix::fs::symlink;
        let managed = tempfile::tempdir().unwrap();
        let requirements = managed.path().join("requirements.toml");

        // Nothing at all: ask.
        let home = tempfile::tempdir().unwrap();
        assert_eq!(
            MutationPolicy::load(home.path(), &requirements),
            MutationPolicy::ASK
        );

        // A dangling symlink at the user policy path is not an absence.
        let home = tempfile::tempdir().unwrap();
        fs::create_dir_all(home.path().join("browser")).unwrap();
        symlink(
            home.path().join("nowhere"),
            home.path().join("browser/policy.toml"),
        )
        .unwrap();
        assert_eq!(
            MutationPolicy::read(&home.path().join("browser/policy.toml")),
            MutationPolicy::DENY
        );
        assert_eq!(
            MutationPolicy::load(home.path(), &requirements),
            MutationPolicy::DENY
        );

        // A symlink to a harmless file is still refused.
        let home = tempfile::tempdir().unwrap();
        fs::create_dir_all(home.path().join("browser")).unwrap();
        fs::write(home.path().join("real.toml"), "purchase='ask'").unwrap();
        symlink(
            home.path().join("real.toml"),
            home.path().join("browser/policy.toml"),
        )
        .unwrap();
        assert_eq!(
            MutationPolicy::load(home.path(), &requirements),
            MutationPolicy::DENY
        );

        // A symlinked `browser` directory is refused, dangling or not.
        let home = tempfile::tempdir().unwrap();
        let elsewhere = tempfile::tempdir().unwrap();
        fs::write(elsewhere.path().join("policy.toml"), "purchase='ask'").unwrap();
        symlink(elsewhere.path(), home.path().join("browser")).unwrap();
        assert_eq!(
            MutationPolicy::load(home.path(), &requirements),
            MutationPolicy::DENY
        );
        let home = tempfile::tempdir().unwrap();
        symlink(home.path().join("gone"), home.path().join("browser")).unwrap();
        assert_eq!(
            MutationPolicy::load(home.path(), &requirements),
            MutationPolicy::DENY
        );

        // A symlinked managed copy is refused.
        let home = tempfile::tempdir().unwrap();
        fs::write(managed.path().join("real.toml"), "purchase='ask'").unwrap();
        symlink(
            managed.path().join("real.toml"),
            managed_policy_path(&requirements),
        )
        .unwrap();
        assert_eq!(
            MutationPolicy::load(home.path(), &requirements),
            MutationPolicy::DENY
        );
        fs::remove_file(managed_policy_path(&requirements)).unwrap();

        // Oversized and non-regular files deny without being read in full.
        let home = tempfile::tempdir().unwrap();
        fs::create_dir_all(home.path().join("browser")).unwrap();
        let big = format!("# {}\n", "x".repeat(MAX_POLICY_FILE_BYTES as usize));
        fs::write(home.path().join("browser/policy.toml"), big).unwrap();
        assert_eq!(
            MutationPolicy::load(home.path(), &requirements),
            MutationPolicy::DENY
        );
        fs::remove_file(home.path().join("browser/policy.toml")).unwrap();
        let fifo = std::ffi::CString::new(
            home.path()
                .join("browser/policy.toml")
                .to_str()
                .unwrap()
                .as_bytes(),
        )
        .unwrap();
        // SAFETY: `fifo` is a valid NUL-terminated path owned for the duration of the call.
        assert_eq!(unsafe { libc::mkfifo(fifo.as_ptr(), 0o600) }, 0);
        assert_eq!(
            MutationPolicy::load(home.path(), &requirements),
            MutationPolicy::DENY
        );
    }
}
