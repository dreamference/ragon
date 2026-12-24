//! A Mac node as `install.sh --role node` leaves it, in a scratch folder, with stand-ins for sudo,
//! launchctl and dscl. Nothing here reaches the machine's own: every path and tool is the test's.

use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};

use super::*;

const LABELS: [&str; 4] =
    [NODE_LABEL, "ai.dreamference.ragon-searxng", "ai.dreamference.ragon.images", "ai.dreamference.ragon.speech"];

struct Node {
    dir: tempfile::TempDir,
    mac: Mac,
}

/// `sudo` runs the command as the test's user and writes it down; systemsetup is not for it to run, and
/// `chown` does nothing. The daemons are files in `loaded/` with what `launchctl print` says of them, the
/// accounts files in `Users/` and `Groups/` with what `dscl` prints of them.
const SUDO: &str = r#"#!/bin/sh
[ "$1" = -v ] && exit 1
[ "$1" = -n ] && shift
[ -e "$ROOT/no-sudo" ] && { echo "sudo: a password is required" >&2; exit 1; }
echo "$*" >> "$ROOT/log"
if [ -e "$ROOT/fails" ] && echo "$*" | grep -qF -- "$(cat "$ROOT/fails")"; then echo "no can do" >&2; exit 1; fi
if [ -e "$ROOT/fails-exactly" ] && [ "$*" = "$(cat "$ROOT/fails-exactly")" ]; then echo "no can do" >&2; exit 1; fi
case "$1" in
    chown) exit 0 ;;
    /usr/sbin/systemsetup) echo disabled > "$ROOT/ssh" ;;
    *) exec "$@" ;;
esac
"#;
const LAUNCHCTL: &str = r#"#!/bin/sh
case "$1" in
    print) cat "$ROOT/loaded/${2#system/}" 2>/dev/null || exit 113 ;;
    bootout) rm "$ROOT/loaded/${2#system/}" ;;
    print-disabled) printf 'disabled services = {\n\t"com.openssh.sshd" => %s\n}\n' "$(cat "$ROOT/ssh")" ;;
esac
"#;
const DSCL: &str = r#"#!/bin/sh
case "$2" in
    -list) ls "$ROOT$3" ;;
    -read) awk -v key="$4:" '/^[^ ]/ { on = index($0, key) } on { print; found = 1 } END { if (!found) print "No such key: " key }' "$ROOT$3" ;;
    -delete) rm "$ROOT$3" ;;
esac
"#;
/// The node's own ragon: `server uninstall` as src/supervisor's does it.
const RAGON: &str = r#"#!/bin/sh
rm -f "$ROOT/loaded/ai.dreamference.ragon-node" "$ROOT/Library/LaunchDaemons/ai.dreamference.ragon-node.plist" "$ROOT/Library/Application Support/Ragon/node/pmset-before.txt"
"#;

/// A daemon's property list as the launcher (`macos_launchd::plist`) and Python's plistlib write it.
fn plist(program: &Path, folder: &Path) -> String {
    format!(
        "<plist version=\"1.0\">\n<dict>\n\t<key>ProgramArguments</key>\n\t<array>\n\t\t<string>{}</string>\n\t\t<string>run</string>\n\t</array>\n\t<key>UserName</key>\n\t<string>_ragon</string>\n\t<key>WorkingDirectory</key>\n\t<string>{}</string>\n</dict>\n</plist>\n",
        program.display(),
        folder.display()
    )
}

/// What `launchctl print` says of a daemon, shortened.
fn printed(program: &Path, folder: &Path) -> String {
    format!("system/x = {{\n\tstate = running\n\n\tprogram = {}\n\tworking directory = {}\n}}\n", program.display(), folder.display())
}

fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

fn script(path: &Path, text: &str, root: &Path) {
    write(path, &text.replacen('\n', &format!("\nROOT='{}'\n", root.display()), 1));
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

/// The account as the installer makes it; `dscl` puts a value with a space in it on its own line.
fn account(home: &Path, id: u32) -> String {
    format!("IsHidden: 1\nNFSHomeDirectory:\n {}\nPrimaryGroupID: {id}\nUniqueID: {id}\n", home.display())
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
        owner: std::fs::metadata(&root).unwrap().uid(),
    };
    for (name, text) in [("sudo", SUDO), ("launchctl", LAUNCHCTL), ("dscl", DSCL), ("chown", "#!/bin/sh\n")] {
        script(&root.join("tools").join(name), text, &root);
    }
    script(&mac.prefix.join("bin/ragon"), RAGON, &root);
    script(&root.join("client/ragon"), RAGON, &root);
    for label in LABELS {
        let (program, folder) =
            if label == NODE_LABEL { ("bin/ragon", mac.node()) } else { ("engine/sidecars/python/bin/python3", mac.state.clone()) };
        write(&mac.plist(label), &plist(&mac.prefix.join(program), &folder));
        write(&root.join("loaded").join(label), &printed(&mac.prefix.join(program), &folder));
    }
    write(&mac.prefix.join("bin/ragon.previous"), "old");
    write(&mac.prefix.join("engine-0.9.12/bin/ragon-serve"), "engine");
    write(&mac.prefix.join("engine-0.9.11/bin/ragon-serve"), "engine");
    write(&mac.prefix.join("engine-0.9.12/lib/libpcre2-8.0.dylib"), "");
    write(&mac.prefix.join("engine-0.9.12/sidecars/python/bin/python3"), "");
    write(&mac.prefix.join(".engine-0.9.12.old/bin/ragon-serve"), "");
    write(&mac.prefix.join("remote-login.flock"), "");
    symlink("engine-0.9.12", mac.prefix.join("engine")).unwrap();
    for file in ["node/model/weights", "node/drafter/weights", "node/engine.log", "node/launchd.log", "node/pmset-before.txt", "node/.config/dreamference/service-key", "searxng/settings.yml", "images/text_model.onnx", "speech/model.bin", ".config/dreamference/node-id"] {
        write(&mac.state.join(file), "x");
    }
    std::fs::create_dir(mac.node().join("logs")).unwrap();
    for dir in [mac.prefix.clone(), mac.prefix.join("bin")] {
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    write(&mac.logs().join("images.log"), "");
    write(&root.join("Users/_ragon"), &account(&mac.node(), 401));
    write(&root.join("Users/person"), "");
    write(&root.join("Groups/_ragon"), "PrimaryGroupID: 401\n");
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
    assert!(node.log().lines().next().unwrap().contains("bin/ragon server uninstall --state-dir "), "{}", node.log());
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
        for path in [node.mac.prefix.join("engine-0.9.12/bin/ragon-serve"), node.mac.node().join("engine.log"), node.root().join("Users/_ragon")] {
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
    write(&node.root().join("fails"), "rm -f @/engine-0.9.11/".replace('@', &node.mac.prefix.to_string_lossy()).as_str());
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
    write(&other.root().join("Users/_ragon"), &account(Path::new("/var/elsewhere"), 401));
    let report = other.remove();
    assert_eq!(report.left, Vec::<String>::new());
    assert!(report.kept.iter().any(|line| line.contains(&format!("dscl . -delete /Users/{ACCOUNT}"))), "{report:?}");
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

/// The seven points of the review of #269 (rel12-review-269-1), one test or more each.
#[test]
fn files_inside_the_installers_folders_that_it_did_not_place_stay() {
    for purge in [false, true] {
        let node = node();
        let mine = [
            node.mac.node().join("backup/photos/one.jpg"),
            node.mac.node().join("logs/diary.txt"),
            node.mac.prefix.join("engine-2-notes/todo.txt"),
            node.mac.prefix.join("engine-0.9.12/notes/todo.txt"),
            node.mac.prefix.join("engine-0.9.12/bin/my-tool"),
            node.mac.state.join("images/holiday.jpg"),
            node.mac.state.join(".config/dreamference/config.toml"),
        ];
        for path in &mine {
            write(path, "person");
        }
        let report = node.mac.remove(&node.root().join("client/ragon"), purge);
        assert_eq!(report.left, Vec::<String>::new());
        for path in &mine {
            assert!(path.exists(), "{} is gone (purge: {purge})", path.display());
        }
        let named = |path: &Path| report.kept.iter().any(|line| names_path(line, path));
        assert!(mine.iter().all(|path| path.ancestors().any(named)), "{report:?}");
        for gone in ["engine-0.9.12/lib", "engine-0.9.12/sidecars", "engine-0.9.12/bin/ragon-serve", "engine-0.9.11"] {
            assert!(!node.mac.prefix.join(gone).exists(), "{gone}");
        }
        assert_eq!(node.mac.node().join("model").exists(), !purge);
        assert!(!node.mac.node().join("engine.log").exists() && !node.mac.state.join("speech").exists());
        assert_eq!(node.mac.plan(purge), Vec::<String>::new(), "nothing of the node is left");
    }
}

/// Nothing ran as root and nothing changed.
fn refused(node: &Node, what: &str) {
    let before = (node.tree(), names(&node.root().join("loaded")), node.log());
    let report = node.remove();
    assert!(!report.left.is_empty(), "{what}: {report:?}");
    let yes = Options { node: true, yes: true, purge: false };
    assert_eq!(run(&node.mac, &yes, &node.root().join("client/ragon"), Some("client")), Some(1), "{what}");
    assert_eq!((node.tree(), names(&node.root().join("loaded")), node.log()), before, "{what}");
}

#[test]
fn a_folder_that_leads_elsewhere_refuses_before_a_daemon_is_stopped() {
    type Choose = fn(&Mac) -> PathBuf;
    let links: [Choose; 7] = [
        |mac| mac.library.join("LaunchDaemons"),
        |mac| mac.library.join("Logs"),
        |mac| mac.prefix.clone(),
        |mac| mac.prefix.parent().unwrap().to_path_buf(),
        |mac| mac.state.clone(),
        |mac| mac.node(),
        |mac| mac.state.join(".config/dreamference"),
    ];
    for choose in links {
        let node = node();
        let (path, moved) = (choose(&node.mac), node.root().join("moved"));
        std::fs::rename(&path, &moved).unwrap();
        symlink(&moved, &path).unwrap();
        write(&moved.join("sentinel"), "person");
        refused(&node, &path.display().to_string());
        assert!(moved.join("sentinel").exists() && names(&moved).len() > 1, "{}", path.display());
    }
}

#[test]
fn relative_and_nested_roots_are_refused() {
    let mut relative = node();
    relative.mac.prefix = "usr/local/lib/ragon".into();
    refused(&relative, "relative");
    let mut up = node();
    up.mac.state = up.mac.state.join("../Ragon");
    refused(&up, "..");
    let mut nested = node();
    nested.mac.prefix = nested.mac.state.join("ragon");
    refused(&nested, "nested");
}

#[test]
fn a_ragon_in_the_prefix_that_others_can_write_is_not_run() {
    let open = node();
    std::fs::set_permissions(open.mac.prefix.join("bin/ragon"), std::fs::Permissions::from_mode(0o777)).unwrap();
    refused(&open, "anyone can write it");
    let mut other = node();
    other.mac.owner += 1;
    refused(&other, "not root's");
}

#[test]
fn a_daemon_of_another_install_stops_the_run() {
    let elsewhere = Path::new("/opt/ragon");
    // The daemon that works is another prefix's, and this one is half installed.
    for (label, program) in [(LABELS[0], "bin/ragon"), (LABELS[2], "engine/sidecars/python/bin/python3")] {
        let node = node();
        write(&node.mac.plist(label), &plist(&elsewhere.join(program), &node.mac.node()));
        write(&node.root().join("loaded").join(label), &printed(&elsewhere.join(program), &node.mac.node()));
        refused(&node, label);
        // Loaded from a property list that is no longer there.
        std::fs::remove_file(node.mac.plist(label)).unwrap();
        refused(&node, "only loaded");
    }
    // The same program with another state folder.
    let state = node();
    write(&state.mac.plist(NODE_LABEL), &plist(&state.mac.prefix.join("bin/ragon"), Path::new("/srv/ragon/node")));
    refused(&state, "another state");
}

#[test]
fn only_the_installs_own_account_and_group_go() {
    let left = |node: &Node| {
        let report = node.remove();
        assert_eq!(report.left, Vec::<String>::new());
        (node.root().join("Users/_ragon").exists(), node.root().join("Groups/_ragon").exists())
    };
    // Only a group, from before the install.
    let group = node();
    std::fs::remove_file(group.root().join("Users/_ragon")).unwrap();
    assert_eq!(left(&group), (false, true));
    assert_eq!(group.mac.plan(false), Vec::<String>::new(), "the next run has nothing to do");
    // A home that only ends like the node's.
    let suffix = node();
    write(&suffix.root().join("Users/_ragon"), &account(Path::new(&format!("/Volumes/old{}", suffix.mac.node().display())), 401));
    assert_eq!(left(&suffix), (true, true));
    // The account is the installer's, the group of its name another one, or one with members.
    for text in ["PrimaryGroupID: 80\n", "PrimaryGroupID: 401\nGroupMembership: person\n"] {
        let other = node();
        write(&other.root().join("Groups/_ragon"), text);
        assert_eq!(left(&other), (false, true), "{text}");
    }
    // The installer stopped before its last step, which hides the account.
    let half = node();
    let text = account(&half.mac.node(), 401).replace("IsHidden: 1\n", "");
    write(&half.root().join("Users/_ragon"), &text);
    assert_eq!(left(&half), (false, false));
}

#[test]
fn an_account_that_could_not_be_deleted_goes_with_the_next_run() {
    for fails in [format!("-delete /Groups/{ACCOUNT}"), format!("-delete /Users/{ACCOUNT}")] {
        let node = node();
        write(&node.root().join("fails"), &fails);
        assert_eq!(node.remove().left.len(), 1);
        std::fs::remove_file(node.root().join("fails")).unwrap();
        assert_eq!(node.remove().left, Vec::<String>::new());
        assert_eq!(node.tree(), MODEL, "{fails}");
    }
}

#[test]
fn the_nodes_own_ragon_stays_until_everything_else_went() {
    // The client is gone, and the run is the node's own ragon's.
    let own = |node: &Node| node.mac.prefix.join("bin/ragon");
    for fails in ["engine-0.9.11/bin".to_string(), format!("-delete /Users/{ACCOUNT}"), "images.log".to_string()] {
        let node = node();
        let yes = Options { node: true, yes: true, purge: false };
        write(&node.root().join("fails"), &fails);
        assert_eq!(run(&node.mac, &yes, &own(&node), None), Some(1), "{fails}");
        assert!(own(&node).exists(), "{fails}: no ragon is left to run it again");
        std::fs::remove_file(node.root().join("fails")).unwrap();
        assert_eq!(run(&node.mac, &yes, &own(&node), None), Some(0), "{fails}");
        assert_eq!(node.tree(), MODEL, "{fails}");
    }
}

#[test]
fn only_the_installers_own_record_switches_remote_login_off() {
    type Make = fn(&Path);
    let stale: [(&str, Make); 3] = [
        ("a file", |path| write(path, "")),
        ("a link", |path| symlink("bin", path).unwrap()),
        ("a folder with something in it", |path| write(&path.join("notes"), "person")),
    ];
    for (what, make) in stale {
        let node = node();
        let receipt = node.mac.prefix.join(RECEIPT);
        write(&node.root().join("ssh"), "enabled");
        make(&receipt);
        assert!(!node.mac.plan(false).iter().any(|line| line.contains("Remote Login")), "{what}");
        let report = node.remove();
        assert_eq!(std::fs::read_to_string(node.root().join("ssh")).unwrap(), "enabled", "{what}");
        assert!(!node.log().contains("systemsetup"), "{what}: {}", node.log());
        assert!(is(&receipt) != Is::Absent, "{what}");
        assert!(report.kept.iter().any(|line| names_path(line, &receipt)), "{what}: {report:?}");
    }
}

/// The second review of #269 (rel12-review-269-2): the uninstaller takes only what the install record
/// names. Six points, a test or more each.
const RECORD: &str = "install-record";

/// An install of before the record.
fn forget(node: &Node) {
    let _ = std::fs::remove_file(node.mac.prefix.join(RECORD));
}

/// A sidecar's property list and what `launchctl print` says of it, as `mac_sidecars.py` writes them: the
/// search daemon works in its data folder, the other two get theirs as an argument.
fn sidecar(program: &Path, label: &str, data: &Path) -> (String, String) {
    let (program, data) = (program.display(), data.display());
    let (words, printed, folder) = if label == LABELS[1] {
        (String::new(), String::new(), format!("\t<key>WorkingDirectory</key>\n\t<string>{data}</string>\n"))
    } else {
        (format!("\t\t<string>--model-dir</string>\n\t\t<string>{data}</string>\n"), format!("\t\t--model-dir\n\t\t{data}\n"), String::new())
    };
    let working = if folder.is_empty() { String::new() } else { format!("\tworking directory = {data}\n") };
    (
        format!("<plist version=\"1.0\">\n<dict>\n\t<key>ProgramArguments</key>\n\t<array>\n\t\t<string>{program}</string>\n\t\t<string>-I</string>\n{words}\t</array>\n\t<key>UserName</key>\n\t<string>_ragon</string>\n{folder}</dict>\n</plist>\n"),
        format!("system/{label} = {{\n\tstate = running\n\n\tprogram = {program}\n\targuments = {{\n\t\t{program}\n\t\t-I\n{printed}\t}}\n\n{working}}}\n"),
    )
}

#[test]
fn a_persons_data_under_a_name_the_installer_uses_stays() {
    for purge in [false, true] {
        let node = node();
        let mine = [
            node.mac.state.join("searxng/settings.yml"),
            node.mac.state.join("images/tokenizer.json"),
            node.mac.state.join("speech/models--Systran--faster-whisper-small/mine.txt"),
            node.mac.prefix.join("engine-0.9.12/sidecars/python/lib/mine.py"),
            node.mac.prefix.join("engine-0.9.12/lib/mine.dylib"),
        ];
        for path in &mine {
            write(path, "person");
        }
        let report = node.mac.remove(&node.root().join("client/ragon"), purge);
        assert_eq!(report.left, Vec::<String>::new());
        for path in &mine {
            assert!(std::fs::read_to_string(path).is_ok_and(|text| text == "person"), "{} is gone (purge: {purge})", path.display());
            assert!(path.ancestors().any(|path| report.kept.iter().any(|line| names_path(line, path))), "{}: {report:?}", path.display());
        }
    }
}

#[test]
fn a_shared_state_folder_keeps_its_mode_and_owner() {
    for recorded in [true, false] {
        let mut node = node();
        if !recorded {
            forget(&node);
        }
        // The daemons are gone, so nothing ties the chosen folder to the node.
        for label in LABELS {
            std::fs::remove_file(node.mac.plist(label)).unwrap();
            std::fs::remove_file(node.root().join("loaded").join(label)).unwrap();
        }
        node.mac.state = node.root().join("srv/shared");
        let letters = node.mac.node().join("letters.txt");
        write(&letters, "person");
        std::fs::set_permissions(node.mac.node(), std::fs::Permissions::from_mode(0o700)).unwrap();
        node.remove();
        assert_eq!(std::fs::metadata(node.mac.node()).unwrap().mode() & 0o777, 0o700, "recorded: {recorded}");
        assert_eq!(std::fs::read_to_string(&letters).unwrap(), "person");
        let changed: Vec<String> = node.log().lines().filter(|line| line.contains("srv/shared") && !line.starts_with("find ")).map(str::to_string).collect();
        assert_eq!(changed, Vec::<String>::new(), "recorded: {recorded}");
    }
}

#[test]
fn a_folder_above_the_prefix_that_others_can_write_is_refused() {
    for above in ["usr/local/lib", "usr/local", "usr"] {
        let node = node();
        std::fs::set_permissions(node.root().join(above), std::fs::Permissions::from_mode(0o777)).unwrap();
        refused(&node, above);
    }
}

#[test]
fn a_sidecar_with_another_state_folder_stops_the_run() {
    for (at, name) in [(1, "searxng"), (2, "images"), (3, "speech")] {
        for on_disk in [true, false] {
            let node = node();
            let label = LABELS[at];
            let (plist, printed) = sidecar(&node.mac.prefix.join("engine/sidecars/python/bin/python3"), label, &node.root().join("srv/other").join(name));
            if on_disk {
                write(&node.mac.plist(label), &plist);
                std::fs::remove_file(node.root().join("loaded").join(label)).unwrap();
            } else {
                write(&node.root().join("loaded").join(label), &printed);
                std::fs::remove_file(node.mac.plist(label)).unwrap();
            }
            refused(&node, &format!("{name}, on disk: {on_disk}"));
        }
    }
}

#[test]
fn a_service_account_from_before_the_install_stays() {
    for recorded in [true, false] {
        let node = node();
        if !recorded {
            forget(&node);
        }
        let home = node.mac.node();
        write(&node.root().join("Users/_ragon"), &format!("NFSHomeDirectory:\n {}\nPrimaryGroupID: 401\nUniqueID: 401\nUserShell: /bin/zsh\n", home.display()));
        let report = node.remove();
        assert!(node.root().join("Users/_ragon").exists(), "recorded: {recorded}: {report:?}");
        assert!(report.kept.iter().any(|line| line.contains(&format!("the account {ACCOUNT}"))), "{report:?}");
    }
}

#[test]
fn a_last_folder_that_cannot_be_removed_is_named_and_the_run_succeeds() {
    for last in ["", "/bin"] {
        let node = node();
        let folder = format!("{}{last}", node.mac.prefix.display());
        write(&node.root().join("fails-exactly"), &format!("rmdir {folder}"));
        let purge = Options { node: true, yes: true, purge: true };
        let own = node.mac.prefix.join("bin/ragon");
        assert_eq!(run(&node.mac, &purge, &own, None), Some(0), "{folder}: an empty folder is no reason to run again");
        assert!(Path::new(&folder).is_dir() && !own.exists());
    }
}
