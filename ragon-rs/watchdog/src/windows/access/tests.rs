use super::{Access, Closed, Entry};

const ADMINISTRATORS: &str = "S-1-5-32-544";
const SYSTEM: &str = "S-1-5-18";
const USERS: &str = "S-1-5-32-545";
const SOMEBODY: &str = "S-1-5-21-1-2-3-1001";
const FULL: u32 = 0x1f_01ff;
const READ: u32 = 0x12_00a9;

fn access(owner: &str, more: &[Entry]) -> Access {
    let own = [SYSTEM, ADMINISTRATORS].map(|who| Entry::Allows(FULL, who.into()));
    Access {
        owner: owner.into(),
        entries: Some([&own, more].concat()),
    }
}

fn closed(access: &Access) -> [bool; 3] {
    [Closed::Above, Closed::Write, Closed::Open].map(|closed| access.is_closed(closed))
}

#[test]
fn only_the_system_and_administrators_may_open_a_closed_folder() {
    assert_eq!(closed(&access(SYSTEM, &[])), [true; 3]);
    assert_eq!(
        closed(&access(ADMINISTRATORS, &[Entry::Harmless])),
        [true; 3]
    );
    let users = |rights| Entry::Allows(rights, USERS.into());
    // `C:\Program Files`: users read it.
    assert_eq!(closed(&access(SYSTEM, &[users(READ)])), [true, true, false]);
    // `C:\ProgramData`: users add files and folders.
    assert_eq!(closed(&access(SYSTEM, &[users(0x6)])), [true, false, false]);
}

#[test]
fn whoever_could_replace_something_is_no_administrator() {
    for rights in [0x1_0000, 0x40, 0x4_0000, 0x8_0000, 0x1000_0000, FULL] {
        let access = access(SYSTEM, &[Entry::Allows(rights, SOMEBODY.into())]);
        assert_eq!(closed(&access), [false; 3], "{rights:#x}");
    }
}

#[test]
fn a_foreign_owner_no_list_and_an_unknown_entry_are_open() {
    // The owner may always change the list.
    assert_eq!(closed(&access(SOMEBODY, &[])), [false; 3]);
    assert_eq!(closed(&access(SYSTEM, &[Entry::Unknown])), [false; 3]);
    let none = Access {
        owner: SYSTEM.into(),
        entries: None,
    };
    assert_eq!(closed(&none), [false; 3]);
}
