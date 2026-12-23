//! `ragon update --rollback` (specs/DREAMFERENCE_RAGON_UPDATE_ROLLBACK.md, trackers #216 and #217), and
//! what `ragon update` asks before it changes a file.
//!
//! On a Mac and on Windows both read the record of `ragon-rs/update-rollback`. Only
//! `ragon update --set-up-rollback` creates one, when the switch is on and a person at a terminal agrees.
//! This version still refuses it before that question, because it lacks
//! [`ragon_update_rollback::machine::MISSING`]. Without a record a
//! rollback is refused with one line and an update works as before. If a record is there, an
//! update stops, and `--rollback` says why the record allows none. Where the record allows one, this
//! version still refuses, before the first service is held: it cannot read the live stores or tell
//! whether every service starts through its guarded entry (§6 and §7 of the spec). On Linux nothing reads
//! a record yet (#216).

use anyhow::Context;
use ragon_update_rollback::machine::{Machine, Place};
use ragon_update_rollback::{Adopt, Engine, Folders, Installed, Launch, Layout, NOT_SET_UP, OFF, cli};
use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};

const USAGE: &str = "usage: ragon update --rollback [--yes | --check [--json]]";
const SET_UP: &str = "--set-up-rollback";
const SET_UP_USAGE: &str = "usage: ragon update --set-up-rollback";

/// One installation: its folders, what the set-up writes down for `ragon-rescue`, and its layout.
struct Here {
    folders: Folders,
    place: Place,
    layout: Layout,
}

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
    // Read as `ragon-rescue` reads it, so that both always see the same switch.
    let on = Place::new(Installed::default(), ragon_airgapped::user_config_file()).enabled();
    Some(if has(SET_UP) {
        set_up(args, on, here(), crate::update::RAGON_VERSION, &mut io)
    } else {
        rollback(args, on, here(), &mut io)
    })
}

/// `ragon update --set-up-rollback`: the one command that creates a record.
fn set_up(
    args: &[String],
    enabled: bool,
    here: anyhow::Result<Option<Here>>,
    version: Option<&str>,
    io: &mut cli::Io,
) -> i32 {
    if args != [SET_UP] {
        let _ = writeln!(io.out, "{SET_UP_USAGE}");
        return 2;
    }
    let refused = match (here, version) {
        _ if !enabled => OFF.to_string(),
        (Err(why), _) => format!("{why:#}. Nothing was changed."),
        (Ok(None), _) => "Update rollback can be set up only on a Mac and on Windows. Nothing was changed.".into(),
        (_, None) => "This ragon was built from source, and only a release can be kept. Nothing was changed.".into(),
        (Ok(Some(here)), Some(version)) => {
            let adopt = Adopt {
                id: version,
                version,
                launch: Launch::default(),
                stores: BTreeMap::new(),
                asked_by: "ragon update --set-up-rollback",
            };
            let host = &mut Machine::new(&here.folders, &here.place);
            return ragon_update_rollback::set_up(&mut Engine { layout: &here.layout, host, enabled }, &adopt, io);
        }
    };
    let _ = writeln!(io.out, "{refused}");
    1
}

fn rollback(args: &[String], enabled: bool, here: anyhow::Result<Option<Here>>, io: &mut cli::Io) -> i32 {
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let mut rest: Vec<&str> = args.iter().copied().filter(|arg| *arg != "--rollback").collect();
    rest.sort_unstable();
    // `ragon-rescue` takes more than this, for the watchdog and for recovery.
    if !matches!(rest[..], [] | ["--yes"] | ["--check"] | ["--check", "--json"]) {
        let _ = writeln!(io.out, "{USAGE}");
        return 2;
    }
    let refused = match here {
        // Off is off, whatever else is wrong.
        _ if !enabled => OFF.to_string(),
        Ok(Some(here)) => {
            let host = &mut Machine::new(&here.folders, &here.place);
            let mut engine = Engine { layout: &here.layout, host, enabled };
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
    Ok(here()?.map(|here| here.layout))
}

/// Why `ragon uninstall` stops: where rollback is set up, the old files are closed and the services start
/// from other folders, so a removal would end halfway. No command undoes a finished set-up yet (#219).
pub fn blocks_uninstall() -> Option<String> {
    // Without the folder there is no record, and nothing else is looked at.
    if !Folders::here().is_ok_and(|folders| folders.state.exists()) {
        return None;
    }
    match layout() {
        Ok(layout) => layout.and_then(|layout| set_up_there(&layout)),
        Err(why) => Some(format!("{why:#}")),
    }
}

fn set_up_there(layout: &Layout) -> Option<String> {
    // Also a record that cannot be read: the files are closed all the same.
    layout.record().symlink_metadata().is_ok().then(|| {
        "update rollback is set up on this machine, and this version cannot undo that yet; nothing was removed".into()
    })
}

fn here() -> anyhow::Result<Option<Here>> {
    if !(cfg!(target_os = "macos") || cfg!(windows)) {
        return Ok(None);
    }
    let exe = std::env::current_exe()?.canonicalize()?;
    let client = exe.parent().context("the running ragon has no folder")?;
    let folders = Folders::here().map_err(anyhow::Error::msg)?;
    if exe.starts_with(&folders.generations) {
        let place = Place::of_generation(&folders, &exe).map_err(anyhow::Error::msg)?;
        return Ok(place.map(|place| {
            let layout = place.layout(&folders);
            Here { folders, place, layout }
        }));
    }
    let node = if cfg!(windows) {
        crate::node_update::installed().map(|node| node.root)
    } else {
        crate::mac_node_update::installed().map(|node| node.prefix)
    };
    let place = Place::new(installed(client, node)?, ragon_airgapped::user_config_file());
    let layout = place.layout(&folders);
    Ok(Some(Here { folders, place, layout }))
}

/// The first thing `ragon` does on a Mac and on Windows: where rollback is set up, the programs at the
/// old paths are not the installed version. This starts the installed one in its place, or nothing.
pub fn hand_over_at_start() {
    let set_up = Folders::here().is_ok_and(|folders| folders.state.exists());
    let Ok(Some(here)) = (if set_up { here() } else { Ok(None) }) else {
        return;
    };
    let own = std::env::current_exe().and_then(|exe| exe.canonicalize());
    let Ok(own) = own else { return };
    let why = match ragon_update_rollback::hand_over(&here.layout, &own) {
        Ok(None) => return,
        Ok(Some(program)) => format!("{}: {}", program.display(), become_program(&program)),
        Err(why) => why,
    };
    eprintln!("❌ ragon was not started: {why}. `ragon-rescue --status` says more.");
    std::process::exit(1);
}

/// Returns only if `program` could not be started.
fn become_program(program: &Path) -> io::Error {
    let mut command = std::process::Command::new(program);
    command.args(std::env::args_os().skip(1));
    #[cfg(unix)]
    {
        std::os::unix::process::CommandExt::exec(&mut command)
    }
    #[cfg(not(unix))]
    match command.status() {
        Ok(status) => std::process::exit(status.code().unwrap_or(1)),
        Err(error) => error,
    }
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

#[cfg(test)]
mod tests {
    use super::*;
    use ragon_update_rollback::machine::{MISSING, NOT_YET};
    use ragon_update_rollback::{FORMAT, Generation, Record, State, atomic_write, build};

    const N: &str = "0.9.12";
    const N1: &str = "0.9.13";

    /// The exit code and what was printed.
    fn asked(args: &[&str], enabled: bool, here: Option<Here>) -> (i32, String) {
        let args: Vec<String> = args.iter().map(ToString::to_string).collect();
        let mut out = Vec::new();
        let mut io = cli::Io { input: &mut io::empty(), out: &mut out, terminal: false };
        let code = rollback(&args, enabled, Ok(here), &mut io);
        (code, String::from_utf8(out).unwrap())
    }

    /// A test install: a Mac client without a node, whose user is 501.
    fn test_install(root: &Path) -> Here {
        let client = root.join("client/bin");
        std::fs::create_dir_all(&client).unwrap();
        std::fs::write(client.join("ragon"), N1).unwrap();
        let folders = Folders { generations: root.join("generations"), state: root.join("state") };
        let installed = Installed { client: Some(client), user: Some("501".into()), ..Installed::default() };
        let layout = Layout { reserve_bytes: 0, ..Layout::mac(&folders, &installed) };
        Here { folders, place: Place::new(installed, None), layout }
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
    fn a_plain_update_is_not_a_rollback() {
        assert_eq!(run(&[]), None);
        assert_eq!(run(&["--check".to_string()]), None);
    }

    #[test]
    fn a_machine_that_was_never_set_up_refuses_with_one_line() {
        let root = tempfile::tempdir().unwrap();
        test_install(root.path());
        let nowhere = || None;
        let mac_or_windows = || Some(test_install(root.path()));
        let before = files(root.path());
        for here in [&nowhere as &dyn Fn() -> Option<Here>, &mac_or_windows] {
            for (enabled, line) in [(false, OFF), (true, NOT_SET_UP)] {
                for args in [vec!["--rollback"], vec!["--rollback", "--yes"], vec!["--check", "--rollback"]] {
                    assert_eq!(asked(&args, enabled, here()), (1, format!("{line}\n")), "{args:?}");
                }
                let (code, out) = asked(&["--rollback", "--check", "--json"], enabled, here());
                let answer: serde_json::Value = serde_json::from_str(&out).unwrap();
                assert_eq!((code, answer), (1, serde_json::json!({ "possible": false, "reason": line })));
            }
        }
        assert_eq!(files(root.path()), before);
    }

    fn asked_to_set_up(args: &[&str], enabled: bool, here: Option<Here>, version: Option<&str>) -> (i32, String) {
        let args: Vec<String> = args.iter().map(ToString::to_string).collect();
        let mut out = Vec::new();
        let mut io = cli::Io { input: &mut io::Cursor::new("yes\n"), out: &mut out, terminal: true };
        let code = set_up(&args, enabled, Ok(here), version, &mut io);
        (code, String::from_utf8(out).unwrap())
    }

    #[test]
    fn the_set_up_is_refused_before_its_question_and_leaves_no_record() {
        let root = tempfile::tempdir().unwrap();
        let here = || Some(test_install(root.path()));
        let layout = test_install(root.path()).layout;
        let before = files(root.path());
        for (enabled, here, version, words) in [
            (false, here(), Some(N), OFF),
            (true, None, Some(N), "only on a Mac and on Windows"),
            (true, here(), None, "built from source"),
            (true, here(), Some(N), MISSING),
        ] {
            let (code, out) = asked_to_set_up(&[SET_UP], enabled, here, version);
            assert_eq!((code, out.lines().count()), (1, 1), "{out}");
            assert!(out.contains(words), "{out}");
        }
        assert_eq!(files(root.path()), before);
        assert!(!layout.state.exists() && !layout.generations.exists());
    }

    #[test]
    fn uninstall_stops_only_where_rollback_is_set_up() {
        let root = tempfile::tempdir().unwrap();
        let layout = test_install(root.path()).layout;
        assert_eq!(set_up_there(&layout), None);
        std::fs::create_dir_all(&layout.state).unwrap();
        assert_eq!(set_up_there(&layout), None);
        std::fs::write(layout.record(), "torn").unwrap();
        assert!(set_up_there(&layout).unwrap().contains("nothing was removed"));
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
            keep_both(&test_install(root.path()).layout, state);
            let before = files(root.path());
            for args in [["--rollback", "--check"], ["--rollback", "--yes"]] {
                let (code, out) = asked(&args, true, Some(test_install(root.path())));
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
        let here = test_install(root.path());
        keep_both(&here.layout, State::Stable);
        let kept = here.layout.generation(N).join("client/ragon");
        std::fs::write(&kept, "changed").unwrap();
        let (code, out) = asked(&["--rollback", "--check"], true, Some(here));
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
