//! The forge's scheduled tasks on Windows (owner answer Q24: the nightly backup is a scheduled
//! task): Task Scheduler XML, registered with `schtasks /Create /XML <file> /TN Ragon\forge-<name>`
//! by whoever installs the node. They run with nobody signed in, under the account the engine runs
//! as (Q28), on battery too, and never twice at once.

use std::path::Path;

/// The principal's `LogonType`: none for a service identity (SYSTEM, LocalService, NetworkService
/// and the per-service `NT SERVICE\<name>` accounts the engine runs as, I2), whose principal is
/// the account alone, as Task Scheduler writes it for SYSTEM; `S4U` (no stored password) for any
/// other account. The schema's `logonType` has no value for a service account (S4U, Password,
/// InteractiveToken only).
fn logon_type(account: &str) -> Option<&'static str> {
    let a = account.to_ascii_uppercase();
    let service = [
        "S-1-5-18",
        "S-1-5-19",
        "S-1-5-20",
        "SYSTEM",
        "NT AUTHORITY\\SYSTEM",
        "NT AUTHORITY\\LOCALSERVICE",
        "NT AUTHORITY\\NETWORKSERVICE",
        "NT AUTHORITY\\LOCAL SERVICE",
        "NT AUTHORITY\\NETWORK SERVICE",
    ];
    if service.contains(&a.as_str()) || a.starts_with("NT SERVICE\\") { None } else { Some("S4U") }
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
    xml_from(name, program, account, None).ok().flatten()
}

/// Whether `start` is a local `YYYY-MM-DDTHH:MM:SS` time, the form `StartBoundary` takes here.
fn is_local_time(start: &str) -> bool {
    let b = start.as_bytes();
    b.len() == 19
        && b.iter().enumerate().all(|(i, c)| match i {
            4 | 7 => *c == b'-',
            10 => *c == b'T',
            13 | 16 => *c == b':',
            _ => c.is_ascii_digit(),
        })
}

/// As `xml`, for a drill at `start` (minutes from now): the backup's daily trigger with its first
/// run moved there, the check's monthly trigger replaced by one run there. Ok(None) for an unknown
/// task name.
pub fn xml_from(name: &str, program: &Path, account: &str, start: Option<&str>) -> Result<Option<String>, String> {
    if let Some(start) = start.filter(|s| !is_local_time(s)) {
        return Err(format!("--start {start:?} is not a local time YYYY-MM-DDTHH:MM:SS"));
    }
    let Some(trigger) = trigger(name) else { return Ok(None) };
    let trigger = match start {
        // The daily backup keeps its own trigger, first run at `start`.
        Some(start) if name == "backup" => {
            let at = trigger.find("<StartBoundary>").unwrap_or(0) + "<StartBoundary>".len();
            format!("{}{start}{}", &trigger[..at], &trigger[at + 19..])
        }
        // The monthly check runs on the 1st only, so a drill on any other day gets one run at
        // `start` instead.
        Some(start) => {
            format!("<TimeTrigger><StartBoundary>{start}</StartBoundary><Enabled>true</Enabled></TimeTrigger>")
        }
        None => trigger.to_string(),
    };
    let Some(args) = arguments(name) else { return Ok(None) };
    Ok(Some(format!(
        "<?xml version=\"1.0\" encoding=\"UTF-16\"?>\n\
<Task version=\"1.4\" xmlns=\"http://schemas.microsoft.com/windows/2004/02/mit/task\">\n\
  <RegistrationInfo><Description>Ragon forge: {desc}</Description><URI>\\Ragon\\forge-{name}</URI></RegistrationInfo>\n\
  <Triggers>{trigger}</Triggers>\n\
  <Principals><Principal id=\"Author\"><UserId>{user}</UserId>{logon}<RunLevel>LeastPrivilege</RunLevel></Principal></Principals>\n\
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
        logon = logon_type(account).map(|t| format!("<LogonType>{t}</LogonType>")).unwrap_or_default(),
        program = xml_escape(&program.to_string_lossy()),
    )))
}

/// The bytes of a task file: UTF-16LE with its byte-order mark, as the declaration says and as
/// Task Scheduler writes its own (`schtasks /Create /XML` reads them as they are).
pub fn file_bytes(xml: &str) -> Vec<u8> {
    let mut bytes = vec![0xFF, 0xFE];
    bytes.extend(xml.encode_utf16().flat_map(u16::to_le_bytes));
    bytes
}

#[cfg(test)]
mod tests {
    use super::*;

    const LOGON_TYPES: [&str; 3] = ["S4U", "Password", "InteractiveToken"];
    const PRINCIPAL: [&str; 7] =
        ["UserId", "LogonType", "GroupId", "DisplayName", "RunLevel", "ProcessTokenSidType", "RequiredPrivileges"];
    const SETTINGS: [&str; 8] = [
        "MultipleInstancesPolicy",
        "DisallowStartIfOnBatteries",
        "StopIfGoingOnBatteries",
        "StartWhenAvailable",
        "RunOnlyIfNetworkAvailable",
        "WakeToRun",
        "ExecutionTimeLimit",
        "Enabled",
    ];

    /// Checks a task against the Task Scheduler schema's rules that this XML exercises: well
    /// formed, in the task namespace, one principal whose children come in the schema's order with
    /// a `LogonType` from its enumeration, known settings, one Exec action. Returns the principal's
    /// children.
    fn validate(xml: &str) -> Vec<(String, String)> {
        let doc = roxmltree::Document::parse(xml).expect("well-formed XML");
        let ns = "http://schemas.microsoft.com/windows/2004/02/mit/task";
        let task = doc.root_element();
        assert_eq!((task.tag_name().namespace(), task.tag_name().name()), (Some(ns), "Task"));
        let child = |n: roxmltree::Node<'_, '_>, name: &str| n.children().filter(|c| c.has_tag_name(name)).count();
        for name in ["RegistrationInfo", "Triggers", "Principals", "Settings", "Actions"] {
            assert_eq!(child(task, name), 1, "{name}");
        }
        let principals = task.children().find(|c| c.has_tag_name("Principals")).unwrap();
        assert_eq!(child(principals, "Principal"), 1);
        let principal = principals.children().find(|c| c.has_tag_name("Principal")).unwrap();
        let parts: Vec<(String, String)> = principal
            .children()
            .filter(|c| c.is_element())
            .map(|c| (c.tag_name().name().to_string(), c.text().unwrap_or_default().to_string()))
            .collect();
        let order: Vec<usize> =
            parts.iter().map(|(n, _)| PRINCIPAL.iter().position(|p| p == n).expect("a principal element")).collect();
        assert!(order.windows(2).all(|w| w[0] < w[1]), "principal order {parts:?}");
        for (name, value) in &parts {
            if name == "LogonType" {
                assert!(LOGON_TYPES.contains(&value.as_str()), "LogonType {value} is not in the schema");
            }
            if name == "RunLevel" {
                assert!(["LeastPrivilege", "HighestAvailable"].contains(&value.as_str()));
            }
        }
        let settings = task.children().find(|c| c.has_tag_name("Settings")).unwrap();
        for s in settings.children().filter(|c| c.is_element()) {
            assert!(SETTINGS.contains(&s.tag_name().name()), "setting {}", s.tag_name().name());
        }
        let actions = task.children().find(|c| c.has_tag_name("Actions")).unwrap();
        assert_eq!(child(actions, "Exec"), 1);
        parts
    }

    #[test]
    fn the_nightly_backup_runs_under_the_engines_service_identity() {
        let x = xml("backup", Path::new(r"C:\Program Files\Ragon\ragon-forge.exe"), "NT SERVICE\\ragon-node").unwrap();
        let principal = validate(&x);
        assert_eq!(principal[0], ("UserId".to_string(), "NT SERVICE\\ragon-node".to_string()));
        assert!(principal.iter().all(|(n, _)| n != "LogonType"), "a service identity has no LogonType");
        assert!(x.contains("<StartBoundary>2026-01-01T06:30:00</StartBoundary>"));
        assert!(x.contains("<Arguments>backup</Arguments>"));
        assert!(x.contains("<MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>"));
        assert!(x.contains(r"<Command>C:\Program Files\Ragon\ragon-forge.exe</Command>"));
        for system in ["S-1-5-18", "NT AUTHORITY\\SYSTEM", "nt authority\\local service"] {
            assert!(validate(&xml("check", Path::new("r.exe"), system).unwrap()).iter().all(|(n, _)| n != "LogonType"));
        }
    }

    #[test]
    fn a_drill_moves_only_the_first_run() {
        let x = xml_from("backup", Path::new("r.exe"), "NT SERVICE\\ragon-node", Some("2026-12-16T10:05:00"))
            .unwrap()
            .unwrap();
        validate(&x);
        assert!(x.contains("<StartBoundary>2026-12-16T10:05:00</StartBoundary><Enabled>true</Enabled>"));
        assert!(x.contains("<DaysInterval>1</DaysInterval>"));
        assert!(xml_from("backup", Path::new("r.exe"), "a", Some("10:05")).is_err());
        // The check's drill on a mid-month day runs that day, once, not on the 1st.
        let c = xml_from("check", Path::new("r.exe"), "NT SERVICE\\ragon-node", Some("2026-12-16T10:05:00"))
            .unwrap()
            .unwrap();
        validate(&c);
        let doc = roxmltree::Document::parse(&c).unwrap();
        let triggers = doc.descendants().find(|n| n.has_tag_name("Triggers")).unwrap();
        let kinds: Vec<&str> = triggers.children().filter(|n| n.is_element()).map(|n| n.tag_name().name()).collect();
        assert_eq!(kinds, ["TimeTrigger"]);
        let start = doc.descendants().find(|n| n.has_tag_name("StartBoundary")).and_then(|n| n.text());
        assert_eq!(start, Some("2026-12-16T10:05:00"));
        assert!(!c.contains("ScheduleByMonth") && !c.contains("<Day>"));
        let monthly = xml("check", Path::new("r.exe"), "a").unwrap();
        assert!(monthly.contains("<Day>1</Day>"), "without --start the check stays monthly");
        let bytes = file_bytes("<a/>");
        assert_eq!(bytes, [0xFF, 0xFE, b'<', 0, b'a', 0, b'/', 0, b'>', 0]);
    }

    #[test]
    fn an_ordinary_account_logs_on_without_a_stored_password() {
        let x = xml("check", Path::new("r.exe"), "box\\ragon<x>").unwrap();
        let principal = validate(&x);
        assert!(principal.contains(&("LogonType".to_string(), "S4U".to_string())));
        assert!(x.contains("ragon&lt;x&gt;"));
        assert!(x.contains("<Arguments>restore --check</Arguments>"));
        assert!(xml("tick", Path::new("r.exe"), "a").is_none());
    }
}
