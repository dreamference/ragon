//! Tracker #1799. No root here: "another account" is an account the real reader's answer is given
//! for one path; `a_pin_that_really_is_another_accounts_is_refused_as_root` is the same with chown.

use std::cell::Cell;
use std::path::PathBuf;

use super::*;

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
        let _ = std::process::Command::new("/bin/chmod").arg("-RN").arg(&self.base).status();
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
    let entries = acl_entries(text);
    let kinds: Vec<_> = entries.iter().map(|(kind, who, mask)| (*kind, who.as_str(), *mask != 0)).collect();
    assert_eq!(kinds, [(1, "group 12", true), (0, "group 20", false), (0, "uid 0", true)]);
    assert_eq!(nobody_else_writes(&entries, &["uid 0"]), Ok(()));
    let who = "group:ABCDEFAB-CDEF-ABCD-EFAB-CDEF0000000C:everyone:12";
    for right in ["write", "append", "delete", "delete_child", "writeattr", "writeextattr", "writesecurity", "chown"] {
        for flags in ["allow", "allow,inherited", "allow,file_inherit,only_inherit"] {
            let why = nobody_else_writes(&acl_entries(&format!("{who}:{flags}:read,{right}\n")), &["uid 0"]).unwrap_err();
            assert!(why.contains("group 12"), "{right} {flags}: {why}");
        }
    }
    // An account that is gone has no number; what is not known is refused.
    assert_eq!(acl_entries("user:AAAA:::allow:write"), [(0, "user AAAA".to_string(), 0x2)]);
    for unknown in [format!("{who}:allow:read,newright"), format!("{who}:audit:read"), "nonsense".into()] {
        assert!(nobody_else_writes(&acl_entries(&unknown), &["uid 0", "group 12"]).is_err(), "{unknown}");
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
