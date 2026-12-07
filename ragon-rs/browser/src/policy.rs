//! The gated-category policy of `$CODEX_HOME/browser/policy.toml` (§7.4), as `BU17` and `BU18` need it.
//!
//! Each of `submit`, `purchase`, `send`, `delete` and `download` is `ask` or `deny`; grant access is
//! answered under `submit`. The floor is `ask`: no category can be `allow`. A missing file or
//! key means `ask`; a value or file the server cannot read means `deny`. A managed copy beside
//! the requirements file wins over the user's: a `deny` in either is a `deny`.

use crate::triggers::Category;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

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

    fn read(path: &Path) -> Self {
        match fs::read_to_string(path) {
            Ok(text) => Self::parse(&text),
            Err(err) if err.kind() == io::ErrorKind::NotFound => Self::ASK,
            Err(_) => Self::DENY,
        }
    }

    /// Parse one policy document; a malformed document denies every category.
    pub fn parse(text: &str) -> Self {
        let Ok(table) = text.parse::<toml::Table>() else {
            return Self::DENY;
        };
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

/// The managed copy: `browser-policy.toml` beside the requirements file (path fixed in `BU15`).
pub fn managed_policy_path(requirements_file: &Path) -> PathBuf {
    requirements_file.with_file_name("browser-policy.toml")
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
