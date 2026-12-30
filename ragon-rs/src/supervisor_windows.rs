//! `ragon server start|stop|status|run|install|uninstall` on Windows: the node's model server under
//! a supervisor (DREAMFERENCE_WINDOWS_NODE §4.2). The supervisor itself is the `ragon-supervisor`
//! crate (ragon-rs/supervisor): its platform-neutral core (supervisor/src/core.rs) is shared with
//! the Mac node; the service and the Job Object are its Windows parts. This module only hands the
//! arguments after `server` to it, and the sender's job operations (`job-submit`, `job-list`, ...)
//! to the node's job store (node_job_windows.rs). For `server run --advertise <node id>` (what the
//! installed service runs) it adds the node's hooks: the mDNS registration
//! (src/node_advertise_windows.rs) follows the supervisor's state, and is withdrawn while a
//! connected network is marked Public (read again every minute), with the reason in the state
//! directory's `supervisor.log`. Once the node follows a primary, the service also holds the ports
//! that let only that primary in (src/node_link.rs).
//!
//! macOS goes through src/supervisor_macos.rs (same crate). On Linux the model server is
//! `ragon-admin server start` (the Python node tooling). Only offline server plans run here.

// The job store is the supervisor crate's, a Windows-only dependency of the launcher.
#[cfg(windows)]
#[path = "node_job_windows.rs"]
pub mod node_job_windows;

/// Runs `ragon server <args>` and returns the process exit code.
pub fn run_cli(args: &[String]) -> i32 {
    #[cfg(windows)]
    {
        if node_job_windows::is_job_operation(args) {
            return node_job_windows::run_cli(args);
        }
        if let Some((job, rest)) = args.split_first()
            && job == "job"
        {
            let web_home =
                ragon_supervisor::node_home::web_home(&ragon_supervisor::cli::default_state_dir());
            return ragon_supervisor::job_cli::run(rest, win::airgap_reader(web_home));
        }
        match ragon_supervisor::cli::parse(args) {
            Ok(opts) if opts.command == "run" => {
                // Before anything reads a switch: the service reads what Admin writes.
                ragon_supervisor::node_home::enter(&opts.state_dir, ragon_airgapped::home_dir());
                match opts.advertise.clone() {
                    Some(node_id) => ragon_supervisor::cli::run_with_owned(
                        args,
                        Box::new(win::WinNode::new(node_id, &opts)),
                    ),
                    // No advertisement, but the same air-gap reader: a sidecar that reaches out must
                    // hear the node's level whether or not the node is advertised.
                    None => ragon_supervisor::cli::run_with_owned(args, Box::new(win::WinLocal::new(&opts))),
                }
            }
            _ => ragon_supervisor::cli::run(args),
        }
    }
    #[cfg(not(windows))]
    {
        use ragon_supervisor::{host_setup, memory_setup};

        if let Some((command, words)) = args.split_first() {
            match command.as_str() {
                "setup" if matches!(host_setup::parse(words), Ok(host_setup::Form::Plan(Some(_)))) => {
                    return host_setup::run_cli(words);
                }
                "memory" if matches!(memory_setup::parse(words), Ok(memory_setup::Form::Plan(Some(_)))) => {
                    return memory_setup::run_cli(words);
                }
                _ => {}
            }
        }
        eprintln!("`ragon server` is the Windows and Mac node's supervisor; on this platform the model server is `ragon-admin server start`.");
        2
    }
}

/// The node's mDNS host name: the computer's name, lower case, letters, digits and hyphens only.
pub fn mdns_host_name(computer_name: &str) -> String {
    let name: String = computer_name
        .trim()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '-' })
        .collect();
    let name = name.trim_matches('-');
    if name.is_empty() { "ragon-node".to_string() } else { name.to_string() }
}

/// The process the node holds beside the engine for Night Shift tasks from other machines
/// (night_node.rs): `<ragon> night node --host <the engine on loopback> --jobs-dir <jobs>`. None without
/// a job store: a node that takes no jobs takes no tasks either. The supervisor does not start it as
/// a child: it runs in the service beside the node's `service`, with an account of its own
/// (ragon-rs/supervisor/src/night_service.rs), and not at all where the node `name` is no `service`.
pub fn night_sidecar(ragon: &std::path::Path, port: u16, jobs_dir: Option<&std::path::Path>, name: &str, service: bool) -> Option<(String, Vec<String>)> {
    let jobs = jobs_dir?;
    let node = if service { "--of-service" } else { "--of-node" };
    Some((
        "night".to_string(),
        [
            ragon.display().to_string(),
            "night".into(),
            "node".into(),
            "--host".into(),
            format!("http://127.0.0.1:{port}"),
            "--jobs-dir".into(),
            jobs.display().to_string(),
            node.into(),
            name.into(),
        ]
        .to_vec(),
    ))
}

/// What the node advertises for the supervisor's reported state, given why it may not (a Public
/// network, see [`crate::node_advertise_windows::public_reason`]): the Mac's rule
/// (`supervisor_macos::advertisement`) without a web UI or an overlay name, and with `main=1`: the
/// Windows engine serves the coding model and nothing else, and a client uses a node it was not
/// pointed at only when its record says so (`node.rs`, `serving`; `ragon node list` marks the
/// others "not a coding model"), as the Python advertiser decides from the model matrix.
pub fn advertisement(
    node_id: &str,
    port: u16,
    reported: &str,
    admitting: bool,
    blocked: Option<&str>,
) -> Option<crate::node_advertise_macos::Advertisement> {
    if blocked.is_some() {
        return None;
    }
    crate::supervisor_macos::advertisement(
        Some(node_id),
        crate::update::RAGON_VERSION.unwrap_or(""),
        port,
        false,
        None,
        reported,
        admitting,
    )
    .map(|ad| crate::node_advertise_macos::Advertisement { main: true, ..ad })
}

/// The advertisement with the record's sidecar ports (`web`, `search`; the supervisor's
/// [`ragon_supervisor::sidecar_run::record_ports`]) and the forge's `_ragon-forge._tcp` entry: its
/// HTTP port with the role the forge itself keeps ([`forge_role`]); none before its first setup.
pub fn with_sidecars(
    ad: crate::node_advertise_macos::Advertisement,
    ports: &ragon_supervisor::sidecar_run::RecordPorts,
    forge_role: Option<String>,
) -> crate::node_advertise_macos::Advertisement {
    let forge = ports.forge.zip(forge_role).map(|(port, role)| (role, port));
    crate::node_advertise_macos::Advertisement { web_port: ports.web, search_port: ports.search, forge, ..ad }
}

/// The forge's role (`record` or `mirror`) from its own state file, `<data root>\forge\state.json`
/// (`ProgramData\Ragon\forge`, the Windows place of the Linux forge's
/// `~/.config/dreamference/forge/state.json`, same `role` key); None when absent or anything else.
pub fn forge_role(data_root: &std::path::Path) -> Option<String> {
    let text = std::fs::read_to_string(data_root.join("forge").join("state.json")).ok()?;
    let value: serde_json::Value = serde_json::from_str(&text).ok()?;
    let role = value.get("role")?.as_str()?;
    matches!(role, "record" | "mirror").then(|| role.to_string())
}

/// What the node hands the forge as `--found` ([`ragon_supervisor::sidecar_run::Browse`]), with
/// its inputs read by the caller: `kept_role` ([`forge_role`]), the network's category
/// (`public`: [`crate::node_advertise_windows::public_reason`] of what was read) and the browse.
/// A forge that keeps a role needs none (it never decides again). On a Public network, or one
/// whose category does not read, nothing is browsed: the node's mDNS rule is for Private and
/// Domain only, so no answer would come in and an empty one would make a second forge of record.
/// This node's own record (`node` = `mine`) is left out: the forge compares with its own name, not
/// this id. Every other entry is passed on as it came; the forge judges it.
pub fn forge_browse(
    service: &str,
    kept_role: Option<String>,
    public: Result<Option<String>, String>,
    mine: &str,
    browse: impl FnOnce(&str) -> Result<Vec<Vec<(String, String)>>, String>,
) -> ragon_supervisor::sidecar_run::BrowseAnswer {
    if kept_role.is_some() {
        return None;
    }
    let refused = match public {
        Err(e) => Some(format!("the network's category could not be read ({e})")),
        Ok(why) => why,
    };
    if let Some(why) = refused {
        return Some(Err(why));
    }
    let own = ("node".to_string(), mine.to_string());
    Some(browse(&format!("{service}.local.")).map(|answer| answer.into_iter().filter(|entry| !entry.contains(&own)).collect()))
}

/// The Windows node's browse ([`ragon_supervisor::cli::NodeHooks::browser`]): `_ragon-forge._tcp`
/// on the LAN for [`BROWSE_WINDOW`](crate::node_advertise_windows::BROWSE_WINDOW), asked before each
/// start of the forge while it keeps no role in `<data root>\forge\state.json` ([`forge_browse`]).
/// The supervise loop waits the window before such a start (a fresh node's). A refusal (Public,
/// category unread, no responder) holds the start, shown as `refused: ...` and tried again every
/// 30 s, so the forge starts once the network is marked Private, never without an answer.
/// `categories` reads the connected networks' categories (`network_categories` on Windows).
pub fn forge_browser(
    data_root: std::path::PathBuf,
    mine: String,
    categories: fn() -> Result<Vec<String>, String>,
) -> ragon_supervisor::sidecar_run::Browse {
    std::sync::Arc::new(move |service: &str| {
        use crate::node_advertise_windows::{browse, public_reason, BROWSE_WINDOW};
        let public = categories().map(|categories| public_reason(&categories));
        forge_browse(service, forge_role(&data_root), public, &mine, |full| browse(full, BROWSE_WINDOW))
    })
}

/// Whether the node is air-gapped, by the one reader that the stand-alone supervisor asks too;
/// `web_home` is the folder Admin writes to.
pub fn node_airgapped(web_home: &std::path::Path) -> bool {
    ragon_airgapped::node_airgapped(Some(web_home))
}

#[cfg(windows)]
mod win {
    use crate::node_advertise_macos::Advertisement;
    use crate::node_advertise_windows::{network_categories, public_reason, Registration};
    use crate::node_link;
    use ragon_remote_node::node_doors::NodeDoors;
    use ragon_supervisor::cli::{AirgapReader, Options};
    use std::io::Write;
    use std::path::PathBuf;

    pub fn airgap_on(web_home: &std::path::Path) -> bool {
        super::node_airgapped(web_home)
    }

    pub fn airgap_reader(web_home: PathBuf) -> Option<AirgapReader> {
        Some(std::sync::Arc::new(move || airgap_on(&web_home)))
    }

    /// The ports of the node once it follows a primary (src/node_link.rs), and the folder its pin
    /// is in; from here on the paired account can ask the service.
    fn doors(opts: &Options) -> (NodeDoors, PathBuf) {
        let home = crate::node_pairing::home().unwrap_or_default();
        node_link::keep_for_paired_account(&home, opts);
        (node_link::doors(&home, opts), node_link::kept_in(&home, opts).to_path_buf())
    }

    /// The Windows node's hooks for `server run` without `--advertise`: the ports and the air-gap
    /// reader.
    pub struct WinLocal {
        doors: NodeDoors,
        web_home: PathBuf,
    }

    impl WinLocal {
        pub fn new(opts: &Options) -> Self {
            WinLocal { doors: doors(opts).0, web_home: ragon_supervisor::node_home::web_home(&opts.state_dir) }
        }
    }

    impl ragon_supervisor::cli::NodeHooks for WinLocal {
        fn release(&self) -> Option<&str> {
            crate::update::RAGON_VERSION
        }

        fn engine_port(&mut self) -> Option<u16> {
            self.doors.engine_port()
        }

        fn follow_ports(&mut self, moved: bool) {
            self.doors.follow(moved);
        }

        fn on_state(&mut self, _state: &str, admitting: bool) {
            self.doors.admit(admitting);
        }

        fn airgapped(&self) -> Option<bool> {
            Some(airgap_on(&self.web_home))
        }

        fn airgap_reader(&self) -> Option<AirgapReader> {
            airgap_reader(self.web_home.clone())
        }
    }

    /// The Windows node's hooks for `server run --advertise`.
    pub struct WinNode {
        node_id: String,
        port: u16,
        log: PathBuf,
        /// `ProgramData\Ragon`, the state directory's parent: the forge's folder is in it.
        data_root: PathBuf,
        jobs_dir: Option<PathBuf>,
        /// The node's name, also when it is not the installed service.
        name: String,
        /// The installed service this is the supervisor of, if it is one.
        service: Option<String>,
        host_name: String,
        advertised: Option<Advertisement>,
        registration: Option<Registration>,
        said: Option<String>,
        sidecar_ports: ragon_supervisor::sidecar_run::RecordPorts,
        doors: NodeDoors,
        /// Where the pin of the node's primary is kept.
        kept: PathBuf,
    }

    impl WinNode {
        pub fn new(node_id: String, opts: &Options) -> Self {
            let (port, state_dir, jobs_dir) = (opts.port, opts.state_dir.clone(), opts.jobs_dir.clone());
            let (doors, kept) = doors(opts);
            let host_name = super::mdns_host_name(&ragon_supervisor::host::host_name().unwrap_or_default());
            let log = state_dir.join(ragon_supervisor::cli::SUPERVISOR_LOG);
            let data_root = state_dir.parent().map(PathBuf::from).unwrap_or_else(|| state_dir.clone());
            WinNode { node_id, port, log, data_root, jobs_dir, name: opts.name.clone(), service: opts.service.then(|| opts.name.clone()), host_name, advertised: None, registration: None, said: None, sidecar_ports: Default::default(), doors, kept }
        }

        /// A line in the state directory's supervisor.log: the service's own stderr goes nowhere.
        fn note(&self, line: &str) {
            eprintln!("server run: {line}");
            if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&self.log) {
                let _ = writeln!(f, "server run: {line}");
            }
        }
    }

    impl ragon_supervisor::cli::NodeHooks for WinNode {
        // Night Shift tasks from other machines, worked by the service (night_node.rs).
        fn sidecars(&self) -> Vec<(String, Vec<String>)> {
            let Ok(exe) = std::env::current_exe() else { return Vec::new() };
            super::night_sidecar(&exe, self.port, self.jobs_dir.as_deref(), &self.name, self.service.is_some()).into_iter().collect()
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

        // The network's category can change under a healthy engine (marked Private in Settings, or
        // the PC joins another network): read again every minute.
        fn recheck(&self) -> Option<std::time::Duration> {
            Some(std::time::Duration::from_secs(60))
        }

        // The node's air-gap level, Admin's included (super::node_airgapped); the
        // sidecars that reach out (web search) hear it in RAGON_AIRGAPPED and are restarted on a change.
        fn airgapped(&self) -> Option<bool> {
            Some(airgap_on(&self.data_root.join("web")))
        }

        // A job here has the network, so none runs while the node is at `on` (job_service.rs).
        fn airgap_reader(&self) -> Option<AirgapReader> {
            airgap_reader(self.data_root.join("web"))
        }

        fn on_sidecars(&mut self, advertised: &[(String, u16)]) {
            self.sidecar_ports = ragon_supervisor::sidecar_run::record_ports(advertised);
        }

        // The forge's `--found` (super::forge_browser).
        fn browser(&self) -> Option<ragon_supervisor::sidecar_run::Browse> {
            Some(super::forge_browser(self.data_root.clone(), self.node_id.clone(), network_categories))
        }

        fn on_state(&mut self, state: &str, admitting: bool) {
            self.doors.admit(admitting);
            let blocked = match network_categories() {
                Ok(categories) => public_reason(&categories),
                Err(e) => Some(format!("the network's category could not be read ({e}), so nothing is advertised")),
            };
            if blocked != self.said {
                if let Some(why) = &blocked {
                    self.note(&format!("advertisement: {why}"));
                } else if self.said.is_some() {
                    self.note("advertisement: the networks are Private or Domain again");
                }
                self.said = blocked.clone();
            }
            let ad = super::advertisement(&self.node_id, self.port, state, admitting, blocked.as_deref())
                .map(|ad| super::with_sidecars(ad, &self.sidecar_ports, super::forge_role(&self.data_root)))
                .map(|ad| ad.in_cluster(&self.data_root.join("web")))
                .map(|ad| if ad.follows.is_none() { ad.in_cluster(&self.kept) } else { ad });
            if ad == self.advertised {
                return;
            }
            if let Some(old) = self.registration.take() {
                old.stop();
            }
            self.registration = match ad.as_ref().map(|ad| Registration::start(ad, &self.host_name, "")) {
                Some(Ok(reg)) => {
                    self.note(&format!("advertisement: {} as {} ({})", self.node_id, self.host_name, state));
                    Some(reg)
                }
                Some(Err(e)) => {
                    self.note(&format!("advertisement: mdns: {e}"));
                    None
                }
                None => None,
            };
            self.advertised = ad;
        }
    }
}

#[cfg(test)]
mod neutral_tests {
    /// Trackers #2985 and #3657: Admin writes the air gap to the web home, the service's account has
    /// another one, and the environment may say something else. `on` wins.
    #[test]
    fn the_service_is_air_gapped_when_admin_its_own_profile_or_the_environment_says_so() {
        let on = "ragon_airgapped = \"on\"\n";
        let off = "ragon_airgapped = \"off\"\n";
        for (environment, own, admin, want) in [
            (None, "", "", false),
            (None, "", on, true),
            (None, "", off, false),
            (None, on, off, true),
            (Some("off"), "", on, true),
            (Some("off"), on, off, true),
            (Some("off"), "", off, false),
            (Some("on"), "", off, true),
            (None, "", "ragon_airgapped = \"\n", true),
            (Some("off"), "", "ragon_airgapped = \"\n", true),
        ] {
            let top = tempfile::tempdir().unwrap();
            let (profile, web) = (top.path().join("profile"), top.path().join("web"));
            for (home, text) in [(&profile, own), (&web, admin)] {
                let folder = home.join(".config").join("dreamference");
                std::fs::create_dir_all(&folder).unwrap();
                if !text.is_empty() {
                    std::fs::write(folder.join("config.toml"), text).unwrap();
                }
            }
            // This test has a process of its own (`test_home.rs`), and nothing else runs in it.
            unsafe {
                std::env::set_var("HOME", &profile);
                std::env::set_var("USERPROFILE", &profile);
                std::env::remove_var("CODEX_HOME");
                std::env::remove_var("DREAMFERENCE_CONFIG_PATH");
                match environment {
                    Some(level) => std::env::set_var(ragon_airgapped::ENV_VAR, level),
                    None => std::env::remove_var(ragon_airgapped::ENV_VAR),
                }
            }
            assert_eq!(super::node_airgapped(&web), want, "{environment:?}, own {own:?}, admin {admin:?}");
        }
    }

    #[test]
    fn the_host_name_is_a_plain_dns_label() {
        assert_eq!(super::mdns_host_name("OFFICE_PC 3"), "office-pc-3");
        assert_eq!(super::mdns_host_name(""), "ragon-node");
        assert_eq!(super::mdns_host_name("--"), "ragon-node");
    }

    #[test]
    fn the_record_carries_the_sidecars_web_and_search_ports() {
        let ad = super::advertisement("id-1", 8000, "healthy", true, None).unwrap();
        let ports = ragon_supervisor::sidecar_run::record_ports(&[("web".into(), 3100), ("search".into(), 8888)]);
        let ad = super::with_sidecars(ad, &ports, Some("record".into()));
        // No forge port: no forge entry, whatever the role.
        assert_eq!((ad.web_port, ad.search_port, ad.forge.as_ref()), (Some(3100), Some(8888), None));
        let txt = crate::node_advertise_macos::txt_records(&ad);
        assert!(txt.contains(&("web".to_string(), "3100".to_string())), "{txt:?}");
        assert!(txt.contains(&("search".to_string(), "8888".to_string())), "{txt:?}");
    }

    #[test]
    fn the_forge_entry_carries_the_role_the_forge_keeps_and_none_before_setup() {
        let root = std::env::temp_dir().join(format!("forge-role-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        assert_eq!(super::forge_role(&root), None);
        std::fs::create_dir_all(root.join("forge")).unwrap();
        for (text, want) in [
            (r#"{"role": "mirror", "record_node": "x"}"#, Some("mirror")),
            (r#"{"role": "record"}"#, Some("record")),
            (r#"{"role": "boss"}"#, None),
            ("not json", None),
        ] {
            std::fs::write(root.join("forge").join("state.json"), text).unwrap();
            assert_eq!(super::forge_role(&root).as_deref(), want, "{text}");
        }
        let _ = std::fs::remove_dir_all(&root);
        let ports = ragon_supervisor::sidecar_run::record_ports(&[("forge".into(), 3200), ("forge-ssh".into(), 2222)]);
        let ad = super::advertisement("id-1", 8000, "healthy", true, None).unwrap();
        assert_eq!(super::with_sidecars(ad.clone(), &ports, Some("record".into())).forge, Some(("record".to_string(), 3200)));
        assert_eq!(super::with_sidecars(ad, &ports, None).forge, None);
    }

    /// The forge's `--found`: browsed only while it keeps no role and only on a Private or Domain
    /// network; a refusal is a reason, never an empty answer; this node's own record is left out
    /// and every other entry is passed on as it came.
    #[test]
    fn the_forge_is_handed_a_browse_only_when_it_decides_and_only_one_that_ran() {
        let entry = |node: &str, role: &str| vec![("name".to_string(), format!("{node}-box")), ("node".to_string(), node.to_string()), ("role".to_string(), role.to_string())];
        let lan = || Ok(vec![entry("me", "record"), entry("other", "record"), entry("odd", "recrod")]);
        let never = |_: &str| -> Result<Vec<Vec<(String, String)>>, String> { panic!("browsed") };
        let svc = "_ragon-forge._tcp";
        assert_eq!(super::forge_browse(svc, Some("mirror".into()), Ok(None), "me", never), None);
        let public = super::forge_browse(svc, None, Ok(Some("the network Cafe is marked Public".into())), "me", never);
        assert_eq!(public, Some(Err("the network Cafe is marked Public".into())));
        let unread = super::forge_browse(svc, None, Err("Get-NetConnectionProfile failed".into()), "me", never);
        assert!(matches!(&unread, Some(Err(why)) if why.contains("could not be read") && why.contains("Get-NetConnectionProfile")), "{unread:?}");
        let mut asked = String::new();
        let answer = super::forge_browse(svc, None, Ok(None), "me", |full| {
            asked = full.to_string();
            lan()
        });
        assert_eq!(asked, crate::node_advertise_windows::FORGE_TYPE);
        assert_eq!(answer, Some(Ok(vec![entry("other", "record"), entry("odd", "recrod")])));
        let failed = super::forge_browse(svc, None, Ok(None), "me", |_| Err("no mDNS responder: bind".into()));
        assert_eq!(failed, Some(Err("no mDNS responder: bind".into())));
        assert_eq!(super::forge_browse(svc, None, Ok(None), "me", |_| Ok(Vec::new())), Some(Ok(Vec::new())));
        // The node's own browser: without a kept role, a category that does not read or a Public
        // network is a refusal, not an empty list; a kept role asks nothing at all.
        let root = std::env::temp_dir().join(format!("forge-browser-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let unread = super::forge_browser(root.clone(), "me".into(), || Err("powershell: not found".into()));
        assert!(matches!(unread(svc), Some(Err(why)) if why.contains("could not be read") && why.contains("powershell")));
        let public = super::forge_browser(root.clone(), "me".into(), || Ok(vec!["Private".into(), "Public".into()]));
        assert!(matches!(public(svc), Some(Err(why)) if why.contains("Public")), "{:?}", public(svc));
        std::fs::create_dir_all(root.join("forge")).unwrap();
        std::fs::write(root.join("forge").join("state.json"), r#"{"role": "record"}"#).unwrap();
        assert_eq!(unread(svc), None);
        assert_eq!(public(svc), None);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn nothing_is_advertised_on_a_public_network_or_once_stopped() {
        let ad = super::advertisement("id-1", 8000, "healthy", true, None).unwrap();
        assert_eq!((ad.node_id.as_str(), ad.port, ad.state.as_str(), ad.web_port), ("id-1", 8000, "ready", None));
        // A coding model: without main=1 no client picks the node unless told to.
        assert!(ad.main);
        assert!(crate::node_advertise_macos::txt_records(&ad).contains(&("main".to_string(), "1".to_string())));
        assert_eq!(super::advertisement("id-1", 8000, "starting", true, None).unwrap().state, "loading");
        assert!(super::advertisement("id-1", 8000, "healthy", true, Some("public")).is_none());
        // The supervisor's last call: stopped, admitting nothing, so the record goes (a goodbye).
        assert!(super::advertisement("id-1", 8000, "stopped", false, None).is_none());
    }
}

#[cfg(all(test, not(windows)))]
mod tests {
    #[test]
    fn the_night_sidecar_works_the_job_stores_queue_against_the_engine_on_loopback() {
        let (name, argv) = super::night_sidecar(std::path::Path::new("ragon.exe"), 8000, Some(std::path::Path::new("jobs")), "ragon-node", true).unwrap();
        assert_eq!(name, "night");
        assert_eq!(argv, ["ragon.exe", "night", "node", "--host", "http://127.0.0.1:8000", "--jobs-dir", "jobs", "--of-service", "ragon-node"]);
        // Not started as the service: its name is for what to run (#3885).
        let (_, argv) = super::night_sidecar(std::path::Path::new("ragon.exe"), 8000, Some(std::path::Path::new("jobs")), "my-node", false).unwrap();
        assert_eq!(argv[7..], ["--of-node", "my-node"]);
        assert_eq!(super::night_sidecar(std::path::Path::new("ragon.exe"), 8000, None, "ragon-node", true), None);
    }

    #[test]
    fn offline_server_plans_reach_the_supervisor() {
        let path = std::env::temp_dir().join(format!("ragon-server-plan-{}.json", std::process::id()));
        let mac = r#"{"system":"mac","pmset_custom":"AC Power:\n sleep 10\n womp 1\n","pmset_batt":"Now drawing from 'AC Power'","gpu_limit_mb":"0"}"#;
        let memory = r#"{"administrator":true,"graphics_chip":true,"dedicated_mib":1872,"physical_mib":128682,
            "commit_used_mib":10079,"page_file_active_mib":30720,"page_files":["?:\\pagefile.sys"],
            "graphics_mib":2048,"graphics_options_mib":[2048,98304],"system_drive":"C:",
            "free_mib":1500000,"encryption_on":false,"restart_pending":false}"#;
        for (command, readings) in [("setup", mac), ("memory", memory)] {
            std::fs::write(&path, readings).unwrap();
            let words = [command, "--plan", "--readings", path.to_str().unwrap()].map(str::to_owned);
            let code = super::run_cli(&words);
            std::fs::remove_file(&path).unwrap();
            assert_eq!(code, 3, "offline {command} plan");
        }
    }

    #[test]
    fn elsewhere_it_points_at_the_node_tooling() {
        assert_eq!(super::run_cli(&["status".to_string()]), 2);
    }
}

/// A node's parts in processes of their own, with the variables the service gives them. Only on
/// Windows does the service's account have another home folder than the node (tracker #2985).
#[cfg(all(test, windows))]
mod part_tests {
    use std::path::{Path, PathBuf};
    use std::process::Command;

    /// Which process of the test this is (`service` or `part`), the node's folder, and the level wanted.
    const PROBE: &str = "RAGON_PART_PROBE";
    const ROOT: &str = "RAGON_PART_PROBE_ROOT";
    const WANT: &str = "RAGON_PART_PROBE_WANT";
    /// Said by a part that made all its checks: a process that made none must not count as a pass (#3032).
    const CHECKED: &str = "every check of the part was made";

    fn policy(home: &Path) -> PathBuf {
        home.join(".config").join("dreamference").join("config.toml")
    }

    fn write(home: &Path, text: &str) {
        std::fs::create_dir_all(policy(home).parent().unwrap()).unwrap();
        std::fs::write(policy(home), text).unwrap();
    }

    /// This same test in a process of its own: only so does it keep the environment it is given
    /// (test_home.rs), and only with a `HOME` in the test's folder, here the service's profile.
    fn probe(which: &str, profile: &Path) -> Command {
        let mut command = Command::new(std::env::current_exe().unwrap());
        let name = "supervisor_windows::part_tests::every_part_reads_admins_air_gap_and_the_stricter_level_of_the_service_profile";
        command.args(["--exact", name, "--include-ignored", "--nocapture"]).env(PROBE, which).env("HOME", profile);
        command
    }

    fn checked(mut probe: Command, what: &str) {
        let out = probe.output().unwrap();
        let said = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        assert!(out.status.success() && said.contains(CHECKED), "{what}: {said}");
        println!("{CHECKED}");
    }

    /// The service: enters the node's home and starts the part with what it hands over.
    fn service(root: &Path, profile: &Path) {
        // SAFETY: this process runs this one test. The service starts without `HOME`.
        unsafe { std::env::remove_var("HOME") };
        assert_eq!(ragon_airgapped::home_dir().as_deref(), Some(profile), "the service has its own profile");
        ragon_supervisor::node_home::enter(&root.join("node"), ragon_airgapped::home_dir());
        let mut part = probe("part", profile);
        part.envs(ragon_supervisor::node_home::for_parts());
        checked(part, "the part");
    }

    /// The part: search and the exporter ask the resolver, the Telegram bridge its watch.
    fn part(root: &Path, profile: &Path, on: bool) {
        let home = ragon_node_locator::home_dir().unwrap();
        assert_eq!(ragon_airgapped::resolve_for_command().level == ragon_airgapped::Level::On, on, "search");
        let watch = ragon_chat::sidecar::AirgapWatch::new(Some(root), &home);
        assert_eq!(watch.is_airgapped(), on, "telegram");
        assert!(matches!(ragon_node_locator::node_role(&home), ragon_node_locator::NodeRole::Secondary { .. }), "role");
        // A later change by Admin is seen without a restart; the profile's own level still holds.
        let strict = std::fs::read_to_string(policy(profile)).is_ok_and(|text| text.contains("\"on\""));
        for level in ["on", "off"] {
            write(&root.join("web"), &format!("ragon_airgapped = \"{level}\"\n"));
            assert_eq!(watch.is_airgapped(), strict || level == "on", "telegram after {level}");
        }
        println!("{CHECKED}");
    }

    #[test]
    fn every_part_reads_admins_air_gap_and_the_stricter_level_of_the_service_profile() {
        if let Ok(which) = std::env::var(PROBE) {
            let root = PathBuf::from(std::env::var_os(ROOT).unwrap());
            let profile = root.with_file_name("service-profile");
            match which.as_str() {
                "service" => service(&root, &profile),
                _ => part(&root, &profile, std::env::var(WANT).unwrap() == "on"),
            }
            return;
        }
        for (admin, profile, want) in [
            ("ragon_airgapped = \"on\"\n", None, "on"),
            ("ragon_airgapped = \"off\"\n", Some("ragon_airgapped = \"on\"\n"), "on"),
            ("ragon_airgapped = \"\n", None, "on"),
            ("ragon_airgapped = \"off\"\n", None, "off"),
        ] {
            let top = tempfile::tempdir().unwrap();
            let (root, own) = (top.path().join("Ragon"), top.path().join("service-profile"));
            std::fs::create_dir_all(root.join("node")).unwrap();
            std::fs::create_dir_all(&own).unwrap();
            write(&root.join("web"), admin);
            let role = policy(&root.join("web")).with_file_name("node-advertise.json");
            std::fs::write(role, r#"{"primary": "7c1e0c7a-58a4-4b0c-9a7e-0d7a54f6b001"}"#).unwrap();
            if let Some(text) = profile {
                write(&own, text);
            }
            let mut service = probe("service", &own);
            service.env(ROOT, &root).env(WANT, want).env("USERPROFILE", &own).env_remove("CODEX_HOME").current_dir(top.path());
            checked(service, &format!("admin {admin:?}, profile {profile:?}"));
        }
    }
}
