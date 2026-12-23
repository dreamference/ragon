//! `ragon update --rollback` (specs/DREAMFERENCE_RAGON_UPDATE_ROLLBACK.md, trackers #216 and #217), and
//! what `ragon update` asks before it changes a file.
//!
//! On a Mac and on Windows both read the record of `ragon-rs/update-rollback`. Only
//! `ragon update --set-up-rollback` creates one, when the switch is on and a person at a terminal agrees.
//! This version still refuses it before that question, because it lacks [`MISSING`]. Without a record a
//! rollback is refused with one line and an update works as before. If a record is there, an
//! update stops, and `--rollback` says why the record allows none. Where the record allows one, this
//! version still refuses, before the first service is held: it cannot read the live stores or tell
//! whether every service starts through its guarded entry (§6 and §7 of the spec). On Linux nothing reads
//! a record yet (#216).

use anyhow::Context;
use ragon_update_rollback::{Adopt, Engine, Folders, Host, Installed, Launch, Layout, NOT_SET_UP, OFF, cli};
use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};

const USAGE: &str = "usage: ragon update --rollback [--yes | --check [--json]]";
const SET_UP: &str = "--set-up-rollback";
const SET_UP_USAGE: &str = "usage: ragon update --set-up-rollback";
/// What the set-up needs on a real machine and this version does not have (§7 of the spec).
const MISSING: &str = "guarded service entries, the fence for the old programs and the boot job";
const NOT_YET: &str = "This version cannot check yet which services and data a rollback would touch, so it does not go back. Nothing was changed.";

/// Runs `ragon update <args>` and returns its exit code, or `None` when it is neither a rollback nor its
/// set-up.
pub fn run(args: &[String]) -> Option<i32> {
    let has = |flag: &str| args.iter().any(|arg| arg == flag);
    if !has("--rollback") && !has(SET_UP) {
        return None;
    }
    let (mut stdout, mut stderr) = (io::stdout(), io::stderr());
    // An answer to `--check` is what was asked for; everything else talks to a person.
    let out: &mut dyn io::Write = if has("--check") { &mut stdout } else { &mut stderr };
    let mut io = cli::Io {
        input: &mut io::stdin().lock(),
        out,
        terminal: io::IsTerminal::is_terminal(&io::stdin()),
    };
    let on = switched_on(|| std::fs::read_to_string(ragon_airgapped::user_config_file()?).ok());
    Some(if has(SET_UP) {
        set_up(args, on, layout(), crate::update::RAGON_VERSION, &mut ThisMachine, &mut io)
    } else {
        rollback(args, on, layout(), &mut io)
    })
}

/// `ragon update --set-up-rollback`: the one command that creates a record.
fn set_up<H: Host>(
    args: &[String],
    enabled: bool,
    layout: anyhow::Result<Option<Layout>>,
    version: Option<&str>,
    host: &mut H,
    io: &mut cli::Io,
) -> i32 {
    if args != [SET_UP] {
        let _ = writeln!(io.out, "{SET_UP_USAGE}");
        return 2;
    }
    let refused = match (layout, version) {
        _ if !enabled => OFF.to_string(),
        (Err(why), _) => format!("{why:#}. Nothing was changed."),
        (Ok(None), _) => "Update rollback can be set up only on a Mac and on Windows. Nothing was changed.".into(),
        (_, None) => "This ragon was built from source, and only a release can be kept. Nothing was changed.".into(),
        (Ok(Some(layout)), Some(version)) => {
            let adopt = Adopt {
                id: version,
                version,
                launch: Launch::default(),
                stores: BTreeMap::new(),
                asked_by: "ragon update --set-up-rollback",
            };
            return ragon_update_rollback::set_up(&mut Engine { layout: &layout, host, enabled }, &adopt, io);
        }
    };
    let _ = writeln!(io.out, "{refused}");
    1
}

/// Only the user's own configuration counts; missing, malformed or not `true` is off.
fn switched_on(config: impl FnOnce() -> Option<String>) -> bool {
    config()
        .and_then(|text| text.parse::<toml::Table>().ok())
        .and_then(|config| config.get("features")?.get("update_rollback")?.as_bool())
        .unwrap_or(false)
}

fn rollback(args: &[String], enabled: bool, layout: anyhow::Result<Option<Layout>>, io: &mut cli::Io) -> i32 {
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let mut rest: Vec<&str> = args.iter().copied().filter(|arg| *arg != "--rollback").collect();
    rest.sort_unstable();
    // `ragon-rescue` takes more than this, for the watchdog and for recovery.
    if !matches!(rest[..], [] | ["--yes"] | ["--check"] | ["--check", "--json"]) {
        let _ = writeln!(io.out, "{USAGE}");
        return 2;
    }
    let refused = match layout {
        // Off is off, whatever else is wrong.
        _ if !enabled => OFF.to_string(),
        Ok(Some(layout)) => {
            let mut engine = Engine { layout: &layout, host: &mut ThisMachine, enabled };
            return cli::run(&args, &mut engine, "ragon update --rollback", io);
        }
        Ok(None) => NOT_SET_UP.to_string(),
        Err(why) => format!("{why:#}. Nothing was changed."),
    };
    let line = if rest.contains(&"--json") {
        serde_json::json!({ "possible": false, "reason": refused }).to_string()
    } else {
        refused
    };
    let _ = writeln!(io.out, "{line}");
    1
}

/// Where the installation of the running `ragon` keeps its record; `None` where none is read.
pub fn layout() -> anyhow::Result<Option<Layout>> {
    if !(cfg!(target_os = "macos") || cfg!(windows)) {
        return Ok(None);
    }
    let exe = std::env::current_exe()?.canonicalize()?;
    let client = exe.parent().context("the running ragon has no folder")?;
    if cfg!(windows) {
        let folder = |name| std::env::var_os(name).map(PathBuf::from).with_context(|| format!("%{name}% is not set"));
        let folders = Folders::windows(&folder("ProgramFiles")?, &folder("ProgramData")?);
        let node = crate::node_update::installed().map(|node| node.root);
        return Ok(Some(Layout::windows(&folders, &installed(client, node)?)));
    }
    let node = crate::mac_node_update::installed().map(|node| node.prefix);
    Ok(Some(Layout::mac(&Folders::mac(), &installed(client, node)?)))
}

fn installed(client: &Path, node: Option<PathBuf>) -> anyhow::Result<Installed> {
    Ok(Installed {
        client: Some(client.into()),
        app: crate::update::recorded_app(client),
        user: Some(owner(client)?),
        node,
    })
}

/// Whose client this is: on a Mac the owner of its folder, also under `sudo`.
#[cfg(unix)]
fn owner(client: &Path) -> anyhow::Result<String> {
    use std::os::unix::fs::MetadataExt;
    Ok(std::fs::metadata(client).with_context(|| client.display().to_string())?.uid().to_string())
}

/// Windows installs a client below the profile of the user who runs it.
#[cfg(windows)]
fn owner(_client: &Path) -> anyhow::Result<String> {
    ragon_supervisor::windows_service::current_user_sid().context("could not tell which user this is")
}

/// This machine, as far as this version knows it. The engine asks for [`Host::stores`] and
/// [`Host::guards`] before every rollback. Both refuse, so nothing that would change the machine is
/// reached.
struct ThisMachine;

fn unknown<T>() -> Result<T, String> {
    Err(NOT_YET.into())
}

impl Host for ThisMachine {
    fn free_space(&self, path: &Path) -> io::Result<(String, u64)> {
        let free = ragon_web_server::chat_repos::statvfs_free_bytes(path).map_err(io::Error::other)?;
        Ok((path.display().to_string(), free))
    }
    fn services(&self) -> Vec<String> {
        Vec::new()
    }
    fn model_loads(&self, _launch: &Launch) -> bool {
        true
    }
    fn needs_administrator(&self) -> bool {
        true
    }
    fn guards(&self) -> Result<(), String> {
        unknown()
    }
    /// Refuses as long as one part is missing, so no record is written that could not be undone.
    fn can_set_up(&self) -> Result<(), String> {
        Err(format!("This version cannot set update rollback up yet: it lacks {MISSING}. Nothing was changed."))
    }
    fn guard_starts(&mut self, _on: bool) -> Result<(), String> {
        unknown()
    }
    fn fence(&mut self, _layout: &Layout, _on: bool) -> Result<(), String> {
        unknown()
    }
    fn fenced(&self, _layout: &Layout) -> Result<(), String> {
        unknown()
    }
    fn now(&self) -> Option<u64> {
        None
    }
    fn boot(&self) -> Result<String, String> {
        unknown()
    }
    /// Not looked up: `false` would name an image as missing. The refusal comes from `stores`.
    fn image_present(&self, _id: &str) -> bool {
        true
    }
    fn stores(&self) -> Result<BTreeMap<String, String>, String> {
        unknown()
    }
    fn hold(&mut self) -> Result<(), String> {
        unknown()
    }
    fn stop(&mut self) -> Result<(), String> {
        unknown()
    }
    fn start(&mut self, _folder: &Path, _launch: &Launch) -> Result<(), String> {
        unknown()
    }
    fn healthy(&mut self) -> bool {
        false
    }
    fn open(&mut self) {}
    fn alert(&mut self, message: &str) {
        eprintln!("⚠️  {message}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ragon_update_rollback::{FORMAT, Generation, Record, State, atomic_write, build};

    const N: &str = "0.9.12";
    const N1: &str = "0.9.13";

    /// The exit code and what was printed.
    fn asked(args: &[&str], enabled: bool, layout: Option<Layout>) -> (i32, String) {
        let args: Vec<String> = args.iter().map(ToString::to_string).collect();
        let mut out = Vec::new();
        let mut io = cli::Io { input: &mut io::empty(), out: &mut out, terminal: false };
        let code = rollback(&args, enabled, Ok(layout), &mut io);
        (code, String::from_utf8(out).unwrap())
    }

    /// The layout of a test install: a Mac client without a node, whose user is 501.
    fn test_layout(root: &Path) -> Layout {
        let client = root.join("client/bin");
        std::fs::create_dir_all(&client).unwrap();
        std::fs::write(client.join("ragon"), N1).unwrap();
        let folders = Folders { generations: root.join("generations"), state: root.join("state") };
        let installed = Installed { client: Some(client), user: Some("501".into()), ..Installed::default() };
        Layout { reserve_bytes: 0, ..Layout::mac(&folders, &installed) }
    }

    /// The record of a machine that keeps both versions, as an update leaves it.
    fn keep_both(layout: &Layout, state: State) {
        std::fs::create_dir_all(&layout.state).unwrap();
        std::fs::create_dir_all(&layout.generations).unwrap();
        let generation = |version: &str| -> Generation {
            let source = layout.state.join("unpacked").join(version);
            std::fs::create_dir_all(source.join("client")).unwrap();
            std::fs::write(source.join("client/ragon"), version).unwrap();
            build(layout, version, version, &source, &Launch::default(), &BTreeMap::new()).unwrap()
        };
        let record = Record {
            format: FORMAT,
            state,
            installed: generation(N1),
            previous: Some(generation(N)),
            activated: 0,
            operation: None,
            target: None,
            operation_id: String::new(),
            asked_by: "test".into(),
            was_healthy: true,
            returning: false,
            retries: 0,
            result: "broken".into(),
            leftovers: Vec::new(),
            boot: None,
            watchdog: None,
        };
        atomic_write(&layout.record(), &serde_json::to_vec(&record).unwrap()).unwrap();
    }

    fn files(folder: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
        let mut found = BTreeMap::new();
        for entry in std::fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                found.extend(files(&path));
            } else {
                found.insert(path.clone(), std::fs::read(&path).unwrap());
            }
        }
        found
    }

    #[test]
    fn only_a_true_switch_in_the_users_configuration_counts() {
        for config in [
            None,
            Some(""),
            Some("[features]\nupdate_rollback = false\n"),
            Some("[features]\nupdate_rollback = \"true\"\n"),
            Some("features = 1\n"),
            Some("[features\nupdate_rollback = true\n"),
        ] {
            assert!(!switched_on(|| config.map(str::to_owned)), "{config:?}");
        }
        assert!(switched_on(|| Some("[features]\nupdate_rollback = true\n".into())));
    }

    #[test]
    fn a_plain_update_is_not_a_rollback() {
        assert_eq!(run(&[]), None);
        assert_eq!(run(&["--check".to_string()]), None);
    }

    #[test]
    fn a_machine_that_was_never_set_up_refuses_with_one_line() {
        let root = tempfile::tempdir().unwrap();
        let mac_or_windows = test_layout(root.path());
        let before = files(root.path());
        for layout in [None, Some(mac_or_windows)] {
            for (enabled, line) in [(false, OFF), (true, NOT_SET_UP)] {
                for args in [vec!["--rollback"], vec!["--rollback", "--yes"], vec!["--check", "--rollback"]] {
                    assert_eq!(asked(&args, enabled, layout.clone()), (1, format!("{line}\n")), "{args:?}");
                }
                let (code, out) = asked(&["--rollback", "--check", "--json"], enabled, layout.clone());
                let answer: serde_json::Value = serde_json::from_str(&out).unwrap();
                assert_eq!((code, answer), (1, serde_json::json!({ "possible": false, "reason": line })));
            }
        }
        assert_eq!(files(root.path()), before);
    }

    fn asked_to_set_up(args: &[&str], enabled: bool, layout: Option<Layout>, version: Option<&str>) -> (i32, String) {
        let args: Vec<String> = args.iter().map(ToString::to_string).collect();
        let mut out = Vec::new();
        let mut io = cli::Io { input: &mut io::Cursor::new("yes\n"), out: &mut out, terminal: true };
        let code = set_up(&args, enabled, Ok(layout), version, &mut ThisMachine, &mut io);
        (code, String::from_utf8(out).unwrap())
    }

    #[test]
    fn the_set_up_is_refused_before_its_question_and_leaves_no_record() {
        let root = tempfile::tempdir().unwrap();
        let layout = test_layout(root.path());
        let before = files(root.path());
        for (enabled, layout, version, words) in [
            (false, Some(layout.clone()), Some(N), OFF),
            (true, None, Some(N), "only on a Mac and on Windows"),
            (true, Some(layout.clone()), None, "built from source"),
            (true, Some(layout.clone()), Some(N), MISSING),
        ] {
            let (code, out) = asked_to_set_up(&[SET_UP], enabled, layout, version);
            assert_eq!((code, out.lines().count()), (1, 1), "{out}");
            assert!(out.contains(words), "{out}");
        }
        assert_eq!(files(root.path()), before);
        assert!(!layout.state.exists() && !layout.generations.exists());
    }

    #[test]
    fn the_set_up_takes_no_answer_beforehand() {
        for args in [vec![SET_UP, "--yes"], vec![SET_UP, "--rollback"], vec![SET_UP, SET_UP]] {
            assert_eq!(asked_to_set_up(&args, true, None, Some(N)), (2, format!("{SET_UP_USAGE}\n")), "{args:?}");
        }
    }

    #[test]
    fn what_only_ragon_rescue_takes_is_not_an_argument_here() {
        for args in [
            vec!["--rollback", "--watchdog=13"],
            vec!["--rollback", "--resume"],
            vec!["--rollback", "--json"],
            vec!["--rollback", "--yes", "--check"],
            vec!["--rollback", "extra"],
        ] {
            assert_eq!(asked(&args, true, None), (2, format!("{USAGE}\n")), "{args:?}");
        }
    }

    #[test]
    fn the_answer_comes_from_the_record_and_changes_nothing() {
        for (state, line) in [
            (State::Adopting, "restart this machine"),
            (State::Repair, "needs repair: broken"),
            // Both versions are kept and whole, so only what this version cannot check is in the way.
            (State::Stable, NOT_YET),
        ] {
            let root = tempfile::tempdir().unwrap();
            let layout = test_layout(root.path());
            keep_both(&layout, state);
            let before = files(root.path());
            for args in [["--rollback", "--check"], ["--rollback", "--yes"]] {
                let (code, out) = asked(&args, true, Some(layout.clone()));
                assert_eq!(code, 1);
                assert!(out.contains(line), "{state:?} {args:?}: {out}");
            }
            let mut after = files(root.path());
            after.retain(|path, _| !path.ends_with("update.lock") && !path.ends_with(".install.lock"));
            assert_eq!(after, before, "{state:?}");
        }
    }

    #[test]
    fn a_changed_file_of_the_previous_version_is_named() {
        let root = tempfile::tempdir().unwrap();
        let layout = test_layout(root.path());
        keep_both(&layout, State::Stable);
        let kept = layout.generation(N).join("client/ragon");
        std::fs::write(&kept, "changed").unwrap();
        let (code, out) = asked(&["--rollback", "--check"], true, Some(layout));
        assert_eq!(code, 1);
        assert!(!out.contains(NOT_YET) && out.contains("ragon"), "{out}");
    }

    #[test]
    #[cfg(unix)]
    fn a_client_belongs_to_the_owner_of_its_folder() {
        use std::os::unix::fs::MetadataExt;
        let root = tempfile::tempdir().unwrap();
        let mine = std::fs::metadata(root.path()).unwrap().uid();
        assert_eq!(owner(root.path()).unwrap(), mine.to_string());
    }
}
