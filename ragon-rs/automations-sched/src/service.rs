//! The service wrappers that keep the loop alive on macOS and Windows (spec §4.2, AU-8).
//!
//! Everything here is a pure generator: it turns a [`ServiceSpec`] into the text a service manager
//! reads (a launchd property list, a Task Scheduler definition, the `sc.exe` command lines of a
//! Windows service). Nothing touches the machine, so the golden tests run on any platform; the
//! installers that register the output (`launchctl bootstrap`, `schtasks /Create /XML`, `sc.exe`)
//! are separate and belong to the machine rows.

/// What a command behind `[features] automations_wave2` says while the switch is off.
pub const WAVE2_OFF: &str = "off: set `automations_wave2 = true` under [features] in config.toml";

/// `[features] automations_wave2` of `<codex_home>/config.toml`; off unless it is exactly `true`
/// (no file, an unreadable or broken one, or another value leave it off).
pub fn wave2_enabled(codex_home: &std::path::Path) -> bool {
    let Ok(text) = std::fs::read_to_string(codex_home.join("config.toml")) else {
        return false;
    };
    text.parse::<toml_edit::DocumentMut>()
        .ok()
        .and_then(|doc| doc.get("features")?.get("automations_wave2")?.as_bool())
        .unwrap_or(false)
}

/// launchd label of the scheduler unit (§4.2).
pub const LAUNCHD_LABEL: &str = "ai.dreamference.ragon-automations";
/// File name of the Linux client's systemd user unit (§4.2).
pub const SYSTEMD_UNIT_NAME: &str = "ragon-automations.service";
/// Name of the Task Scheduler task of a Windows client (§4.2).
pub const WINDOWS_TASK_NAME: &str = "Ragon automations";
/// Name of the Windows service that hosts the loop when no `RagonNode` service does.
pub const WINDOWS_SERVICE_NAME: &str = "RagonAutomations";

/// What the unit starts and where it keeps its state. Paths are plain strings so a unit for one
/// platform can be generated, and tested, on another.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServiceSpec {
    /// The scheduler program: `ragon-automations` with `serve`, or `ragon-automations-serve`.
    pub program: String,
    pub args: Vec<String>,
    /// `CODEX_HOME` of the store the loop serves.
    pub codex_home: String,
    /// The home directory of the account the loop runs as.
    pub home: String,
    /// The account of a system-level unit (a LaunchDaemon's `UserName`, a service's `obj=`).
    pub account: Option<String>,
    /// Where the loop's stdout and stderr go (macOS), a directory.
    pub log_dir: String,
}

fn xml_escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            c => out.push(c),
        }
    }
    out
}

const PLIST_TEMPLATE: &str = r####"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Label</key>
    <string>{LAUNCHD_LABEL}</string>
{user}    <key>ProgramArguments</key>
    <array>
{argv}    </array>
    <key>EnvironmentVariables</key>
    <dict>
        <key>CODEX_HOME</key>
        <string>{codex_home}</string>
        <key>HOME</key>
        <string>{home}</string>
    </dict>
    <key>RunAtLoad</key>
    <true/>
    <key>KeepAlive</key>
    <true/>
    <key>ThrottleInterval</key>
    <integer>10</integer>
    <key>ProcessType</key>
    <string>Background</string>
    <key>StandardOutPath</key>
    <string>{log}/ragon-automations.out.log</string>
    <key>StandardErrorPath</key>
    <string>{log}/ragon-automations.err.log</string>
</dict>
</plist>
"####;

fn launchd_plist(spec: &ServiceSpec, user_name: Option<&str>) -> String {
    let mut argv = vec![spec.program.clone()];
    argv.extend(spec.args.iter().cloned());
    let argv: String = argv.iter().map(|item| format!("        <string>{}</string>\n", xml_escape(item))).collect();
    let user = user_name.map_or_else(String::new, |name| format!("    <key>UserName</key>\n    <string>{}</string>\n", xml_escape(name)));
    let log = xml_escape(spec.log_dir.trim_end_matches('/'));
    PLIST_TEMPLATE
        .replace("{LAUNCHD_LABEL}", LAUNCHD_LABEL)
        .replace("{user}", &user)
        .replace("{argv}", &argv)
        .replace("{codex_home}", &xml_escape(&spec.codex_home))
        .replace("{home}", &xml_escape(&spec.home))
        .replace("{log}", &log)
}

/// The client's LaunchAgent: `RunAtLoad` + `KeepAlive`, loaded at the owner's login.
pub fn launchd_agent_plist(spec: &ServiceSpec) -> String {
    launchd_plist(spec, None)
}

/// The same loop as a LaunchDaemon (`/Library/LaunchDaemons`) for a machine where nobody signs in:
/// launchd starts it at boot under `spec.account`, with no login session (AX7 acceptance). A missing
/// or root account is refused: the daemon must not run as root.
pub fn launchd_daemon_plist(spec: &ServiceSpec) -> Result<String, String> {
    let account = spec.account.as_deref().map(str::trim).filter(|name| !name.is_empty() && *name != "root");
    let Some(account) = account else {
        return Err("a LaunchDaemon needs a non-root account (UserName)".to_string());
    };
    Ok(launchd_plist(spec, Some(account)))
}

/// Quotes one argument for a Windows command line (the rules of `CommandLineToArgvW`).
pub fn windows_quote(arg: &str) -> String {
    if !arg.is_empty() && !arg.chars().any(|c| c == ' ' || c == '\t' || c == '"') {
        return arg.to_string();
    }
    let mut out = String::from("\"");
    let mut backslashes = 0usize;
    for ch in arg.chars() {
        match ch {
            '\\' => backslashes += 1,
            '"' => {
                out.push_str(&"\\".repeat(backslashes * 2 + 1));
                out.push('"');
                backslashes = 0;
            }
            c => {
                out.push_str(&"\\".repeat(backslashes));
                backslashes = 0;
                out.push(c);
            }
        }
    }
    out.push_str(&"\\".repeat(backslashes * 2));
    out.push('"');
    out
}

const TASK_TEMPLATE: &str = r####"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.4" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <RegistrationInfo>
    <URI>\{WINDOWS_TASK_NAME}</URI>
  </RegistrationInfo>
  <Triggers>
    <LogonTrigger>
      <Enabled>true</Enabled>
      <UserId>{user}</UserId>
    </LogonTrigger>
  </Triggers>
  <Principals>
    <Principal id="Author">
      <UserId>{user}</UserId>
      <LogonType>InteractiveToken</LogonType>
      <RunLevel>LeastPrivilege</RunLevel>
    </Principal>
  </Principals>
  <Settings>
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <StartWhenAvailable>true</StartWhenAvailable>
    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>
    <RestartOnFailure>
      <Interval>PT1M</Interval>
      <Count>999</Count>
    </RestartOnFailure>
  </Settings>
  <Actions Context="Author">
    <Exec>
      <Command>{program}</Command>
{arguments}    </Exec>
  </Actions>
</Task>
"####;

/// The Task Scheduler definition of a Windows client (§4.2): an at-logon trigger, `LeastPrivilege`
/// (`/RL LIMITED`), restart on failure, no time limit. Register it with
/// `schtasks /Create /TN "Ragon automations" /XML <file>` from the interactive installer only
/// (WINDOWS_NODE:111: a task created over SSH did not run). `user` is the account that logs on.
pub fn windows_task_xml(spec: &ServiceSpec, user: &str) -> String {
    let arguments = spec.args.iter().map(|arg| windows_quote(arg)).collect::<Vec<_>>().join(" ");
    let arguments = if arguments.is_empty() { String::new() } else { format!("      <Arguments>{}</Arguments>\n", xml_escape(&arguments)) };
    let (user, program) = (xml_escape(user), xml_escape(&spec.program));
    TASK_TEMPLATE
        .replace("{WINDOWS_TASK_NAME}", WINDOWS_TASK_NAME)
        .replace("{user}", &user)
        .replace("{program}", &program)
        .replace("{arguments}", &arguments)
        .replace('\n', "\r\n")
}

/// `schtasks /XML` reads UTF-16 with a byte-order mark.
pub fn utf16le_with_bom(text: &str) -> Vec<u8> {
    let mut out = vec![0xFF, 0xFE];
    for unit in text.encode_utf16() {
        out.extend_from_slice(&unit.to_le_bytes());
    }
    out
}

/// The `sc.exe` argument lists that register the loop as a Windows service starting at boot with
/// nobody signed in and restarted by the service manager on failure. `spec.account` is a dedicated
/// non-administrator account; SYSTEM is refused (the node service also runs under a dedicated
/// account, WINDOWS_NODE). A host that already runs the `RagonNode` service needs none of this: the
/// loop lives inside it.
pub fn windows_service_commands(spec: &ServiceSpec) -> Result<Vec<Vec<String>>, String> {
    let account = spec.account.as_deref().map(str::trim).filter(|name| !name.is_empty());
    let Some(account) = account else {
        return Err("a Windows service needs a service account".to_string());
    };
    let lowered = account.to_ascii_lowercase();
    if lowered == "localsystem" || lowered == "system" || lowered.ends_with("\\system") {
        return Err("the scheduler service must not run as SYSTEM".to_string());
    }
    let mut command_line = vec![
        windows_quote(&spec.program),
        "--service".to_owned(),
        windows_quote(&spec.home),
        windows_quote(&spec.codex_home),
    ];
    command_line.extend(spec.args.iter().map(|arg| windows_quote(arg)));
    let list = |items: &[&str]| items.iter().map(|item| (*item).to_string()).collect::<Vec<_>>();
    let name = WINDOWS_SERVICE_NAME;
    Ok(vec![
        vec![
            list(&["create", name, "binPath="]),
            vec![command_line.join(" ")],
            list(&["start=", "delayed-auto", "obj="]),
            vec![account.to_string()],
            list(&["DisplayName=", "Ragon automations"]),
        ]
        .concat(),
        list(&["description", name, "Runs scheduled Ragon automations"]),
        list(&["failure", name, "reset=", "86400", "actions=", "restart/5000/restart/5000/restart/30000"]),
        list(&["failureflag", name, "1"]),
    ])
}

/// One `ExecStart=` word: `%` and `$` doubled so systemd does not expand them, and double-quoted
/// when it holds whitespace, a quote or a backslash. A control character cannot be quoted safely
/// and is refused, so a path can never add a line to the unit.
fn systemd_word(text: &str) -> Result<String, String> {
    systemd_quoted(text, true)
}

/// One `Environment=` assignment word: `%` is doubled (specifiers expand there) but `$` is left
/// alone, since a dollar in an `Environment=` value is literal, not a variable reference.
fn systemd_env_word(text: &str) -> Result<String, String> {
    systemd_quoted(text, false)
}

fn systemd_quoted(text: &str, exec_line: bool) -> Result<String, String> {
    if text.is_empty() || text.chars().any(char::is_control) {
        return Err("a systemd unit cannot hold an empty or control-character value".to_string());
    }
    let text = text.replace('%', "%%");
    let text = if exec_line { text.replace('$', "$$") } else { text };
    if text.chars().any(|c| c.is_whitespace() || c == '"' || c == '\'' || c == '\\') {
        Ok(format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\"")))
    } else {
        Ok(text)
    }
}

/// The Linux client's `ragon-automations.service` systemd user unit: the loop alone, for a machine
/// with no `ragon web` (§4.2). `Restart=on-failure`, so a crash restarts it and `systemctl stop`
/// does not; started at the user's login, or at boot where lingering is on. The log settings are
/// those of every Ragon unit (LOGGING §3.3).
pub fn systemd_user_unit(spec: &ServiceSpec) -> Result<String, String> {
    let mut exec = vec![systemd_word(&spec.program)?];
    for arg in &spec.args {
        exec.push(systemd_word(arg)?);
    }
    let codex_home = systemd_env_word(&format!("CODEX_HOME={}", spec.codex_home))?;
    let home = systemd_env_word(&format!("HOME={}", spec.home))?;
    Ok(format!(
        "[Unit]\nDescription=Ragon automations scheduler\nAfter=network.target\n\n[Service]\nSyslogIdentifier=ragon-automations\nEnvironmentFile=-%h/.config/dreamference/log.env\nLogExtraFields=RAGON_COMPONENT=automations\nLogRateLimitIntervalSec=30s\nLogRateLimitBurst=20000\nLimitCORE=0\nType=simple\nExecStart={}\nEnvironment={codex_home}\nEnvironment={home}\nRestart=on-failure\nRestartSec=10\n\n[Install]\nWantedBy=default.target\n",
        exec.join(" ")
    ))
}
