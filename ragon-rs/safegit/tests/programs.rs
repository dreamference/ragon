//! Which file starts when a program is named without a folder. Each case runs again in a process of
//! its own, in a project folder that holds programs of the names it asks for; the search path names
//! the project by a relative entry first and the real tools' folder after it. The stand-in programs
//! are copies of this one (hence no test harness: a copy has to start as `git -C …`), and each says
//! which folder it lies in, so the same cases run on Linux, macOS and Windows.

use std::path::{Path, PathBuf};
use std::process::Command;

const CASE: &str = "RAGON_PROGRAMS_CASE";
/// The relative names of the project from inside it: none may lead to a program there.
const RELATIVE: [&str; 3] = [".", "", "../project"];

type Case = (&'static str, fn(), fn(&Layout));
const CASES: &[Case] = &[("the_projects_own_git_is_not_started", start_git, the_projects_own_git_is_not_started)];

struct Layout {
    root: PathBuf,
    case: &'static str,
}

impl Layout {
    fn new(case: &'static str) -> Self {
        let root = std::env::temp_dir().join(format!("ragon-programs-{case}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let layout = Self { root, case };
        layout.stand_in("project", "git");
        layout.stand_in("tools", "git");
        layout
    }

    fn stand_in(&self, folder: &str, name: &str) {
        let folder = self.root.join(folder);
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::copy(std::env::current_exe().unwrap(), folder.join(format!("{name}{}", std::env::consts::EXE_SUFFIX))).unwrap();
    }

    /// What the case says when it runs in the project with this search path.
    fn run(&self, path: &[&Path]) -> String {
        let out = Command::new(std::env::current_exe().unwrap())
            .current_dir(self.root.join("project"))
            .env(CASE, self.case)
            .env("PATH", std::env::join_paths(path).unwrap())
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout).into_owned() + &String::from_utf8_lossy(&out.stderr)
    }
}

impl Drop for Layout {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn start_git() {
    match ragon_safegit::output(Path::new("."), &["status"]) {
        Ok(out) => println!("{}", String::from_utf8_lossy(&out.stdout).trim()),
        Err(error) => println!("refused: {error}"),
    }
}

fn the_projects_own_git_is_not_started(layout: &Layout) {
    let tools = layout.root.join("tools");
    for relative in RELATIVE {
        let said = layout.run(&[Path::new(relative), &tools]);
        assert!(said.contains("started in tools"), "PATH entry {relative:?}: {said}");
        let said = layout.run(&[Path::new(relative)]);
        assert!(!said.contains("started in"), "PATH entry {relative:?} alone: {said}");
        assert!(said.contains("refused: git was not found"), "PATH entry {relative:?} alone: {said}");
    }
}

fn main() {
    let own = std::env::current_exe().unwrap();
    if !own.file_stem().unwrap().to_string_lossy().starts_with("programs") {
        println!("started in {}", own.parent().unwrap().file_name().unwrap().to_string_lossy());
        return;
    }
    if let Ok(asked) = std::env::var(CASE) {
        let (_, inside, _) = CASES.iter().find(|(name, ..)| *name == asked).unwrap();
        return inside();
    }
    let mut failed = 0;
    for (name, _, check) in CASES {
        let ended = std::panic::catch_unwind(|| check(&Layout::new(name)));
        println!("test {name} ... {}", if ended.is_ok() { "ok" } else { "FAILED" });
        failed += u32::from(ended.is_err());
    }
    assert_eq!(failed, 0, "{failed} of {} failed", CASES.len());
}
