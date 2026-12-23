//! The boot job (§7 of the spec, tracker #1255): at every start of the machine, before anybody signs in,
//! root or SYSTEM runs `ragon-rescue --resume`, which finishes or undoes what was interrupted. One job
//! serves every installation. Nothing depends on it alone: while it does not run, the guards refuse.

use crate::Result;
use crate::files::{self, at};
use std::path::Path;
#[cfg(unix)]
use std::path::PathBuf;
use std::process::Command;

/// Runs the system's own tool for such jobs, `launchctl` or `schtasks`, and returns what it printed.
pub type Tool = fn(&[&str]) -> Result<String>;

pub(crate) const NAME: &str = if cfg!(windows) {
    "Ragon-Rescue"
} else {
    "ai.dreamference.ragon-rescue"
};

pub(crate) struct Job<'a> {
    pub name: &'a str,
    pub rescue: &'a Path,
    /// `/Library/LaunchDaemons`; Windows keeps its tasks itself.
    #[cfg(unix)]
    pub folder: Option<&'a PathBuf>,
    pub tool: Tool,
}

pub(crate) fn tool(args: &[&str]) -> Result<String> {
    let program = if cfg!(windows) {
        let root = std::env::var_os("SystemRoot").ok_or("%SystemRoot% is not set")?;
        Path::new(&root).join("System32/schtasks.exe")
    } else {
        "/bin/launchctl".into()
    };
    let done = Command::new(&program)
        .args(args)
        .output()
        .map_err(|error| at(&program, error))?;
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
    fn file(&self) -> Result<PathBuf> {
        let folder = self.folder.ok_or("no folder for launchd definitions")?;
        Ok(folder.join(format!("{}.plist", self.name)))
    }

    /// Repeatable. launchd reads it at the next boot; loading it now would run it in the middle of the
    /// set-up.
    pub fn enable(&self) -> Result<()> {
        let file = self.file()?;
        files::atomic_write(&file, self.definition().as_bytes())
            .map_err(|error| at(&file, error))?;
        crate::os::publish(&file).map_err(|error| at(&file, error))?;
        // Somebody may have switched off a job of this name; launchd remembers that without its file.
        (self.tool)(&["enable", &format!("system/{}", self.name)]).map(|_| ())
    }

    /// Repeatable. The job that is running this very undo is not stopped.
    pub fn remove(&self) -> Result<()> {
        files::forget(&self.file()?)
    }

    fn state(&self) -> Result<()> {
        match std::fs::read_to_string(self.file()?) {
            Ok(now) if now == self.definition() => {}
            Ok(_) => return Err("was changed".into()),
            Err(error) => return Err(format!("cannot be read: {error}")),
        }
        let off = (self.tool)(&["print-disabled", "system"])?;
        let name = format!("\"{}\"", self.name);
        let line = off.lines().find(|line| line.trim().starts_with(&name));
        // Older versions of macOS print `true` for a job that is off.
        if line.is_some_and(|line| line.ends_with("disabled") || line.ends_with("true")) {
            return Err("is switched off".into());
        }
        Ok(())
    }

    fn definition(&self) -> String {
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
