//! The forge's scheduled tasks on Windows (owner answer Q24: the nightly backup is a scheduled
//! task): Task Scheduler XML, registered with `schtasks /Create /XML <file> /TN Ragon\forge-<name>`
//! by whoever installs the node. They run with nobody signed in, under the account the engine runs
//! as (Q28), on battery too, and never twice at once.

use std::path::Path;

/// Well-known service accounts log on as such; any other account through S4U (no stored password).
fn logon_type(account: &str) -> &'static str {
    let a = account.to_ascii_uppercase();
    let service = [
        "S-1-5-18",
        "S-1-5-19",
        "S-1-5-20",
        "SYSTEM",
        "NT AUTHORITY\\SYSTEM",
        "NT AUTHORITY\\LOCALSERVICE",
        "NT AUTHORITY\\NETWORKSERVICE",
    ];
    if service.contains(&a.as_str()) || a.starts_with("NT SERVICE\\") { "ServiceAccount" } else { "S4U" }
}

fn xml_escape(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\'', "&apos;")
}

/// The trigger for a task name: `backup` daily 06:30 local, `check` monthly (the 1st, 07:30).
fn trigger(name: &str) -> Option<&'static str> {
    match name {
        "backup" => Some(
            "<CalendarTrigger><StartBoundary>2026-01-01T06:30:00</StartBoundary><Enabled>true</Enabled>\
             <ScheduleByDay><DaysInterval>1</DaysInterval></ScheduleByDay></CalendarTrigger>",
        ),
        "check" => Some(
            "<CalendarTrigger><StartBoundary>2026-01-01T07:30:00</StartBoundary><Enabled>true</Enabled>\
             <ScheduleByMonth><DaysOfMonth><Day>1</Day></DaysOfMonth><Months><January/><February/><March/><April/>\
             <May/><June/><July/><August/><September/><October/><November/><December/></Months></ScheduleByMonth>\
             </CalendarTrigger>",
        ),
        _ => None,
    }
}

/// The task's arguments to `ragon-forge`.
pub fn arguments(name: &str) -> Option<&'static str> {
    match name {
        "backup" => Some("backup"),
        "check" => Some("restore --check"),
        _ => None,
    }
}

/// The XML of task `name` running `program` (ragon-forge.exe) as `account`.
pub fn xml(name: &str, program: &Path, account: &str) -> Option<String> {
    let trigger = trigger(name)?;
    let args = arguments(name)?;
    Some(format!(
        "<?xml version=\"1.0\" encoding=\"UTF-16\"?>\n\
<Task version=\"1.4\" xmlns=\"http://schemas.microsoft.com/windows/2004/02/mit/task\">\n\
  <RegistrationInfo><Description>Ragon forge: {desc}</Description><URI>\\Ragon\\forge-{name}</URI></RegistrationInfo>\n\
  <Triggers>{trigger}</Triggers>\n\
  <Principals><Principal id=\"Author\"><UserId>{user}</UserId><LogonType>{logon}</LogonType><RunLevel>LeastPrivilege</RunLevel></Principal></Principals>\n\
  <Settings>\n\
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>\n\
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>\n\
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>\n\
    <StartWhenAvailable>true</StartWhenAvailable>\n\
    <RunOnlyIfNetworkAvailable>false</RunOnlyIfNetworkAvailable>\n\
    <WakeToRun>false</WakeToRun>\n\
    <ExecutionTimeLimit>PT2H</ExecutionTimeLimit>\n\
    <Enabled>true</Enabled>\n\
  </Settings>\n\
  <Actions Context=\"Author\"><Exec><Command>{program}</Command><Arguments>{args}</Arguments></Exec></Actions>\n\
</Task>\n",
        desc = if name == "backup" { "nightly backup" } else { "monthly restore check" },
        user = xml_escape(account),
        logon = logon_type(account),
        program = xml_escape(&program.to_string_lossy()),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_nightly_backup_runs_with_nobody_signed_in_under_the_engines_account() {
        let x = xml("backup", Path::new(r"C:\Program Files\Ragon\ragon-forge.exe"), "NT SERVICE\\ragon-node").unwrap();
        assert!(x.contains("<LogonType>ServiceAccount</LogonType>"));
        assert!(x.contains("<StartBoundary>2026-01-01T06:30:00</StartBoundary>"));
        assert!(x.contains("<Arguments>backup</Arguments>"));
        assert!(x.contains("<MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>"));
        assert!(x.contains(r"<Command>C:\Program Files\Ragon\ragon-forge.exe</Command>"));
    }

    #[test]
    fn an_ordinary_account_logs_on_without_a_stored_password() {
        let x = xml("check", Path::new("r.exe"), "box\\ragon<x>").unwrap();
        assert!(x.contains("<LogonType>S4U</LogonType>") && x.contains("ragon&lt;x&gt;"));
        assert!(x.contains("<Arguments>restore --check</Arguments>"));
        assert!(xml("tick", Path::new("r.exe"), "a").is_none());
    }
}
