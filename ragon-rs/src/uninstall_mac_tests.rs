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
// Its umask is an open one: what root writes gets its mode from the uninstaller.
const SUDO: &str = r#"#!/bin/sh
umask 002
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
    format!("IsHidden: 1\nNFSHomeDirectory:\n {}\nPrimaryGroupID: {id}\nRealName:\n Ragon node\nUniqueID: {id}\nUserShell: /usr/bin/false\n", home.display())
}

fn node() -> Node {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let mac = Mac {
        prefix: root.join("usr/local/lib/ragon"),
        state: root.join("Library/Application Support/Ragon"),
        library: root.join("Library"),
        watchdog: root.join("usr/local/lib/ragon/ragon-primary-watchdog"),
        watchdog_data: root.join("Library/Application Support/ragon-primary-watchdog"),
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
    write(&mac.plist(NODE_LABEL), &plist(&mac.prefix.join("bin/ragon"), &mac.node()));
    write(&root.join("loaded").join(NODE_LABEL), &printed(&mac.prefix.join("bin/ragon"), &mac.node()));
    for (label, name) in &DAEMONS[1..] {
        let (plist, printed) = sidecar(&mac.prefix.join("engine/sidecars/python/bin/python3"), label, &mac.state.join(name));
        write(&mac.plist(label), &plist);
        write(&root.join("loaded").join(label), &printed);
    }
    write(&mac.prefix.join("bin/ragon.previous"), "old");
    write(&mac.prefix.join("engine-0.9.12/bin/ragon-serve"), "engine");
    write(&mac.prefix.join("engine-0.9.11/bin/ragon-serve"), "engine");
    write(&mac.prefix.join("engine-0.9.12/lib/libpcre2-8.0.dylib"), "");
    write(&mac.prefix.join("engine-0.9.12/sidecars/python/bin/python3"), "");
    write(&mac.prefix.join(".engine-0.9.12.old/bin/ragon-serve"), "");
    write(&mac.prefix.join("remote-login.flock"), "");
    symlink("engine-0.9.12", mac.prefix.join("engine")).unwrap();
    for file in ["node/model/weights", "node/drafter/weights", "node/engine.log", "node/launchd.log", "node/pmset-before.txt", "node/.config/dreamference/service-key", "searxng/settings.yml", ".config/dreamference/node-id"] {
        write(&mac.state.join(file), "x");
    }
    for dir in ["node/logs", "images", "speech"] {
        std::fs::create_dir(mac.state.join(dir)).unwrap();
    }
    // A Mac's modes, whatever this machine's umask, also for the private home that the test runs in.
    let own = mac.prefix.join("bin");
    let home = std::env::var_os("RAGON_TEST_CASE_FILE").and_then(|case| Path::new(&case).parent()?.canonicalize().ok()).unwrap_or(root.clone());
    for dir in own.ancestors().take_while(|dir| dir.starts_with(&home)) {
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    write(&mac.logs().join("images.log"), "");
    write(&root.join("Users/_ragon"), &account(&mac.node(), 401));
    write(&root.join("Users/person"), "");
    write(&root.join("Groups/_ragon"), "PrimaryGroupID: 401\n");
    write(&root.join("ssh"), "disabled");
    record(&mac);
    Node { dir, mac }
}

/// The install record as install.sh writes it (tests/test_mac_install_record.py holds the two together).
fn record(mac: &Mac) {
    let mut lines = vec![install_record::HEADER.to_string()];
    let mut note = |kind: &str, value: &str, path: &Path| lines.push(format!("{kind}\t{value}\t{}", path.display()));
    for (name, path) in [("prefix", &mac.prefix), ("state", &mac.state), ("library", &mac.library)] {
        note("root", name, path);
    }
    for (label, name) in DAEMONS {
        note("daemon", label, &mac.state.join(name));
    }
    note("account", "401", Path::new(ACCOUNT));
    note("group", "401", Path::new(ACCOUNT));
    note("dir", "-", &mac.prefix);
    note("dir", "-", &mac.prefix.join("bin"));
    note("dir", "-", &mac.state);
    note("dir", "-", &mac.logs());
    for dir in ["node", "node/logs", "node/model", "node/drafter", "node/.config", "node/.config/dreamference", ".config", ".config/dreamference", "searxng", "images", "speech"] {
        note("dir", "-", &mac.state.join(dir));
    }
    note("link", "engine-0.9.12", &mac.prefix.join("engine"));
    for file in [mac.prefix.join("bin/ragon"), mac.prefix.join("bin/ragon.previous"), mac.state.join("node/model/weights"), mac.state.join("node/drafter/weights"), mac.state.join("searxng/settings.yml")] {
        note("file", &install_record::sha256(&file).unwrap(), &file);
    }
    for file in ["node/engine.log", "node/launchd.log", "node/pmset-before.txt", "node/.config/dreamference/service-key", ".config/dreamference/node-id"] {
        note("data", "-", &mac.state.join(file));
    }
    note("data", "-", &mac.logs().join("images.log"));
    note("data", "-", &mac.prefix.join("remote-login.flock"));
    write(&mac.record_path(), &(lines.join("\n") + "\n"));
    std::fs::set_permissions(mac.record_path(), std::fs::Permissions::from_mode(0o644)).unwrap();
    for name in names(&mac.prefix).iter().filter(|name| is_engine(name)) {
        let folder = mac.prefix.join(name);
        install_record::write_engine(&folder).unwrap();
        std::fs::set_permissions(folder.join(install_record::ENGINE_NAME), std::fs::Permissions::from_mode(0o644)).unwrap();
        std::fs::set_permissions(folder, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
}

impl Node {
    fn root(&self) -> PathBuf {
        self.dir.path().canonicalize().unwrap()
    }

    fn remove(&self) -> Report {
        let report = self.mac.remove(&self.root().join("client/ragon"), false);
        self.by_hand_is_inside(&report);
        report
    }

    /// The line that says how to remove the rest names only what is in the node's folders: none of them
    /// itself, and no folder above one.
    fn by_hand_is_inside(&self, report: &Report) {
        let roots = [self.mac.prefix.clone(), self.mac.state.clone(), self.root().join("Library/Application Support/Ragon"), self.mac.logs()];
        for path in &report.by_hand {
            assert!(roots.iter().any(|root| path != root && path.starts_with(root)), "{}: {report:?}", path.display());
            assert!(!roots.iter().any(|root| root.starts_with(path)), "{}: {report:?}", path.display());
        }
    }

    /// Everything but the tools, their notes and the watchdog's own folder, relative, sorted.
    fn tree(&self) -> Vec<String> {
        fn walk(dir: &Path, base: &Path, out: &mut Vec<String>) {
            for name in names(dir) {
                let path = dir.join(name);
                if path.ends_with("Application Support/ragon-primary-watchdog") {
                    continue;
                }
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

/// The model, with the record that names it for a later `--purge`.
const MODEL: [&str; 12] = [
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
    "usr/local/lib/ragon",
    "usr/local/lib/ragon/ragon-install-record",
];

#[test]
fn client_uninstall_preserves_mac_node_record() {
    let node = node();
    let home = node.root().join("client-home");
    std::fs::create_dir(&home).unwrap();
    let record = std::fs::read(node.mac.record_path()).unwrap();
    let bin = node.mac.prefix.join("bin");
    let ragon = std::fs::read(bin.join("ragon")).unwrap();
    let options = crate::uninstall::Options { yes: true, ..Default::default() };

    let status = crate::uninstall::run_at(Some(&home), &options, &bin, None);

    assert_eq!(status, 1, "client uninstall accepted the Mac node prefix");
    assert_eq!(std::fs::read(node.mac.record_path()).unwrap(), record);
    assert_eq!(std::fs::read(bin.join("ragon")).unwrap(), ragon);
    assert!(node.mac.record().unwrap().is_some());
}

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
fn uninstall_removes_an_interrupted_engine_update_journal() {
    let node = node();
    let journal = node.mac.prefix.join(".engine-update-pending");
    let previous = node.mac.prefix.join("bin/ragon.previous");
    write(&journal, r#"{"previous":"0.9.9","target":"0.9.10","moved":{}}"#);
    write(&previous, "previous node launcher");
    // As the installer makes them, whatever the umask of who runs the test.
    for (path, mode) in [(&journal, 0o644), (&previous, 0o755)] {
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
    }

    let report = node.remove();
    assert!(report.left.is_empty(), "{report:?}");
    assert!(!journal.exists(), "the interrupted update still blocks a later reinstall");
    assert!(!previous.exists(), "the interrupted update's launcher was kept");
    assert_eq!(node.tree(), MODEL);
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
fn an_uninstall_refuses_while_an_installer_holds_the_lock() {
    let node = node();
    let path = node.mac.prefix.join("install.flock");
    let installer = std::fs::File::create(&path).unwrap();
    // Mode 0644 whatever the umask, as the installer makes it: the refusal must be the lock's.
    installer.set_permissions(std::os::unix::fs::PermissionsExt::from_mode(0o644)).unwrap();
    installer.try_lock().unwrap();
    let record_path = node.mac.record_path();
    let mut record = std::fs::read_to_string(&record_path).unwrap();
    record.push_str(&format!("data\t-\t{}\n", path.display()));
    std::fs::write(&record_path, &record).unwrap();
    let before = node.tree();

    let options = Options { node: true, yes: true, purge: false };
    let code = run(&node.mac, &options, Path::new("/x"), None);
    assert_eq!(code, Some(1), "uninstall ran while the installer held the lock");
    assert_eq!(node.tree(), before);
    assert_eq!(std::fs::read_to_string(record_path).unwrap(), record);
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
        assert!(report.left.iter().chain(&report.kept).any(|line| line.contains(&*path.to_string_lossy())), "{}: {report:?}", path.display());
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

/// The sidecars' own folders and the watchdog's data are root's to remove, and with a chosen state folder
/// nothing else of the node lies in `/Library/Application Support` (#2501).
#[test]
fn a_link_above_the_sidecars_or_the_watchdogs_data_refuses_and_is_named() {
    type Choose = fn(&Node) -> (PathBuf, Option<PathBuf>);
    // The folder that becomes a link, and where the watchdog's data lies when that is not its usual place.
    let cases: [(&str, Choose); 3] = [
        ("above both", |node| (node.mac.library.join("Application Support"), None)),
        ("above the sidecars", |node| (node.mac.library.join("Application Support"), Some(node.root().join("srv/watchdog")))),
        ("above the watchdog's data", |node| {
            let above = node.root().join("System/Application Support");
            (above.clone(), Some(above.join("ragon-primary-watchdog")))
        }),
    ];
    for (what, choose) in cases {
        let mut node = node();
        forget(&node);
        node.mac.state = node.root().join("srv/ragon");
        std::fs::create_dir_all(node.mac.node()).unwrap();
        write(&node.mac.plist(NODE_LABEL), &plist(&node.mac.prefix.join("bin/ragon"), &node.mac.node()));
        write(&node.root().join("loaded").join(NODE_LABEL), &printed(&node.mac.prefix.join("bin/ragon"), &node.mac.node()));
        let (link, data) = choose(&node);
        node.mac.watchdog_data = data.unwrap_or(node.mac.watchdog_data);
        watchdog(&node);
        std::fs::create_dir_all(&link).unwrap();
        assert_eq!(node.mac.refusals(), Vec::<String>::new(), "{what}: nothing is wrong before the link");

        let moved = node.root().join("moved");
        std::fs::rename(&link, &moved).unwrap();
        symlink(&moved, &link).unwrap();
        for file in ["sentinel", "Ragon/images/sentinel", "Ragon/searxng/sentinel", "ragon-primary-watchdog/key"] {
            write(&moved.join(file), "person");
        }
        let named = format!("{}: a link", link.display());
        assert!(node.mac.refusals().iter().any(|line| line.starts_with(&named)), "{what}: {:?}", node.mac.refusals());
        refused(&node, what);
        let (loaded, log) = (names(&node.root().join("loaded")), node.log());
        let purge = Options { node: true, yes: true, purge: true };
        assert_eq!(run(&node.mac, &purge, &node.root().join("client/ragon"), Some("client")), Some(1), "{what}");
        assert_eq!((names(&node.root().join("loaded")), node.log()), (loaded, log), "{what}: a daemon was stopped");
        for file in ["sentinel", "Ragon/images/sentinel", "Ragon/searxng/sentinel", "ragon-primary-watchdog/key"] {
            assert_eq!(std::fs::read_to_string(moved.join(file)).unwrap(), "person", "{what}: {file}");
        }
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
    unnote(&group, |line| line.starts_with("account") || line.starts_with("group"));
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

/// An install of before the record.
fn forget(node: &Node) {
    let _ = std::fs::remove_file(node.mac.record_path());
}

/// Takes lines out of the install record.
fn unnote(node: &Node, gone: impl Fn(&str) -> bool) {
    let path = node.mac.record_path();
    let text: String = std::fs::read_to_string(&path).unwrap().lines().filter(|line| !gone(line)).map(|line| format!("{line}\n")).collect();
    std::fs::write(&path, text).unwrap();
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

#[test]
fn an_install_without_a_record_loses_its_daemons_and_what_a_list_names() {
    // The second record is begun by the installer, the third by an update, for what that put in place.
    for begun in ["", "installer", "update"] {
        let node = node();
        forget(&node);
        if !begun.is_empty() {
            let prefix = node.mac.prefix.display();
            let mut text = format!("{}\nolder\t-\t{prefix}\nroot\tprefix\t{prefix}\n", install_record::HEADER);
            if begun == "update" {
                let sum = install_record::sha256(&node.mac.prefix.join("bin/ragon")).unwrap();
                text += &format!("file\t{sum}\t{prefix}/bin/ragon\nlink\tengine-0.9.12\t{prefix}/engine\n");
            }
            write(&node.mac.record_path(), &text);
            std::fs::set_permissions(node.mac.record_path(), std::fs::Permissions::from_mode(0o644)).unwrap();
        }
        // An engine of before the record, and a program that does not say it is a ragon.
        std::fs::remove_file(node.mac.prefix.join("engine-0.9.11").join(install_record::ENGINE_NAME)).unwrap();
        let state = |node: &Node| node.tree().into_iter().filter(|path| path.starts_with("Library/Application Support/Ragon/") && !path.ends_with("pmset-before.txt")).collect::<Vec<_>>();
        let before = state(&node);
        let report = node.remove();
        assert_eq!(report.left, Vec::<String>::new());
        assert_eq!(names(&node.root().join("loaded")), Vec::<String>::new());
        assert_eq!(names(&node.root().join("Library/LaunchDaemons")), Vec::<String>::new());
        assert_eq!(state(&node), before, "nothing shows whose the state is");
        let (gone, kept): (&[&str], &[&str]) =
            if begun == "update" { (&["engine", "bin/ragon"], &[]) } else { (&[], &["engine", "bin/ragon"]) };
        for gone in ["engine-0.9.12", ".engine-0.9.12.old", install_record::NAME].iter().chain(gone) {
            assert!(is(&node.mac.prefix.join(gone)) == Is::Absent, "{gone}: {report:?}");
        }
        assert!(node.root().join("Users/_ragon").exists() && node.root().join("Groups/_ragon").exists(), "no list names them");
        for kept in ["engine-0.9.11", "bin/ragon.previous", "remote-login.flock"].iter().chain(kept) {
            let path = node.mac.prefix.join(kept);
            assert!(is(&path) != Is::Absent && report.kept.iter().any(|line| names_path(line, &path)), "{kept}: {report:?}");
        }
        for dir in ["node", "searxng", ".config"] {
            let line = format!("{} (no install record says that it is the node's)", node.mac.state.join(dir).display());
            assert!(report.kept.contains(&line), "{dir}: {report:?}");
        }
        assert_eq!(node.mac.plan(true), Vec::<String>::new());
        // The rest is what the line for the hand names: with it gone, only empty folders are left.
        for path in &report.by_hand {
            let _ = std::fs::remove_dir_all(path).or_else(|_| std::fs::remove_file(path));
        }
        let rest: Vec<_> = node.tree().into_iter().filter(|path| !path.starts_with("Users/") && !path.starts_with("Groups/") && (path.contains("ragon") || path.contains("Ragon")) && is(&node.root().join(path)) != Is::Folder).collect();
        assert_eq!(rest, Vec::<String>::new());
    }
}

#[test]
fn an_account_without_a_record_or_a_mark_of_the_installers_stays() {
    for (key, value) in [("IsHidden: 1\n", ""), ("/usr/bin/false", "/bin/zsh"), (" Ragon node", " Another"), ("UniqueID: 401", "UniqueID: 402")] {
        let node = node();
        forget(&node);
        let user = node.root().join("Users/_ragon");
        write(&user, &std::fs::read_to_string(&user).unwrap().replace(key, value));
        assert_eq!(node.remove().left, Vec::<String>::new());
        assert!(user.exists() && node.root().join("Groups/_ragon").exists(), "{key:?}");
    }
    // Made by the install, and since then somebody's: another number.
    let other = node();
    write(&other.root().join("Users/_ragon"), &account(&other.mac.node(), 402));
    other.remove();
    assert!(other.root().join("Users/_ragon").exists());
}

#[test]
fn a_record_that_cannot_be_trusted_or_is_another_nodes_stops_the_run() {
    let changed = |change: fn(&Path)| {
        let node = node();
        change(&node.mac.record_path());
        refused(&node, "record");
    };
    changed(|path| std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o666)).unwrap());
    changed(|path| write(path, "notes"));
    changed(|path| write(path, "ragon-install-record\t2\n"));
    changed(|path| {
        std::fs::remove_file(path).unwrap();
        symlink("/dev/null", path).unwrap();
    });
    for root in ["prefix", "state", "library"] {
        let node = node();
        let path = node.mac.record_path();
        let text = std::fs::read_to_string(&path).unwrap() + &format!("root\t{root}\t/srv/other\n");
        write(&path, &text);
        refused(&node, root);
        assert!(node.mac.refusals()[0].contains("=/srv/other; run this again with that"), "{:?}", node.mac.refusals());
    }
}

#[test]
fn a_file_changed_since_the_install_and_a_path_outside_the_node_stay() {
    let node = node();
    let outside = node.root().join("Users/person");
    let changed = [node.mac.prefix.join("engine-0.9.12/lib/libpcre2-8.0.dylib"), node.mac.prefix.join("bin/ragon.previous")];
    for path in &changed {
        write(path, "person");
    }
    let up = node.mac.state.join("../../../Users/person");
    let text = std::fs::read_to_string(node.mac.record_path()).unwrap() + &format!("data\t-\t{}\ndata\t-\t{}\n", outside.display(), up.display());
    write(&node.mac.record_path(), &text);
    let report = node.remove();
    assert_eq!(report.left, Vec::<String>::new());
    assert!(outside.exists());
    for path in &changed {
        assert!(path.exists() && report.kept.contains(&format!("{} (changed since the install)", path.display())), "{report:?}");
    }
    // Its own ragon the same.
    let own = self::node();
    let ragon = own.mac.prefix.join("bin/ragon");
    script(&ragon, &(RAGON.to_string() + "# another build\n"), &own.root());
    let report = own.remove();
    assert!(ragon.exists() && report.kept.iter().any(|line| names_path(line, &ragon)), "{report:?}");
}

#[test]
fn what_stays_of_the_accounts_is_given_to_root_before_it_goes() {
    let own = node();
    own.remove();
    let log = own.log();
    let given = log.lines().position(|line| line.starts_with("find ") && line.contains("-user 401 -exec chown -h 0:0")).unwrap();
    let gone = log.lines().position(|line| line.ends_with(&format!("-delete /Users/{ACCOUNT}"))).unwrap();
    assert!(given < gone, "{log}");
    assert!(!log.lines().any(|line| line.starts_with("chmod") || line.contains("-exec chmod")), "{log}");
    // An account that is not the node's keeps its files.
    let other = node();
    write(&other.root().join("Users/_ragon"), &account(Path::new("/var/elsewhere"), 401));
    other.remove();
    // No chown of its own, in a command or in a find; the record's rewrite has the word in its script.
    assert!(!other.log().lines().any(|line| line.starts_with("chown") || line.contains("-exec chown")), "{}", other.log());
}

/// The third review of #269 (rel12-review-269-3), six points, a test or more each; the fifth is in
/// install_record.rs, the updater's two files and tests/test_mac_install_record.py.
/// The primary's watchdog as its own `install` leaves it: the program at its fixed place and a daemon of
/// root's that starts the node's daemons again, neither in a record. Its `uninstall` removes both, whichever
/// copy runs it, and `--purge` its own folder; with `half` naming a part of it that part stays, and the program
/// goes all the same, as in a copy that is older than this ragon.
fn watchdog(node: &Node) -> PathBuf {
    let (program, root) = (node.mac.watchdog.clone(), node.root());
    let text = format!(
        r#"#!/bin/sh
[ "$1" = uninstall ] || exit 2
half="$(cat "$ROOT/half" 2>/dev/null)"
[ "$half" = loaded ] || rm -f "$ROOT/loaded/{WATCHDOG_LABEL}"
[ "$half" = plist ] || rm -f "$ROOT/Library/LaunchDaemons/{WATCHDOG_LABEL}.plist"
[ "$half" = data ] || [ "$2" != --purge ] || rm -rf "{}"
rm -f "{}"
[ -z "$half" ] || {{ echo "it is not all removed" >&2; exit 1; }}
"#,
        node.mac.watchdog_data.display(),
        program.display()
    );
    write(&node.mac.watchdog_data.join("key"), "secret");
    script(&program, &text, &root);
    std::fs::set_permissions(program.parent().unwrap(), std::fs::Permissions::from_mode(0o755)).unwrap();
    write(&node.mac.plist(WATCHDOG_LABEL), &plist(&program, Path::new("/")));
    write(&root.join("loaded").join(WATCHDOG_LABEL), &printed(&program, Path::new("/")));
    program
}

#[test]
fn the_line_for_the_hand_stays_inside_the_nodes_folders() {
    // A folder for the logs from before the install, empty now: the walk up from it led to `/`.
    let logs = node();
    let folder = logs.mac.logs();
    unnote(&logs, |line| line.ends_with(&*folder.to_string_lossy()));
    let report = logs.remove();
    assert_eq!(report.left, Vec::<String>::new());
    assert!(folder.is_dir() && report.kept.iter().any(|line| names_path(line, &folder)), "{report:?}");
    // The same for the other folders, the prefix and its `bin` among them.
    let all = node();
    unnote(&all, |line| line.starts_with("dir\t"));
    assert_eq!(all.remove().left, Vec::<String>::new());
    // A state folder above another of the node's folders.
    let mut above = node();
    forget(&above);
    for label in LABELS {
        std::fs::remove_file(above.mac.plist(label)).unwrap();
        std::fs::remove_file(above.root().join("loaded").join(label)).unwrap();
    }
    above.mac.state = above.mac.library.clone();
    let mine = above.root().join("Library/Application Support/Other/letter.txt");
    write(&mine, "person");
    let report = above.remove();
    assert_eq!(report.left, Vec::<String>::new());
    assert!(mine.exists() && report.kept.iter().any(|line| names_path(line, mine.parent().unwrap())), "{report:?}");
}

#[test]
fn the_primarys_watchdog_goes_first_through_its_own_uninstall() {
    for (purge, words) in [(false, "uninstall"), (true, "uninstall --purge")] {
        let node = node();
        let program = watchdog(&node);
        assert!(node.mac.plan(purge).iter().any(|line| line.contains(&*program.to_string_lossy())), "{:?}", node.mac.plan(purge));
        let report = node.mac.remove(&node.root().join("client/ragon"), purge);
        assert_eq!(report.left, Vec::<String>::new());
        assert!(!report.kept.iter().any(|line| line.contains("watchdog")), "{:?}", report.kept);
        assert_eq!(names(&node.root().join("loaded")), Vec::<String>::new());
        assert_eq!(node.log().lines().next(), Some(format!("{} {words}", program.display()).as_str()), "before the daemons that it would start again");
    }
}

#[test]
fn a_copy_of_the_watchdog_in_another_prefix_is_a_file_like_any_other() {
    for purge in [false, true] {
        // The primary's own is at its fixed place, and this node in a prefix of the person's choice.
        let mut node = node();
        node.mac.watchdog = node.root().join("primary/ragon-primary-watchdog");
        let program = watchdog(&node);
        let copy = node.mac.prefix.join("ragon-primary-watchdog");
        std::fs::copy(&program, &copy).unwrap();
        assert!(!node.mac.plan(purge).iter().any(|line| line.contains("watchdog")), "{:?}", node.mac.plan(purge));
        let report = node.mac.remove(&node.root().join("client/ragon"), purge);
        assert_eq!(report.left, Vec::<String>::new());
        assert!(program.exists() && copy.exists());
        assert!(node.mac.plist(WATCHDOG_LABEL).exists());
        assert_eq!(names(&node.root().join("loaded")), [WATCHDOG_LABEL], "the machine's primary keeps its watchdog");
        assert!(!node.log().contains("watchdog uninstall"), "{}", node.log());
        assert!(report.kept.iter().any(|line| names_path(line, &copy)), "{report:?}");
    }
}

#[test]
fn a_watchdog_that_stays_stops_the_rest_and_is_named() {
    let node = node();
    let program = watchdog(&node);
    write(&node.root().join("fails"), "ragon-primary-watchdog uninstall");
    let before = (node.tree(), names(&node.root().join("loaded")));
    let report = node.remove();
    assert!(report.left[0].contains(&format!("sudo {} uninstall", program.display())), "{report:?}");
    assert_eq!((node.tree(), names(&node.root().join("loaded"))), before, "it would start the daemons again");
    std::fs::remove_file(node.root().join("fails")).unwrap();
    assert_eq!(node.remove().left, Vec::<String>::new(), "the next run finishes");
    assert_eq!(node.tree(), MODEL);
}

#[test]
fn a_watchdog_without_its_program_is_not_gone_while_its_service_is_there() {
    let yes = Options { node: true, yes: true, purge: false };
    for (half, step) in [("loaded", format!("bootout system/{WATCHDOG_LABEL}")), ("plist", format!("{WATCHDOG_LABEL}.plist"))] {
        // Its own uninstall fails halfway, and so does the step that would finish it.
        let node = node();
        let program = watchdog(&node);
        write(&node.root().join("half"), half);
        write(&node.root().join("fails"), &step);
        let service = |node: &Node| node.mac.plist(WATCHDOG_LABEL).exists() || node.root().join("loaded").join(WATCHDOG_LABEL).exists();
        for run_again in [false, true] {
            assert_eq!(run(&node.mac, &yes, Path::new("/x"), Some("client")), Some(1), "{half}, again: {run_again}");
            assert!(!program.exists() && service(&node), "{half}");
            assert!(node.mac.plist(NODE_LABEL).exists() && node.root().join("loaded").join(NODE_LABEL).exists(), "{half}: the daemons stay with it");
            assert!(node.mac.plan(false).iter().any(|line| line.contains(WATCHDOG_LABEL)), "{half}: {:?}", node.mac.plan(false));
        }
        let left = node.remove().left;
        assert!(left[0].contains("watchdog") && !left[0].contains(&*program.to_string_lossy()), "it names no program that is gone: {left:?}");
        std::fs::remove_file(node.root().join("fails")).unwrap();
        assert_eq!(node.remove().left, Vec::<String>::new(), "{half}: the next run finishes");
        assert!(!service(&node), "{half}");
        assert_eq!(node.tree(), MODEL, "{half}");
        // Only the program's own uninstall failed: this run takes the service down itself.
        let once = self::node();
        watchdog(&once);
        write(&once.root().join("half"), half);
        assert_eq!(once.remove().left, Vec::<String>::new(), "{half}");
        assert!(!service(&once), "{half}");
        assert_eq!(once.tree(), MODEL, "{half}");
    }
}

#[test]
fn a_watchdog_that_others_can_write_is_not_run() {
    let node = node();
    std::fs::set_permissions(watchdog(&node), std::fs::Permissions::from_mode(0o777)).unwrap();
    refused(&node, "anyone can write it");
}

#[test]
fn a_watchdog_in_a_prefix_that_others_can_write_is_not_run() {
    let node = node();
    watchdog(&node);
    // An earlier run took the node's own ragon.
    std::fs::remove_file(node.mac.prefix.join("bin/ragon")).unwrap();
    std::fs::set_permissions(&node.mac.prefix, std::fs::Permissions::from_mode(0o775)).unwrap();
    refused(&node, "others can put another program there");
}

#[test]
fn an_account_that_no_record_names_stays_with_every_mark_of_the_installers() {
    // install.sh gives an account of before it the marks too, and begins an `older` record without its line.
    for begun in ["", "older\t-\t/x\n"] {
        let node = node();
        forget(&node);
        if !begun.is_empty() {
            write(&node.mac.record_path(), &format!("{}\n{begun}", install_record::HEADER));
            std::fs::set_permissions(node.mac.record_path(), std::fs::Permissions::from_mode(0o644)).unwrap();
        }
        assert!(!node.mac.plan(false).iter().any(|line| line.contains("the hidden account")), "{:?}", node.mac.plan(false));
        let report = node.remove();
        assert_eq!(report.left, Vec::<String>::new());
        assert!(node.root().join("Users/_ragon").exists() && node.root().join("Groups/_ragon").exists(), "{begun:?}: {report:?}");
        assert!(report.kept.iter().any(|line| line.contains(&format!("the account {ACCOUNT}"))), "{report:?}");
    }
}

#[test]
fn the_sidecars_of_an_older_node_are_in_library_whatever_its_state_folder() {
    // Without a record, and with one that `ragon update` began, which names no daemon.
    for begun in [false, true] {
        let make = || {
            let mut node = node();
            forget(&node);
            node.mac.state = node.root().join("srv/ragon");
            std::fs::create_dir_all(node.mac.node()).unwrap();
            write(&node.mac.plist(NODE_LABEL), &plist(&node.mac.prefix.join("bin/ragon"), &node.mac.node()));
            write(&node.root().join("loaded").join(NODE_LABEL), &printed(&node.mac.prefix.join("bin/ragon"), &node.mac.node()));
            if begun {
                let prefix = node.mac.prefix.display();
                write(&node.mac.record_path(), &format!("{}\nolder\t-\t{prefix}\nroot\tprefix\t{prefix}\n", install_record::HEADER));
                std::fs::set_permissions(node.mac.record_path(), std::fs::Permissions::from_mode(0o644)).unwrap();
            }
            node
        };
        let own = make();
        assert_eq!(own.mac.refusals(), Vec::<String>::new(), "begun: {begun}");
        assert_eq!(own.remove().left, Vec::<String>::new());
        assert_eq!(names(&own.root().join("loaded")), Vec::<String>::new());
        assert_eq!(names(&own.root().join("Library/LaunchDaemons")), Vec::<String>::new());
        // One that works elsewhere is still another's, in the chosen state folder too: no installer puts it there.
        for (at, name) in [(1, "searxng"), (2, "images"), (3, "speech")] {
            for elsewhere in ["srv/ragon", "srv/other"] {
                let other = make();
                let (plist, printed) = sidecar(&other.mac.prefix.join("engine/sidecars/python/bin/python3"), LABELS[at], &other.root().join(elsewhere).join(name));
                write(&other.mac.plist(LABELS[at]), &plist);
                write(&other.root().join("loaded").join(LABELS[at]), &printed);
                refused(&other, &format!("{name} in {elsewhere}, begun: {begun}"));
            }
        }
    }
}

/// The fourth look at #269 (rel12-review-269-4), points 1 and 2; the rest is in install_record.rs, the updater's
/// two files and tests/test_mac_install_record.py.
#[test]
fn a_purge_that_leaves_the_watchdogs_folder_fails_and_the_next_one_removes_it() {
    let purge = Options { node: true, yes: true, purge: true };
    let node = node();
    let (program, data) = (watchdog(&node), node.mac.watchdog_data.clone());
    write(&node.root().join("half"), "data");
    write(&node.root().join("fails"), &format!("rm -rf {}", data.display()));
    for again in [false, true] {
        assert_eq!(run(&node.mac, &purge, Path::new("/x"), Some("client")), Some(1), "again: {again}");
        assert!(data.join("key").exists() && !program.exists() && !node.mac.plist(WATCHDOG_LABEL).exists());
        assert!(node.mac.plan(true).iter().any(|line| names_path(line, &data)), "{:?}", node.mac.plan(true));
    }
    let left = node.mac.remove(Path::new("/x"), true).left;
    assert!(names_path(&left[0], &data) && !left[0].contains(&*program.to_string_lossy()), "{left:?}");
    std::fs::remove_file(node.root().join("fails")).unwrap();
    assert_eq!(run(&node.mac, &purge, Path::new("/x"), None), Some(0));
    assert!(!data.exists());
    assert_eq!(node.tree(), ["Library/Application Support", "Library/LaunchDaemons", "Library/Logs", "Users/person"]);
}

#[test]
fn a_purge_after_an_uninstall_removes_the_watchdogs_folder_of_this_node_only() {
    let purge = Options { node: true, yes: true, purge: true };
    let node = node();
    watchdog(&node);
    assert_eq!(node.remove().left, Vec::<String>::new());
    assert!(node.mac.watchdog_data.join("key").exists(), "without --purge it stays");
    assert!(!node.mac.plan(false).iter().any(|line| line.contains("watchdog")), "{:?}", node.mac.plan(false));
    assert_eq!(run(&node.mac, &purge, Path::new("/x"), None), Some(0));
    assert!(!node.mac.watchdog_data.exists());
    // The primary's, beside a node in another prefix.
    let mut other = self::node();
    other.mac.watchdog = other.root().join("primary/ragon-primary-watchdog");
    write(&other.mac.watchdog_data.join("key"), "secret");
    assert_eq!(run(&other.mac, &purge, Path::new("/x"), None), Some(0));
    assert!(other.mac.watchdog_data.join("key").exists());
}

/// #2501: with the watchdog's program gone, `--purge` removes a folder at its data path and nothing else: a link or
/// a file there stays, and is named.
#[test]
fn a_purge_leaves_a_link_or_a_file_at_the_watchdogs_data_path_and_names_it() {
    let purge = Options { node: true, yes: true, purge: true };
    for link in [true, false] {
        let node = node();
        let data = node.mac.watchdog_data.clone();
        let target = node.root().join("somebody-elses");
        write(&target.join("key"), "theirs");
        std::fs::create_dir_all(data.parent().unwrap()).unwrap();
        if link {
            std::os::unix::fs::symlink(&target, &data).unwrap();
        } else {
            write(&data, "a person's file");
        }
        assert!(!node.mac.watchdog.exists());
        let left = node.mac.remove(Path::new("/x"), true).left;
        assert!(left.iter().any(|line| names_path(line, &data)), "link: {link}: {left:?}");
        assert_eq!(run(&node.mac, &purge, Path::new("/x"), None), Some(1), "link: {link}");
        assert_eq!(std::fs::read_to_string(target.join("key")).unwrap(), "theirs", "link: {link}");
        assert!(is(&data) == if link { Is::Link } else { Is::File }, "link: {link}");
    }
}

#[test]
fn a_file_beside_the_record_stays_when_the_record_is_written_again() {
    let node = node();
    let mine = node.mac.prefix.join("ragon-install-record.new");
    write(&mine, "a person's");
    let report = node.remove();
    assert_eq!(report.left, Vec::<String>::new());
    assert_eq!(std::fs::read_to_string(&mine).unwrap(), "a person's");
    assert!(report.kept.iter().any(|line| names_path(line, &mine)), "{report:?}");
    // The shorter record is in place, for all to read, and nothing of the writing is left.
    let record = node.mac.record_path();
    assert!(node.mac.record().unwrap().unwrap().value_of("account").is_none());
    assert_eq!(std::fs::metadata(&record).unwrap().mode() & 0o777, 0o644);
    assert_eq!(names(&node.mac.prefix), [install_record::NAME, "ragon-install-record.new"]);
}
