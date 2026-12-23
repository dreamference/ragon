//! A Mac node as `install.sh --role node` leaves it, in a scratch folder, with stand-ins for sudo,
//! launchctl and dscl. Nothing here reaches the machine's own: every path and tool is the test's.

use std::os::unix::fs::{PermissionsExt, symlink};

use super::*;

const LABELS: [&str; 4] =
    [NODE_LABEL, "ai.dreamference.ragon-searxng", "ai.dreamference.ragon.images", "ai.dreamference.ragon.speech"];

struct Node {
    dir: tempfile::TempDir,
    mac: Mac,
}

/// `sudo` runs the command as the test's user and writes it down; `chown` and systemsetup are not
/// for it to run. The daemons are files in `loaded/`, the accounts files in `Users/` and `Groups/`.
const SUDO: &str = r#"#!/bin/sh
[ "$1" = -v ] && exit 1
[ "$1" = -n ] && shift
[ -e "$ROOT/no-sudo" ] && { echo "sudo: a password is required" >&2; exit 1; }
echo "$*" >> "$ROOT/log"
if [ -e "$ROOT/fails" ] && echo "$*" | grep -qF -- "$(cat "$ROOT/fails")"; then echo "no can do" >&2; exit 1; fi
case "$1" in
    chown) exit 0 ;;
    /usr/sbin/systemsetup) echo disabled > "$ROOT/ssh" ;;
    *) exec "$@" ;;
esac
"#;
const LAUNCHCTL: &str = r#"#!/bin/sh
case "$1" in
    print) [ -e "$ROOT/loaded/${2#system/}" ] || exit 113 ;;
    bootout) rm "$ROOT/loaded/${2#system/}" ;;
    print-disabled) printf 'disabled services = {\n\t"com.openssh.sshd" => %s\n}\n' "$(cat "$ROOT/ssh")" ;;
esac
"#;
const DSCL: &str = r#"#!/bin/sh
case "$2" in
    -list) ls "$ROOT$3" ;;
    -read) grep "^$4:" "$ROOT$3" ;;
    -delete) rm "$ROOT$3" ;;
esac
"#;
/// The node's own ragon: `server uninstall` as src/supervisor's does it.
const RAGON: &str = r#"#!/bin/sh
rm -f "$ROOT/loaded/ai.dreamference.ragon-node" "$ROOT/Library/LaunchDaemons/ai.dreamference.ragon-node.plist" "$ROOT/Library/Application Support/Ragon/node/pmset-before.txt"
"#;

fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

fn script(path: &Path, text: &str, root: &Path) {
    write(path, &text.replacen('\n', &format!("\nROOT='{}'\n", root.display()), 1));
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

fn node() -> Node {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let mac = Mac {
        prefix: root.join("usr/local/lib/ragon"),
        state: root.join("Library/Application Support/Ragon"),
        library: root.join("Library"),
        tools: Some(root.join("tools")),
        over_ssh: false,
        sudo: true,
    };
    for (name, text) in [("sudo", SUDO), ("launchctl", LAUNCHCTL), ("dscl", DSCL)] {
        script(&root.join("tools").join(name), text, &root);
    }
    script(&mac.prefix.join("bin/ragon"), RAGON, &root);
    script(&root.join("client/ragon"), RAGON, &root);
    for label in LABELS {
        write(&mac.plist(label), "<plist><string>_ragon</string></plist>");
        write(&root.join("loaded").join(label), "");
    }
    write(&mac.prefix.join("bin/ragon.previous"), "old");
    write(&mac.prefix.join("engine-0.9.12/bin/ragon-serve"), "engine");
    write(&mac.prefix.join("engine-0.9.11/bin/ragon-serve"), "engine");
    write(&mac.prefix.join(".engine-0.9.12.old/x"), "");
    write(&mac.prefix.join("remote-login.flock"), "");
    symlink("engine-0.9.12", mac.prefix.join("engine")).unwrap();
    for file in ["node/model/weights", "node/drafter/weights", "node/logs/a.log", "node/launchd.log", "node/pmset-before.txt", "searxng/settings.yml", "images/secret", "speech/x", ".config/dreamference/node-id"] {
        write(&mac.state.join(file), "x");
    }
    write(&mac.logs().join("images.log"), "");
    let account = format!("IsHidden: 1\nNFSHomeDirectory: {}\n", mac.node().display());
    write(&root.join("Users/_ragon"), &account);
    write(&root.join("Users/person"), "");
    write(&root.join("Groups/_ragon"), "");
    write(&root.join("ssh"), "disabled");
    Node { dir, mac }
}

impl Node {
    fn root(&self) -> PathBuf {
        self.dir.path().canonicalize().unwrap()
    }

    fn remove(&self) -> Report {
        self.mac.remove(&self.root().join("client/ragon"), false)
    }

    /// Everything but the tools and their notes, relative, sorted.
    fn tree(&self) -> Vec<String> {
        fn walk(dir: &Path, base: &Path, out: &mut Vec<String>) {
            for name in names(dir) {
                let path = dir.join(name);
                out.push(path.strip_prefix(base).unwrap().display().to_string());
                if is(&path) == Is::Folder {
                    walk(&path, base, out);
                }
            }
        }
        let mut out = Vec::new();
        for top in ["usr/local/lib", "Library", "Users", "Groups"] {
            walk(&self.root().join(top), &self.root(), &mut out);
        }
        out.sort();
        out
    }

    fn log(&self) -> String {
        std::fs::read_to_string(self.root().join("log")).unwrap_or_default()
    }
}

const MODEL: [&str; 10] = [
    "Library/Application Support",
    "Library/Application Support/Ragon",
    "Library/Application Support/Ragon/node",
    "Library/Application Support/Ragon/node/drafter",
    "Library/Application Support/Ragon/node/drafter/weights",
    "Library/Application Support/Ragon/node/model",
    "Library/Application Support/Ragon/node/model/weights",
    "Library/LaunchDaemons",
    "Library/Logs",
    "Users/person",
];

#[test]
fn a_whole_node_goes_and_the_model_and_the_other_accounts_stay() {
    let node = node();
    assert!(node.mac.plan(false).len() >= 10, "{:?}", node.mac.plan(false));
    let report = node.remove();
    assert_eq!(report.left, Vec::<String>::new());
    assert_eq!(report.kept.len(), 1, "{:?}", report.kept);
    assert_eq!(node.tree(), MODEL);
    assert_eq!(names(&node.root().join("loaded")), Vec::<String>::new());
    // The daemons went first.
    assert!(node.log().lines().next().unwrap().ends_with("bin/ragon server uninstall"), "{}", node.log());
    assert!(!node.log().contains("systemsetup"), "Remote Login was not the installer's");
}

#[test]
fn a_second_run_has_nothing_to_do_and_purge_takes_the_model_too() {
    let node = node();
    node.remove();
    assert_eq!(node.mac.plan(false), Vec::<String>::new());
    let before = node.log();
    let yes = Options { node: true, yes: true, purge: false };
    assert_eq!(run(&node.mac, &yes, Path::new("/x"), Some("client")), Some(0));
    assert_eq!(node.log(), before, "nothing ran as root");
    let purge = Options { purge: true, ..yes };
    assert_eq!(run(&node.mac, &purge, Path::new("/x"), None), Some(0));
    assert_eq!(node.tree(), ["Library/Application Support", "Library/LaunchDaemons", "Library/Logs", "Users/person"]);
}

#[test]
fn nothing_is_removed_when_sudo_refuses() {
    let node = node();
    let before = node.tree();
    write(&node.root().join("no-sudo"), "");
    let options = Options { node: true, yes: true, purge: true };
    assert_eq!(run(&node.mac, &options, Path::new("/x"), None), Some(1));
    assert_eq!(node.tree(), before);
}

#[test]
fn a_daemon_that_stays_loaded_stops_the_rest_and_is_named() {
    for (fails, label) in [("server uninstall", NODE_LABEL), ("bootout system/ai.dreamference.ragon.images", LABELS[2])] {
        let node = node();
        write(&node.root().join("fails"), fails);
        let options = Options { node: true, yes: true, purge: false };
        assert_eq!(run(&node.mac, &options, Path::new("/x"), Some("client")), Some(1), "the client stays for the next run");
        for path in [node.mac.prefix.join("engine-0.9.12/bin/ragon-serve"), node.mac.node().join("logs/a.log"), node.root().join("Users/_ragon")] {
            assert!(path.exists(), "{label}: {}", path.display());
        }
        std::fs::remove_file(node.root().join("fails")).unwrap();
        let report = node.remove();
        assert_eq!(report.left, Vec::<String>::new(), "the next run finishes");
        assert_eq!(node.tree(), MODEL);
    }
}

#[test]
fn a_step_that_fails_is_named_and_the_others_go_on() {
    let node = node();
    write(&node.root().join("fails"), "engine-0.9.11");
    let report = node.remove();
    assert_eq!(report.left.len(), 1, "{report:?}");
    assert!(report.left[0].contains("engine-0.9.11: no can do"), "{report:?}");
    assert!(!node.root().join("Users/_ragon").exists());
    assert!(!node.mac.prefix.join("engine-0.9.12").exists());
}

#[test]
fn links_in_the_installers_places_are_left_with_what_they_lead_to() {
    let elsewhere = tempfile::tempdir().unwrap();
    // Names the uninstaller removes in one folder or another: none of them is its business here.
    let mut bait = vec!["bin", "dreamference", "engine-1", "images", "images.log", "logs", "mine", "node", "ragon", "speech"];
    bait.sort_unstable();
    for name in &bait {
        write(&elsewhere.path().join(name), "person");
    }
    let place = |node: &Node, path: PathBuf| {
        std::fs::remove_dir_all(&path).or_else(|_| std::fs::remove_file(&path)).unwrap();
        symlink(elsewhere.path(), &path).unwrap();
        let report = node.remove();
        assert!(report.left.iter().any(|line| line.contains(&*path.to_string_lossy())), "{}: {report:?}", path.display());
        assert!(is(&path) == Is::Link, "{}", path.display());
        assert_eq!(names(elsewhere.path()), bait, "{}", path.display());
    };
    type Choose = fn(&Mac) -> PathBuf;
    let places: [Choose; 10] = [
        |mac| mac.prefix.clone(),
        |mac| mac.prefix.join("bin"),
        |mac| mac.prefix.join("engine"),
        |mac| mac.prefix.join("engine-0.9.11"),
        |mac| mac.state.clone(),
        |mac| mac.node(),
        |mac| mac.state.join("images"),
        |mac| mac.state.join(".config"),
        |mac| mac.logs(),
        |mac| mac.plist(LABELS[1]),
    ];
    for choose in places {
        let node = node();
        place(&node, choose(&node.mac));
    }
}

#[test]
fn a_persons_files_beside_the_nodes_stay_and_are_named() {
    let node = node();
    let mine = [
        node.mac.prefix.join("engine-notes.txt"),
        node.mac.prefix.join("bin/my-tool"),
        node.mac.state.join("jobs/result"),
        node.mac.state.join("no"),
        node.mac.logs().join("forge.log"),
    ];
    for path in &mine {
        write(path, "person");
    }
    let report = node.remove();
    assert_eq!(report.left, Vec::<String>::new());
    for path in &mine {
        assert_eq!(std::fs::read_to_string(path).unwrap(), "person");
        let named = path.parent().filter(|dir| dir.ends_with("jobs")).unwrap_or(path);
        assert!(report.kept.iter().any(|line| names_path(line, named)), "{}: {report:?}", named.display());
    }
    assert!(!node.mac.prefix.join("engine").exists());
}

#[test]
fn the_account_stays_for_another_daemon_and_when_it_is_not_the_installers() {
    let forge = node();
    write(&forge.root().join("Library/LaunchDaemons/ai.dreamference.ragon-forge.plist"), "<string>_ragon</string>");
    let report = forge.remove();
    assert_eq!(report.left, Vec::<String>::new());
    assert!(report.kept.iter().any(|line| line.contains("ragon-forge.plist")), "{report:?}");
    assert!(forge.root().join("Users/_ragon").exists());

    let other = node();
    write(&other.root().join("Users/_ragon"), "IsHidden: 1\nNFSHomeDirectory: /var/elsewhere\n");
    let report = other.remove();
    assert_eq!(report.left.len(), 1, "{report:?}");
    assert!(other.root().join("Users/_ragon").exists() && other.root().join("Groups/_ragon").exists());
}

#[test]
fn remote_login_goes_off_only_when_the_installer_switched_it_on() {
    let on = |receipt: bool, over_ssh: bool, fails: bool| {
        let mut node = node();
        node.mac.over_ssh = over_ssh;
        write(&node.root().join("ssh"), "enabled");
        if receipt {
            std::fs::create_dir(node.mac.prefix.join(RECEIPT)).unwrap();
        }
        if fails {
            write(&node.root().join("fails"), "systemsetup");
        }
        let report = node.remove();
        (std::fs::read_to_string(node.root().join("ssh")).unwrap().trim().to_string(), node.mac.prefix.join(RECEIPT).exists(), report)
    };
    let (state, _, report) = on(false, false, false);
    assert_eq!((state.as_str(), report.left.len()), ("enabled", 0), "it was the person's");
    let (state, receipt, report) = on(true, false, false);
    assert_eq!((state.as_str(), receipt, report.left.len()), ("disabled", false, 0), "{report:?}");
    let (state, receipt, report) = on(true, true, false);
    assert_eq!((state.as_str(), receipt, report.left.len()), ("enabled", false, 0), "{report:?}");
    assert!(report.kept.iter().any(|line| line.contains("signed in over it")), "{report:?}");
    let (state, receipt, report) = on(true, false, true);
    assert_eq!((state.as_str(), receipt, report.left.len()), ("enabled", true, 1), "the receipt stays for the next run: {report:?}");
}
