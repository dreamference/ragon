//! The programs a delegated task starts by name come from the user's search path, never from the
//! project they run in, also when a batch run hands the name to `nice`. The cases run again in a
//! process of their own, in a project that holds a program of the same name; the stand-ins are copies
//! of this test (no harness), and each says which folder it lies in. `nice` starts what it was given,
//! looked up again as the real one does.

use std::path::{Path, PathBuf};
use std::process::Command;

use ragon_delegate::exec::{RunSpec, Runner, SystemRunner, absolute_program};

#[path = "../../tests/support/own_main.rs"]
mod own_main;

const CASE: &str = "RAGON_PROGRAMS_CASE";

fn main() {
    let own = std::env::current_exe().unwrap();
    let folder = own.parent().unwrap().file_name().unwrap().to_string_lossy().into_owned();
    match own.file_stem().unwrap().to_str().unwrap() {
        "tool" => return println!("started in {folder}"),
        "nice" => {
            println!("nice in {folder}");
            let words: Vec<_> = std::env::args().skip(3).collect();
            let ended = Command::new(&words[0]).args(&words[1..]).status().unwrap();
            std::process::exit(ended.code().unwrap());
        }
        _ => {}
    }
    if let Ok(case) = std::env::var(CASE) {
        println!("named {}", absolute_program("tool").unwrap_or_else(|error| error));
        let mut spec = RunSpec::new(&["tool"], Path::new("."), 30);
        spec.batch = case != "plain";
        if let Some(path) = case.strip_prefix("path=") {
            spec.env = vec![("PATH".into(), path.into())];
        }
        match SystemRunner.run(&spec) {
            Ok(out) => println!("{}", out.output.trim()),
            Err(error) => println!("refused: {error}"),
        }
        return;
    }
    own_main::run(&[
        ("the_projects_own_program_is_not_started", the_projects_own_program_is_not_started),
        ("a_batch_run_does_not_start_the_projects_own_program", a_batch_run_does_not_start_the_projects_own_program),
        ("a_batch_run_looks_on_its_own_search_path", a_batch_run_looks_on_its_own_search_path),
    ]);
}

/// Runs one test with the stand-ins' folder and a way to run a case in its project.
fn with_stand_ins(test: impl FnOnce(&dyn Fn(&str) -> PathBuf, &dyn Fn(&str, &[&Path]) -> String)) {
    let own = std::env::current_exe().unwrap();
    let root = std::env::temp_dir().join(format!("ragon-delegate-programs-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let stand_in = |folder: &str, name: &str| {
        std::fs::create_dir_all(root.join(folder)).unwrap();
        std::fs::copy(&own, root.join(folder).join(format!("{name}{}", std::env::consts::EXE_SUFFIX))).unwrap();
    };
    for folder in ["project", "tools", "other"] {
        stand_in(folder, "tool");
    }
    stand_in("tools", "nice");
    stand_in("only-nice", "nice");
    let run = |case: &str, path: &[&Path]| {
        let out = Command::new(&own)
            .current_dir(root.join("project"))
            .env(CASE, case)
            .env("PATH", std::env::join_paths(path).unwrap())
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout).into_owned() + &String::from_utf8_lossy(&out.stderr)
    };
    test(&|folder| root.join(folder), &run);
    let _ = std::fs::remove_dir_all(&root);
}

fn the_projects_own_program_is_not_started() {
    with_stand_ins(|folder, run| {
        let (here, tools) = (Path::new("."), folder("tools"));
        let (mixed, alone) = (run("plain", &[here, &tools]), run("plain", &[here]));
        assert!(mixed.contains("started in tools"), "{mixed}");
        assert!(mixed.contains(&format!("named {}", tools.display())), "{mixed}");
        assert!(!alone.contains("started in"), "{alone}");
        assert!(alone.contains("refused: ") && alone.contains("tool was not found"), "{alone}");
    });
}

fn a_batch_run_does_not_start_the_projects_own_program() {
    with_stand_ins(|folder, run| {
        let here = Path::new(".");
        let batch = run("batch", &[here, &folder("tools")]);
        let alone = run("batch", &[here, &folder("only-nice")]);
        assert!(batch.contains("nice in tools") && batch.contains("started in tools"), "{batch}");
        assert!(!alone.contains("started in"), "{alone}");
        assert!(alone.contains("refused: ") && alone.contains("tool was not found"), "{alone}");
    });
}

fn a_batch_run_looks_on_its_own_search_path() {
    with_stand_ins(|folder, run| {
        let said = run(&format!("path={}", folder("other").display()), &[Path::new("."), &folder("tools")]);
        assert!(said.contains("started in other"), "the run's own search path counts: {said}");
    });
}
