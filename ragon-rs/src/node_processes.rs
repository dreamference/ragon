//! The programs that run from a Windows node's folder besides its services: above all the web page a
//! user started with `ragon web start` from the node's own `ragon.exe`. A program that runs cannot be
//! deleted, and the old one goes on answering after an update, so an update ends them before it moves
//! the folders and starts the page again (tracker #3741). `install.ps1` does the same for the
//! uninstall (`Stop-NodeProcesses`, #3742).
//!
//! A process is taken by the folder its program is in, never by its name, and it is ended only when
//! its number still names the process that started at the time it was listed with. Windows is asked
//! through PowerShell, given here as `shell` so that the rules run everywhere in tests.

use std::collections::HashSet;
use std::time::Duration;

/// Runs a PowerShell script; its output, or what it said went wrong.
pub type Shell<'a> = &'a dyn Fn(&str) -> Result<String, String>;

/// The processes, the running services and the `ragon web` tasks of this machine.
const LIST: &str = "$ErrorActionPreference='Stop'; \
$p=@(Get-CimInstance Win32_Process | Where-Object ExecutablePath | ForEach-Object { @{ pid=[int]$_.ProcessId; parent=[int]$_.ParentProcessId; path=$_.ExecutablePath; command=[string]$_.CommandLine; start=[string]$_.CreationDate.ToFileTimeUtc() } }); \
$s=@(Get-CimInstance Win32_Service -Filter 'ProcessId>0' | ForEach-Object { @{ pid=[int]$_.ProcessId; command=[string]$_.PathName } }); \
$t=@(Get-ScheduledTask -TaskName 'Ragon web (*' -ErrorAction SilentlyContinue | ForEach-Object { @{ name=$_.TaskName; arguments=[string]$_.Actions[0].Arguments } }); \
ConvertTo-Json -Compress -Depth 4 -InputObject @{ processes=$p; services=$s; tasks=$t }";

#[derive(Debug, Clone, serde::Deserialize)]
struct Process {
    pid: u32,
    parent: u32,
    path: String,
    command: String,
    start: String,
}

#[derive(Debug, serde::Deserialize)]
struct Service {
    pid: u32,
    command: String,
}

#[derive(Debug, serde::Deserialize)]
struct Task {
    name: String,
    arguments: String,
}

#[derive(Debug, serde::Deserialize)]
struct Listing {
    processes: Vec<Process>,
    services: Vec<Service>,
    tasks: Vec<Task>,
}

/// A web page that was ended.
#[derive(Debug, PartialEq, Eq)]
pub struct Page {
    /// `ragon web start` with the options the page had.
    pub command: String,
    /// The user's task that runs it, when there is one.
    pub task: Option<String>,
}

/// Whether the program `path` lies under one of `roots`, as Windows compares paths.
fn under(path: &str, roots: &[String]) -> bool {
    let path = path.to_lowercase();
    roots.iter().any(|root| {
        let root = root.trim_end_matches('\\').to_lowercase();
        path.strip_prefix(&root).is_some_and(|rest| rest.starts_with('\\'))
    })
}

/// `ragon web start` with the options of a `ragon web serve` command line; None for any other.
fn start_command(command: &str) -> Option<String> {
    let words: Vec<&str> = command.split_whitespace().collect();
    let at = words.windows(2).position(|pair| pair == ["web", "serve"])?;
    let options = &words[at + 2..];
    let mut start = "ragon web start".to_string();
    if options.contains(&"--lan") {
        start.push_str(" --lan");
    }
    if let Some(port) = options.iter().position(|word| *word == "--port").and_then(|i| options.get(i + 1)) {
        start.push_str(" --port ");
        start.push_str(port);
    }
    Some(start)
}

fn quoted(text: &str) -> String {
    format!("'{}'", text.replace('\'', "''"))
}

fn listing(shell: Shell) -> Result<Listing, String> {
    serde_json::from_str(shell(LIST)?.trim()).map_err(|err| format!("the list of processes could not be read: {err}"))
}

/// The processes of `listing` that are to be ended: under `roots`, and neither a service or started
/// by one of the node's (the service manager stops those), nor `own` or what started it. Another
/// program's service does not count: the Task Scheduler's starts the user's page.
fn to_end<'a>(listing: &'a Listing, roots: &[String], own: u32) -> Vec<&'a Process> {
    let node_s = |command: &str| roots.iter().any(|root| command.to_lowercase().contains(&root.to_lowercase()));
    let mut services: HashSet<u32> = listing.services.iter().filter(|service| node_s(&service.command)).map(|service| service.pid).collect();
    loop {
        let more: Vec<u32> = listing.processes.iter().filter(|p| services.contains(&p.parent) && !services.contains(&p.pid)).map(|p| p.pid).collect();
        if more.is_empty() {
            break;
        }
        services.extend(more);
    }
    let mut ours = HashSet::from([own]);
    let mut next = own;
    while let Some(found) = listing.processes.iter().find(|p| p.pid == next) {
        if !ours.insert(found.parent) {
            break;
        }
        next = found.parent;
    }
    listing.processes.iter().filter(|p| under(&p.path, roots) && !services.contains(&p.pid) && !ours.contains(&p.pid)).collect()
}

/// Ends every process whose program lies under `roots`; the web pages among them. An error names the
/// first process that would not end, with the pages ended before it.
pub fn end_under(roots: &[String], own: u32, shell: Shell) -> Result<Vec<Page>, (Vec<Page>, String)> {
    let listing = listing(shell).map_err(|why| (Vec::new(), why))?;
    let mut pages = Vec::new();
    for process in to_end(&listing, roots, own) {
        let Process { pid, path, start, command, .. } = process;
        // The number may be another program's by now: the start time and the program say.
        let end = format!(
            "$ErrorActionPreference='Stop'; $c=Get-CimInstance Win32_Process -Filter 'ProcessId={pid}'; \
if ($c -and [string]$c.CreationDate.ToFileTimeUtc() -eq {} -and $c.ExecutablePath -eq {}) {{ \
$p=Get-Process -Id {pid}; $p.Kill(); if (-not $p.WaitForExit(10000)) {{ throw 'it did not end' }} }}",
            quoted(start),
            quoted(path)
        );
        if let Err(why) = shell(&end) {
            return Err((pages, format!("the process {pid} ({path}) could not be ended: {why}")));
        }
        if let Some(command) = start_command(command) {
            let task = listing.tasks.iter().find(|task| roots.iter().any(|root| task.arguments.to_lowercase().contains(&root.to_lowercase())));
            let page = Page { command, task: task.map(|task| task.name.clone()) };
            if !pages.contains(&page) {
                pages.push(page);
            }
        }
    }
    Ok(pages)
}

/// Starts each page again through its user's task, which gives it that user's own rights, never the
/// update's; a line for the person about each. `wait` is how long a page has to come up, looked at
/// every `pause`.
pub fn start_again(pages: &[Page], roots: &[String], shell: Shell, wait: Duration, pause: Duration) -> Vec<String> {
    pages
        .iter()
        .map(|page| {
            let Page { command, task } = page;
            let stopped = || format!("⚠️  the web page was stopped for the update and is not running: start it with `{command}`");
            let Some(task) = task else { return stopped() };
            if shell(&format!("$ErrorActionPreference='Stop'; Start-ScheduledTask -TaskName {}", quoted(task))).is_err() {
                return stopped();
            }
            // A task of a user who is not signed in at the screen starts nothing and reports no error.
            let until = std::time::Instant::now() + wait;
            loop {
                let up = listing(shell).is_ok_and(|now| {
                    now.processes.iter().any(|p| under(&p.path, roots) && start_command(&p.command).as_ref() == Some(command))
                });
                if up {
                    return "✅ started the web page again".to_string();
                }
                if std::time::Instant::now() >= until {
                    return stopped();
                }
                std::thread::sleep(pause);
            }
        })
        .collect()
}

/// PowerShell of Windows itself, without a window.
pub fn powershell(script: &str) -> Result<String, String> {
    let root = std::env::var_os("SystemRoot").map_or_else(|| r"C:\Windows".into(), std::path::PathBuf::from);
    let mut command = std::process::Command::new(root.join(r"System32\WindowsPowerShell\v1.0\powershell.exe"));
    command.args(["-NoProfile", "-NonInteractive", "-Command", script]).stdin(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000);
    }
    let output = command.output().map_err(|err| format!("could not run PowerShell: {err}"))?;
    if output.status.success() {
        return Ok(String::from_utf8_lossy(&output.stdout).into_owned());
    }
    Err(String::from_utf8_lossy(&output.stderr).split_whitespace().collect::<Vec<_>>().join(" "))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    const ROOT: &str = r"C:\Program Files\Ragon";

    fn process(pid: u32, parent: u32, path: &str, command: &str) -> String {
        serde_json::json!({"pid": pid, "parent": parent, "path": path, "command": command, "start": format!("13000000000{pid}")}).to_string()
    }

    fn machine(processes: &[String], services: &str, task: bool) -> String {
        let task = if task {
            serde_json::json!([{"name": "Ragon web (PC u)", "arguments": format!("--headless \"{ROOT}\\current\\bin\\ragon.exe\" web serve --lan")}]).to_string()
        } else {
            "[]".to_string()
        };
        format!("{{\"processes\":[{}],\"services\":[{services}],\"tasks\":{task}}}", processes.join(","))
    }

    fn page(pid: u32) -> String {
        let exe = format!(r"{ROOT}\current\bin\ragon.exe");
        process(pid, 1, &exe, &format!("\"{exe}\" web serve --lan --port 3101 --log C:\\w.log"))
    }

    #[test]
    fn only_programs_of_the_node_s_folder_that_no_service_runs_are_ended() {
        let listed = machine(
            &[
                page(10),
                // Same name, another folder: the user's own copy.
                process(11, 1, r"C:\Users\u\ragon.exe", "ragon.exe web serve"),
                // A folder whose name only begins with the node's.
                process(12, 1, r"C:\Program Files\RagonX\ragon.exe", "ragon.exe web serve"),
                // The service, and what it started.
                process(20, 4, &format!(r"{ROOT}\current\bin\ragon.exe"), "ragon.exe server run"),
                process(21, 20, &format!(r"{ROOT}\current\engine\ragon-serve.exe"), "ragon-serve.exe"),
                // This update and the program that started it.
                process(30, 31, &format!(r"{ROOT}\current\bin\ragon.exe"), "ragon.exe update"),
                process(31, 1, &format!(r"{ROOT}\current\bin\ragon.exe"), "ragon.exe"),
            ],
            // The node's own service, and the Task Scheduler's, which started the page.
            &format!(r#"{{"pid":20,"command":"\"{}\\current\\bin\\ragon.exe\" server run"}},{{"pid":1,"command":"C:\\Windows\\svchost.exe -k netsvcs"}}"#, ROOT.replace('\\', r"\\")),
            true,
        );
        let ran = RefCell::new(Vec::new());
        let shell = |script: &str| {
            ran.borrow_mut().push(script.to_string());
            Ok(if script == LIST { listed.clone() } else { String::new() })
        };
        let pages = end_under(&[ROOT.to_string()], 30, &shell).unwrap();
        assert_eq!(pages, [Page { command: "ragon web start --lan --port 3101".into(), task: Some("Ragon web (PC u)".into()) }]);
        let ends: Vec<String> = ran.into_inner().into_iter().skip(1).collect();
        assert_eq!(ends.len(), 1, "{ends:?}");
        // By number, start time and program: a number that was given out again is left alone.
        assert!(ends[0].contains("ProcessId=10") && ends[0].contains("-eq '1300000000010'") && ends[0].contains(r"current\bin\ragon.exe'"), "{ends:?}");
    }

    #[test]
    fn a_process_that_does_not_end_is_named() {
        let listed = machine(&[page(10)], "", false);
        let shell = |script: &str| if script == LIST { Ok(listed.clone()) } else { Err("Access is denied".to_string()) };
        let (_, why) = end_under(&[ROOT.to_string()], 1, &shell).unwrap_err();
        assert!(why.contains("process 10") && why.contains("Access is denied"), "{why}");
    }

    #[test]
    fn a_page_comes_back_through_its_task_or_the_person_is_told_how() {
        let up = machine(&[page(40)], "", true);
        let down = machine(&[], "", true);
        let with_task = Page { command: "ragon web start --lan --port 3101".into(), task: Some("Ragon web (PC u's)".into()) };
        let without = Page { command: "ragon web start".into(), task: None };
        let ran = RefCell::new(Vec::new());
        let shell = |script: &str| {
            ran.borrow_mut().push(script.to_string());
            Ok(if script == LIST { up.clone() } else { String::new() })
        };
        let roots = [ROOT.to_string()];
        let said = start_again(&[with_task, without], &roots, &shell, Duration::ZERO, Duration::ZERO);
        assert_eq!(said[0], "✅ started the web page again");
        assert!(said[1].contains("is not running") && said[1].contains("`ragon web start`"), "{said:?}");
        assert!(ran.borrow()[0].ends_with("Start-ScheduledTask -TaskName 'Ragon web (PC u''s)'"), "{ran:?}");

        // The user is not signed in: the task is asked and nothing comes up.
        let silent = |script: &str| Ok(if script == LIST { down.clone() } else { String::new() });
        let page = Page { command: "ragon web start --lan".into(), task: Some("Ragon web (PC u)".into()) };
        let said = start_again(&[page], &roots, &silent, Duration::ZERO, Duration::ZERO);
        assert!(said[0].contains("`ragon web start --lan`"), "{said:?}");
    }
}
