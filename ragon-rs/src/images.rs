//! The `image_search` tool in a session (specs/DREAMFERENCE_RAGON_ASK.md §6).
//!
//! The tool is served by `ragon-admin images mcp` (`dreamference/chat/image_search_mcp.py`) on Linux
//! and by the native sidecar's own `ragon-image-search mcp` on Windows (0.9.11 bar row W5, no
//! Python there), either of which asks the image search sidecar on loopback; this module only decides
//! whether a session gets it and adds the `-c mcp_servers.ragon_images.…` arguments that make Codex
//! start it. A session
//! gets it when all of these hold, none of which costs a connection (the egress audit counts one
//! to the sidecar's port as a finding):
//! - this machine is a node and the model server is local, as for `/apps`: the sidecar and its
//!   store live there (on Windows an installed service, or the supervisor that started this program,
//!   says so too where the installer's node id is missing);
//! - the configured air gap is not `on` (a session switched to `on` later still has the server,
//!   and each call refuses, as `/apps`' calls do);
//! - `ragon-admin images start` has run: it writes the secret file the server reads (on Windows the
//!   node's state folder, whatever its name, exists and `sidecars.json` has not switched
//!   `image-search` off, so an on-demand 64 GB node offers the tool before its first start too);
//! - `ragon-admin` is linked where `ragon-admin codex build` and the installer put it (on Windows:
//!   `ragon-image-search.exe` is installed beside `ragon.exe`);
//! - `DREAMFERENCE_RAGON_IMAGES` is not off.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use ragon_supervisor::followed_primary::Installed;
use ragon_supervisor::installed_node::Unsure;
use ragon_supervisor::node_state_folder::{self, NODE_DIR_VAR};
use ragon_supervisor::sidecar::STATE_DIR_VAR;

/// The MCP server's name in Codex's configuration; the tool reaches the model as `image_search`
/// (patch 0020).
pub const MCP_SERVER: &str = "ragon_images";

/// Switches the tool off for a session when set to `0`, `false`, `no` or `off`.
pub const ENV_SWITCH: &str = "DREAMFERENCE_RAGON_IMAGES";

/// What `ragon-admin images mcp` must see beyond Codex's short allow-list: the home (the secret and
/// the settings), the runtime folder (a session's air-gap seal), and the air-gap settings.
const FORWARDED_ENV: &[&str] = &[
    "HOME",
    "XDG_RUNTIME_DIR",
    "CODEX_HOME",
    "DREAMFERENCE_CONFIG_PATH",
    "DREAMFERENCE_RAGON_AIRGAPPED",
    // Windows: where the native tool finds the sidecar's secret, store and moved port.
    "ProgramData",
    "RAGON_NODE_DIR",
    "RAGON_NODE_STATE_DIR",
];

/// The sidecar's secret, relative to the home folder (`image_search_sidecar.py`).
const SECRET_FILE: &str = ".config/dreamference/image-search/secret";

/// `ragon-admin`, relative to the home folder: the link `ragon-admin codex build` makes.
const ADMIN_LINK: &str = ".local/bin/ragon-admin";

/// The program Codex starts for the tool, and its arguments.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Server {
    pub command: PathBuf,
    pub args: Vec<String>,
    /// What the program cannot find out itself.
    pub env: Vec<(&'static str, String)>,
}

/// The `ragon-admin` that serves the tool, when image search is set up in `home`.
pub fn admin_for(home: &Path) -> Option<PathBuf> {
    if !home.join(SECRET_FILE).is_file() {
        return None;
    }
    let admin = home.join(ADMIN_LINK);
    admin.is_file().then_some(admin)
}

/// Whether `ProgramData\Ragon\sidecars.json` switches `image-search` off (Q43, I1).
fn sidecar_disabled(node_root: &Path) -> bool {
    let Ok(text) = std::fs::read_to_string(node_root.join("sidecars.json")) else {
        return false;
    };
    let Ok(value) = serde_json::from_str::<serde_json::Value>(&text) else {
        return false;
    };
    value.pointer("/image-search/enabled").and_then(serde_json::Value::as_bool) == Some(false)
}

/// What a Windows machine says of itself; the tests give one of their own.
struct Native<'a> {
    /// The running `ragon.exe`.
    ragon: PathBuf,
    /// The node's usual data folder.
    usual_root: PathBuf,
    /// Whether the installer's node id is here.
    has_id: bool,
    /// The state folder that is named to this program.
    named: Option<PathBuf>,
    /// Asks for the installed services.
    installed: &'a dyn Fn() -> Installed,
}

/// The native tool (Windows): `ragon-image-search.exe` beside `ragon` on an installed node whose
/// `sidecars.json` has not disabled `image-search`. On a 64 GB node (`on_demand`, Q30) the sidecar
/// writes its secret on its first start, triggered by the tool's first call. `usual_root` is the node's
/// usual data folder, `named` the state folder that is named to this program.
fn native_in(ragon: &Path, usual_root: &Path, named: Option<PathBuf>, installed: impl FnOnce() -> Installed) -> Option<Server> {
    let usual = usual_root.join(node_state_folder::USUAL);
    // Not known which service: the tool goes by the usual folder too.
    let state = node_state_folder::judge(usual_root, named, false, installed).unwrap_or_else(|_| usual.clone());
    let node_root = state.parent().unwrap_or(usual_root).to_path_buf();
    let ready = state.is_dir() || node_root.join("image-search").join("secret").is_file();
    if !ready || sidecar_disabled(&node_root) {
        return None;
    }
    let tool = ragon.parent()?.join("ragon-image-search.exe");
    tool.is_file().then(|| Server {
        command: tool,
        args: vec!["mcp".into(), "--ragon".into(), ragon.to_string_lossy().into_owned()],
        env: [
            (NODE_DIR_VAR, node_root != usual_root, &node_root),
            (STATE_DIR_VAR, state != usual, &state),
        ]
        .into_iter()
        .filter(|(_, other, _)| *other)
        .map(|(name, _, folder)| (name, folder.to_string_lossy().into_owned()))
        .collect(),
    })
}

/// Whether the switch turns the tool off.
fn switched_off(value: Option<&str>) -> bool {
    value.is_some_and(|value| matches!(value.trim().to_ascii_lowercase().as_str(), "0" | "false" | "no" | "off"))
}

/// The server to declare for this session, or None when the session does not get the tool.
pub fn offered(air_gapped: bool, host_is_local: bool) -> Option<Server> {
    let switch = std::env::var(ENV_SWITCH).ok();
    if !cfg!(windows) {
        return offered_on(air_gapped, host_is_local, switch.as_deref(), None);
    }
    let program_data = std::env::var_os("ProgramData").map_or_else(|| PathBuf::from(r"C:\ProgramData"), PathBuf::from);
    let windows = Native {
        ragon: std::env::current_exe().ok()?,
        usual_root: program_data.join("Ragon"),
        has_id: ragon_node_locator::is_node(),
        named: node_state_folder::named(),
        installed: &ragon_supervisor::followed_primary::installed_now,
    };
    offered_on(air_gapped, host_is_local, switch.as_deref(), Some(windows))
}

/// Everything [`offered`] decides, with the switch's value and, on Windows, what the machine says.
fn offered_on(air_gapped: bool, host_is_local: bool, switch: Option<&str>, windows: Option<Native<'_>>) -> Option<Server> {
    if air_gapped || !host_is_local || switched_off(switch) {
        return None;
    }
    if let Some(Native { ragon, usual_root, has_id, named, installed }) = windows {
        if has_id || named.is_some() {
            return native_in(&ragon, &usual_root, named, installed);
        }
        // A service that may not be read may be any program's: it does not make a client a node.
        let found = installed();
        let is_node = matches!(&found, Ok(Some(_)) | Err(Unsure::Several { nodes: Some(_), .. }));
        return if is_node { native_in(&ragon, &usual_root, None, || found) } else { None };
    }
    if !ragon_apps::is_node() {
        return None;
    }
    let admin = admin_for(&ragon_node_locator::home_dir()?)?;
    Some(Server { command: admin, args: vec!["images".into(), "mcp".into()], env: Vec::new() })
}

/// Adds the arguments that make Codex start the tool's server for the session. A declaration of the
/// user's own for the same server wins: nothing is added.
pub fn with_server(args: Vec<OsString>, server: Option<&Server>) -> Vec<OsString> {
    let Some(server) = server else { return args };
    let key = format!("mcp_servers.{MCP_SERVER}.");
    if args.iter().any(|arg| arg.to_string_lossy().contains(&key)) {
        return args;
    }
    let quoted = |text: &str| toml::Value::String(text.to_string()).to_string();
    let forwarded: Vec<String> = FORWARDED_ENV.iter().map(|name| quoted(name)).collect();
    let server_args: Vec<String> = server.args.iter().map(|a| quoted(a)).collect();
    let settings = [
        format!("{key}command={}", quoted(&server.command.to_string_lossy())),
        format!("{key}args=[{}]", server_args.join(", ")),
        format!("{key}env_vars=[{}]", forwarded.join(", ")),
    ];
    let env = server.env.iter().map(|(name, value)| format!("{key}env.{name}={}", quoted(value)));
    let mut args = args.into_iter();
    let mut out: Vec<OsString> = args.next().into_iter().collect();
    for setting in settings.into_iter().chain(env) {
        out.extend(["-c".into(), OsString::from(setting)]);
    }
    out.extend(args);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn admin(path: &str) -> Server {
        Server { command: PathBuf::from(path), args: vec!["images".into(), "mcp".into()], env: Vec::new() }
    }

    fn strings(args: &[OsString]) -> Vec<String> {
        args.iter().map(|arg| arg.to_string_lossy().into_owned()).collect()
    }

    #[test]
    fn the_server_is_declared_after_the_program_name() {
        let args: Vec<OsString> = vec!["ragon".into(), "exec".into(), "hi".into()];
        let out = strings(&with_server(args, Some(&admin("/home/u/.local/bin/ragon-admin"))));
        assert_eq!(out[0], "ragon");
        assert_eq!(out[1], "-c");
        assert_eq!(out[2], "mcp_servers.ragon_images.command=\"/home/u/.local/bin/ragon-admin\"");
        assert_eq!(out[4], "mcp_servers.ragon_images.args=[\"images\", \"mcp\"]");
        assert!(out[6].starts_with("mcp_servers.ragon_images.env_vars=[\"HOME\", \"XDG_RUNTIME_DIR\""), "{}", out[6]);
        assert_eq!(&out[7..], ["exec", "hi"]);
    }

    #[test]
    fn nothing_is_added_without_the_tool_and_the_users_own_declaration_wins() {
        let args: Vec<OsString> = vec!["ragon".into()];
        assert_eq!(with_server(args.clone(), None), args);
        let own: Vec<OsString> = vec!["ragon".into(), "-c".into(), "mcp_servers.ragon_images.enabled=false".into()];
        assert_eq!(with_server(own.clone(), Some(&admin("/x/ragon-admin"))), own);
    }

    #[test]
    fn the_tool_needs_the_secret_and_ragon_admin() {
        let home = std::env::temp_dir().join(format!("ragon-images-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(home.join(".local/bin")).unwrap();
        assert_eq!(admin_for(&home), None);
        std::fs::write(home.join(ADMIN_LINK), "#!/bin/sh\n").unwrap();
        assert_eq!(admin_for(&home), None, "not set up until `ragon-admin images start` wrote the secret");
        std::fs::create_dir_all(home.join(".config/dreamference/image-search")).unwrap();
        std::fs::write(home.join(SECRET_FILE), "s3cret").unwrap();
        assert_eq!(admin_for(&home), Some(home.join(ADMIN_LINK)));
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn the_switch_turns_it_off() {
        assert!(switched_off(Some("off")) && switched_off(Some(" FALSE ")) && switched_off(Some("0")));
        assert!(!switched_off(None) && !switched_off(Some("on")) && !switched_off(Some("")));
    }

    #[test]
    fn a_client_or_a_configured_on_gets_nothing() {
        assert_eq!(offered(true, true), None);
        assert_eq!(offered(false, false), None);
    }

    fn scratch_home(name: &str) -> PathBuf {
        let home = std::env::temp_dir().join(format!("ragon-images-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        home
    }

    #[test]
    fn the_switch_knows_four_off_words_and_nothing_else() {
        for word in ["0", "false", "no", "off", "NO", " Off ", "False\n"] {
            assert!(switched_off(Some(word)), "{word:?}");
        }
        for word in ["1", "true", "yes", "on", "off-ish", "disabled", " "] {
            assert!(!switched_off(Some(word)), "{word:?}");
        }
    }

    #[test]
    fn the_names_the_admin_reads_are_stable() {
        assert_eq!(MCP_SERVER, "ragon_images");
        assert_eq!(ENV_SWITCH, "DREAMFERENCE_RAGON_IMAGES");
        assert!(FORWARDED_ENV.contains(&"HOME") && FORWARDED_ENV.contains(&"DREAMFERENCE_RAGON_AIRGAPPED"));
        // Tracker #2182: without both, the tool looks for the sidecar's port in another service's folder.
        assert!(FORWARDED_ENV.contains(&"RAGON_NODE_DIR") && FORWARDED_ENV.contains(&ragon_supervisor::sidecar::STATE_DIR_VAR));
    }

    #[test]
    fn a_secret_without_the_admin_link_is_not_set_up() {
        let home = scratch_home("secret-only");
        std::fs::create_dir_all(home.join(".config/dreamference/image-search")).unwrap();
        std::fs::write(home.join(SECRET_FILE), "s3cret").unwrap();
        assert_eq!(admin_for(&home), None);
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn a_folder_in_place_of_the_secret_or_the_link_does_not_count() {
        let home = scratch_home("folders");
        std::fs::create_dir_all(home.join(SECRET_FILE)).unwrap();
        std::fs::create_dir_all(home.join(ADMIN_LINK)).unwrap();
        assert_eq!(admin_for(&home), None);
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn a_home_that_does_not_exist_gets_nothing() {
        assert_eq!(admin_for(Path::new("/nonexistent/ragon-images-home")), None);
    }

    #[test]
    fn an_empty_command_line_gets_the_declaration_or_nothing() {
        assert!(with_server(Vec::new(), None).is_empty());
        let out = strings(&with_server(Vec::new(), Some(&admin("/x/ragon-admin"))));
        assert_eq!(out.len(), 6);
        assert_eq!(out.iter().filter(|arg| *arg == "-c").count(), 3);
    }

    #[test]
    fn a_path_with_quotes_and_backslashes_survives_as_toml() {
        let path = "/odd \"dir\\x/ragon-admin";
        let out = strings(&with_server(vec!["ragon".into()], Some(&admin(path))));
        let value = out[2].strip_prefix("mcp_servers.ragon_images.command=").unwrap();
        let parsed: toml::Table = toml::from_str(&format!("v = {value}")).unwrap();
        assert_eq!(parsed["v"].as_str(), Some(path));
    }

    #[test]
    fn every_forwarded_variable_is_named_in_the_declaration() {
        let out = strings(&with_server(vec!["ragon".into()], Some(&admin("/x/ragon-admin"))));
        for name in FORWARDED_ENV {
            assert!(out[6].contains(&format!("\"{name}\"")), "{name} in {}", out[6]);
        }
    }

    #[test]
    fn another_servers_declaration_does_not_stop_this_one() {
        let other: Vec<OsString> = vec!["ragon".into(), "-c".into(), "mcp_servers.ragon_apps.enabled=false".into(), "exec".into()];
        let out = with_server(other, Some(&admin("/x/ragon-admin")));
        assert_eq!(out.len(), 4 + 6);
        assert_eq!(out.last().map(|a| a.to_string_lossy().into_owned()).as_deref(), Some("exec"));
    }

    #[cfg(not(windows))]
    #[test]
    fn offered_uses_the_installed_platform_node_marker() {
        use std::fs;

        // The launcher test harness already re-execs this case with a private HOME.
        let case = PathBuf::from(std::env::var_os("RAGON_TEST_CASE_FILE").unwrap());
        let executable = std::env::current_exe().unwrap();
        assert!(
            !crate::launcher_test_home::inside(&executable, case.parent().unwrap()),
            "the platform marker case must run the launcher test binary outside its fixture"
        );

        let home = ragon_node_locator::home_dir().unwrap();
        let admin = home.join(ADMIN_LINK);
        let secret = home.join(SECRET_FILE);
        fs::create_dir_all(admin.parent().unwrap()).unwrap();
        fs::create_dir_all(secret.parent().unwrap()).unwrap();
        fs::write(&admin, "").unwrap();
        fs::write(&secret, "test").unwrap();

        let marker = ragon_node_locator::node_id_file().unwrap();
        assert!(offered(false, true).is_none());
        fs::write(marker, "test-node").unwrap();
        let server = offered(false, true).expect("the installed node offers image search");
        assert_eq!(server.command, admin);
    }

    #[cfg(windows)]
    #[test]
    fn offered_uses_the_installed_platform_node_marker() {
        use std::{fs, process::Command};

        // Windows discovers the native sidecar beside the test executable.
        const CHILD: &str = "RAGON_TEST_IMAGE_REGISTRATION";
        if std::env::var_os(CHILD).is_some() {
            let home = ragon_node_locator::home_dir().unwrap();
            let marker = ragon_node_locator::node_id_file().unwrap();
            // Without the marker this machine's own services decide: see the test of `offered_on`.
            fs::create_dir_all(marker.parent().unwrap()).unwrap();
            fs::write(&marker, "test-node").unwrap();
            let server = offered(false, true).expect("the installed node offers image search");
            assert!(!home.join(".config/dreamference/node-id").exists());
            assert_eq!(
                server.command,
                std::env::current_exe()
                    .unwrap()
                    .with_file_name("ragon-image-search.exe")
            );
            return;
        }

        let root = scratch_home("installed");
        let home = root.join("home");
        let data = root.join("pd");
        fs::create_dir_all(data.join("Ragon/node")).unwrap();
        fs::create_dir_all(home.join(".local/bin")).unwrap();
        fs::create_dir_all(home.join(".config/dreamference/image-search")).unwrap();
        fs::write(home.join(ADMIN_LINK), "").unwrap();
        fs::write(home.join(SECRET_FILE), "test").unwrap();
        fs::write(root.join("ragon-image-search.exe"), "").unwrap();
        let executable = root.join("registration-test.exe");
        let source = std::env::current_exe().unwrap();
        fs::hard_link(&source, &executable).or_else(|_| fs::copy(&source, &executable).map(|_| ())).unwrap();
        let status = Command::new(executable)
            .args(["--exact", "images::tests::offered_uses_the_installed_platform_node_marker"])
            .env(CHILD, "1").env("HOME", home).env("ProgramData", data).env_remove(ENV_SWITCH)
            .status().unwrap();
        fs::remove_dir_all(root).unwrap();
        assert!(status.success());
    }

    /// The native tool with the usual data folder in `program_data`, where no service is installed.
    fn native_for(ragon: &Path, program_data: &Path) -> Option<Server> {
        native_in(ragon, &program_data.join("Ragon"), node_state_folder::named(), || Ok(None))
    }

    /// Tracker #4937: the session's first use on a node whose service has a folder of its own, where the
    /// installer's node id is missing and the sidecar has not run yet.
    #[test]
    fn an_installed_service_offers_the_tool_without_the_node_id() {
        use ragon_supervisor::followed_primary::Places;
        let root = scratch_home("no-node-id");
        let (bin, state) = (root.join("bin"), root.join("elsewhere/two"));
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::create_dir_all(&state).unwrap();
        // The usual folder is here too: without a known service it does not make this a node.
        std::fs::create_dir_all(root.join("pd/Ragon/node")).unwrap();
        std::fs::write(bin.join("ragon-image-search.exe"), "").unwrap();
        fn machine<'a>(root: &Path, named: Option<&Path>, installed: &'a dyn Fn() -> Installed) -> Native<'a> {
            Native { ragon: root.join("bin/ragon.exe"), usual_root: root.join("pd/Ragon"), has_id: false, named: named.map(Path::to_path_buf), installed }
        }
        let service = || -> Installed { Ok(Some(Places::only(&state))) };
        let text = |path: &Path| path.to_string_lossy().into_owned();
        let told = vec![(NODE_DIR_VAR, text(&root.join("elsewhere"))), (STATE_DIR_VAR, text(&state))];

        let server = offered_on(false, true, None, Some(machine(&root, None, &service))).expect("the installed service makes this a node");
        assert_eq!((server.command, server.env), (bin.join("ragon-image-search.exe"), told.clone()));
        let none = || -> Installed { Ok(None) };
        let server = offered_on(false, true, None, Some(machine(&root, Some(&state), &none))).expect("the supervisor named its folder");
        assert_eq!(server.env, told);

        // Every other gate still holds.
        assert_eq!(offered_on(true, true, None, Some(machine(&root, None, &service))), None, "air gap");
        assert_eq!(offered_on(false, false, None, Some(machine(&root, None, &service))), None, "a model server elsewhere");
        assert_eq!(offered_on(false, true, Some("off"), Some(machine(&root, None, &service))), None, "switched off");
        // No service, or none that is known to be a node: a client.
        assert_eq!(offered_on(false, true, None, Some(machine(&root, None, &none))), None);
        let unread = || -> Installed { Err(Unsure::Unread("closed".into())) };
        assert_eq!(offered_on(false, true, None, Some(machine(&root, None, &unread))), None);
        let unclear = || -> Installed { Err(Unsure::Several { reason: "one is closed".into(), nodes: None }) };
        assert_eq!(offered_on(false, true, None, Some(machine(&root, None, &unclear))), None);
        std::fs::write(root.join("elsewhere/sidecars.json"), r#"{"image-search":{"enabled":false}}"#).unwrap();
        assert_eq!(offered_on(false, true, None, Some(machine(&root, None, &service))), None, "disabled on the node");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn windows_declares_the_native_tool_on_an_enabled_node_including_on_demand() {
        let root = scratch_home("native");
        let (bin, data) = (root.join("bin"), root.join("pd"));
        std::fs::create_dir_all(&bin).unwrap();
        let ragon = bin.join("ragon.exe");
        std::fs::write(&ragon, "").unwrap();
        std::fs::write(bin.join("ragon-image-search.exe"), "").unwrap();
        assert_eq!(native_for(&ragon, &data), None, "not a node root yet");
        // 64 GB on-demand node before its first start: `node/` exists, no `secret` yet.
        std::fs::create_dir_all(data.join("Ragon").join("node")).unwrap();
        let server = native_for(&ragon, &data).unwrap();
        assert_eq!(server.command, bin.join("ragon-image-search.exe"));
        assert_eq!(server.args, ["mcp".to_string(), "--ragon".into(), ragon.to_string_lossy().into_owned()]);
        let out = strings(&with_server(vec!["ragon".into()], Some(&server)));
        assert!(out[4].starts_with("mcp_servers.ragon_images.args=[\"mcp\", \"--ragon\", "), "{}", out[4]);
        // Switched off in sidecars.json (Q43 / I1): not offered.
        std::fs::write(data.join("Ragon").join("sidecars.json"), r#"{"image-search":{"enabled":false}}"#).unwrap();
        assert_eq!(native_for(&ragon, &data), None);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A person's session on Windows is told no folder: the installed service says it.
    #[test]
    fn the_tool_is_told_the_installed_services_folders() {
        use ragon_supervisor::followed_primary::Places;
        let root = scratch_home("service-state");
        let (bin, usual) = (root.join("bin"), root.join("pd/Ragon"));
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::write(bin.join("ragon-image-search.exe"), "").unwrap();
        let offered = |state: &Path| native_in(&bin.join("ragon.exe"), &usual, None, || Ok(Some(Places::only(state)))).map(|server| server.env);
        let text = |path: &Path| path.to_string_lossy().into_owned();
        let (here, elsewhere) = (usual.join("two"), root.join("elsewhere/two"));
        assert_eq!(offered(&here), None, "the folder is not there");
        for state in [&here, &elsewhere, &usual.join("node")] {
            std::fs::create_dir_all(state).unwrap();
        }
        assert_eq!(offered(&here), Some(vec![(STATE_DIR_VAR, text(&here))]));
        assert_eq!(offered(&elsewhere), Some(vec![(NODE_DIR_VAR, text(&root.join("elsewhere"))), (STATE_DIR_VAR, text(&elsewhere))]));
        assert_eq!(offered(&usual.join("node")), Some(vec![]));
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Tracker #4392: on a node whose service has a state folder of its own name, the tool was not offered
    /// until the sidecar had written its secret, and the tool's first call is what starts the sidecar.
    #[test]
    fn a_node_with_a_state_folder_of_its_own_name_offers_the_tool_before_its_first_start() {
        const CHILD: &str = "RAGON_TEST_NAMED_STATE_IMAGES";
        if let Some(root) = std::env::var_os(CHILD).map(PathBuf::from) {
            let server = native_for(&root.join("bin/ragon.exe"), &root.join("pd")).expect("the tool is offered");
            let out = strings(&with_server(vec!["ragon".into()], Some(&server))).join("\n");
            // A session's own environment does not name the folder, so the declaration does.
            let state = root.join("pd/Ragon/two");
            assert!(out.contains(&format!("RAGON_NODE_STATE_DIR={}", toml::Value::String(state.display().to_string()))), "{out}");
            return;
        }
        let root = scratch_home("named-state");
        std::fs::create_dir_all(root.join("bin")).unwrap();
        std::fs::create_dir_all(root.join("pd/Ragon/two")).unwrap();
        for program in ["ragon.exe", "ragon-image-search.exe"] {
            std::fs::write(root.join("bin").join(program), "").unwrap();
        }
        let child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "images::tests::a_node_with_a_state_folder_of_its_own_name_offers_the_tool_before_its_first_start", "--nocapture"])
            .env(CHILD, &root)
            .env("RAGON_NODE_STATE_DIR", root.join("pd/Ragon/two"))
            .output()
            .unwrap();
        let _ = std::fs::remove_dir_all(&root);
        let said = String::from_utf8_lossy(&child.stdout);
        assert!(child.status.success() && said.contains("1 passed"), "{said}{}", String::from_utf8_lossy(&child.stderr));
    }
}
