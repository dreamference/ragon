//! Who else may change a file or folder on Windows, from its owner and its access list (tracker #197).
//! `api` reads both.

/// Administrators, the system and the installer of Windows.
const TRUSTED: [&str; 3] = [
    "S-1-5-32-544",
    "S-1-5-18",
    "S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464",
];

/// Delete it, delete what is in it, change its rights or its owner, or everything at once.
const REPLACE: u32 = 0x1_0000 | 0x40 | 0x4_0000 | 0x8_0000 | 0x1000_0000;
/// As well: its content, its attributes, and new files and folders in it.
const WRITE: u32 = REPLACE | 0x2 | 0x4 | 0x10 | 0x100 | 0x4000_0000;

/// One entry of an access list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Entry {
    /// These rights for this account.
    Allows(u32, String),
    /// It takes rights away, or is only handed on to what is made in the folder.
    Harmless,
    /// A kind that is not read here.
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Access {
    pub owner: String,
    /// `None`: there is no list, and everybody may do everything.
    pub entries: Option<Vec<Entry>>,
}

/// What no other account may do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Closed {
    /// Put something else in the place of what is below it. Every user may add to `C:\ProgramData`.
    Above,
    Write,
    /// Open it at all.
    Open,
}

impl Access {
    pub fn is_closed(&self, closed: Closed) -> bool {
        let forbidden = match closed {
            Closed::Above => REPLACE,
            Closed::Write => WRITE,
            Closed::Open => u32::MAX,
        };
        let trusted = |who: &str| TRUSTED.contains(&who);
        trusted(&self.owner)
            && self.entries.as_ref().is_some_and(|entries| {
                entries.iter().all(|entry| match entry {
                    Entry::Allows(rights, who) => trusted(who) || rights & forbidden == 0,
                    Entry::Harmless => true,
                    Entry::Unknown => false,
                })
            })
    }
}

#[cfg(test)]
mod tests;
