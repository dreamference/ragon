//! What the tests of the services of Windows share.

use ragon_update_rollback::{Folders, Result};
use std::fs;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// The account of these tests stands for the one of every service.
pub fn whoami() -> String {
    let done = Command::new(system("whoami.exe")).output().unwrap();
    String::from_utf8(done.stdout).unwrap().trim().into()
}

pub fn system(program: &str) -> PathBuf {
    let root = std::env::var_os("SystemRoot").unwrap();
    Path::new(&root).join("System32").join(program)
}

/// As these tests write a path: without the prefix that Windows puts before a resolved one.
pub fn plain(path: &Path) -> PathBuf {
    let path = path.canonicalize().unwrap();
    let text = path.to_str().unwrap();
    text.strip_prefix(r"\\?\").unwrap_or(text).into()
}

/// The line goes to the program as it is, as the service manager does it.
pub fn started_by(line: &str, rescue: &Path, base: &Path) -> Command {
    let guard = format!("\"{}\" ", rescue.display());
    let (program, rest) = match line.strip_prefix(&guard) {
        Some(rest) => (
            example("start_fixture"),
            format!("\"{}\" {rest}", base.display()),
        ),
        None => {
            let (program, rest) = line[1..].split_once('"').unwrap();
            (program.into(), rest.trim_start().into())
        }
    };
    let mut command = Command::new(program);
    command.raw_arg(rest).stdin(Stdio::null());
    command
}

/// What Windows answers for a boot job that is as it was made.
pub fn schtasks(args: &[&str]) -> Result<String> {
    static MADE: Mutex<Option<String>> = Mutex::new(None);
    let mut made = MADE.lock().unwrap();
    match args {
        ["/Create", "/F", "/TN", "Ragon-Rescue", "/XML", file] => {
            // Every test makes the same job but for its folder.
            let bytes = fs::read(file).unwrap();
            let units = bytes
                .chunks_exact(2)
                .map(|pair| u16::from_le_bytes([pair[0], pair[1]]));
            *made = Some(String::from_utf16(&units.collect::<Vec<_>>()).unwrap());
            Ok(String::new())
        }
        ["/Query", "/XML", "/TN", "Ragon-Rescue"] => made.clone().ok_or("no such task".into()),
        ["/Query", "/FO", "CSV", "/NH"] => Ok("\"\\Other\",\"N/A\",\"Ready\"\r\n".into()),
        _ => Err(format!("schtasks {args:?}")),
    }
}

pub fn example(name: &str) -> PathBuf {
    let tests = std::env::current_exe().unwrap();
    tests
        .ancestors()
        .map(|folder| folder.join("examples").join(name).with_extension("exe"))
        .find(|program| program.is_file())
        .expect("build the example first: cargo test runs it, cargo test --test does not")
}

/// The boot job is one for all tests of this file, so those that ask for it take turns.
pub fn alone() -> std::sync::MutexGuard<'static, ()> {
    static TURN: Mutex<()> = Mutex::new(());
    TURN.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

pub fn printed(output: &Output) -> (Option<i32>, String) {
    let text = String::from_utf8_lossy(&output.stdout).trim().into();
    (output.status.code(), text)
}

pub fn powershell(script: &str) -> String {
    let program = system(r"WindowsPowerShell\v1.0\powershell.exe");
    let args = ["-NoProfile", "-NonInteractive", "-Command", script];
    let done = Command::new(program).args(args).output().unwrap();
    assert!(done.status.success(), "{script}: {done:?}");
    String::from_utf8_lossy(&done.stdout).trim().into()
}

/// What a drill made is gone again, however it ends.
pub struct Gone<'a>(pub &'a Folders, pub &'a Path, pub &'a [&'a str]);

impl Drop for Gone<'_> {
    fn drop(&mut self) {
        if std::thread::panicking() {
            let log = "Get-EventLog -LogName Application -Source Ragon -Newest 5 -ErrorAction SilentlyContinue";
            println!(
                "{}",
                powershell(&format!("({log}).ReplacementStrings; exit 0"))
            );
        }
        for name in self.2 {
            for args in [["stop", name], ["delete", name]] {
                let _ = Command::new(system("sc.exe")).args(args).output();
            }
        }
        let _ = Command::new(system("schtasks.exe"))
            .args(["/Delete", "/F", "/TN", "Ragon-Rescue"])
            .output();
        std::thread::sleep(Duration::from_secs(2));
        for folder in [self.1, &self.0.state, &self.0.generations] {
            let _ = fs::remove_dir_all(folder);
        }
    }
}

pub fn sc(args: &[&str]) -> String {
    let done = Command::new(system("sc.exe")).args(args).output().unwrap();
    assert!(done.status.success(), "sc {args:?}: {}", printed(&done).1);
    printed(&done).1
}

/// The state of a service, 1 stopped and 4 running, and its process.
pub fn state(name: &str) -> (u32, u32) {
    let text = sc(&["queryex", name]);
    let value = |field: &str| {
        let line = text
            .lines()
            .find(|line| line.trim().starts_with(field))
            .unwrap();
        let value = line.split_once(':').unwrap().1.split_whitespace().next();
        value.unwrap().parse().unwrap()
    };
    (value("STATE"), value("PID"))
}

pub fn wait_for(done: impl Fn() -> bool) {
    let until = Instant::now() + Duration::from_secs(40);
    while !done() {
        assert!(
            Instant::now() < until,
            "it did not happen within 40 seconds"
        );
        std::thread::sleep(Duration::from_millis(200));
    }
}
