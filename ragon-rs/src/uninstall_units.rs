//! The user units and containers of a node that no `ragon-admin` step takes down (#5006). They are
//! found where they are, so that a service added to the install needs no line here. A unit goes when
//! the program it starts is this install's (its venv or its `bin`), a container when it carries this
//! node's id; a timer, path or socket unit goes with its service. Whatever cannot be told apart from what
//! someone set up alone stays, and is named with the command that ends it.

use std::path::{Component, Path, PathBuf};
use std::process::{Output, Stdio};

/// The node's data folders in `~/.local/share/dreamference`, which no uninstall removes.
const DATA: [&str; 6] = ["accounts", "advisor", "cluster-tls", "forge", "monitor", "tls"];

pub fn data_folders(home: &Path) -> impl Iterator<Item = PathBuf> {
    let share = home.join(".local/share/dreamference");
    DATA.into_iter().map(move |name| share.join(name)).filter(|dir| dir.is_dir())
}

pub struct Node<'a> {
    pub home: &'a Path,
    pub venv: &'a Path,
    pub bin: &'a Path,
}

/// Takes down what is this install's; what would not go is added to `left`, and what stays
/// because it may not be this install's is returned.
pub fn sweep(node: &Node, systemctl: Option<&Path>, docker: Option<&Path>, left: &mut Vec<String>) -> Vec<String> {
    let mut named = Vec::new();
    if let Some(systemctl) = systemctl {
        units(node, systemctl, left, &mut named);
    }
    if let Some(docker) = docker {
        containers(node, docker, left, &mut named);
    }
    named
}

fn run(program: &Path, args: &[&str]) -> std::io::Result<Output> {
    ragon_safegit::programs::given(program)?.args(args).stdin(Stdio::null()).output()
}

fn said(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).trim().to_string()
}

fn units(node: &Node, systemctl: &Path, left: &mut Vec<String>, named: &mut Vec<String>) {
    let dir = node.home.join(".config/systemd/user");
    let entries = match std::fs::read_dir(&dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return,
        Err(error) => return left.push(format!("{}: {error}", dir.display())),
    };
    let mut names: Vec<String> = entries
        .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
        .filter(|name| name.starts_with("ragon-") && [".service", ".socket", ".timer", ".path"].iter().any(|kind| name.ends_with(kind)))
        .collect();
    // What starts a service goes before it.
    names.sort_by_key(|name| (name.ends_with(".service"), name.clone()));
    // All are asked before one goes: a timer is told by its service.
    let names: Vec<(String, bool)> = names.into_iter().map(|name| (name.clone(), node.started(&dir, &name))).collect();
    let mut removed = false;
    for (name, ours) in names {
        let path = dir.join(&name);
        let by_hand = format!("systemctl --user disable --now {name} && rm {}", crate::compat_hooks::shell_word(&path.to_string_lossy()));
        if !ours {
            named.push(format!("{name}: it may not be this install's; to end it: {by_hand}"));
            continue;
        }
        match run(systemctl, &["--user", "disable", "--now", &name]) {
            Ok(out) if out.status.success() => match std::fs::remove_file(&path) {
                Ok(()) => removed = true,
                Err(error) => left.push(format!("{}: {error}", path.display())),
            },
            Ok(out) => left.push(format!("{name}: {}; to end it: {by_hand}", said(&out))),
            Err(error) => left.push(format!("{name}: {error}; to end it: {by_hand}")),
        }
    }
    if removed {
        // The files are gone and the services stopped: a manager that does not reread them loses nothing.
        let _ = run(systemctl, &["--user", "daemon-reload"]);
    }
}

fn containers(node: &Node, docker: &Path, left: &mut Vec<String>, named: &mut Vec<String>) {
    const LIST: [&str; 6] = ["ps", "-a", "--filter", "label=ragon.component", "--format", "{{.Names}}\t{{.Label \"ragon.node\"}}"];
    let list = "docker ps -a --filter label=ragon.component";
    let out = match run(docker, &LIST) {
        Ok(out) if out.status.success() => out,
        Ok(out) => return named.push(format!("containers: {}; to see them: {list}", said(&out))),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return,
        Err(error) => return named.push(format!("containers: {error}; to see them: {list}")),
    };
    let id = std::fs::read_to_string(node.home.join(".config/dreamference/node-id")).unwrap_or_default();
    for line in String::from_utf8_lossy(&out.stdout).lines() {
        let (name, made_by) = line.split_once('\t').unwrap_or((line, ""));
        if made_by.is_empty() || made_by != id.trim() {
            named.push(format!("container {name}: it may not be this install's; to end it: docker rm -f {name}"));
            continue;
        }
        match run(docker, &["rm", "-f", name]) {
            Ok(out) if out.status.success() => {}
            Ok(out) => left.push(format!("container {name}: {}; to end it: docker rm -f {name}", said(&out))),
            Err(error) => left.push(format!("container {name}: {error}; to end it: docker rm -f {name}")),
        }
    }
}

impl Node<'_> {
    /// Whether the unit `name` starts this install's programs and no other.
    fn started(&self, dir: &Path, name: &str) -> bool {
        // A link is a unit someone keeps elsewhere.
        let read = |name: &str| {
            let path = dir.join(name);
            std::fs::symlink_metadata(&path).is_ok_and(|meta| meta.is_file()).then(|| std::fs::read_to_string(path).ok()).flatten()
        };
        let Some(mut text) = read(name) else { return false };
        if let Some((stem, "timer" | "path" | "socket")) = name.rsplit_once('.') {
            let key = if name.ends_with(".socket") { "Service=" } else { "Unit=" };
            let service = text.lines().find_map(|line| line.trim().strip_prefix(key)).map(str::to_string);
            let Some(service) = read(&service.unwrap_or_else(|| format!("{stem}.service"))) else { return false };
            text = service;
        }
        let mut programs = text.lines().filter_map(|line| line.trim().strip_prefix("ExecStart=")).filter(|value| !value.is_empty()).peekable();
        programs.peek().is_some() && programs.all(|value| self.owns(value))
    }

    /// Whether the first word of an `ExecStart=` value is this install's program, or the link to one.
    fn owns(&self, value: &str) -> bool {
        let value = value.trim_start_matches(['-', '+', '@', '!', ':']);
        let word = match value.strip_prefix('"') {
            Some(quoted) => quoted.split('"').next(),
            None => value.split_whitespace().next(),
        };
        let Some(word) = word else { return false };
        let program = PathBuf::from(word.replace("%h", &self.home.to_string_lossy()));
        if program.components().any(|part| part == Component::ParentDir) {
            return false;
        }
        let inside = |path: &Path| path.starts_with(self.venv) || path.starts_with(self.bin);
        let links = self.home.join(".local/bin");
        inside(&program) || (program.parent() == Some(links.as_path()) && std::fs::read_link(&program).is_ok_and(|target| inside(&target)))
    }
}
