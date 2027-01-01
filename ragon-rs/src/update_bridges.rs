//! The phone bridges that an older version left on at a secondary: they run only on the primary, so an
//! update stops them and says how to go on there (specs/DREAMFERENCE_RAGON_BRIDGES_ON_PRIMARY.md §6).
//! Linux only: elsewhere the bridges are no units, and the supervised one reads the role by itself.

use std::io::Write;
use std::path::Path;
use std::process::Stdio;

const CHAT: &str = "ragon-chat.service";
const MATRIX: &str = "ragon-matrix-proxy.socket";
const MATRIX_PROXY: &str = "ragon-matrix-proxy.service";
/// Under the home: what was said, kept for the user.
const MOVED: &str = ".local/share/dreamference/bridges-moved.txt";

fn systemctl(args: &[&str]) -> Option<(bool, String)> {
    let done = ragon_safegit::programs::start("systemctl").args(args).stdin(Stdio::null()).stderr(Stdio::null()).output().ok()?;
    Some((done.status.success(), String::from_utf8_lossy(&done.stdout).trim().to_owned()))
}

/// Whether a unit of this user is set up in `home` and on, now or at the next start. One that the service
/// manager says nothing of counts as on: stopping it then names the command.
fn is_on(home: &Path, unit: &str) -> bool {
    let said = |word| systemctl(&["--user", word, unit]).map(|(_, said)| said).unwrap_or_default();
    home.join(".config/systemd/user").join(unit).exists()
        && (said("is-enabled").starts_with("enabled") || !matches!(said("is-active").as_str(), "inactive" | "failed" | "unknown"))
}

/// Stops a unit for good. Where that fails, its command is named.
fn stop(unit: &str) -> bool {
    let stopped = systemctl(&["--user", "disable", "--now", unit]).is_some_and(|(done, _)| done);
    if !stopped {
        eprintln!("⚠️  {unit} is a phone bridge, which runs only on the primary node, and it could not be stopped here. Run `systemctl --user disable --now {unit}`");
    }
    stopped
}

/// The running Signal services, as the `--name NAME` of each (empty for the first one).
fn signal_names() -> Vec<String> {
    let listed = systemctl(&["list-units", "--plain", "--no-legend", "--full", "ragon-signal.service", "ragon-signal@*.service"]);
    let (_, listed) = listed.unwrap_or_default();
    let unit = |line: &str| {
        let name = line.split_whitespace().next()?.strip_prefix("ragon-signal")?.strip_suffix(".service")?;
        Some(name.strip_prefix('@').map(|name| format!(" --name {name}")).unwrap_or_default())
    };
    listed.lines().filter_map(unit).collect()
}

/// On a secondary stops the bridges of this user, and says for each where it runs now. Signal's service
/// belongs to the system: it takes root, so its command is named. Nothing of a bridge is deleted.
pub fn stop_on_secondary(home: &Path, admin: Option<&Path>, browse: &dyn Fn(&str) -> Option<String>) {
    let ragon_node_locator::NodeRole::Secondary { primary_id } = ragon_node_locator::node_role(home) else {
        return;
    };
    let mut moved: Vec<(&str, String)> = Vec::new();
    if is_on(home, CHAT) && stop(CHAT) {
        let chat = ragon_chat::store::chat_dir(&home.join(".ragon"));
        let before = moved.len();
        if ragon_chat::store::TelegramConfig::load(&chat).is_some() {
            moved.push(("The Telegram bridge was stopped", "run `ragon chat telegram setup` with the same bot token, then `ragon chat start`. Your pairings are kept; threads start fresh.".into()));
        }
        if ragon_chat::store::DiscordConfig::load(&chat).is_some() {
            moved.push(("The Discord bridge was stopped", "run `ragon chat discord setup` with the same bot token, then `ragon chat start`. Your pairings are kept; threads start fresh.".into()));
        }
        if moved.len() == before {
            moved.push(("The chat bridge was stopped", "set up its messenger with `ragon chat`, then run `ragon chat start`.".into()));
        }
    }
    if is_on(home, MATRIX) && stop(MATRIX) {
        systemctl(&["--user", "stop", MATRIX_PROXY]);
        // The homeserver's container and its way in from the network; it says itself what it did.
        if let Some(admin) = admin {
            let done = ragon_safegit::programs::given(admin).and_then(|mut admin| admin.args(["matrix", "stop"]).stdin(Stdio::null()).status());
            if !done.is_ok_and(|done| done.success()) {
                eprintln!("⚠️  The Matrix homeserver may still run here. Run `ragon-admin matrix stop`");
            }
        }
        moved.push((
            "The Matrix bridge was stopped",
            "run `ragon-admin matrix start`, then `ragon-admin matrix add-user` for each user. The old rooms stay on this node until `ragon-admin matrix remove` here.".into(),
        ));
    }
    for name in signal_names() {
        moved.push((
            "The Signal bridge has to be stopped by you",
            format!("run `ragon signal setup{name}` and scan the new code, then remove the old \"ragon\" device in Signal under Settings, Linked devices. Here, run `ragon signal stop{name}` first (it asks for your password)."),
        ));
    }
    if moved.is_empty() {
        return;
    }
    let primary = browse(&primary_id)
        .and_then(|name| ragon_node_locator::clean_display_node_name(&name))
        .unwrap_or_else(|| ragon_node_locator::short_node_id(&primary_id));
    let lines: Vec<_> = moved
        .into_iter()
        .map(|(what, next)| format!("{what}: phone bridges now run only on the primary node, {primary}. On {primary}, {next}"))
        .collect();
    for line in &lines {
        println!("👉 {line}");
    }
    if let Err(error) = keep(&home.join(MOVED), &lines) {
        eprintln!("⚠️  {MOVED} in your home could not be written: {error}");
    }
}

/// Adds the lines that the file does not have yet.
fn keep(file: &Path, lines: &[String]) -> std::io::Result<()> {
    if let Some(folder) = file.parent() {
        std::fs::create_dir_all(folder)?;
    }
    let had = std::fs::read_to_string(file).unwrap_or_default();
    let mut file = std::fs::OpenOptions::new().create(true).append(true).open(file)?;
    for line in lines.iter().filter(|line| !had.lines().any(|kept| kept == line.as_str())) {
        writeln!(file, "{line}")?;
    }
    Ok(())
}
