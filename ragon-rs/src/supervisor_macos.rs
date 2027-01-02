//! `ragon server start|stop|status|run|install|uninstall` on macOS: the Mac node's model server
//! under a supervisor (owner ruling MN1 (b); specs/DREAMFERENCE_MAC_NODE.md §4.2). The supervisor is
//! the `ragon-supervisor` crate (ragon-rs/supervisor), the same platform-neutral core
//! (supervisor/src/core.rs) as the Windows node; its macOS parts are the LaunchDaemon
//! `ai.dreamference.ragon-node` run as `_ragon` (supervisor/src/macos_launchd.rs), the power
//! settings on mains (macos_power.rs) and the guard that takes the engine down with a dead
//! supervisor (macos_guard.rs). This module hands the arguments after `server` to it, with the
//! node's hooks for `server run`: the Bonjour registration (src/node_advertise_macos.rs) follows the
//! supervisor's state, withdrawn while admission is closed (on battery below the threshold, MN6),
//! and `ragon web serve --lan` runs as the supervisor's sidecar when the node advertises its web UI.
//! Once the node follows a primary, the engine moves to loopback and the node's two ports open
//! (src/node_link.rs).
//!
//! Elsewhere it is not used: Windows goes through src/supervisor_windows.rs, Linux has
//! `ragon-admin server start`.

/// Runs `ragon server <args>` and returns the process exit code.
pub fn run_cli(args: &[String]) -> i32 {
    #[cfg(target_os = "macos")]
    {
        if args.first().is_some_and(|command| command == "pictures") {
            return mac::pictures(&args[1..]);
        }
        if matches!(args, [flag] if flag == "--help" || flag == "-h")
            && ragon_supervisor::mac_pictures::available(crate::mac_engine::memory_gb())
        {
            println!("  ragon server pictures [on|off]  Set picture input for the next engine start.");
        }
        // `run`, `install` and `start` with no engine after `--` get the node's Metal serve
        // (src/mac_engine.rs); an installed service's `start` runs as installed. What is missing
        // is named; `run` and `install` then stop there.
        let installed = |name: &str| {
            ragon_supervisor::macos_launchd::installed_kind(name, |p| p.exists(), None).is_some()
        };
        let proj = std::env::var(crate::mac_engine::PROJ_ENV).ok();
        let mode = std::env::var(crate::mac_engine::MODE_ENV).ok();
        let ane = std::env::var(crate::mac_engine::ANE_ENV).ok();
        let typed = args;
        let args = match crate::mac_engine::with_engine(
            args,
            crate::mac_engine::memory_gb,
            proj.as_deref(),
            mode.as_deref(),
            installed,
            |p| p.exists(),
        )
        .and_then(|added| crate::mac_engine::with_ane(typed, added, ane.as_deref()))
        {
            Ok(args) => args,
            // `start` goes on without one: a supervisor already running is reported as such.
            Err(why) if args.first().is_some_and(|c| c == "start") => {
                eprintln!("ragon server: {why}");
                args.to_vec()
            }
            Err(why) => {
                eprintln!("ragon server: {why}");
                return 2;
            }
        };
        // A command the supervisor names repeats what was typed, not the engine added above.
        match crate::mac_engine::options(typed, &args, proj.as_deref(), mode.as_deref(), ane.as_deref()) {
            Ok(opts) if opts.command == "run" => {
                // Making the hooks opens the pairing socket anew, also under a daemon that runs.
                ragon_supervisor::cli::serve_if_allowed(&opts, || {
                    ragon_supervisor::cli::run_with(&args, &mut mac::MacNode::new(&opts))
                })
            }
            Ok(opts) => {
                let serve = || ragon_supervisor::cli::run_parsed(&opts);
                and_the_web_servers(&opts.command, serve, ragon_web_server::old_servers::restart_replaced, &mut std::io::stdout())
            }
            Err(_) => ragon_supervisor::cli::run(&args),
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = args;
        eprintln!("`ragon server` here is the Mac node's supervisor; it runs on macOS only.");
        2
    }
}

/// Runs `serve`, and after a command that may start this program for the first time since an update also
/// `restart`, whose lines go to `out`. The updater runs `server start` with the new program even when it
/// is the version before itself, so the first update restarts the old program's web servers too (#1486).
#[cfg_attr(not(target_os = "macos"), allow(dead_code, reason = "the rule is tested everywhere, used on macOS"))]
fn and_the_web_servers(command: &str, serve: impl FnOnce() -> i32, restart: impl FnOnce() -> Vec<String>, out: &mut dyn std::io::Write) -> i32 {
    let code = serve();
    if matches!(command, "start" | "install") {
        for line in restart() {
            let _ = writeln!(out, "{line}");
        }
    }
    code
}

/// The web UI's port on a node (`ragon web`'s default).
pub const WEB_PORT: u16 = 3100;

/// The advertised `state` for the supervisor's reported one: a serving engine is `ready` (on
/// battery too: admission decides whether it is advertised at all), one on its way `loading`,
/// anything else (stopped, refused) `stopped`.
pub fn advertised_state(reported: &str) -> &'static str {
    match reported {
        "healthy" | "battery" => "ready",
        "starting" | "unhealthy" | "waiting" => "loading",
        _ => "stopped",
    }
}

/// What the node advertises for a reported state, or None when it advertises nothing: no node id
/// (not a node), or admission closed (MN6: no new sessions below the charge threshold). The node
/// serves the coding model, so the record says `main=1`: without it a client that sees another
/// node lists this one as "not a coding model" and never picks it (`node.rs` `serving`).
pub fn advertisement(
    node_id: Option<&str>,
    version: &str,
    port: u16,
    web: bool,
    remote: Option<String>,
    reported: &str,
    admitting: bool,
) -> Option<crate::node_advertise_macos::Advertisement> {
    let node_id = node_id.map(str::trim).filter(|id| !id.is_empty())?;
    if !admitting {
        return None;
    }
    Some(crate::node_advertise_macos::Advertisement {
        node_id: node_id.to_string(),
        version: version.to_string(),
        port,
        web_port: web.then_some(WEB_PORT),
        state: advertised_state(reported).to_string(),
        remote,
        main: true,
        ..Default::default()
    })
}

/// The supervisor's sidecars: `ragon web serve --lan` when the node advertises its web UI.
pub fn sidecars(ragon: &std::path::Path, web: bool) -> Vec<(String, Vec<String>)> {
    if !web {
        return Vec::new();
    }
    let argv = [ragon.display().to_string(), "web".into(), "serve".into(), "--lan".into()];
    vec![("web".to_string(), argv.to_vec())]
}

#[cfg(target_os = "macos")]
mod mac {
    use crate::node_advertise_macos::{Advertisement, Registration};
    use std::path::PathBuf;

    pub(super) fn pictures(args: &[String]) -> i32 {
        use ragon_supervisor::{mac_pictures, macos_launchd};
        let memory_gb = mac_pictures::memory_gb();
        if !mac_pictures::available(memory_gb) {
            eprintln!("{}", mac_pictures::UNAVAILABLE);
            return 1;
        }
        let result = if macos_launchd::plist_path(macos_launchd::Kind::Daemon, "ragon-node").exists() {
            let role_uid = std::process::Command::new("/usr/bin/id")
                .args(["-u", macos_launchd::ROLE_ACCOUNT])
                .output()
                .ok()
                .filter(|output| output.status.success())
                .and_then(|output| String::from_utf8_lossy(&output.stdout).trim().parse().ok());
            mac_pictures::daemon_cli(
                std::path::Path::new(macos_launchd::NODE_HOME),
                memory_gb,
                unsafe { libc::geteuid() },
                role_uid,
                args,
            )
        } else {
            let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
            mac_pictures::cli(&home, memory_gb, args)
        };
        match result {
            Ok(message) => {
                println!("{message}");
                0
            }
            Err(message) => {
                eprintln!("{message}");
                1
            }
        }
    }

    /// The Mac node's hooks for `server run`.
    pub struct MacNode {
        home: PathBuf,
        /// Where the pin of the node's primary is kept.
        kept: PathBuf,
        port: u16,
        web: bool,
        advertised: Option<Advertisement>,
        registration: Option<Registration>,
        doors: ragon_remote_node::node_doors::NodeDoors,
    }

    impl MacNode {
        pub fn new(opts: &ragon_supervisor::cli::Options) -> Self {
            MacNode::at(std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default(), opts)
        }

        /// The node of the account whose home is `home`.
        fn at(home: PathBuf, opts: &ragon_supervisor::cli::Options) -> Self {
            let web = ragon_web_server::cli::advertised_web(&home);
            crate::node_link::keep_for_paired_account(&home, opts);
            let doors = crate::node_link::doors(&home, opts);
            let kept = crate::node_link::kept_in(&home, opts).to_path_buf();
            MacNode { home, kept, port: opts.port, web, advertised: None, registration: None, doors }
        }

        /// What the node advertises in this state ([`super::advertisement`]), with its cluster.
        fn announced(&self, state: &str, admitting: bool) -> Option<Advertisement> {
            let node_id = std::fs::read_to_string(self.home.join(".config/dreamference/node-id")).ok();
            super::advertisement(
                node_id.as_deref(),
                crate::update::RAGON_VERSION.unwrap_or(""),
                self.port,
                self.web,
                ragon_web_server::cli::overlay_name(&self.home),
                state,
                admitting,
            )
            .map(|ad| ad.in_cluster(&self.kept))
        }
    }

    impl ragon_supervisor::cli::NodeHooks for MacNode {
        fn mac_pictures(&self) -> Option<(PathBuf, Option<u32>)> {
            Some((self.home.clone(), ragon_supervisor::mac_pictures::memory_gb()))
        }

        fn canary(&self) -> bool {
            true
        }

        fn sidecars(&self) -> Vec<(String, Vec<String>)> {
            match std::env::current_exe() {
                Ok(ragon) => super::sidecars(&ragon, self.web),
                Err(e) => {
                    eprintln!("server run: web: {e}");
                    Vec::new()
                }
            }
        }

        /// Pairing changes what is advertised under a healthy engine: looked at again every minute.
        fn recheck(&self) -> Option<std::time::Duration> {
            Some(std::time::Duration::from_secs(60))
        }

        fn release(&self) -> Option<&str> {
            crate::update::RAGON_VERSION
        }

        fn engine_port(&mut self) -> Option<u16> {
            self.doors.engine_port()
        }

        fn follow_ports(&mut self, moved: bool) {
            self.doors.follow(moved);
        }

        fn on_state(&mut self, state: &str, admitting: bool) {
            self.doors.admit(admitting);
            let ad = self.announced(state, admitting);
            if let Err(e) = crate::node_advertise_macos::register_changed(
                &mut self.advertised,
                &mut self.registration,
                ad,
                Registration::stop,
                Registration::start,
            ) {
                eprintln!("server run: bonjour: {e}");
            }
        }
    }

    #[cfg(test)]
    mod tests {
        #[test]
        fn mac_node_hook_supplies_its_home_and_memory_for_pictures() {
            use ragon_supervisor::cli::{self, NodeHooks};

            let home = tempfile::tempdir().unwrap();
            let state = home.path().join("state");
            let args = ["run", "--state-dir", state.to_str().unwrap(), "--", "/x/ragon-serve"].map(String::from);
            let opts = cli::parse(&args).unwrap();
            let node = super::MacNode::at(home.path().to_path_buf(), &opts);
            let memory = ragon_supervisor::mac_pictures::memory_gb().expect("installed Mac memory");
            assert_eq!(node.mac_pictures(), Some((home.path().to_path_buf(), Some(memory))));
        }

        /// The pin is where the installed service keeps it, not in its account's home.
        #[test]
        fn an_installed_node_announces_the_primary_it_follows() {
            let root = std::path::Path::new("/tmp").join(format!("ragon-announce-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&root);
            let (home, state) = (root.join("home"), root.join("state"));
            for folder in [&home, &state] {
                std::fs::create_dir_all(folder.join(".config/dreamference")).unwrap();
            }
            std::fs::write(home.join(".config/dreamference/node-id"), "node-m\n").unwrap();
            let words = ["run", "--service", "--state-dir", state.to_str().unwrap(), "--", "/x/ragon-serve"];
            let opts = ragon_supervisor::cli::parse(&words.map(String::from)).unwrap();
            let node = super::MacNode::at(home, &opts);
            let follows = || node.announced("healthy", true).expect("a node with an id").follows;
            assert_eq!(follows(), None);
            std::fs::write(ragon_remote_node::primary_pin::path(&state), "Primary-Node: primary-p\nkey").unwrap();
            assert_eq!(follows().as_deref(), Some("primary-p"));
            std::fs::remove_dir_all(&root).unwrap();
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_first_start_after_an_update_restarts_the_web_servers() {
        for (command, wanted) in [("start", "restarted\n"), ("install", "restarted\n"), ("status", ""), ("stop", ""), ("uninstall", "")] {
            let (mut out, started) = (Vec::new(), std::cell::Cell::new(false));
            let serve = || {
                started.set(true);
                3
            };
            let restart = || {
                assert!(started.get(), "the node comes first");
                vec!["restarted".to_string()]
            };
            assert_eq!(super::and_the_web_servers(command, serve, restart, &mut out), 3, "{command}");
            assert_eq!(String::from_utf8(out).unwrap(), wanted, "{command}");
        }
    }

    #[test]
    fn a_bad_call_exits_2_everywhere() {
        assert_eq!(super::run_cli(&["unknown".to_string()]), 2);
    }

    #[test]
    fn the_advertised_state_follows_the_supervisor() {
        for (reported, advertised) in [
            ("healthy", "ready"),
            ("battery", "ready"),
            ("starting", "loading"),
            ("unhealthy", "loading"),
            ("waiting", "loading"),
            ("refused", "stopped"),
            ("stopped", "stopped"),
        ] {
            assert_eq!(super::advertised_state(reported), advertised, "{reported}");
        }
    }

    #[test]
    fn nothing_is_advertised_without_a_node_id_or_with_admission_closed() {
        let ad =
            |id: Option<&str>, admitting| super::advertisement(id, "0.9.9", 8000, true, None, "healthy", admitting);
        let open = ad(Some("node-a\n"), true).unwrap();
        assert_eq!((open.node_id.as_str(), open.port, open.web_port), ("node-a", 8000, Some(3100)));
        assert_eq!((open.state.as_str(), open.main, open.forge), ("ready", true, None));
        assert_eq!(ad(Some("node-a"), false), None, "admission closed: the node is withdrawn");
        assert_eq!(ad(None, true), None);
        assert_eq!(ad(Some(" \n"), true), None);
        let no_web = super::advertisement(Some("n"), "", 8000, false, Some("box".into()), "starting", true).unwrap();
        assert_eq!((no_web.web_port, no_web.state.as_str(), no_web.remote.as_deref()), (None, "loading", Some("box")));
    }

    #[test]
    fn the_web_ui_is_a_sidecar_only_when_advertised() {
        let ragon = std::path::Path::new("/Applications/Ragon/bin/ragon");
        assert_eq!(super::sidecars(ragon, false), Vec::new());
        assert_eq!(
            super::sidecars(ragon, true),
            [(
                "web".to_string(),
                vec!["/Applications/Ragon/bin/ragon".to_string(), "web".into(), "serve".into(), "--lan".into()]
            )]
        );
    }
}
