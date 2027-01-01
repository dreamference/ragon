//! `ragon-rescue` on a test install: `rescue_fixture <root> <arguments>`. Never part of a release.

#[path = "../tests/support/mod.rs"]
mod support;

use ragon_update_rollback::machine::Place;
use ragon_update_rollback::{
    Engine, FirstCopy, Folders, Installed, Launch, Record, State, atomic_write, build, cli, rescue,
};
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Some(root) = std::env::var_os("RAGON_DESKTOP_RESCUE_FIXTURE") {
        desktop(Path::new(&root), &args);
        return;
    }
    let mut machine = support::Machine::open_at(args[0].as_ref());
    machine.boot();
    let layout = machine.layout.clone();
    let mut engine = Engine {
        layout: &layout,
        host: &mut machine,
        enabled: true,
    };
    let mut io = cli::Io {
        input: &mut std::io::stdin().lock(),
        out: &mut std::io::stdout(),
        terminal: std::io::IsTerminal::is_terminal(&std::io::stdin()),
    };
    let rest: Vec<&str> = args[1..].iter().map(String::as_str).collect();
    std::process::exit(cli::run(&rest, &mut engine, "test", &mut io));
}

// The installed-version tests use the same rescue command parser and record reader as ragon-rescue.
// The fixture supplies a private installation and writes a receipt when started as the kept app.
fn desktop(root: &Path, args: &[String]) {
    let folders = Folders {
        state: root.join("state"),
        generations: root.join("generations"),
    };
    match args {
        [prepare] if prepare == "--prepare-desktop" => prepare_desktop(root, &folders),
        [record, output, rest @ ..] if record == "--record-desktop-args" => {
            let receipt = serde_json::json!([std::env::current_exe().unwrap(), rest]);
            fs::write(output, receipt.to_string()).unwrap();
            std::process::exit(7);
        }
        _ => {
            let mut io = cli::Io {
                input: &mut std::io::stdin().lock(),
                out: &mut std::io::stdout().lock(),
                terminal: false,
            };
            let args: Vec<&str> = args.iter().map(String::as_str).collect();
            // The test owns this whole tree. The installed rescue keeps its production trust checks.
            std::process::exit(rescue::run_in(&folders, |_| Ok(()), &args, &mut io));
        }
    }
}

fn prepare_desktop(root: &Path, folders: &Folders) {
    let own = std::env::current_exe().unwrap();
    let app = root.join("old app");
    let program = match std::env::consts::OS {
        "macos" => "Contents/MacOS/Ragon",
        "windows" => "Ragon.exe",
        _ => "Ragon",
    };
    let old = app.join(program);
    fs::create_dir_all(old.parent().unwrap()).unwrap();
    fs::copy(&own, &old).unwrap();
    let place = Place::new(
        Installed {
            app: Some(app),
            ..Installed::default()
        },
        None,
    );
    let layout = place.layout(folders);
    fs::create_dir_all(&layout.state).unwrap();
    fs::create_dir_all(&layout.generations).unwrap();
    atomic_write(
        &layout.state.join("place.json"),
        &serde_json::to_vec(&place).unwrap(),
    )
    .unwrap();
    let source = root.join("unpacked");
    let active = source.join("app").join(program);
    fs::create_dir_all(active.parent().unwrap()).unwrap();
    fs::copy(own, &active).unwrap();
    let record = Record {
        format: ragon_update_rollback::FORMAT,
        state: State::Stable,
        installed: build(
            &layout,
            support::N1,
            support::N1,
            &source,
            &Launch::default(),
            &BTreeMap::new(),
        )
        .unwrap(),
        previous: None,
        activated: 0,
        since: None,
        operation: None,
        target: None,
        operation_id: String::new(),
        asked_by: "test".into(),
        was_healthy: true,
        returning: false,
        retries: 0,
        result: String::new(),
        leftovers: Vec::new(),
        boot: None,
        tried: None,
        copy: FirstCopy::Sealed,
        prepared: false,
        watchdog: None,
    };
    atomic_write(&layout.record(), &serde_json::to_vec(&record).unwrap()).unwrap();
    println!(
        "{}",
        serde_json::json!([
            old,
            layout.generation(support::N1).join("app").join(program)
        ])
    );
}
