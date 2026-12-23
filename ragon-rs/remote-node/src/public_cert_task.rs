//! The daily renewal of the public certificates on Windows: a Task Scheduler task instead of the
//! Linux user units `ragon-remote-certificate.timer` and `.service` (remote_public_certificate.py
//! `timer_units`). Same schedule: every day at 04:17 UTC with up to 45 minutes of random delay, and
//! a missed run made up when the machine is back (`Persistent=true`). Same command: the renewal of
//! the control plane's certificate (and the relay's, when it has one), here
//! `ragon.exe node remote certificate renew`. It runs with nobody signed in, under the account the
//! engine runs as (Q28, `NT SERVICE\ragon-node`), never twice at once.
//!
//! Registered with `schtasks /Create /TN Ragon\remote-certificate /XML <file> /F` by the elevated
//! step that turns the public certificate on, and removed with `/Delete` when it is turned off.
//! The XML follows the forge's tasks (forge/windows/ragon-forge/src/tasks.rs): a service identity's
//! principal carries no `LogonType`, as Task Scheduler writes SYSTEM's; any other account gets
//! `S4U` (no stored password).

use std::path::Path;

/// The task's path in Task Scheduler.
pub const TASK_NAME: &str = r"Ragon\remote-certificate";
/// The launcher's arguments for the renewal.
pub const RENEW_ARGUMENTS: &str = "node remote certificate renew";
/// The Linux timer's `OnCalendar=*-*-* 04:17:00 UTC` and `RandomizedDelaySec=45min`.
pub const START_BOUNDARY_UTC: &str = "2026-01-01T04:17:00Z";
pub const RANDOM_DELAY: &str = "PT45M";
/// lego's 600 s, the restart's 90 s, and room for the relay's push.
pub const TIME_LIMIT: &str = "PT30M";

fn service_identity(account: &str) -> bool {
    let a = account.to_ascii_uppercase();
    [
        "S-1-5-18",
        "S-1-5-19",
        "S-1-5-20",
        "SYSTEM",
        "NT AUTHORITY\\SYSTEM",
        "NT AUTHORITY\\LOCALSERVICE",
        "NT AUTHORITY\\NETWORKSERVICE",
        "NT AUTHORITY\\LOCAL SERVICE",
        "NT AUTHORITY\\NETWORK SERVICE",
    ]
    .contains(&a.as_str())
        || a.starts_with("NT SERVICE\\")
}

fn xml_escape(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\'', "&apos;")
}

/// The task's XML: `program` (the installed `ragon.exe`) run as `account`.
pub fn task_xml(program: &Path, account: &str) -> String {
    let logon = if service_identity(account) { String::new() } else { "<LogonType>S4U</LogonType>".to_string() };
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-16\"?>\n\
<Task version=\"1.4\" xmlns=\"http://schemas.microsoft.com/windows/2004/02/mit/task\">\n\
  <RegistrationInfo><Description>Ragon remote access: renew the public certificates daily</Description><URI>\\{TASK_NAME}</URI></RegistrationInfo>\n\
  <Triggers><CalendarTrigger><StartBoundary>{START_BOUNDARY_UTC}</StartBoundary><Enabled>true</Enabled><RandomDelay>{RANDOM_DELAY}</RandomDelay><ScheduleByDay><DaysInterval>1</DaysInterval></ScheduleByDay></CalendarTrigger></Triggers>\n\
  <Principals><Principal id=\"Author\"><UserId>{user}</UserId>{logon}<RunLevel>LeastPrivilege</RunLevel></Principal></Principals>\n\
  <Settings>\n\
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>\n\
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>\n\
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>\n\
    <StartWhenAvailable>true</StartWhenAvailable>\n\
    <RunOnlyIfNetworkAvailable>true</RunOnlyIfNetworkAvailable>\n\
    <WakeToRun>false</WakeToRun>\n\
    <ExecutionTimeLimit>{TIME_LIMIT}</ExecutionTimeLimit>\n\
    <Priority>7</Priority>\n\
    <Enabled>true</Enabled>\n\
  </Settings>\n\
  <Actions Context=\"Author\"><Exec><Command>{program}</Command><Arguments>{RENEW_ARGUMENTS}</Arguments></Exec></Actions>\n\
</Task>\n",
        user = xml_escape(account),
        program = xml_escape(&program.to_string_lossy()),
    )
}

/// The file `schtasks /XML` reads: UTF-16LE with its byte-order mark, as the declaration says.
pub fn task_file_bytes(xml: &str) -> Vec<u8> {
    let mut bytes = vec![0xFF, 0xFE];
    for unit in xml.encode_utf16() {
        bytes.extend_from_slice(&unit.to_le_bytes());
    }
    bytes
}

/// `schtasks` from System32, never from the search path.
pub fn schtasks(system_root: Option<&Path>) -> std::path::PathBuf {
    system_root.map(Path::to_path_buf).unwrap_or_else(|| std::path::PathBuf::from(r"C:\Windows")).join("System32").join("schtasks.exe")
}

/// The arguments that register the task from its XML file, replacing an earlier one.
pub fn create_args(xml_file: &Path) -> Vec<String> {
    vec!["/Create".into(), "/TN".into(), TASK_NAME.into(), "/XML".into(), xml_file.to_string_lossy().into_owned(), "/F".into()]
}

/// The arguments that remove it (`remote certificate off`, `remote remove`).
pub fn delete_args() -> Vec<String> {
    vec!["/Delete".into(), "/TN".into(), TASK_NAME.into(), "/F".into()]
}

/// The arguments that ask for its state (`timer_state` of the Python), read by [`task_state`].
pub fn query_args() -> Vec<String> {
    vec!["/Query".into(), "/TN".into(), TASK_NAME.into(), "/FO".into(), "CSV".into(), "/NH".into()]
}

/// The state from `schtasks /Query /FO CSV /NH`: `"Ragon\remote-certificate","<next run>","Ready"`
/// gives `ready`; a failed query (no task) gives `absent`.
pub fn task_state(exit_code: i32, stdout: &str) -> String {
    if exit_code != 0 {
        return "absent".into();
    }
    stdout
        .lines()
        .find(|line| !line.trim().is_empty())
        .and_then(|line| line.trim().rsplit(',').next())
        .map(|status| status.trim().trim_matches('"').to_ascii_lowercase())
        .filter(|status| !status.is_empty())
        .unwrap_or_else(|| "unknown".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_task_runs_the_renewal_daily_as_the_engine_account() {
        let xml = task_xml(Path::new(r"C:\Program Files\Ragon\ragon.exe"), r"NT SERVICE\ragon-node");
        assert!(xml.contains(r"<UserId>NT SERVICE\ragon-node</UserId><RunLevel>LeastPrivilege</RunLevel>"), "{xml}");
        assert!(!xml.contains("LogonType"), "a service identity has no logon type");
        assert!(xml.contains("<StartBoundary>2026-01-01T04:17:00Z</StartBoundary>"));
        assert!(xml.contains("<RandomDelay>PT45M</RandomDelay><ScheduleByDay><DaysInterval>1</DaysInterval>"));
        assert!(xml.contains("<StartWhenAvailable>true</StartWhenAvailable>"), "a missed run is made up, as Persistent=true");
        assert!(xml.contains("<MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>"));
        assert!(xml.contains(r"<Command>C:\Program Files\Ragon\ragon.exe</Command><Arguments>node remote certificate renew</Arguments>"));
        assert!(xml.contains(r"<URI>\Ragon\remote-certificate</URI>"));
        let other = task_xml(Path::new(r"C:\R&D\ragon.exe"), "owner");
        assert!(other.contains("<UserId>owner</UserId><LogonType>S4U</LogonType>"));
        assert!(other.contains(r"<Command>C:\R&amp;D\ragon.exe</Command>"));
        assert!(!task_xml(Path::new("r"), "SYSTEM").contains("LogonType"));
    }

    #[test]
    fn the_task_file_is_utf16_with_its_mark() {
        let bytes = task_file_bytes("<a>é</a>");
        assert_eq!(&bytes[..4], &[0xFF, 0xFE, b'<', 0]);
        let units: Vec<u16> = bytes[2..].chunks(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
        assert_eq!(String::from_utf16(&units).unwrap(), "<a>é</a>");
    }

    #[test]
    fn schtasks_commands_and_state() {
        assert_eq!(schtasks(Some(Path::new(r"D:\Win"))), Path::new(r"D:\Win").join("System32").join("schtasks.exe"));
        assert_eq!(create_args(Path::new("t.xml")), ["/Create", "/TN", r"Ragon\remote-certificate", "/XML", "t.xml", "/F"]);
        assert_eq!(delete_args(), ["/Delete", "/TN", r"Ragon\remote-certificate", "/F"]);
        assert_eq!(query_args(), ["/Query", "/TN", r"Ragon\remote-certificate", "/FO", "CSV", "/NH"]);
        assert_eq!(task_state(0, "\r\n\"\\Ragon\\remote-certificate\",\"16/12/2026 04:31:00\",\"Ready\"\r\n"), "ready");
        assert_eq!(task_state(0, "\"\\Ragon\\remote-certificate\",\"N/A\",\"Disabled\""), "disabled");
        assert_eq!(task_state(1, "ERROR: The system cannot find the file specified."), "absent");
        assert_eq!(task_state(0, ""), "unknown");
    }

    #[test]
    fn only_service_identities_run_without_a_logon_type() {
        for account in ["S-1-5-18", "s-1-5-19", "S-1-5-20", "system", "NT AUTHORITY\\SYSTEM", "nt authority\\local service", "NT AUTHORITY\\NetworkService", "NT SERVICE\\anything"] {
            assert!(service_identity(account), "{account}");
            assert!(!task_xml(Path::new("r"), account).contains("S4U"), "{account}");
        }
        for account in ["", "owner", "DOMAIN\\SYSTEM", "NT SERVICES\\x", "NT AUTHORITY\\Authenticated Users", "S-1-5-21-1"] {
            assert!(!service_identity(account), "{account}");
            assert!(task_xml(Path::new("r"), account).contains("<LogonType>S4U</LogonType>"), "{account}");
        }
    }

    #[test]
    fn every_xml_special_character_is_escaped_in_the_account_and_the_program() {
        let xml = task_xml(Path::new("C:\\a&b<c>\\\"d'.exe"), "o&<>\"'");
        assert!(xml.contains("<UserId>o&amp;&lt;&gt;&quot;&apos;</UserId>"), "{xml}");
        assert!(xml.contains("<Command>C:\\a&amp;b&lt;c&gt;\\&quot;d&apos;.exe</Command>"), "{xml}");
        assert!(xml.matches('<').count() == xml.matches('>').count());
    }

    #[test]
    fn the_state_survives_odd_query_output() {
        assert_eq!(task_state(0, "\n\n  \"t\",\"n\",\"Running\"  \n"), "running");
        assert_eq!(task_state(0, "t,n,Ready"), "ready");
        assert_eq!(task_state(0, "\"t\",\"n\","), "unknown", "an empty last column");
        assert_eq!(task_state(0, "\"t\",\"n\",\"\""), "unknown");
        assert_eq!(task_state(0, "  \r\n \n"), "unknown");
        assert_eq!(task_state(-1, "\"t\",\"n\",\"Ready\""), "absent", "any failure exit");
        assert_eq!(schtasks(None), Path::new(r"C:\Windows").join("System32").join("schtasks.exe"));
    }
}
