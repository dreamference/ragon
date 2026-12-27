//! The boot job (§7 of the spec, tracker #1255): at every start of the machine, before anybody signs in,
//! root or SYSTEM runs `ragon-rescue --resume`, which finishes or undoes what was interrupted. One job
//! serves every installation. Nothing depends on it alone: while it does not run, the guards refuse.

use crate::Result;
#[cfg(target_os = "linux")]
use crate::containers;
use crate::files::{self, at};
#[cfg(target_os = "linux")]
use crate::rescue;
use std::path::Path;
#[cfg(unix)]
use std::path::PathBuf;
use std::process::Command;

/// Runs the system's own tool for such jobs, `systemctl`, `launchctl` or `schtasks`, and returns what it printed.
pub type Tool = fn(&[&str]) -> Result<String>;

pub(crate) const NAME: &str = if cfg!(windows) {
    "Ragon-Rescue"
} else {
    "ai.dreamference.ragon-rescue"
};
#[cfg(target_os = "linux")]
pub(crate) const UNIT: &str = "ragon-rescue.service";

pub(crate) struct Job<'a> {
    pub name: &'a str,
    pub rescue: &'a Path,
    /// `/etc/systemd/system` or `/Library/LaunchDaemons`; Windows keeps its tasks itself.
    #[cfg(unix)]
    pub folder: Option<&'a PathBuf>,
    /// The folder of the record.
    #[cfg(target_os = "linux")]
    pub state: &'a Path,
    pub tool: Tool,
}

pub(crate) fn tool(args: &[&str]) -> Result<String> {
    let program = if cfg!(windows) {
        let root = std::env::var_os("SystemRoot").filter(|root| std::path::Path::new(root).is_absolute()).ok_or("%SystemRoot% is not set to a full path")?;
        Path::new(&root).join("System32/schtasks.exe")
    } else if cfg!(target_os = "linux") {
        "/usr/bin/systemctl".into()
    } else {
        "/bin/launchctl".into()
    };
    run(&program, args)
}

pub(crate) fn run(program: &Path, args: &[&str]) -> Result<String> {
    let done = Command::new(program)
        .args(args)
        .output()
        .map_err(|error| at(program, error))?;
    if done.status.success() {
        return Ok(String::from_utf8_lossy(&done.stdout).into_owned());
    }
    let why = String::from_utf8_lossy(&done.stderr).trim().to_string();
    Err(format!("{} {}: {why}", program.display(), args.join(" ")))
}

impl Job<'_> {
    /// The job is there, switched on and as it was made, and its program is there.
    pub fn verify(&self) -> Result<()> {
        if !self.rescue.is_file() {
            return Err(at(self.rescue, "is missing, so nothing would run at boot"));
        }
        self.state()
            .map_err(|why| format!("the boot job {} {why}", self.name))
    }
}

#[cfg(unix)]
impl Job<'_> {
    /// A job of systemd, which has its kind in its name.
    fn systemd(&self) -> bool {
        self.name != NAME
    }

    /// It only waits for a file, so it can run at once.
    fn waits(&self) -> bool {
        self.name.ends_with(".path")
    }

    fn file(&self) -> Result<PathBuf> {
        let folder = self.folder.ok_or("no folder for the boot job")?;
        Ok(if self.systemd() {
            folder.join(self.name)
        } else {
            folder.join(format!("{}.plist", self.name))
        })
    }

    /// Repeatable. The system reads it at the next boot; loading it now would run it in the middle of the
    /// set-up.
    pub fn enable(&self) -> Result<()> {
        let file = self.file()?;
        files::atomic_write(&file, self.definition().as_bytes())
            .map_err(|error| at(&file, error))?;
        crate::os::publish(&file).map_err(|error| at(&file, error))?;
        if self.systemd() {
            let mut args = vec!["enable", self.name];
            args.extend(self.waits().then_some("--now"));
            return (self.tool)(&args).map(|_| ());
        }
        // Somebody may have switched off a job of this name; launchd remembers that without its file.
        (self.tool)(&["enable", &format!("system/{}", self.name)]).map(|_| ())
    }

    /// Repeatable. The job that is running this very undo is not stopped.
    pub fn remove(&self) -> Result<()> {
        let file = self.file()?;
        if self.systemd() && file.exists() {
            let mut args = vec!["disable", self.name];
            args.extend(self.waits().then_some("--now"));
            (self.tool)(&args)?;
        }
        files::forget(&file)
    }

    fn state(&self) -> Result<()> {
        match std::fs::read_to_string(self.file()?) {
            Ok(now) if now == self.definition() => {}
            Ok(_) => return Err("was changed".into()),
            Err(error) => return Err(format!("cannot be read: {error}")),
        }
        if self.systemd() {
            // It fails for a job that is off.
            return match (self.tool)(&["is-enabled", self.name]) {
                Ok(now) if now.trim() == "enabled" => Ok(()),
                _ => Err("is switched off".into()),
            };
        }
        let off = (self.tool)(&["print-disabled", "system"])?;
        if is_off(&off, self.name) {
            return Err("is switched off".into());
        }
        Ok(())
    }

    fn definition(&self) -> String {
        #[cfg(target_os = "linux")]
        if self.waits() {
            return format!(
                "[Unit]\nDescription=Wait for a container of Ragon that ended\n\n\
                 [Path]\nPathModified={}\nUnit={}\n\n\
                 [Install]\nWantedBy=multi-user.target\n",
                self.state.join(containers::ASK).display(),
                containers::SERVICE
            );
        }
        #[cfg(target_os = "linux")]
        if self.systemd() {
            let (unit, action, limit, wanted) = if self.name == containers::SERVICE {
                // Docker starts it too, as it starts containers itself after an update of Docker.
                (
                    "Description=Start the containers of Ragon by the update record\n\
                     After=docker.service ragon-rescue.service\n",
                    rescue::CONTAINERS,
                    "10min",
                    "multi-user.target docker.service",
                )
            } else {
                // Nobody signs in, and no service of an account starts, before it is done. It has half an
                // hour, so that a machine it cannot finish on can still be reached; the guards refuse then.
                (
                    "Description=Finish or undo an interrupted Ragon update\nAfter=local-fs.target\n\
                     Before=systemd-user-sessions.service multi-user.target\n",
                    "--resume",
                    "30min",
                    "multi-user.target",
                )
            };
            return format!(
                "[Unit]\n{unit}\n\
                 [Service]\nSyslogIdentifier=ragon-launcher\n\
                 EnvironmentFile=-/etc/dreamference/log.env\nLogExtraFields=RAGON_COMPONENT=launcher\n\
                 LogRateLimitIntervalSec=30s\nLogRateLimitBurst=20000\n\
                 Type=oneshot\nExecStart={} {action}\nTimeoutStartSec={limit}\n\n\
                 [Install]\nWantedBy={wanted}\n",
                crate::units::quoted(&self.rescue.to_string_lossy())
            );
        }
        format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>Label</key>
	<string>{}</string>
	<key>ProgramArguments</key>
	<array>
		<string>{}</string>
		<string>--resume</string>
	</array>
	<key>RunAtLoad</key>
	<true/>
	<key>StandardOutPath</key>
	<string>/Library/Logs/ragon-rescue.log</string>
	<key>StandardErrorPath</key>
	<string>/Library/Logs/ragon-rescue.log</string>
</dict>
</plist>
"#,
            self.name,
            escaped(self.rescue)
        )
    }
}

/// Whether `launchctl print-disabled` names this job as switched off.
#[cfg(unix)]
pub(crate) fn is_off(list: &str, name: &str) -> bool {
    let name = format!("\"{name}\"");
    let line = list.lines().find(|line| line.trim().starts_with(&name));
    // Older versions of macOS print `true` for a job that is off.
    line.is_some_and(|line| line.ends_with("disabled") || line.ends_with("true"))
}

#[cfg(windows)]
impl Job<'_> {
    /// Repeatable.
    pub fn enable(&self) -> Result<()> {
        // Beside the program: only an administrator can change it before it is read.
        let file = self.rescue.with_extension("xml");
        let text = format!("\u{feff}{}", self.definition());
        let bytes: Vec<u8> = text.encode_utf16().flat_map(u16::to_le_bytes).collect();
        files::atomic_write(&file, &bytes).map_err(|error| at(&file, error))?;
        let path = file.to_string_lossy();
        let made = (self.tool)(&["/Create", "/F", "/TN", self.name, "/XML", &path]);
        files::forget(&file)?;
        made.map(|_| ())
    }

    /// Repeatable. The job that is running this very undo is not stopped.
    pub fn remove(&self) -> Result<()> {
        // The tool says "not found" only in the language of the machine, so all names are read.
        let all = (self.tool)(&["/Query", "/FO", "CSV", "/NH"])?;
        if !all.contains(&format!("\"\\{}\"", self.name)) {
            return Ok(());
        }
        (self.tool)(&["/Delete", "/F", "/TN", self.name]).map(|_| ())
    }

    fn state(&self) -> Result<()> {
        let now = (self.tool)(&["/Query", "/XML", "/TN", self.name])
            .map_err(|why| format!("cannot be read: {why}"))?;
        if now.contains("<Enabled>false</Enabled>") {
            return Err("is switched off".into());
        }
        let command = format!("<Command>{}</Command>", escaped(self.rescue));
        let whole = [
            "<BootTrigger",
            "<UserId>S-1-5-18</UserId>",
            "<DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>",
            "<Arguments>--resume</Arguments>",
            &command,
        ]
        .iter()
        .all(|part| now.matches(part).count() == 1);
        // Each of these can keep it from running at a boot.
        let held = [
            "<StartBoundary>",
            "<EndBoundary>",
            "<Delay>",
            "<RunOnlyIfIdle>true",
            "<RunOnlyIfNetworkAvailable>true",
        ]
        .iter()
        .any(|part| now.contains(part));
        if !whole || held {
            return Err("was changed".into());
        }
        Ok(())
    }

    /// The second trigger is for a fast start-up: that is no boot to the task scheduler, although it
    /// ended the sessions of all users.
    fn definition(&self) -> String {
        format!(
            r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <RegistrationInfo>
    <Description>Finishes or undoes a Ragon update that was interrupted.</Description>
  </RegistrationInfo>
  <Triggers>
    <BootTrigger>
      <Enabled>true</Enabled>
    </BootTrigger>
    <EventTrigger>
      <Enabled>true</Enabled>
      <Subscription>&lt;QueryList&gt;&lt;Query Id="0" Path="System"&gt;&lt;Select Path="System"&gt;*[System[Provider[@Name='Microsoft-Windows-Kernel-Boot'] and EventID=27] and EventData[Data[@Name='BootType']='1']]&lt;/Select&gt;&lt;/Query&gt;&lt;/QueryList&gt;</Subscription>
    </EventTrigger>
  </Triggers>
  <Principals>
    <Principal id="Author">
      <UserId>S-1-5-18</UserId>
      <RunLevel>HighestAvailable</RunLevel>
    </Principal>
  </Principals>
  <Settings>
    <MultipleInstancesPolicy>Queue</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>
    <Enabled>true</Enabled>
  </Settings>
  <Actions Context="Author">
    <Exec>
      <Command>{}</Command>
      <Arguments>--resume</Arguments>
    </Exec>
  </Actions>
</Task>
"#,
            escaped(self.rescue)
        )
    }
}

fn escaped(path: &Path) -> String {
    let path = path.to_string_lossy();
    path.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

#[cfg(test)]
mod tests {
    use crate::os;

    #[test]
    fn this_boot_has_one_name() {
        let name = os::boot().unwrap();
        assert!(!name.is_empty());
        assert_eq!(os::boot().unwrap(), name);
    }

    /// Whether it counts a suspend needs a real one (#219); this shows that it runs, in milliseconds.
    #[test]
    fn the_clock_of_the_deadline_counts_milliseconds() {
        let (started, first) = (std::time::Instant::now(), os::elapsed_ms().unwrap());
        std::thread::sleep(std::time::Duration::from_millis(100));
        let passed = os::elapsed_ms().unwrap() - first;
        let limit = started.elapsed().as_millis() + 50;
        assert!(
            passed >= 99 && u128::from(passed) <= limit,
            "{passed} ms of {limit}"
        );
    }

    /// Makes and removes a real task that runs as SYSTEM, so only on request and as an administrator.
    #[cfg(windows)]
    #[test]
    #[ignore = "changes the tasks of this machine"]
    fn the_real_task_is_made_found_changed_and_removed() {
        use super::*;
        struct Gone<'a>(&'a Job<'a>);
        impl Drop for Gone<'_> {
            fn drop(&mut self) {
                let _ = self.0.remove();
            }
        }
        let root = tempfile::tempdir().unwrap();
        let folder = root.path().join("a & b");
        std::fs::create_dir(&folder).unwrap();
        let rescue = folder.join("ragon-rescue.exe");
        std::fs::copy(
            Path::new(&std::env::var_os("SystemRoot").unwrap()).join("System32/whoami.exe"),
            &rescue,
        )
        .unwrap();
        let name = format!("Ragon-Rescue-Test-{}", std::process::id());
        let job = Job {
            name: &name,
            rescue: &rescue,
            tool,
        };
        let _gone = Gone(&job);
        job.verify().unwrap_err();
        for _ in 0..2 {
            job.enable().unwrap();
            job.verify().unwrap();
        }
        assert!(!rescue.with_extension("xml").exists());
        tool(&["/Change", "/TN", &name, "/DISABLE"]).unwrap();
        assert!(job.verify().unwrap_err().contains("switched off"));
        job.enable().unwrap();
        tool(&["/Change", "/TN", &name, "/TR", "C:\\other.exe"]).unwrap();
        assert!(job.verify().unwrap_err().contains("was changed"));
        job.enable().unwrap();
        for _ in 0..2 {
            job.remove().unwrap();
            job.verify().unwrap_err();
        }
    }
}
