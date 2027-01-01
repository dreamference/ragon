//! Tracker #1799. No root here: "another account" is an account the real reader's answer is given
//! for one path; `a_pin_that_really_is_another_accounts_is_refused_as_root` is the same with chown.

use std::cell::Cell;
use std::path::PathBuf;

use super::*;

fn close(state_dir: &Path, service: u32, before: Option<u32>) -> Result<(), String> {
    super::close(state_dir, service, before).map(drop)
}

fn close_with(state_dir: &Path, service: u32, before: Option<u32>, look: impl Fn(&Path, bool) -> Result<Access, String>) -> Result<(), String> {
    super::close_with(state_dir, service, before, look).map(drop)
}

const OTHER: &str = "uid 4242";

/// A folder of this test's own, with the state folder and the places of the pin and a certificate.
struct Node {
    base: PathBuf,
    state: PathBuf,
    settings: PathBuf,
    pin: PathBuf,
    certificate: PathBuf,
}

impl Drop for Node {
    fn drop(&mut self) {
        // A test that failed may leave an entry that denies the deletion.
        #[cfg(target_os = "macos")]
        // Not `chmod -R`: on macOS 27.3 it was seen waiting for ever at a test's named pipe.
        let _ = std::process::Command::new("/usr/bin/find").arg(&self.base).args(["!", "-type", "p", "!", "-type", "l", "-exec", "/bin/chmod", "-N", "{}", ";"]).status();
        let _ = std::fs::remove_dir_all(&self.base);
    }
}

fn me() -> u32 {
    std::fs::metadata(std::env::current_exe().unwrap()).unwrap().uid()
}

fn mode(path: &Path, mode: u32) {
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
}

fn mode_of(path: &Path) -> u32 {
    std::fs::metadata(path).unwrap().mode() & 0o7777
}

/// Nothing is in it yet.
fn empty(name: &str) -> Node {
    let base = std::env::temp_dir().canonicalize().unwrap().join(format!("state-folder-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir(&base).unwrap();
    mode(&base, 0o755);
    let state = base.join("state");
    let settings = state.join(".config/dreamference");
    let certificate = state.join(".local/share/dreamference/cluster-tls/node.pem");
    Node { pin: settings.join("primary-jwt.pub.pem"), base, state, settings, certificate }
}

/// A paired node as `private_file` leaves it, below the folder the installer makes.
fn paired(name: &str) -> Node {
    let node = empty(name);
    for file in [&node.pin, &node.certificate] {
        crate::private_file::write(file, b"ours").unwrap();
        for folder in file.ancestors().skip(2).take_while(|folder| folder.starts_with(&node.state)) {
            mode(folder, 0o755);
        }
    }
    mode(&node.state, 0o750);
    node
}

/// `close` refuses, names `at` first, and says each of `said`.
fn refused(node: &Node, at: &Path, said: &[&str]) {
    refusal(close(&node.state, me(), None), at, said);
}

fn refusal(result: Result<(), String>, at: &Path, said: &[&str]) {
    let why = result.expect_err(&format!("{said:?}"));
    assert!(why.starts_with(&format!("{}: ", at.display())), "{why}");
    said.iter().for_each(|said| assert!(why.contains(said), "{said}: {why}"));
}

const NEXT: &str = "so it does not say which primary this node follows. Look at what is in it, delete it, then install again";

#[test]
fn a_first_install_makes_the_folder_and_a_good_node_installs_again() {
    let node = empty("first");
    let deep = node.base.join("made").join("state");
    for _ in 0..2 {
        assert_eq!(close(&deep, me(), None), Ok(()));
        assert_eq!((mode_of(&deep), mode_of(deep.parent().unwrap()) & 0o022), (0o755, 0));
    }
    let node = paired("again");
    for _ in 0..2 {
        assert_eq!(close(&node.state, me(), None), Ok(()), "an upgrade");
        assert_eq!((mode_of(&node.state), mode_of(&node.settings), mode_of(&node.pin)), (0o755, 0o700, 0o600));
        assert_eq!(std::fs::read(&node.pin).unwrap(), b"ours");
    }
    // Others may read the certificate and the folders.
    mode(&node.certificate, 0o644);
    mode(&node.settings, 0o755);
    assert_eq!(close(&node.state, me(), None), Ok(()));
}

#[test]
fn what_another_account_owns_in_the_state_folder_is_refused() {
    let node = paired("owner");
    let config = node.state.join(".config");
    for theirs in [&node.pin, &node.certificate, &node.settings, &config, &node.state] {
        mode(&node.state, 0o750);
        let look = |path: &Path, above: bool| {
            let seen = look(path, above)?;
            Ok(if path == theirs { Access { owner: OTHER.into(), ..seen } } else { seen })
        };
        refusal(close_with(&node.state, me(), None, look), theirs, &["it belongs to another account (uid 4242)", NEXT]);
        assert_eq!(mode_of(&node.state), 0o750, "refused before anything is changed");
    }
    // The real reader's own answer, judged by somebody else.
    let why = crate::sidecar_run::judge(&[node.pin.clone()], None, &[OTHER], access).unwrap_err();
    assert!(why.contains(&format!("another account ({})", account(me()))), "{why}");
}

/// The daemon becomes an agent, or `--account` another one: the state folder is still the old one's.
#[test]
fn the_folder_of_the_account_the_service_had_before_is_taken_over_but_not_its_pin() {
    let node = paired("before");
    let before = |theirs: &Path, uid: u32| {
        let look = |path: &Path, above: bool| {
            let seen = look(path, above)?;
            Ok(if path == theirs { Access { owner: OTHER.into(), ..seen } } else { seen })
        };
        close_with(&node.state, me(), Some(uid), look)
    };
    assert_eq!(before(&node.state, 4242), Ok(()));
    refusal(before(&node.state, 4243), &node.state, &["another account (uid 4242)", NEXT]);
    refusal(before(&node.pin, 4242), &node.pin, &["another account (uid 4242)", NEXT]);
    refusal(before(&node.base, 4242), &node.base, &["another account (uid 4242)", "in place of"]);
}

#[test]
fn what_others_may_write_in_the_state_folder_is_refused() {
    let node = paired("mode");
    for file in [&node.pin, &node.certificate] {
        for (open, who) in [(0o620, "group "), (0o602, "everyone")] {
            mode(file, open);
            mode(&node.state, 0o750);
            refused(&node, file, &["another account (", who, "may change it", NEXT]);
            assert_eq!(mode_of(&node.state), 0o750, "refused before anything is changed");
        }
        mode(file, 0o600);
    }
    // The install closes the state folder itself, not those in it, with a pin there or not. The
    // sticky bit does not help: others could still add a pin.
    std::fs::remove_file(&node.pin).unwrap();
    for open in [0o770, 0o707, 0o1777] {
        mode(&node.settings, open);
        refused(&node, &node.settings, &["may change it", NEXT]);
    }
    mode(&node.settings, 0o700);
    for open in [0o775, 0o777] {
        mode(&node.state, open);
        assert_eq!(close(&node.state, me(), None), Ok(()));
        assert_eq!(mode_of(&node.state), 0o755, "closed");
    }
}

#[test]
fn a_link_or_a_pipe_is_refused() {
    let node = paired("link");
    let moved = node.base.join("moved");
    for file in [&node.pin, &node.certificate] {
        std::fs::rename(file, &moved).unwrap();
        std::os::unix::fs::symlink(&moved, file).unwrap();
        refused(&node, file, &["it is a link"]);
        std::fs::remove_file(file).unwrap();
        std::fs::rename(&moved, file).unwrap();
    }
    let link = node.base.join("link");
    std::os::unix::fs::symlink(&node.state, &link).unwrap();
    for behind in [link.clone(), link.join("not made")] {
        refusal(close(&behind, me(), None), &link, &["it is a link. Give --state-dir the folder itself"]);
    }
    assert!(!node.state.join("not made").exists());
    // Reading a pipe would wait for ever.
    let pipe = node.settings.join("pipe");
    assert!(std::process::Command::new("mkfifo").arg(&pipe).status().unwrap().success());
    refused(&node, &pipe, &["neither a file nor a folder"]);
}

#[test]
fn a_state_folder_another_account_may_move_is_refused() {
    let node = paired("above");
    let new = node.base.join("sub").join("new");
    for (open, who) in [(0o775, "group "), (0o757, "everyone")] {
        mode(&node.base, open);
        for state in [&node.state, &new] {
            refusal(close(state, me(), None), &node.base, &[who, "may change it", "in place of", "--state-dir", "then install again"]);
        }
        assert!(!node.base.join("sub").exists(), "refused before anything is made");
    }
    // As in /tmp, others add to it but do not move what is not theirs.
    mode(&node.base, 0o1777);
    assert_eq!(close(&node.state, me(), None), Ok(()));
    mode(&node.base, 0o755);
    for folder in node.state.ancestors().skip(1) {
        let look = |path: &Path, above: bool| {
            let seen = look(path, above)?;
            Ok(if path == folder { Access { owner: OTHER.into(), ..seen } } else { seen })
        };
        refusal(close_with(&node.state, me(), None, look), folder, &["it belongs to another account (uid 4242)", "in place of"]);
    }
}

#[test]
fn a_pin_or_certificate_changed_between_the_looks_is_refused() {
    type Change = fn(&Path, &Path);
    let changes: [(&str, Change); 4] = [
        ("what is in it was changed", |file, _| std::fs::write(file, "hers").unwrap()),
        ("another file is there", |file, other| {
            std::fs::write(other, "ours").unwrap();
            mode(other, 0o600);
            std::fs::rename(other, file).unwrap();
        }),
        ("it is gone", |file, _| std::fs::remove_file(file).unwrap()),
        ("it is a link", |file, other| {
            std::fs::rename(file, other).unwrap();
            std::os::unix::fs::symlink(other, file).unwrap();
        }),
    ];
    for (said, change) in changes {
        for which in 0..2 {
            let node = paired("between");
            let file = [&node.pin, &node.certificate][which];
            let looks = Cell::new(0);
            // The second look starts at the state folder again.
            let look = |path: &Path, above: bool| {
                if path == file {
                    looks.set(looks.get() + 1);
                }
                let seen = look(path, above);
                if path == file && looks.get() == 1 {
                    change(file, &node.base.join("other"));
                }
                seen
            };
            refusal(close_with(&node.state, me(), None, look), file, &[said]);
            assert_eq!(looks.get(), if said.contains("gone") || said.contains("link") { 1 } else { 2 });
        }
    }
}

#[test]
fn a_mac_access_list_is_read_entry_by_entry() {
    // What acl_to_text wrote on macOS 27.
    let text = "!#acl 1\n\
        group:ABCDEFAB-CDEF-ABCD-EFAB-CDEF0000000C:everyone:12:deny:delete\n\
        group:ABCDEFAB-CDEF-ABCD-EFAB-CDEF00000014:staff:20:allow:read,execute,readattr,readextattr,readsecurity\n\
        user:FFFFEEEE-DDDD-CCCC-BBBB-AAAA00000000:root:0:allow:write,delete,append,writeattr,writeextattr,writesecurity,chown\n";
    let entries = acl_entries(text, false);
    let kinds: Vec<_> = entries.iter().map(|(kind, who, mask)| (*kind, who.as_str(), *mask != 0)).collect();
    assert_eq!(kinds, [(1, "group 12", true), (0, "group 20", false), (0, "uid 0", true)]);
    assert_eq!(nobody_else_writes(&entries, &["uid 0"]), Ok(()));
    let who = "group:ABCDEFAB-CDEF-ABCD-EFAB-CDEF0000000C:everyone:12";
    for right in ["write", "append", "delete", "delete_child", "writeattr", "writeextattr", "writesecurity", "chown"] {
        for flags in ["allow", "allow,inherited", "allow,file_inherit,only_inherit"] {
            let why = nobody_else_writes(&acl_entries(&format!("{who}:{flags}:read,{right}\n"), false), &["uid 0"]).unwrap_err();
            assert!(why.contains("group 12"), "{right} {flags}: {why}");
        }
    }
    // An account that is gone has no number; what is not known is refused.
    assert_eq!(acl_entries("user:AAAA:::allow:write", false), [(0, "user AAAA".to_string(), 0x2)]);
    for unknown in [format!("{who}:allow:read,newright"), format!("{who}:audit:read"), "nonsense".into()] {
        assert!(nobody_else_writes(&acl_entries(&unknown, false), &["uid 0", "group 12"]).is_err(), "{unknown}");
    }
}

/// One right of a Mac's access list, granted to staff (tracker #1828): `text` as acl_to_text writes
/// it, `folder` and `file` as chmod takes it. The state folder and the pin refuse each right to
/// write (`writes`), a folder above only one that `moves` the next folder on the way.
struct Right {
    text: &'static str,
    folder: &'static str,
    file: Option<&'static str>,
    writes: bool,
    moves: bool,
}

fn check_right(right: &Right) {
    let staff = |flags: &str| format!("group:ABCDEFAB-CDEF-ABCD-EFAB-CDEF00000014:staff:20:allow{flags}:{}\n", right.text);
    let refused_with = |flags: &str, above: bool| nobody_else_writes(&acl_entries(&staff(flags), above), &["uid 0"]).is_err();
    for flags in ["", ",inherited", ",file_inherit,directory_inherit"] {
        assert_eq!((refused_with(flags, false), refused_with(flags, true)), (right.writes, right.moves), "{} {flags}", right.text);
    }
    // One that is only handed down allows nothing in the folder above itself.
    let handed_down = ",file_inherit,directory_inherit,only_inherit";
    assert_eq!((refused_with(handed_down, false), refused_with(handed_down, true)), (right.writes, false), "{}", right.text);
    #[cfg(target_os = "macos")]
    check_right_on_disk(right);
}

/// The same with a real access list on the folder above, the state folder and the pin.
#[cfg(target_os = "macos")]
fn check_right_on_disk(right: &Right) {
    let node = paired(&format!("right-{}", right.folder));
    let grant = |right: &str| format!("staff allow {right}");
    run("/bin/chmod", &["+a", &grant(right.folder)], &node.base);
    assert_eq!(look(&node.base, true).unwrap().aces.len(), 1, "the entry is there");
    if right.moves {
        refused(&node, &node.base, &["another account (group 20) may change it", "in place of"]);
        assert_eq!(mode_of(&node.state), 0o750, "refused before anything is changed");
    } else {
        assert_eq!(close(&node.state, me(), None), Ok(()), "above: {}", right.folder);
        assert_eq!(close(&node.base.join("new/state"), me(), None), Ok(()), "above, first install: {}", right.folder);
    }
    run("/bin/chmod", &["-N"], &node.base);
    // The install takes the list off the state folder when it lets others write, and keeps it else.
    run("/bin/chmod", &["+a", &grant(right.folder)], &node.state);
    assert_eq!(close(&node.state, me(), None), Ok(()), "state folder: {}", right.folder);
    assert_eq!(access(&node.state).unwrap().aces.is_empty(), right.writes, "state folder: {}", right.folder);
    if let Some(file) = right.file {
        run("/bin/chmod", &["+a", &grant(file)], &node.pin);
        if right.writes {
            refused(&node, &node.pin, &["another account (group 20) may change it", NEXT]);
        } else {
            assert_eq!(close(&node.state, me(), None), Ok(()), "pin: {file}");
        }
    }
}

macro_rules! rights {
    ($($test:ident: $text:literal, $folder:literal, $file:expr, writes $writes:literal, moves $moves:literal;)*) => {$(
        #[test]
        fn $test() {
            check_right(&Right { text: $text, folder: $folder, file: $file, writes: $writes, moves: $moves });
        }
    )*};
}

rights! {
    right_to_list_or_read: "read", "list", Some("read"), writes false, moves false;
    right_to_search_or_execute: "execute", "search", Some("execute"), writes false, moves false;
    right_to_read_attributes: "readattr", "readattr", Some("readattr"), writes false, moves false;
    right_to_read_extended_attributes: "readextattr", "readextattr", Some("readextattr"), writes false, moves false;
    right_to_read_security: "readsecurity", "readsecurity", Some("readsecurity"), writes false, moves false;
    right_to_add_a_file_or_write: "write", "add_file", Some("write"), writes true, moves false;
    right_to_add_a_folder_or_append: "append", "add_subdirectory", Some("append"), writes true, moves false;
    right_to_write_attributes: "writeattr", "writeattr", Some("writeattr"), writes true, moves false;
    right_to_write_extended_attributes: "writeextattr", "writeextattr", Some("writeextattr"), writes true, moves false;
    right_to_delete_what_is_in_it: "delete_child", "delete_child", None, writes true, moves true;
    right_to_delete_it: "delete", "delete", Some("delete"), writes true, moves true;
    right_to_write_security: "writesecurity", "writesecurity", Some("writesecurity"), writes true, moves true;
    right_to_change_the_owner: "chown", "chown", Some("chown"), writes true, moves true;
}

/// A right only handed down allows nothing in the folder itself, but shows in what is made there.
#[cfg(target_os = "macos")]
#[test]
fn a_right_a_folder_above_hands_down_counts_where_it_arrives() {
    let node = paired("handed-down");
    run("/bin/chmod", &["+a", "staff allow delete_child,directory_inherit,only_inherit"], &node.base);
    assert_eq!(close(&node.state, me(), None), Ok(()), "an upgrade");
    let new = node.base.join("new");
    assert_eq!(close(&new, me(), None), Ok(()), "a first install");
    assert_eq!(access(&new).unwrap().aces, [], "taken off the state folder");
    let between = node.base.join("between");
    refusal(close(&between.join("state"), me(), None), &between, &["group 20", "in place of"]);
}

const STAFF: &str = "group:ABCDEFAB-CDEF-ABCD-EFAB-CDEF00000014:staff:20";
const EVERYBODY: &str = "group:ABCDEFAB-CDEF-ABCD-EFAB-CDEF0000000C:everyone:12";
const PERSON: &str = "user:FFFFEEEE-DDDD-CCCC-BBBB-AAAA000001F5:person:501";

/// Whether a list of these entries is refused on a folder above the state folder, and in it.
fn list_is_refused(entries: &[(&str, &str)]) -> (bool, bool) {
    let text: String = entries.iter().map(|(who, what)| format!("{who}:{what}\n")).collect();
    let refused = |above| nobody_else_writes(&acl_entries(&text, above), &["uid 0"]).is_err();
    (refused(true), refused(false))
}

/// Tracker #1838: the first entry that names a right decides.
#[test]
fn a_right_denied_before_it_is_allowed_is_not_there() {
    for right in ["delete_child", "delete", "writesecurity", "chown"] {
        let (deny, allow) = (format!("deny:{right}"), format!("allow,inherited:{right}"));
        for (first, second) in [(STAFF, STAFF), (EVERYBODY, STAFF), (EVERYBODY, EVERYBODY), (EVERYBODY, PERSON), (PERSON, PERSON)] {
            assert_eq!(list_is_refused(&[(first, &deny), (second, &allow)]), (false, false), "{first} {second} {right}");
            assert_eq!(list_is_refused(&[(second, &allow), (first, &deny)]), (true, true), "allowed first: {first} {second} {right}");
        }
    }
    assert_eq!(list_is_refused(&[(STAFF, "deny:write"), (STAFF, "allow:write")]), (false, false));
    // Right by right, from as many entries as there are.
    let both = (STAFF, "allow:delete_child,chown");
    assert_eq!(list_is_refused(&[(STAFF, "deny:delete_child"), both]), (true, true));
    assert_eq!(list_is_refused(&[(STAFF, "deny:delete_child"), (EVERYBODY, "deny:chown"), both]), (false, false));
    assert_eq!(list_is_refused(&[(STAFF, "deny:delete_child"), both, (STAFF, "deny:chown")]), (true, true));
}

#[test]
fn a_deny_that_does_not_cover_all_whom_a_later_entry_allows_does_not_count() {
    let again = "group:FFFFEEEE-DDDD-CCCC-BBBB-AAAA00000014:other:20";
    for (denied, allowed) in [(STAFF, EVERYBODY), (PERSON, EVERYBODY), (PERSON, STAFF), (STAFF, PERSON), (again, STAFF), ("user:::", "user:::")] {
        let list = [(denied, "deny:delete_child"), (allowed, "allow:delete_child")];
        assert_eq!(list_is_refused(&list), (true, true), "{denied} {allowed}");
    }
    // What is not known here is no help.
    for deny in ["deny,newflag:delete_child", "deny:delete_child,newright"] {
        assert_eq!(list_is_refused(&[(STAFF, deny), (STAFF, "allow:delete_child")]), (true, true), "{deny}");
    }
}

/// In the state folder an entry also counts for what is made there later.
#[test]
fn a_deny_counts_where_it_is_and_as_far_as_it_is_handed_down() {
    let down = "allow,file_inherit,directory_inherit:delete_child";
    for (denies, allow, refused) in [
        (&["deny,file_inherit,directory_inherit,only_inherit:delete_child"][..], "allow:delete_child", (true, true)),
        (&["deny,file_inherit,directory_inherit,only_inherit:delete_child"], down, (true, true)),
        (&["deny:delete_child"], down, (false, true)),
        (&["deny,file_inherit:delete_child"], down, (false, true)),
        (&["deny,file_inherit:delete_child", "deny,directory_inherit:delete_child"], down, (false, true)),
        (&["deny,file_inherit,directory_inherit,limit_inherit:delete_child"], down, (false, true)),
        (&["deny,file_inherit,directory_inherit:delete_child"], down, (false, false)),
        (&["deny:delete_child", "deny,file_inherit,directory_inherit,only_inherit:delete_child"], down, (false, false)),
        (&["deny:delete_child"], "allow,file_inherit,only_inherit:delete_child", (false, true)),
    ] {
        let list: Vec<_> = denies.iter().map(|deny| (STAFF, *deny)).chain([(STAFF, allow)]).collect();
        assert_eq!(list_is_refused(&list), refused, "{denies:?} {allow}");
    }
}

/// The reaches an entry can have, by its flags; of two spellings the Mac treats both alike.
const REACHES: [&[&str]; 12] = [
    &["", ",limit_inherit"],
    &[",file_inherit", ",file_inherit,limit_inherit"],
    &[",directory_inherit,limit_inherit"],
    &[",file_inherit,directory_inherit,limit_inherit"],
    &[",directory_inherit"],
    &[",file_inherit,directory_inherit"],
    &[",only_inherit", ",limit_inherit,only_inherit"],
    &[",file_inherit,only_inherit", ",file_inherit,limit_inherit,only_inherit"],
    &[",directory_inherit,limit_inherit,only_inherit"],
    &[",file_inherit,directory_inherit,limit_inherit,only_inherit"],
    &[",directory_inherit,only_inherit"],
    &[",file_inherit,directory_inherit,only_inherit"],
];

/// Tracker #1842: whether a deny (the row) takes the right from a later allow (the column) wherever
/// that one reaches (`y`), both in the order of [`REACHES`].
const HELD: [&str; 12] = [
    // this folder, and in it: nothing, files, folders, both, folders at all levels, both at all levels
    "y.....y.....",
    "yy....yy....",
    "y.y...y.y...",
    "yyyy..yyyy..",
    "y.y.y.y.y.y.",
    "yyyyyyyyyyyy",
    // the same without this folder
    "......y.....",
    "......yy....",
    "......y.y...",
    "......yyyy..",
    "......y.y.y.",
    "......yyyyyy",
];

/// Each pair of reaches in each spelling: the flags of the deny and of the allow, and `(refused on
/// a folder above, refused in the state folder)`. Above, only what counts in the folder itself does.
fn pairs_of_reaches() -> Vec<(&'static str, &'static str, (bool, bool))> {
    let mut pairs = Vec::new();
    for (row, denies) in REACHES.iter().enumerate() {
        for (column, allows) in REACHES.iter().enumerate() {
            let refused = (column < 6 && row >= 6, HELD[row].as_bytes()[column] != b'y');
            pairs.extend(denies.iter().flat_map(|deny| allows.iter().map(move |allow| (*deny, *allow, refused))));
        }
    }
    pairs
}

#[test]
fn a_deny_holds_a_later_allow_when_it_reaches_as_far() {
    let pairs = pairs_of_reaches();
    assert_eq!(pairs.len(), 256, "all flags of both");
    for (deny, allow, refused) in pairs {
        let list = [(STAFF, &*format!("deny{deny}:delete")), (STAFF, &*format!("allow{allow}:delete"))];
        assert_eq!(list_is_refused(&list), refused, "deny{deny} allow{allow}");
    }
    // A flag that is not known may let an allow count anywhere.
    assert_eq!(list_is_refused(&[(STAFF, "deny:delete"), (STAFF, "allow,newflag:delete")]), (false, true));
    assert_eq!(list_is_refused(&[(STAFF, "allow,newflag,only_inherit:delete")]), (true, true));
}

/// The table against the Mac: what it really hands down to files and folders, three levels deep.
#[cfg(target_os = "macos")]
#[test]
fn the_mac_hands_entries_down_as_the_table_says() {
    let node = empty("reach");
    for (at, (deny, allow, refused)) in pairs_of_reaches().into_iter().enumerate() {
        let folder = node.base.join(at.to_string());
        std::fs::create_dir(&folder).unwrap();
        run("/bin/chmod", &["+a", &format!("staff allow delete{allow}")], &folder);
        run("/bin/chmod", &["+a", &format!("staff deny delete{deny}")], &folder);
        assert_eq!(access(&folder).unwrap().aces.iter().map(|ace| ace.0).collect::<Vec<_>>(), [1, 0], "deny{deny} allow{allow}");
        let (one, two) = (folder.join("d"), folder.join("d/d"));
        std::fs::create_dir_all(two.join("d")).unwrap();
        let mut places = vec![folder.clone(), one.clone(), two.clone(), two.join("d")];
        for parent in [&folder, &one, &two] {
            std::fs::write(parent.join("f"), "").unwrap();
            places.push(parent.join("f"));
        }
        // What counts in each of them itself.
        let open = |place: &PathBuf| nobody_else_writes(&look(place, true).unwrap().aces, &["uid 0"]).is_err();
        let judged = nobody_else_writes(&access(&folder).unwrap().aces, &["uid 0"]).is_err();
        assert_eq!((open(&folder), places.iter().any(open)), refused, "deny{deny} allow{allow}");
        assert_eq!(judged, refused.1, "deny{deny} allow{allow}");
    }
}

/// The folder of the pin, as in tracker #1842, and one whose deny ends a level too early.
#[cfg(target_os = "macos")]
#[test]
fn the_folder_of_the_pin_with_a_deny_that_reaches_as_far_is_good() {
    let node = paired("one-level");
    let entries = |deny: &str, allow: &str| {
        run("/bin/chmod", &["+a", &format!("staff allow add_file,file_inherit{allow}")], &node.settings);
        run("/bin/chmod", &["+a", &format!("staff deny add_file,file_inherit{deny}")], &node.settings);
    };
    entries(",limit_inherit", ",limit_inherit");
    assert_eq!(close(&node.state, me(), None), Ok(()));
    run("/bin/chmod", &["-N"], &node.settings);
    entries(",directory_inherit,limit_inherit", ",directory_inherit");
    refused(&node, &node.settings, &["another account (group 20) may change it", NEXT]);
}

/// Real lists in both orders: the upgrade of tracker #1838, and the Mac's own answer to a deletion.
#[cfg(target_os = "macos")]
#[test]
fn a_mac_access_list_is_read_in_the_order_the_mac_reads_it() {
    let node = paired("order");
    run("/bin/chmod", &["+a", "staff deny delete_child"], &node.base);
    run("/bin/chmod", &["+ai", "staff allow delete_child"], &node.base);
    assert_eq!(look(&node.base, true).unwrap().aces.len(), 2, "both entries are there");
    assert_eq!(close(&node.state, me(), None), Ok(()), "an upgrade");
    run("/bin/chmod", &["+ai", "everyone allow delete_child"], &node.base);
    refused(&node, &node.base, &["another account (group 12) may change it", "in place of"]);
    run("/bin/chmod", &["-N"], &node.base);
    // The pin, and the state folder: a list that lets nobody write is kept.
    for (path, right) in [(&node.pin, "write"), (&node.state, "add_file")] {
        run("/bin/chmod", &["+a", &format!("everyone deny {right}")], path);
        run("/bin/chmod", &["+a", &format!("staff allow {right}")], path);
        assert_eq!(close(&node.state, me(), None), Ok(()), "{right}");
        assert_eq!(access(path).unwrap().aces.len(), 2, "{right}");
        run("/bin/chmod", &["-N"], path);
    }
    for denied_first in [true, false] {
        let folder = node.base.join("folder");
        std::fs::create_dir_all(folder.join("next")).unwrap();
        run("/bin/chmod", &["+a", "everyone allow delete_child"], &folder);
        run("/bin/chmod", &["+a#", if denied_first { "0" } else { "1" }, "everyone deny delete_child"], &folder);
        let judged = nobody_else_writes(&look(&folder, true).unwrap().aces, &["uid 0"]);
        let deleted = std::fs::remove_dir(folder.join("next"));
        assert_eq!((judged.is_ok(), deleted.is_err()), (denied_first, denied_first), "{judged:?} {deleted:?}");
        run("/bin/chmod", &["-N"], &folder);
    }
}

/// The folders above the default state folder, and others that macOS or Homebrew leaves to root.
/// This reads the Mac the test runs on and changes nothing.
#[cfg(target_os = "macos")]
#[test]
fn the_folders_a_mac_comes_with_are_good_above_a_state_folder() {
    let default = crate::macos_launchd::STATE_DIR;
    for state in [default, "/Users/Shared/state", "/private/var/db/state", "/private/tmp/state", "/usr/local/state", "/opt/state"] {
        assert_eq!(nobody_else_moves(Path::new(state), &["uid 0"], |path| look(path, true)), Ok(()), "{state}");
    }
}

#[cfg(target_os = "macos")]
fn run(program: &str, args: &[&str], path: &Path) {
    let out = std::process::Command::new(program).args(args).arg(path).output().unwrap();
    assert!(out.status.success(), "{program} {args:?}: {}", String::from_utf8_lossy(&out.stderr));
}

#[cfg(target_os = "macos")]
#[test]
fn a_mac_access_list_that_lets_others_write_is_refused_or_taken_off() {
    let node = paired("acl");
    for file in [&node.pin, &node.certificate] {
        run("/bin/chmod", &["+a", "everyone allow read"], file);
        run("/bin/chmod", &["+a", "everyone deny delete"], file);
        assert_eq!(close(&node.state, me(), None), Ok(()), "others read it");
        run("/bin/chmod", &["+a", "staff allow write"], file);
        refused(&node, file, &["another account (group 20) may change it", NEXT]);
        run("/bin/chmod", &["-N"], file);
    }
    // That of the state folder itself is taken off; what it handed down before stays, and shows.
    run("/bin/chmod", &["+a", "everyone allow add_file,delete_child"], &node.state);
    assert_eq!(close(&node.state, me(), None), Ok(()));
    assert_eq!(access(&node.state).unwrap().aces, []);
    run("/bin/chmod", &["+a", "everyone allow list"], &node.state);
    assert_eq!(close(&node.state, me(), None), Ok(()));
    assert_eq!(access(&node.state).unwrap().aces.len(), 1, "one that lets nobody write is kept");
    run("/bin/chmod", &["+a", "everyone allow add_file"], &node.settings);
    refused(&node, &node.settings, &["group 12", NEXT]);
    run("/bin/chmod", &["-N"], &node.settings);
    // Above it, the sticky bit does not undo what a list allows.
    mode(&node.base, 0o1777);
    run("/bin/chmod", &["+a", "everyone allow delete_child"], &node.base);
    refused(&node, &node.base, &["group 12", "in place of"]);
}

/// An external drive's volume says who owns a file, and lets every account change it.
#[cfg(target_os = "macos")]
#[test]
fn a_state_folder_on_a_volume_that_ignores_owners_is_refused() {
    struct Mounted(PathBuf);
    impl Drop for Mounted {
        fn drop(&mut self) {
            let _ = std::process::Command::new("/usr/bin/hdiutil").args(["detach", "-quiet", "-force"]).arg(&self.0).status();
        }
    }
    let node = empty("volume");
    let (image, volume) = (node.base.join("image.dmg"), node.base.join("volume"));
    run("/usr/bin/hdiutil", &["create", "-quiet", "-size", "10m", "-fs", "APFS", "-volname", "state-folder"], &image);
    let at = volume.display().to_string();
    run("/usr/bin/hdiutil", &["attach", "-quiet", "-nobrowse", "-owners", "off", "-mountpoint", &at], &image);
    let mounted = Mounted(volume.clone());
    refusal(close(&volume.join("state"), me(), None), &volume, &["ignores who owns a file", "--state-dir"]);
    drop(mounted);
}

/// `sudo` this test's program with `--ignored`: only root gives files to other accounts. It installs
/// no service.
#[test]
#[ignore = "needs root"]
fn a_pin_that_really_is_another_accounts_is_refused_as_root() {
    let give = |path: &Path, uid: u32| std::os::unix::fs::chown(path, Some(uid), None).unwrap();
    let node = paired("root");
    const SERVICE: u32 = 4243;
    // The issue: a person made the folder and what is in it.
    let all = [&node.pin, &node.certificate, &node.settings, &node.state];
    all.iter().for_each(|path| give(path, 4242));
    refusal(close(&node.state, SERVICE, None), &node.state, &["it belongs to another account (uid 4242)", NEXT]);
    // As the installer leaves it, but for the pin.
    [&node.certificate, &node.settings, &node.state].iter().for_each(|path| give(path, SERVICE));
    refusal(close(&node.state, SERVICE, None), &node.pin, &["it belongs to another account (uid 4242)", NEXT]);
    give(&node.pin, SERVICE);
    assert_eq!(close(&node.state, SERVICE, None), Ok(()));
    assert_eq!(std::fs::metadata(&node.state).unwrap().uid(), SERVICE);
    give(&node.state, 4242);
    assert_eq!(close(&node.state, SERVICE, Some(4242)), Ok(()), "the service's account before");
    assert_eq!(std::fs::metadata(&node.state).unwrap().uid(), SERVICE);
    let new = node.base.join("new");
    assert_eq!(close(&new, SERVICE, None), Ok(()));
    assert_eq!(std::fs::metadata(&new).unwrap().uid(), SERVICE);
    give(&node.base, 4242);
    refusal(close(&node.state, SERVICE, None), &node.base, &["it belongs to another account (uid 4242)", "in place of"]);
}

/// #1827: root closes the folder, and where it lies below a folder of the service's account, that
/// account may put a link in its place between the look and the change.
#[test]
fn a_state_folder_exchanged_for_a_link_while_it_is_closed_changes_nothing_behind_it() {
    let node = empty("exchanged");
    let (elsewhere, aside) = (node.base.join("elsewhere"), node.base.join("aside"));
    std::fs::create_dir(&elsewhere).unwrap();
    mode(&elsewhere, 0o700);
    let swapped = Cell::new(false);
    let result = close_with(&node.state, me(), None, |path, above| {
        let seen = look(path, above);
        if !above && path == node.state && !swapped.replace(true) {
            std::fs::rename(&node.state, &aside).unwrap();
            std::os::unix::fs::symlink(&elsewhere, &node.state).unwrap();
        }
        seen
    });
    assert!(swapped.get() && result.is_err(), "{result:?}");
    assert_eq!(mode_of(&elsewhere), 0o700);
}

/// #1827: a folder on the way to the state folder is exchanged for a link while it is closed; what
/// the link leads to keeps its mode, and nothing is made there.
#[test]
fn a_folder_on_the_way_exchanged_for_a_link_changes_nothing_behind_it() {
    let node = empty("on-the-way");
    let (theirs, aside, elsewhere) = (node.base.join("theirs"), node.base.join("aside"), node.base.join("elsewhere"));
    let state = theirs.join("state");
    for folder in [&theirs, &elsewhere, &elsewhere.join("state")] {
        std::fs::create_dir(folder).unwrap();
        mode(folder, 0o755);
    }
    mode(&elsewhere.join("state"), 0o700);
    let looks = Cell::new(0);
    let result = close_with(&state, me(), None, |path, above| {
        let seen = look(path, above);
        // After the last look above it, before the state folder is changed.
        if above && path == theirs && looks.replace(looks.get() + 1) == 1 {
            std::fs::rename(&theirs, &aside).unwrap();
            std::os::unix::fs::symlink(&elsewhere, &theirs).unwrap();
        }
        seen
    });
    assert!(looks.get() >= 2 && result.is_err(), "{result:?}");
    assert_eq!(mode_of(&elsewhere.join("state")), 0o700);
}

/// Another folder is at the path when it is looked at than the one that is held and changed.
#[test]
fn a_state_folder_exchanged_for_another_folder_is_refused() {
    let node = empty("another-folder");
    std::fs::create_dir(&node.state).unwrap();
    mode(&node.state, 0o755);
    let other = node.base.join("other");
    std::fs::create_dir(&other).unwrap();
    mode(&other, 0o700);
    let swapped = Cell::new(false);
    let result = close_with(&node.state, me(), None, |path, above| {
        if !above && path == node.state && !swapped.replace(true) {
            std::fs::rename(&node.state, node.base.join("aside")).unwrap();
            std::fs::rename(&other, &node.state).unwrap();
        }
        look(path, above)
    });
    assert!(swapped.get() && result.is_err(), "{result:?}");
    assert_eq!(mode_of(&node.state), 0o700, "the folder that was put there keeps its mode");
}

/// #1827: root starts a supervisor by name only where nobody else may move the folder. The other
/// account is the real reader's answer given for one folder.
#[test]
fn a_folder_that_another_account_may_move_is_not_roots() {
    let node = paired("only-roots");
    let asked = |other: &Path| {
        only_roots(&node.state, |path, above| {
            let mut seen = look(path, above)?;
            seen.owner = account(if path == other { 4242 } else { 0 });
            seen.aces.clear();
            Ok(seen)
        })
    };
    assert_eq!(asked(Path::new("/nowhere")), Ok(()));
    for folder in [&node.state, &node.base] {
        let why = asked(folder).expect_err("another account's");
        assert!(why.starts_with(&format!("{}: ", folder.display())) && why.contains("uid 4242"), "{why}");
    }
}
