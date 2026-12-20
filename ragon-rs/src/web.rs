//! `ragon web …`: the Ragon web server (specs/DREAMFERENCE_RAGON_ASK.md §4). The server is
//! the `ragon-web-server` crate (`web/`); this module only tells it where things are: the home
//! folder, this binary (it starts `ragon app-server` and reads `ragon prompt show --composed`), and
//! the model server, named to the app-server it starts so that child never browses for a node.
//!
//! On a Windows node the node's own server runs under the supervisor service, in the node's web
//! home (`%ProgramData%\Ragon\web`, closed to everyone but the service and administrators): the
//! service's command line names it with `--node-home`, and `ragon web open|pair|devices|revoke|
//! status|owner-pairing` from an elevated prompt act on that server (an ordinary prompt cannot read
//! the folder, and is told how to reach it). See [`choose_home`].

use std::path::PathBuf;

use crate::node;

/// The model server the app-server child is pointed at: the configured one, or loopback on a node.
/// A client with nothing configured leaves it to the child's own tiers, as `ragon` does by itself.
fn child_env() -> Vec<(String, String)> {
    let inputs = node::inputs();
    let host = inputs.configured.or_else(|| inputs.is_node.then(|| crate::DEFAULT_VLLM_HOST.to_string()));
    host.map(|host| vec![("DREAMFERENCE_VLLM_HOST".to_string(), host)]).unwrap_or_default()
}

/// The Windows node's web home, under `ProgramData` (`C:\ProgramData` when unset).
pub fn node_web_home(program_data: Option<&std::ffi::OsStr>) -> PathBuf {
    program_data.map(PathBuf::from).unwrap_or_else(|| PathBuf::from(r"C:\ProgramData")).join("Ragon").join("web")
}

/// The commands that manage a node's web server rather than run one.
pub const NODE_MANAGED: &[&str] = &["open", "pair", "devices", "revoke", "status", "owner-pairing"];

/// Whose `ragon web` a command acts on.
#[derive(Debug, PartialEq, Eq)]
pub enum Home {
    /// The user's own home.
    Own,
    /// The node's web home: named by `--node-home`, or a managing command at an elevated prompt.
    Node(PathBuf),
}

/// Which home `ragon web <args>` uses, with `--node-home <dir>` taken out of `args`. The flag wins
/// (the node service's command line). Else, on a Windows node, a managing command uses the node's
/// home when this prompt can read it, which only an elevated one can; at an ordinary prompt it
/// stays on the user's own home and says how to reach the node's (the returned note).
pub fn choose_home(args: &mut Vec<String>, windows: bool, node_home: &std::path::Path) -> Result<(Home, Option<String>), String> {
    if let Some(at) = args.iter().position(|arg| arg == "--node-home") {
        let Some(dir) = args.get(at + 1).filter(|dir| !dir.starts_with("--")).cloned() else {
            return Err("--node-home takes a folder".to_string());
        };
        args.drain(at..=at + 1);
        return Ok((Home::Node(PathBuf::from(dir)), None));
    }
    let managing = args.first().is_some_and(|command| NODE_MANAGED.contains(&command.as_str()));
    if !windows || !managing || !node_home.parent().is_some_and(std::path::Path::exists) {
        return Ok((Home::Own, None));
    }
    if std::fs::read_dir(node_home).is_ok() {
        return Ok((Home::Node(node_home.to_path_buf()), None));
    }
    Ok((
        Home::Own,
        Some(format!(
            "This PC is a Ragon node: its web UI is the node service's ({}). To pair a device with it or sign this browser in to it, run this command from an elevated prompt (Run as administrator).",
            node_home.display()
        )),
    ))
}

/// `ragon web …` from a shell. Returns the exit code.
pub async fn run_cli(args: &[String]) -> i32 {
    let mut args = args.to_vec();
    let node_home = node_web_home(std::env::var_os("ProgramData").as_deref());
    let home = match choose_home(&mut args, cfg!(windows), &node_home) {
        Ok((home, note)) => {
            if let Some(note) = note {
                eprintln!("{note}");
            }
            home
        }
        Err(err) => {
            eprintln!("{err}");
            return 2;
        }
    };
    if let Home::Node(dir) = home {
        // Everything this process and its app-server child read from the home (the air-gap
        // setting, the node's advertisement, the Ragon home) is the node's, not the service
        // account's profile. SAFETY: set once at the start of the command, before this process
        // starts any thread of its own that reads the environment.
        unsafe {
            std::env::set_var("HOME", &dir);
            std::env::set_var("CODEX_HOME", dir.join(".ragon"));
        }
        return run_in(&args, dir.join(".ragon"), dir).await;
    }
    let args = args.as_slice();
    let Some(codex_home) = codex_utils_home_dir::find_codex_home().ok().map(|home| home.as_path().to_path_buf()) else {
        eprintln!("Could not resolve CODEX_HOME.");
        return 1;
    };
    // Windows names the home USERPROFILE.
    let Some(home) = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")).map(PathBuf::from) else {
        eprintln!("HOME is not set.");
        return 1;
    };
    run_in(args, codex_home, home).await
}

/// `ragon web <args>` with `codex_home` and `home` resolved.
async fn run_in(args: &[String], codex_home: PathBuf, home: PathBuf) -> i32 {
    let ragon = match std::env::current_exe() {
        Ok(path) => path,
        Err(err) => {
            eprintln!("Could not find this program's path: {err}");
            return 1;
        }
    };
    let gate_home = codex_home.clone();
    let gate = ragon_web_server::RunnerGate::new(std::sync::Arc::new(move || {
        let home = gate_home.clone();
        Box::pin(async move {
            crate::update::reconcile_missing_runner(&home)
                .await
                .can_admit_runs()
        })
    }));
    // The desk environment first on the `PATH` of a thread that works in a desk folder (desk_path.rs).
    ragon_web_server::desk_path::set_source(ragon_desk::shell_path::for_thread);
    let environment = ragon_web_server::Environment { codex_home, home, ragon, child_env: child_env() };
    ragon_web_server::run_cli_with_runner_gate(args, environment, gate).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_app_server_child_is_pointed_at_the_configured_model_server() {
        // One test owns the variable: the environment is shared by the whole test process.
        unsafe { std::env::set_var("DREAMFERENCE_VLLM_HOST", "http://model.example:9000") };
        assert_eq!(child_env(), vec![("DREAMFERENCE_VLLM_HOST".to_string(), "http://model.example:9000".to_string())]);
        unsafe { std::env::remove_var("DREAMFERENCE_VLLM_HOST") };
    }

    fn scratch(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ragon-web-home-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn words(list: &[&str]) -> Vec<String> {
        list.iter().map(|w| w.to_string()).collect()
    }

    #[test]
    fn the_node_web_home_is_under_program_data() {
        let home = node_web_home(Some(std::ffi::OsStr::new("D:/PD")));
        assert!(home.ends_with("Ragon/web") || home.ends_with("Ragon\\web"), "{}", home.display());
        assert!(home.starts_with("D:/PD"));
        assert!(node_web_home(None).starts_with(r"C:\ProgramData"));
    }

    #[test]
    fn the_services_flag_names_the_home_and_is_taken_out() {
        let mut args = words(&["serve", "--lan", "--node-home", "C:/PD/Ragon/web"]);
        let (home, note) = choose_home(&mut args, true, std::path::Path::new("/nowhere/Ragon/web")).unwrap();
        assert_eq!(home, Home::Node(PathBuf::from("C:/PD/Ragon/web")));
        assert_eq!((args, note), (words(&["serve", "--lan"]), None));
        assert!(choose_home(&mut words(&["serve", "--node-home"]), true, std::path::Path::new("/x")).is_err());
        assert!(choose_home(&mut words(&["serve", "--node-home", "--lan"]), true, std::path::Path::new("/x")).is_err());
    }

    #[test]
    fn a_managing_command_reaches_the_node_only_where_this_prompt_may_read_its_home() {
        let root = scratch("choose");
        let node = root.join("Ragon").join("web");
        // Not a node (no Ragon folder): the user's own home, nothing said.
        assert_eq!(choose_home(&mut words(&["pair"]), true, &node).unwrap(), (Home::Own, None));
        std::fs::create_dir_all(&node).unwrap();
        // A node whose web home this prompt may read (elevated): the node's.
        assert_eq!(choose_home(&mut words(&["pair"]), true, &node).unwrap().0, Home::Node(node.clone()));
        assert_eq!(choose_home(&mut words(&["open", "--print-url"]), true, &node).unwrap().0, Home::Node(node.clone()));
        // Running a server, or another platform, never moves.
        assert_eq!(choose_home(&mut words(&["serve"]), true, &node).unwrap().0, Home::Own);
        assert_eq!(choose_home(&mut words(&["start"]), true, &node).unwrap().0, Home::Own);
        assert_eq!(choose_home(&mut words(&["pair"]), false, &node).unwrap().0, Home::Own);
        // A node whose home this prompt cannot read (an ordinary prompt): its own, with the way there.
        std::fs::remove_dir_all(&node).unwrap();
        let (home, note) = choose_home(&mut words(&["devices"]), true, &node).unwrap();
        assert_eq!(home, Home::Own);
        let note = note.unwrap();
        assert!(note.contains("elevated prompt") && note.contains("Ragon"), "{note}");
    }
}
