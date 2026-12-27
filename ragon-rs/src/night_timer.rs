//! Windows Task Scheduler registration for the node's Night Shift queue.
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

const REGISTER: &str = r#"
$ErrorActionPreference = 'Stop'
$service = New-Object -ComObject 'Schedule.Service'
$service.Connect()
$root = $service.GetFolder('\')
$xml = [Console]::In.ReadToEnd()
$task = $service.NewTask(0)
$task.XmlText = $xml
$flags = 2
try { $old = $root.GetTask('Ragon-Night-Shift') } catch {
    if ($_.Exception.GetBaseException().HResult -ne -2147024894) { throw }
}
if ($old) {
    $previous = $old.Definition
    if ($previous.RegistrationInfo.URI -ne $task.RegistrationInfo.URI -or
        $previous.RegistrationInfo.Source -ne $task.RegistrationInfo.Source -or
        $previous.Actions.Count -ne 1 -or $previous.Actions.Item(1).Path -ne $task.Actions.Item(1).Path -or
        $previous.Actions.Item(1).Arguments -ne $task.Actions.Item(1).Arguments) { throw 'Scheduled task name already in use.' }
    $flags = 4
}
$root.RegisterTaskDefinition('Ragon-Night-Shift', $task, $flags, 'NT SERVICE\ragon-node', $null, 2, $null) | Out-Null
"#;

const REMOVE: &str = r#"
$ErrorActionPreference = 'Stop'
$service = New-Object -ComObject 'Schedule.Service'
$service.Connect()
$root = $service.GetFolder('\')
try { $task = $root.GetTask('Ragon-Night-Shift') } catch {
    if ($_.Exception.GetBaseException().HResult -eq -2147024894) { exit 0 }
    throw
}
if ($task.Definition.RegistrationInfo.URI -ne '\Ragon-Night-Shift' -or
    $task.Definition.RegistrationInfo.Source -ne 'Ragon Night Shift') { throw 'Task belongs to another installation.' }
$root.DeleteTask('Ragon-Night-Shift', 0)
"#;

fn xml_text(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn definition(exe: &Path, jobs: &Path) -> Result<String, String> {
    let path = |p: &Path| {
        let s = p.to_str().ok_or("the scheduled task needs Unicode paths")?;
        if !p.is_absolute() || s.contains(['"', '\r', '\n']) || s.ends_with('\\') {
            return Err("the scheduled task needs absolute program and job paths".to_string());
        }
        Ok(xml_text(s))
    };
    let exe = path(exe)?;
    let jobs = path(jobs)?;
    // The local window is re-read on each tick, including after a schedule edit or wake.
    // The task only wakes the service worker; it never takes the runner's queue or lock.
    Ok(format!(
        r#"<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
<RegistrationInfo><Source>Ragon Night Shift</Source><URI>\Ragon-Night-Shift</URI></RegistrationInfo>
<Triggers><TimeTrigger><Repetition><Interval>PT1M</Interval></Repetition><StartBoundary>2000-01-01T00:00:00</StartBoundary><Enabled>true</Enabled></TimeTrigger></Triggers>
<Principals><Principal id="Engine"><UserId>NT SERVICE\ragon-node</UserId><LogonType>S4U</LogonType><RunLevel>LeastPrivilege</RunLevel></Principal></Principals>
<Settings><MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy><DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries><StopIfGoingOnBatteries>false</StopIfGoingOnBatteries><StartWhenAvailable>true</StartWhenAvailable><ExecutionTimeLimit>PT1M</ExecutionTimeLimit></Settings>
<Actions Context="Engine"><Exec><Command>{exe}</Command><Arguments>night node --scheduled-tick --jobs-dir "{jobs}"</Arguments></Exec></Actions>
</Task>"#
    ))
}

fn scheduler(script: &str, input: &str) -> Result<(), String> {
    let root = std::env::var_os("SystemRoot").filter(|root| std::path::Path::new(root).is_absolute()).ok_or("SystemRoot is missing")?;
    let ps = Path::new(&root).join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
    let mut child = Command::new(ps)
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            &format!("[Console]::InputEncoding = [Text.UTF8Encoding]::new($false)\n{script}"),
        ])
        .stdin(Stdio::piped())
        .spawn()
        .map_err(|e| e.to_string())?;
    let sent = child
        .stdin
        .take()
        .ok_or("no Task Scheduler input")?
        .write_all(input.as_bytes());
    let status = child.wait().map_err(|e| e.to_string())?;
    sent.map_err(|e| e.to_string())?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("Task Scheduler exited with {status}"))
    }
}

/// The service of whose account the registered task marks its tick.
pub(super) const TICKS_AS: &str = "ragon-node";

/// Called by the elevated installer after the service account and its private queue exist.
pub(super) fn configure(
    queue: &Path,
    jobs: &Path,
    marker: &str,
    install: bool,
) -> Result<(), String> {
    if !cfg!(windows) {
        return Err("Night Shift task registration requires Windows".into());
    }
    let timer = queue.join(marker);
    if install {
        let xml = definition(&std::env::current_exe().map_err(|e| e.to_string())?, jobs)?;
        let created = match std::fs::create_dir(&timer) {
            Ok(()) => true,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists && timer.is_dir() => false,
            Err(e) => {
                return Err(format!(
                    "cannot create the Night Shift timer directory: {e}"
                ));
            }
        };
        if let Err(e) = scheduler(REGISTER, &xml) {
            if created {
                let _ = std::fs::remove_dir(&timer);
            }
            return Err(e);
        }
    } else if timer.try_exists().map_err(|e| e.to_string())? {
        scheduler(REMOVE, "")?;
        match std::fs::remove_file(timer.join("tick")) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.to_string()),
        }
        std::fs::remove_dir(timer).map_err(|e| e.to_string())?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xml_text_escapes_ampersand_first_and_both_angle_brackets() {
        assert_eq!(xml_text("a&b<c>d"), "a&amp;b&lt;c&gt;d");
        assert_eq!(xml_text("&lt;"), "&amp;lt;");
    }

    #[cfg(unix)]
    #[test]
    fn definition_embeds_escaped_absolute_paths_in_the_tick_action() {
        let xml = definition(Path::new("/opt/a&b/ragon"), Path::new("/var/jobs<1>")).unwrap();
        assert!(xml.contains("<Command>/opt/a&amp;b/ragon</Command>"));
        assert!(xml.contains(r#"--jobs-dir "/var/jobs&lt;1&gt;""#));
        assert!(xml.contains("<URI>\\Ragon-Night-Shift</URI>"));
        assert!(xml.contains("night node --scheduled-tick"));
        let account = format!(r"NT SERVICE\{TICKS_AS}");
        assert!(xml.contains(&format!("<UserId>{account}</UserId>")));
        assert!(REGISTER.contains(&format!("'{account}'")));
    }

    #[cfg(unix)]
    #[test]
    fn definition_refuses_paths_that_could_break_out_of_the_command_line() {
        let ok = Path::new("/opt/ragon");
        for bad in ["relative/ragon", "/opt/\"ragon", "/opt/ra\ngon", "/opt/ra\rgon", "/opt/ragon\\"] {
            assert!(definition(Path::new(bad), ok).is_err(), "exe {bad:?}");
            assert!(definition(ok, Path::new(bad)).is_err(), "jobs {bad:?}");
        }
    }

    #[cfg(not(windows))]
    #[test]
    fn configure_refuses_off_windows_and_leaves_the_queue_untouched() {
        let dir = tempfile::tempdir().unwrap();
        for install in [true, false] {
            let err = configure(dir.path(), dir.path(), "scheduled-task", install).unwrap_err();
            assert!(err.contains("requires Windows"));
        }
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    }
}
