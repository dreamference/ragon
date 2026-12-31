//! `ragon-forge`: the native forge's commands, run by the supervisor's sidecar framework
//! (ragon-rs/supervisor/sidecars/forge.json) and the scheduled tasks (src/tasks.rs).
//!
//!   ragon-forge serve [--root DIR] [--http P] [--ssh P] [--host H] [--node-id N] [--found FILE]
//!                                               the sidecar: prepare, run Forgejo, accounts once
//!   ragon-forge prepare [same flags]            the steps before Forgejo starts, alone
//!   ragon-forge setup                           the accounts (Forgejo running)
//!   ragon-forge secure --account A [--root DIR] the installer's step, elevated: the folders closed
//!                                               to SYSTEM, Administrators and A (Modify)
//!   ragon-forge hooks [--http P]                the anonymity hook into every repository
//!   ragon-forge backup [--node-id N]            take a set (the nightly task)
//!   ragon-forge restore --check [SET]           check the newest (or the named) set restores
//!   ragon-forge restore SET [--host H]          replace the data with a set (forge stopped)
//!   ragon-forge task-xml backup|check --account A [--program P] [--start YYYY-MM-DDTHH:MM:SS] [--out F]
//!                                               the task file (UTF-16), first run at --start for a drill
//!
//! A refusal exits non-zero with the reason as the last line of stderr (the status line shows it).

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use std::time::Duration;

use ragon_forge_native::app_ini::Ports;
use ragon_forge_native::backup;
use ragon_forge_native::forgejo::{Forgejo, ensure_accounts};
use ragon_forge_native::role::{self, Advertised};
use ragon_forge_native::serve::{self, REFUSED, Serve};
use ragon_forge_native::settings::{HTTP_PORT, Paths, SSH_PORT};
use ragon_forge_native::tasks;

fn flag(args: &[String], name: &str) -> Option<String> {
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned()
}

/// The flags that take a value; every other `--x` is a switch (`--check`).
const VALUED: [&str; 10] =
    ["--root", "--http", "--ssh", "--host", "--node-id", "--found", "--account", "--program", "--start", "--out"];

/// The arguments that are neither flags nor their values, in order: the command, then its
/// operands (`restore --check --root R SET` has the operands `restore`, `SET`).
fn operands(args: &[String]) -> Vec<&str> {
    let mut out = Vec::new();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        if VALUED.contains(&a.as_str()) {
            it.next();
        } else if !a.starts_with("--") {
            out.push(a.as_str());
        }
    }
    out
}

fn host_name(args: &[String]) -> String {
    flag(args, "--host")
        .or_else(|| std::env::var("COMPUTERNAME").ok())
        .or_else(|| std::fs::read_to_string("/etc/hostname").ok())
        .unwrap_or_else(|| "localhost".into())
        .trim()
        .split('.')
        .next()
        .unwrap_or("localhost")
        .to_ascii_lowercase()
}

fn node_id(args: &[String]) -> String {
    flag(args, "--node-id").or_else(|| std::env::var("RAGON_NODE_ID").ok()).unwrap_or_else(|| host_name(args))
}

fn run_user() -> String {
    ragon_forge_native::settings::current_run_user()
}

fn git(install: &Path) -> PathBuf {
    let bundled = install.join("git").join("cmd").join(if cfg!(windows) { "git.exe" } else { "git" });
    if bundled.is_file() { bundled } else { ragon_safegit::programs::find("git").unwrap_or(bundled) }
}

fn found(args: &[String]) -> Result<Option<Vec<Advertised>>, String> {
    let Some(file) = flag(args, "--found") else { return Ok(None) };
    let text = std::fs::read_to_string(&file).map_err(|e| format!("cannot read {file}: {e}"))?;
    role::parse_found(&text).map(Some).map_err(|e| format!("{file}: {e}"))
}

fn newest_set(paths: &Paths) -> Option<PathBuf> {
    let mut sets: Vec<PathBuf> = std::fs::read_dir(paths.dumps())
        .ok()?
        .flatten()
        .filter(|e| backup::is_set_name(&e.file_name().to_string_lossy()) && e.path().is_dir())
        .map(|e| e.path())
        .collect();
    sets.sort();
    sets.pop()
}

fn port(args: &[String], name: &str, default: u16) -> Result<u16, String> {
    match flag(args, name) {
        None => Ok(default),
        Some(v) => v.parse().ok().filter(|p| *p != 0).ok_or_else(|| format!("{name}: not a port: {v}")),
    }
}

fn serve_args(args: &[String]) -> Result<Serve, String> {
    Ok(Serve {
        host: host_name(args),
        node_id: node_id(args),
        run_user: run_user(),
        ports: Ports { http: port(args, "--http", HTTP_PORT)?, ssh: port(args, "--ssh", SSH_PORT)? },
        found: found(args)?,
        ready_within: Duration::from_secs(120),
    })
}

fn run(args: &[String]) -> Result<(), String> {
    let paths = flag(args, "--root").map(Paths::at).unwrap_or_else(Paths::from_env);
    let install = Paths::install_dir();
    let forgejo = Forgejo::new(&paths, &install);
    match args.first().map(String::as_str) {
        Some("prepare") => {
            let role = serve::prepare(&forgejo, &serve_args(args)?)?;
            println!("forge prepared: {role}");
            Ok(())
        }
        Some("secure") => {
            let account = flag(args, "--account").ok_or("secure needs --account (the node's service account)")?;
            ragon_forge_native::settings::make_private(&paths, &account)
                .map_err(|e| format!("the forge's folders: {e}"))?;
            println!("forge folders closed to SYSTEM, Administrators and {account}");
            Ok(())
        }
        Some("setup") => {
            ensure_accounts(&forgejo)?;
            println!("forge accounts ready");
            Ok(())
        }
        Some("hooks") => {
            let count = serve::install_hooks(&paths, port(args, "--http", HTTP_PORT)?)?;
            println!("anonymity hook in {count} repositories");
            Ok(())
        }
        Some("backup") => {
            let set = backup::take(&forgejo, &git(&install), &node_id(args))?;
            println!("forge backup: {}", set.display());
            Ok(())
        }
        Some("restore") if args.iter().any(|a| a == "--check") => {
            let set = operands(args)
                .get(1)
                .map(PathBuf::from)
                .or_else(|| newest_set(&paths))
                .ok_or("no backup set on this node")?;
            backup::check(&set, &paths.root, &git(&install))?;
            println!("forge restore check: {} restores with every ref", set.display());
            Ok(())
        }
        Some("restore") => {
            let set = operands(args).get(1).map(PathBuf::from).ok_or("restore needs a set folder")?;
            let aside = backup::install(&set, &forgejo, &host_name(args), &run_user())?;
            println!("forge restored from {}", set.display());
            if let Some(aside) = aside {
                println!("the previous data folder is kept at {}", aside.display());
            }
            Ok(())
        }
        Some("task-xml") => {
            let name = *operands(args).get(1).ok_or("task-xml needs a task name")?;
            let account = flag(args, "--account").ok_or("task-xml needs --account")?;
            let program = flag(args, "--program")
                .map(PathBuf::from)
                .or_else(|| std::env::current_exe().ok())
                .ok_or("cannot name ragon-forge's path")?;
            let xml = tasks::xml_from(name, &program, &account, flag(args, "--start").as_deref())?
                .ok_or_else(|| format!("no task named {name}"))?;
            // The bytes are UTF-16 as the declaration says. `--out` writes them to a file as they
            // are; stdout carries the same bytes (Windows PowerShell 5.1 re-encodes a redirect).
            let bytes = tasks::file_bytes(&xml);
            match flag(args, "--out") {
                Some(out) => std::fs::write(&out, &bytes).map_err(|e| format!("cannot write {out}: {e}"))?,
                None => {
                    use std::io::Write;
                    std::io::stdout().write_all(&bytes).map_err(|e| e.to_string())?;
                }
            }
            Ok(())
        }
        _ => {
            Err("usage: ragon-forge serve|prepare|setup|hooks|backup|restore [--check] [SET]|task-xml NAME --account A"
                .into())
        }
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("serve") {
        let paths = flag(&args, "--root").map(Paths::at).unwrap_or_else(Paths::from_env);
        let code = match serve_args(&args) {
            Ok(s) => serve::serve(&paths, &Paths::install_dir(), &s),
            Err(why) => {
                eprintln!("{why}");
                REFUSED
            }
        };
        return ExitCode::from(u8::try_from(code).unwrap_or(1));
    }
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(why) => {
            eprintln!("{why}");
            ExitCode::from(3)
        }
    }
}
