//! `ragon node request [--installer | --join]` on a node without Python (macOS, Windows): this machine asks a
//! primary to pair with it, behind `[features] node_pairing_v2`. The steps are
//! ragon_remote_node::pairing_request's; here is what they need of this machine. A Linux node has
//! `ragon-admin node request`.

use std::cell::Cell;
use std::cell::OnceCell;
use std::io::BufRead;
use std::io::IsTerminal;
use std::io::Write;
use std::path::Path;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering;

use ragon_remote_node::node_account::NodeFiles;
use ragon_remote_node::pairing_request::Console;
use ragon_remote_node::pairing_request::Flow;
use ragon_remote_node::pairing_request::Primary;
use ragon_remote_node::pairing_request::ThisNode;
use ragon_remote_node::pairing_wire::is_node_id;
use ragon_supervisor::json::Value;

use crate::node::Advert;
use crate::node::Browser;
use crate::node_pairing;

/// The account sshd lets a primary into on a Windows node (install.ps1 `$NodeJobAccount`).
const WINDOWS_ACCOUNT: &str = "RagonJob";

/// What follows `request` on the command line.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Options {
    /// Ask first, and pass by a machine that cannot ask for a pairing.
    installer: bool,
    /// The installer's answer was "Add to my cluster" (`Flow::joining`).
    join: bool,
    /// The Windows installer read the switch in the settings of the person it runs for; the job
    /// account this then runs as has none.
    switched_on: bool,
}

impl Options {
    pub fn parse(flags: &[String]) -> Option<Options> {
        let mut options = Options::default();
        for flag in flags {
            match flag.as_str() {
                "--installer" => options.installer = true,
                "--join" => options.join = true,
                "--switched-on" => options.switched_on = true,
                _ => return None,
            }
        }
        Some(options)
    }
}

/// Runs the command; None when it is not there: unknown words, or switched off.
pub fn run(flags: &[String]) -> Option<i32> {
    let options = Options::parse(flags)?;
    if !options.switched_on && !crate::auth::node_pairing_v2() {
        return options.installer.then_some(0);
    }
    let account = account();
    if let Some(problem) = refusal(options, cfg!(windows), &account) {
        println!("{problem}");
        return Some(1);
    }
    let Some(home) = node_pairing::home() else {
        eprintln!("no profile directory");
        return Some(1);
    };
    let machine = Machine {
        home,
        node_id: node_pairing::own_node_id(),
        terminal: std::io::stdin().is_terminal() && std::io::stdout().is_terminal(),
        browse: || crate::node::MdnsBrowser.browse(None),
        switched_on: options.switched_on,
        only_looks: other_account(cfg!(windows), &account).is_some(),
        account,
        found: Cell::new(false),
        files: OnceCell::new(),
        look_up: node_pairing::node_files,
        joined: Cell::new(false),
        stop: Arc::new(AtomicBool::new(false)),
    };
    Some(machine.ask(options, &mut std::io::stdin().lock(), &mut std::io::stdout()))
}

/// Why the command ends here. The installer's `--join` goes on as another account, to look only.
fn refusal(options: Options, windows: bool, account: &str) -> Option<String> {
    if options.join { None } else { other_account(windows, account) }
}

/// Why this account cannot ask on Windows, where a primary may log in as the job account only.
fn other_account(windows: bool, account: &str) -> Option<String> {
    (windows && !account.eq_ignore_ascii_case(WINDOWS_ACCOUNT)).then(|| {
        format!(
            "The primary logs in to this PC as {WINDOWS_ACCOUNT}, so the request is made as that account: \
             runas /user:{WINDOWS_ACCOUNT} \"cmd /k ragon node request --switched-on\""
        )
    })
}

/// The account this runs as, whatever the environment of a Mac's shell says.
fn account() -> String {
    if cfg!(windows) {
        return std::env::var("USERNAME").unwrap_or_default();
    }
    let answer = ragon_safegit::programs::start("id").arg("-un").stdin(Stdio::null()).output();
    answer.map(|output| String::from_utf8_lossy(&output.stdout).trim().to_string()).unwrap_or_default()
}

struct Machine {
    home: PathBuf,
    account: String,
    node_id: Option<String>,
    /// Whether a person sits at both ends of this command.
    terminal: bool,
    browse: fn() -> Vec<Advert>,
    /// `Options::switched_on`: the switch is not this account's to read.
    switched_on: bool,
    /// `--join` as another account than the job's, on Windows: the installer's own look for a primary,
    /// before it needs SSH or that account's password. It sends no request.
    only_looks: bool,
    /// Whether a primary was on the network.
    found: Cell<bool>,
    /// What the request found; asking again could wait for the service again.
    files: OnceCell<NodeFiles>,
    /// Finds the files of the node on this machine, through its service where there is one.
    look_up: fn() -> Result<NodeFiles, String>,
    /// Whether the primary's key was let in by this command.
    joined: Cell<bool>,
    stop: Arc<AtomicBool>,
}

impl Machine {
    /// Runs the request. A look answers 0 when there is a primary to ask, 4 when this is to be the first
    /// machine instead, and anything else when there is none and it is not.
    fn ask(&self, options: Options, input: &mut dyn BufRead, out: &mut dyn Write) -> i32 {
        let flow = Flow::new(self, Console { input, out: &mut *out, stop: self.stop.clone() });
        let code = if options.join { flow.joining() } else { flow }.run(options.installer);
        if code == 0 && !self.only_looks {
            for line in self.files.get().map(|files| node_pairing::still_open_when_paired(files, self.joined.get())).unwrap_or_default() {
                let _ = writeln!(out, "{line}");
            }
        }
        if self.only_looks && self.found.get() { 0 } else { code }
    }
}

impl ThisNode for Machine {
    fn enabled(&self) -> bool {
        self.switched_on || crate::auth::node_pairing_v2()
    }

    fn terminal(&self) -> bool {
        self.terminal
    }

    fn home(&self) -> &Path {
        &self.home
    }

    fn node_id(&self) -> Option<String> {
        self.node_id.clone()
    }

    fn files(&self) -> Result<NodeFiles, String> {
        if let Some(files) = self.files.get() {
            return Ok(files.clone());
        }
        let files = (self.look_up)()?;
        Ok(self.files.get_or_init(|| files).clone())
    }

    fn primaries(&self) -> Vec<Primary> {
        let primaries = offered(&(self.browse)(), self.node_id.as_deref());
        self.found.set(!primaries.is_empty());
        primaries
    }

    fn pinned_ca(&self, primary: &str) -> Option<Vec<u8>> {
        std::fs::read(crate::auth::pin::path(&ragon_airgapped::codex_home()?, primary)).ok()
    }

    fn refresh_ca(&self, primary: &str, certificate: &[u8]) -> Result<(), String> {
        if self.only_looks {
            return Ok(());
        }
        let home = ragon_airgapped::codex_home().ok_or("the pin store is unavailable")?;
        let pem = std::str::from_utf8(certificate).map_err(|error| error.to_string())?;
        let path = crate::auth::pin::path(&home, primary);
        crate::auth::pin::refresh_known(&home, primary, &path, pem).map_err(|error| error.to_string())
    }

    fn host_key(&self) -> Option<String> {
        if self.only_looks {
            return None; // The request ends here, before anything is sent.
        }
        // Asked of the running server: a key file alone says nothing about whether one listens.
        let scan = ragon_safegit::programs::start("ssh-keyscan")
            .args(["-T", "5", "-t", "ed25519", "127.0.0.1"])
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .ok()?;
        scanned_key(&String::from_utf8_lossy(&scan.stdout))
    }

    fn no_ssh_server(&self) -> String {
        if self.only_looks {
            return format!("The request itself is made as {WINDOWS_ACCOUNT}, the account the primary logs in to.");
        }
        let how = if cfg!(target_os = "macos") {
            "switch on System Settings > General > Sharing > Remote Login"
        } else {
            "start OpenSSH Server (sshd)"
        };
        format!(
            "The primary finishes a pairing over SSH, and no SSH server with an Ed25519 host key answers on this machine: {how}, then try again."
        )
    }

    fn key(&self) -> Option<(String, PathBuf)> {
        let private = node_pairing::key_path(&self.home);
        Some((node_pairing::ensure_key(&private)?, private))
    }

    fn account(&self) -> String {
        self.account.clone()
    }

    fn overlay_name(&self) -> Option<String> {
        let dirs = ragon_remote_node::paths::RemoteDirs::here()?;
        recorded_overlay_name(&dirs.record(), &self.node_id()?)
            .unwrap_or_else(|why| {
                eprintln!("The request goes without this node's name on the overlay: {why}.");
                None
            })
    }

    fn key_tag(&self, key: &str) -> Result<String, String> {
        node_pairing::key_tag(key)
    }

    fn stage(&self, key: &str) -> Result<(), String> {
        node_pairing::stage(&node_pairing::authorized_keys_path(&self.home), key)
    }

    fn promote(&self, key: &str) -> Result<(), String> {
        let files = self.files();
        node_pairing::promote(&node_pairing::authorized_keys_path(&self.home), key, || files.and_then(|files| files.follows()))?;
        self.joined.set(true);
        Ok(())
    }

    fn holds(&self, key: &str) -> Result<bool, String> {
        node_pairing::holds(&node_pairing::authorized_keys_path(&self.home), key)
    }

    fn lets_in(&self, primary: &str) -> Result<bool, String> {
        node_pairing::lets_in(&node_pairing::authorized_keys_path(&self.home), primary)
    }

    fn unstage(&self, tag: &str) {
        // A line that stays answers for this node's id and nothing else.
        let _ = node_pairing::unauthorize(&node_pairing::authorized_keys_path(&self.home), tag);
    }

    /// From here on Ctrl-C withdraws the request instead of ending the program under it. Before,
    /// at the questions, it ends the program as everywhere else.
    fn catch_interrupts(&self) {
        let stop = self.stop.clone();
        std::thread::spawn(move || {
            let Ok(runtime) = tokio::runtime::Builder::new_current_thread().enable_all().build() else { return };
            while runtime.block_on(tokio::signal::ctrl_c()).is_ok() {
                stop.store(true, Ordering::SeqCst);
            }
        });
    }
}

/// The primaries with accounts among the machines that answered, without this one.
fn offered(adverts: &[Advert], own: Option<&str>) -> Vec<Primary> {
    adverts
        .iter()
        .filter(|advert| advert.auth_primary && is_node_id(&advert.node.node) && own != Some(advert.node.node.as_str()))
        .map(|advert| Primary {
            title: crate::node::title(advert),
            address: advert.node.address.clone(),
            port: advert.node.model_port,
            node: advert.node.node.clone(),
        })
        .collect()
}

/// The type and body of the key in an `ssh-keyscan` answer.
fn scanned_key(scan: &str) -> Option<String> {
    scan.lines().find_map(|line| {
        let words: Vec<&str> = line.split_whitespace().collect();
        (words.len() >= 3 && words[1] == "ssh-ed25519").then(|| format!("{} {}", words[1], words[2]))
    })
}

/// [`held_overlay_name`] of the record at `path`; Err when the file is there and cannot be used.
fn recorded_overlay_name(path: &Path, node_id: &str) -> Result<Option<String>, String> {
    use ragon_remote_node::record_fault;
    Ok(record_fault::object(path)?.and_then(|value| held_overlay_name(&value, node_id)))
}

/// This node's own name on the overlay, when its management confirmed it (`held_overlay_name` in
/// dreamference/remote/remote_settings.py).
fn held_overlay_name(record: &Value, node_id: &str) -> Option<String> {
    if record.get("node_peer") != Some(&Value::Bool(true)) {
        return None;
    }
    let name = record.get("overlay_name")?.as_str()?.trim_end_matches('.').to_ascii_lowercase();
    let own = ragon_remote_node::control_plane::overlay_name(node_id).to_ascii_lowercase();
    (name == own).then_some(name)
}

#[cfg(test)]
#[path = "pairing_commands_tests.rs"]
mod pairing_commands_tests;

#[cfg(test)]
mod tests {
    use super::*;

    fn advert(node: &str, auth_primary: bool) -> Advert {
        let node = crate::node::Node { node: node.into(), name: "lab".into(), address: "192.0.2.7".into(), model_port: 8080, ..Default::default() };
        Advert { node, auth_primary, ..Default::default() }
    }

    /// The files of a node in `home`, never those of a node that is installed on this machine (#1748).
    fn own_files(home: &Path) -> OnceCell<NodeFiles> {
        OnceCell::from(NodeFiles::Own(home.into(), None))
    }

    fn never_here() -> Result<NodeFiles, String> {
        panic!("a test asked for the node that is installed on this machine")
    }

    #[test]
    fn the_files_of_the_node_are_looked_up_once() {
        let home = tempfile::tempdir().unwrap();
        let machine = Machine {
            home: home.path().into(),
            account: "someone".into(),
            node_id: None,
            terminal: true,
            browse: Vec::new,
            switched_on: true,
            only_looks: false,
            found: Cell::new(false),
            files: own_files(home.path()),
            look_up: never_here,
            joined: Cell::new(false),
            stop: Arc::new(AtomicBool::new(false)),
        };
        assert!(matches!(machine.files(), Ok(NodeFiles::Own(found, None)) if found == home.path()));
    }

    /// Tracker #385: asked again after the last question, so each look reads the person's file anew. The
    /// job account of a Windows node has no such file, and the installer has read it there.
    #[test]
    fn the_switch_is_read_at_every_look_unless_the_installer_read_it() {
        let home = tempfile::tempdir().unwrap();
        let machine = |switched_on: bool| Machine {
            home: home.path().into(),
            account: "someone".into(),
            node_id: None,
            terminal: true,
            browse: Vec::new,
            switched_on,
            only_looks: false,
            found: Cell::new(false),
            files: own_files(home.path()),
            look_up: never_here,
            joined: Cell::new(false),
            stop: Arc::new(AtomicBool::new(false)),
        };
        let config = ragon_airgapped::user_config_file().unwrap();
        std::fs::create_dir_all(config.parent().unwrap()).unwrap();
        let (person, installer) = (machine(false), machine(true));
        for on in [true, false, true] {
            std::fs::write(&config, format!("[features]\nnode_pairing_v2 = {on}\n")).unwrap();
            assert_eq!((person.enabled(), installer.enabled()), (on, true));
        }
    }

    #[test]
    fn a_verified_successor_replaces_the_pin() {
        let home = tempfile::tempdir().unwrap();
        let machine = Machine {
            home: home.path().into(),
            account: "someone".into(),
            node_id: None,
            terminal: true,
            browse: Vec::new,
            switched_on: true,
            only_looks: false,
            found: Cell::new(false),
            files: own_files(home.path()),
            look_up: never_here,
            joined: Cell::new(false),
            stop: Arc::new(AtomicBool::new(false)),
        };
        let vectors: serde_json::Value = serde_json::from_str(include_str!("../vectors/pairing-authorities.json")).unwrap();
        let certificate = |name: &str| vectors["certificates"][name].as_str().unwrap().to_string();
        let id = "22222222-2222-4222-8222-222222222222";
        let pin = crate::auth::pin::path(&ragon_airgapped::codex_home().unwrap(), id);
        std::fs::create_dir_all(pin.parent().unwrap()).unwrap();
        std::fs::write(&pin, certificate("old")).unwrap();
        machine.refresh_ca(id, certificate("renewed").as_bytes()).unwrap();
        assert_eq!(std::fs::read_to_string(&pin).unwrap(), certificate("renewed"));
        assert!(machine.refresh_ca(id, certificate("other-key").as_bytes()).is_err());
        assert_eq!(std::fs::read_to_string(&pin).unwrap(), certificate("renewed"));
    }

    #[test]
    fn only_other_primaries_with_accounts_are_offered() {
        let adverts = [advert("primary-a", true), advert("member-b", false), advert("this-node", true), advert("no id", true)];
        let primary = Primary { title: "lab".into(), address: "192.0.2.7".into(), port: 8080, node: "primary-a".into() };
        assert_eq!(offered(&adverts, Some("this-node")), [primary]);
    }

    #[test]
    fn the_switch_is_the_persons_or_the_installers_word() {
        let parse = |flags: &[&str]| Options::parse(&flags.iter().map(|flag| flag.to_string()).collect::<Vec<_>>());
        assert_eq!(parse(&[]), Some(Options::default()));
        assert_eq!(parse(&["--installer", "--switched-on"]), Some(Options { installer: true, switched_on: true, join: false }));
        assert_eq!(parse(&["--join", "--switched-on"]), Some(Options { installer: false, switched_on: true, join: true }));
        assert_eq!(parse(&["--yes"]), None);
        assert_eq!(run(&["--yes".to_string()]), None, "an unknown word is Usage");
    }

    /// Tracker #1559: a pairing that an installer started named a command that printed the usage.
    #[test]
    fn the_command_that_a_pairing_names_needs_no_switch() {
        let words: Vec<String> = ragon_remote_node::pairing_request::COMMAND.split(' ').map(String::from).collect();
        assert_eq!(words[..3], ["ragon", "node", "request"]);
        assert!(Options::parse(&words[3..]).is_some_and(|options| options.switched_on && !options.join));
    }

    #[test]
    fn on_windows_the_job_account_asks_and_no_other() {
        assert_eq!(other_account(true, "ragonjob"), None);
        assert!(other_account(true, "someone").unwrap().contains("runas /user:RagonJob"));
        assert_eq!(other_account(false, "someone"), None);
        assert!(refusal(Options::default(), true, "someone").is_some());
        assert_eq!(refusal(Options { join: true, ..Options::default() }, true, "someone"), None, "the installer's look");
    }

    /// tracker #1408, #1412: the Windows installer looks for a primary as the person it runs for, who
    /// needs no SSH server and no password of the job account to make this the first machine.
    #[test]
    fn another_account_only_looks_for_a_primary() {
        let home = tempfile::tempdir().unwrap();
        let look = |browse: fn() -> Vec<Advert>, answer: &str| {
            let machine = Machine {
                home: home.path().into(),
                account: "someone".into(),
                node_id: Some("this-node".into()),
                terminal: true,
                browse,
                switched_on: true,
                only_looks: true,
                found: Cell::new(false),
                files: own_files(home.path()),
                look_up: never_here,
                joined: Cell::new(false),
                stop: Arc::new(AtomicBool::new(false)),
            };
            let mut said = Vec::new();
            let options = Options { join: true, switched_on: true, installer: false };
            let code = machine.ask(options, &mut answer.as_bytes(), &mut said);
            (code, String::from_utf8(said).unwrap())
        };
        let none: fn() -> Vec<Advert> = || vec![advert("this-node", true), advert("member-b", false)];
        for (answer, code) in [("\n", 4), ("y\n", 4), ("n\n", 1), ("", 130)] {
            let (got, said) = look(none, answer);
            assert!(got == code && said.contains("Make this the first machine instead?"), "{answer:?}: {got} {said}");
        }
        let (code, said) = look(|| vec![advert("primary-a", true)], "");
        assert_eq!((code, said.as_str()), (0, "The request itself is made as RagonJob, the account the primary logs in to.\n"));
        assert_eq!(std::fs::read_dir(home.path()).unwrap().count(), 0, "a look leaves nothing behind");
    }

    /// tracker #1455: `ragon node request --join` on a Mac installed with --no-advertise.
    #[test]
    fn a_node_without_an_id_looks_and_can_be_the_first_machine() {
        let home = tempfile::tempdir().unwrap();
        let ask = |join: bool, answer: &str| {
            let machine = Machine {
                home: home.path().into(),
                account: "someone".into(),
                node_id: None,
                terminal: true,
                browse: Vec::new,
                switched_on: true,
                only_looks: false,
                found: Cell::new(false),
                files: own_files(home.path()),
                look_up: never_here,
                joined: Cell::new(false),
                stop: Arc::new(AtomicBool::new(false)),
            };
            let options = Options { join, switched_on: true, installer: false };
            machine.ask(options, &mut answer.as_bytes(), &mut Vec::new())
        };
        assert_eq!([ask(true, "\n"), ask(true, "n\n"), ask(false, "\n")], [4, 1, 1]);
        assert_eq!(std::fs::read_dir(home.path()).unwrap().count(), 0, "and gets no id by it");
    }

    #[test]
    fn the_host_key_is_the_running_servers() {
        let scan = "# 127.0.0.1:22 SSH-2.0-OpenSSH_10.2\n127.0.0.1 ssh-ed25519 AAAAhost\n";
        assert_eq!(scanned_key(scan).as_deref(), Some("ssh-ed25519 AAAAhost"));
        assert_eq!(scanned_key("127.0.0.1 ssh-rsa AAAAhost\n"), None);
        assert_eq!(scanned_key(""), None);
    }

    #[test]
    fn only_a_confirmed_overlay_name_of_this_node_is_sent() {
        let own = ragon_remote_node::control_plane::overlay_name("node-b");
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("remote.json");
        let read = |text: &str, node_id| {
            std::fs::write(&path, text).unwrap();
            recorded_overlay_name(&path, node_id)
        };
        let record = |peer: &str, name: &str| format!(r#"{{"node_peer":{peer},"overlay_name":"{name}"}}"#);
        assert_eq!(read(&record("true", &format!("{own}.")), "node-b").unwrap(), Some(own.clone()));
        assert_eq!(read(&record("false", &own), "node-b").unwrap(), None);
        assert_eq!(read(&record(r#""yes""#, &own), "node-b").unwrap(), None);
        assert_eq!(read(&record("true", &own), "node-c").unwrap(), None);
        for n in include_str!("../remote-node/tests/fixtures/extension-numbers.txt").lines() {
            let text = format!(r#"{{"node_peer":true,"overlay_name":"{own}","future":{n}}}"#);
            assert_eq!(read(&text, "node-b").unwrap().as_deref(), Some(own.as_str()), "{n}");
        }
        assert!(read("", "node-b").is_err());
    }

    #[test]
    fn a_record_that_cannot_be_used_is_said_and_not_taken_for_a_node_without_a_name() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("remote.json");
        assert_eq!(recorded_overlay_name(&path, "node-b"), Ok(None));
        let own = ragon_remote_node::control_plane::overlay_name("node-b");
        let good = format!(r#"{{"node_peer":true,"overlay_name":"{own}"}}"#);
        std::fs::write(&path, &good).unwrap();
        assert_eq!(recorded_overlay_name(&path, "node-b"), Ok(Some(own)));
        let nan = good.replace('}', r#","x":NaN}"#);
        for bytes in [good[..20].as_bytes(), b"", b"[]", &[0xff, 0xfe], nan.as_bytes()] {
            std::fs::write(&path, bytes).unwrap();
            let why = recorded_overlay_name(&path, "node-b").unwrap_err();
            assert!(why.contains(&path.display().to_string()), "{why}");
        }
    }
}
