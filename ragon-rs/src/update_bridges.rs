//! The phone bridges that an older version left on at a secondary: they run only on the primary, so an
//! update stops them and says how to go on there (specs/DREAMFERENCE_RAGON_BRIDGES_ON_PRIMARY.md §6).
//! Linux only: elsewhere the bridges are no units, and the supervised one reads the role by itself.

use std::io::Write;
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

const CHAT: &str = "ragon-chat.service";
const MATRIX: &str = "ragon-matrix-proxy.socket";
const MATRIX_PROXY: &str = "ragon-matrix-proxy.service";
/// The homeserver's way in over the overlay.
const MATRIX_TLS: &str = "ragon-matrix-tls.service";
/// What Docker calls the homeserver, and where Tailscale finds it (dreamference/chat/matrix_homeserver.py).
const MATRIX_CONTAINER: &str = "name=^dreamference-matrix$";
const MATRIX_ADDRESS: &str = "http://127.0.0.1:6167";
const MATRIX_UNFINISHED: &str = ".local/share/dreamference/matrix-stop-unfinished";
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

/// What a program of this machine says: nothing where it fails or takes too long.
fn answer(program: &str, args: &[&str]) -> Option<String> {
    let mut asked = ragon_safegit::programs::start(program);
    asked.args(args);
    let done = crate::update::output_within(&mut asked.into_program().ok()?, Duration::from_secs(30)).ok()??;
    done.status.success().then(|| String::from_utf8_lossy(&done.stdout).trim().to_owned())
}

/// The Matrix HTTPS root in a successful Tailscale reply. A malformed reply is unknown.
fn matrix_route(reply: &str) -> Option<bool> {
    let status: serde_json::Value = serde_json::from_str(reply).ok()?;
    if status.is_null() {
        return Some(false);
    }
    let Some(web) = status.as_object()?.get("Web") else {
        return Some(false);
    };
    let mut found = false;
    for (name, site) in web.as_object()? {
        let Some(handlers) = site.as_object()?.get("Handlers").filter(|value| !value.is_null()) else {
            continue;
        };
        let Some(root) = handlers.as_object()?.get("/") else {
            continue;
        };
        let proxy = root.as_object()?.get("Proxy").and_then(serde_json::Value::as_str);
        found |= name.ends_with(":443") && proxy == Some(MATRIX_ADDRESS);
    }
    Some(found)
}

/// Whether the homeserver runs or Tailscale serves it. With evidence of a Matrix setup, both
/// probes must confirm absence. An uninstalled program cannot run or serve the homeserver.
fn homeserver_is_on(home: &Path, known: bool) -> Option<bool> {
    let codex_home = std::env::var_os("CODEX_HOME").filter(|path| !path.is_empty()).map_or_else(
        || home.join(".ragon"),
        std::path::PathBuf::from,
    );
    let set_up = known
        || home.join(".config/systemd/user").join(MATRIX).exists()
        || ragon_chat::store::chat_dir(&codex_home).join("matrix-admin.json").exists();
    let runs = if ragon_safegit::programs::find("docker").is_ok() {
        answer("docker", &["ps", "--quiet", "--filter", MATRIX_CONTAINER]).map(|found| !found.is_empty())
    } else {
        Some(false)
    };
    if !set_up || runs == Some(true) {
        return Some(runs == Some(true));
    }
    let offered = if ragon_safegit::programs::find("tailscale").is_ok() {
        answer("tailscale", &["serve", "status", "--json"]).as_deref().and_then(matrix_route)
    } else {
        Some(false)
    };
    if offered == Some(true) {
        return Some(true);
    }
    runs.and(offered)
}

/// Stop the Matrix units and require both a successful admin command and a confirmed inventory.
/// The marker stays until the move notice is saved so the next migration can resume.
fn stop_matrix(home: &Path, admin: Option<&Path>) -> bool {
    let units: Vec<_> = [MATRIX, MATRIX_TLS, MATRIX_PROXY].into_iter().filter(|unit| is_on(home, unit)).collect();
    let unfinished = home.join(MATRIX_UNFINISHED);
    let known = !units.is_empty() || unfinished.exists();
    let on = homeserver_is_on(home, known);
    let warn = || eprintln!("⚠️  The Matrix homeserver shutdown could not be confirmed here. Run `ragon-admin matrix stop`");
    if !known && on != Some(true) {
        if on.is_none() {
            warn();
        }
        return false;
    }
    if let Err(error) = std::fs::write(&unfinished, "") {
        eprintln!("⚠️  Could not record the pending Matrix bridge migration: {error}");
        return false;
    }
    let failed = units.into_iter().filter(|unit| !stop(unit)).count();
    let stopped = admin.is_some_and(|admin| {
        ragon_safegit::programs::given(admin)
            .and_then(|mut admin| admin.args(["matrix", "stop"]).stdin(Stdio::null()).status())
            .is_ok_and(|status| status.success())
    });
    let off = homeserver_is_on(home, true) == Some(false);
    if !stopped || !off {
        warn();
    }
    stopped && off && failed == 0
}

/// Held while the bridges are looked at, stopped and written down: an update that runs beside this one waits,
/// and then finds them off. The lock is on the folder of [`MOVED`].
fn one_at_a_time(home: &Path) -> std::io::Result<std::fs::File> {
    let file = home.join(MOVED);
    let folder = file.parent().unwrap_or(home);
    std::fs::create_dir_all(folder)?;
    let folder = std::fs::File::open(folder)?;
    folder.lock()?;
    Ok(folder)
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
    let _alone = match one_at_a_time(home) {
        Ok(lock) => lock,
        Err(error) => {
            eprintln!("⚠️  Could not lock secondary bridge migration: {error}");
            return;
        }
    };
    let mut moved: Vec<(&str, String)> = Vec::new();
    if is_on(home, CHAT) && stop(CHAT) {
        // Its unit names no CODEX_HOME, and `ragon chat start` refuses every folder but this one.
        let chat = ragon_chat::store::chat_dir(&home.join(".ragon"));
        let before = moved.len();
        if ragon_chat::store::TelegramConfig::load_from_roots(&chat, &[home.to_path_buf()]).is_some() {
            moved.push(("The Telegram bridge was stopped", "run `ragon chat telegram setup` with the same bot token, then `ragon chat start`. Your pairings are kept; threads start fresh.".into()));
        }
        if ragon_chat::store::DiscordConfig::load(&chat).is_some() {
            moved.push(("The Discord bridge was stopped", "run `ragon chat discord setup` with the same bot token, then `ragon chat start`. Your pairings are kept; threads start fresh.".into()));
        }
        if moved.len() == before {
            moved.push(("The chat bridge was stopped", "set up its messenger with `ragon chat`, then run `ragon chat start`.".into()));
        }
    }
    let matrix_stopped = stop_matrix(home, admin);
    if matrix_stopped {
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
    } else if matrix_stopped {
        if let Err(error) = std::fs::remove_file(home.join(MATRIX_UNFINISHED)) {
            eprintln!("⚠️  Could not clear the pending Matrix bridge migration: {error}");
        }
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
