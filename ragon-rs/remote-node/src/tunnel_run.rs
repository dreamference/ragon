//! The `netbird-tunnel` sidecar's body (`ragon node remote tunnel`, sidecars/netbird-tunnel.json):
//! what the Linux user unit `ragon-remote-tunnel.service` does with `Restart=always` and
//! `RestartSec=10`, done in the process the supervisor starts. The ssh client is run with
//! [`crate::tunnel::ssh_args`]; when it exits (the box rebooted, the network dropped) it is started
//! again ten seconds later, for as long as the sidecar runs, so a long outage never counts as a
//! crash loop against the supervisor's restart budget. Air-gapped, it dials nothing and waits.
//!
//! The launcher (rel11-w-remote-client's wiring) calls [`run`] with the real process start and
//! sleep; the tests pass fakes.

use std::path::Path;
use std::time::Duration;

use ragon_supervisor::json::{self, Value};

use crate::paths::RemoteDirs;
use crate::tunnel::{tunnel_start, TunnelStart};

/// `RestartSec=10` of the Linux unit.
pub const RESTART_DELAY: Duration = Duration::from_secs(10);
/// How long an air-gapped tunnel sleeps between looks at its stop signal.
pub const HOLD_NAP: Duration = Duration::from_secs(3600);

/// The box's DNS name from `remote.json`, as `RemoteSettings.read` takes it (a record without one
/// is no record). A name that is not a DNS host name (it becomes ssh's destination) is no name.
pub fn dns_name(record: &str) -> Option<String> {
    box_name(&json::parse(record).ok()?)
}

fn box_name(record: &Value) -> Option<String> {
    let name = record.get("dns_name").and_then(Value::as_str)?.trim();
    crate::box_deploy::valid_dns_name(name).then(|| name.to_string())
}

/// Why the tunnel did not run at all.
#[derive(Debug, PartialEq, Eq)]
pub enum NotRun {
    /// No `remote.json` with a box: remote access is not set up here.
    NotSetUp,
    /// The tunnel's key or known-hosts file is missing: setup did not finish.
    NoKey,
    /// `remote.json` is there and cannot be used: why.
    Unusable(String),
}

/// The tunnel's start for this node from its files: the record's box, the key and known hosts.
/// It dials only on an explicit `RAGON_AIRGAPPED=0` (API.md, AGENTS.md's fail-closed air gap):
/// `1`, a missing value or anything else holds, whatever [`tunnel_start`] would say.
pub fn start_here(dirs: &RemoteDirs, airgapped: Option<&str>, windows: bool) -> Result<TunnelStart, NotRun> {
    let record = crate::record_fault::remote_record(dirs).map_err(NotRun::Unusable)?.ok_or(NotRun::NotSetUp)?;
    let dns = box_name(&record).ok_or_else(|| NotRun::Unusable(format!("dns_name in {} is malformed or missing", dirs.record().display())))?;
    if !dirs.tunnel_key().is_file() || !dirs.tunnel_known_hosts().is_file() {
        return Err(NotRun::NoKey);
    }
    Ok(match airgapped.map(str::trim) {
        Some("0") => tunnel_start(Some("0"), dirs, &dns, windows),
        Some("1") => TunnelStart::Hold("air-gapped: the tunnel to the box waits until the node may reach the internet"),
        _ => TunnelStart::Hold("the air-gap level is not known (RAGON_AIRGAPPED): the tunnel to the box does not dial"),
    })
}

/// Runs the tunnel until `pause` says to stop. `launch` runs `ssh` with the arguments to its exit
/// (Some(code), None when it could not start); `pause` sleeps for the given time and returns false
/// once the sidecar is asked to stop. Returns how many times ssh was started.
pub fn run(
    start: &TunnelStart,
    ssh: &Path,
    launch: &mut dyn FnMut(&Path, &[String]) -> Option<i32>,
    pause: &mut dyn FnMut(Duration) -> bool,
    log: &mut dyn FnMut(&str),
) -> u64 {
    let args = match start {
        TunnelStart::Hold(why) => {
            log(why);
            while pause(HOLD_NAP) {}
            return 0;
        }
        TunnelStart::Dial(args) => args,
    };
    let mut started = 0;
    loop {
        started += 1;
        match launch(ssh, args) {
            Some(code) => log(&format!("ssh exited {code}; starting it again in {}s", RESTART_DELAY.as_secs())),
            None => log(&format!("{} could not start; trying again in {}s", ssh.display(), RESTART_DELAY.as_secs())),
        }
        if !pause(RESTART_DELAY) {
            return started;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;

    use super::*;

    #[test]
    fn the_box_name_comes_from_the_record() {
        assert_eq!(dns_name(r#"{"dns_name":"remote.example.org","ca_scope":"example.org"}"#).as_deref(), Some("remote.example.org"));
        assert_eq!(dns_name(r#"{"dns_name":""}"#), None);
        assert_eq!(dns_name(r#"{"ca_scope":"x"}"#), None);
        for n in include_str!("../tests/fixtures/extension-numbers.txt").lines() {
            let text = format!(r#"{{"dns_name":"remote.example.org","future":{n}}}"#);
            assert_eq!(
                dns_name(&text).as_deref(),
                Some("remote.example.org"),
                "{n}"
            );
        }
        assert_eq!(dns_name("not json"), None);
        for bad in ["-oProxyCommand=calc", "remote example.org", "remote.example.org\n", "a..b", "-x.example.org", "x_y.example.org"] {
            assert_eq!(dns_name(&format!(r#"{{"dns_name":"{bad}"}}"#)), None, "{bad}");
        }
        assert_eq!(dns_name(r#"{"dns_name":" Remote.Example.org "}"#).as_deref(), Some("Remote.Example.org"));
    }

    #[test]
    fn the_tunnel_starts_only_on_a_set_up_node() {
        let root = std::env::temp_dir().join(format!("ragon-remote-tunnel-run-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let dirs = RemoteDirs::unix(&root);
        assert_eq!(start_here(&dirs, None, false).unwrap_err(), NotRun::NotSetUp);
        fs::create_dir_all(&dirs.state).unwrap();
        fs::write(dirs.record(), r#"{"dns_name":"remote.example.org"}"#).unwrap();
        assert_eq!(start_here(&dirs, None, false).unwrap_err(), NotRun::NoKey);
        fs::write(dirs.tunnel_key(), "k").unwrap();
        fs::write(dirs.tunnel_known_hosts(), "remote.example.org ssh-ed25519 AAAA\n").unwrap();
        match start_here(&dirs, Some("0"), false).unwrap() {
            TunnelStart::Dial(args) => assert_eq!(args.last().unwrap(), "ragon-tunnel@remote.example.org"),
            other => panic!("{other:?}"),
        }
        assert_eq!(start_here(&dirs, Some(" 0 "), false).unwrap(), start_here(&dirs, Some("0"), false).unwrap());
        // Fail-closed: only an explicit 0 dials.
        for level in [None, Some("1"), Some(""), Some("no"), Some("00")] {
            assert!(matches!(start_here(&dirs, level, false).unwrap(), TunnelStart::Hold(_)), "{level:?}");
        }
        assert_eq!(
            start_here(&dirs, None, false).unwrap(),
            TunnelStart::Hold("the air-gap level is not known (RAGON_AIRGAPPED): the tunnel to the box does not dial")
        );
        fs::write(dirs.record(), r#"{"dns_name":"-oProxyCommand=x"}"#).unwrap();
        assert!(matches!(start_here(&dirs, Some("0"), false).unwrap_err(), NotRun::Unusable(_)));
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn ssh_is_started_again_ten_seconds_after_it_exits_until_stopped() {
        let start = TunnelStart::Dial(vec!["-N".into(), "ragon-tunnel@remote.example.org".into()]);
        let mut launches: Vec<(PathBuf, Vec<String>)> = Vec::new();
        let mut pauses: Vec<Duration> = Vec::new();
        let mut lines: Vec<String> = Vec::new();
        let mut answers = vec![Some(255), None, Some(0)].into_iter();
        let started = run(
            &start,
            Path::new("ssh"),
            &mut |p, a| {
                launches.push((p.to_path_buf(), a.to_vec()));
                answers.next().unwrap()
            },
            &mut |d| {
                pauses.push(d);
                pauses.len() < 3
            },
            &mut |l| lines.push(l.to_string()),
        );
        assert_eq!(started, 3);
        assert_eq!(launches.len(), 3);
        assert_eq!(launches[0].1, ["-N", "ragon-tunnel@remote.example.org"]);
        assert_eq!(pauses, [RESTART_DELAY; 3]);
        assert!(lines[0].contains("ssh exited 255") && lines[1].contains("could not start"));
    }

    #[test]
    fn an_air_gapped_tunnel_dials_nothing_and_waits() {
        let start = TunnelStart::Hold("air-gapped");
        let mut naps = 0;
        let mut lines: Vec<String> = Vec::new();
        let started = run(
            &start,
            Path::new("ssh"),
            &mut |_, _| panic!("no dial when air-gapped"),
            &mut |d| {
                assert_eq!(d, HOLD_NAP);
                naps += 1;
                naps < 2
            },
            &mut |l| lines.push(l.to_string()),
        );
        assert_eq!((started, naps), (0, 2));
        assert_eq!(lines, ["air-gapped"]);
    }

    fn set_up(name: &str) -> (PathBuf, RemoteDirs) {
        let root = std::env::temp_dir().join(format!("ragon-remote-tunnel-run-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let dirs = RemoteDirs::unix(&root);
        fs::create_dir_all(&dirs.state).unwrap();
        (root, dirs)
    }

    #[test]
    fn each_missing_file_refuses_on_its_own_and_a_record_that_cannot_be_read_is_not_absent() {
        let (root, dirs) = set_up("missing");
        fs::write(dirs.record(), r#"{"dns_name":"remote.example.org"}"#).unwrap();
        fs::write(dirs.tunnel_key(), "k").unwrap();
        assert_eq!(start_here(&dirs, Some("0"), false).unwrap_err(), NotRun::NoKey, "key without known hosts");
        fs::remove_file(dirs.tunnel_key()).unwrap();
        fs::write(dirs.tunnel_known_hosts(), "h").unwrap();
        assert_eq!(start_here(&dirs, Some("0"), false).unwrap_err(), NotRun::NoKey, "known hosts without key");
        fs::create_dir(dirs.tunnel_key()).unwrap();
        assert_eq!(start_here(&dirs, Some("0"), false).unwrap_err(), NotRun::NoKey, "a folder is not a key");
        fs::remove_file(dirs.record()).unwrap();
        fs::create_dir(dirs.record()).unwrap();
        let why = format!("remote.json cannot be read ({})", dirs.record().display());
        assert_eq!(start_here(&dirs, Some("0"), false).unwrap_err(), NotRun::Unusable(why), "an unreadable record");
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn the_windows_flag_reaches_the_ssh_arguments() {
        let (root, dirs) = set_up("windows");
        fs::write(dirs.record(), r#"{"dns_name":"remote.example.org"}"#).unwrap();
        fs::write(dirs.tunnel_key(), "k").unwrap();
        fs::write(dirs.tunnel_known_hosts(), "h").unwrap();
        let args = |windows| match start_here(&dirs, Some("0"), windows).unwrap() {
            TunnelStart::Dial(args) => args,
            other => panic!("{other:?}"),
        };
        let (unix, win) = (args(false), args(true));
        assert!(unix.windows(2).any(|w| w == ["-F", "/dev/null"]), "{unix:?}");
        assert!(win.windows(2).any(|w| w == ["-F", "none"]), "{win:?}");
        // A node set up but air-gapped holds even though the files exist; the hold never dials.
        let mut dialled = false;
        let held = start_here(&dirs, Some("1"), true).unwrap();
        assert_eq!(run(&held, Path::new("ssh"), &mut |_, _| { dialled = true; Some(0) }, &mut |_| false, &mut |_| {}), 0);
        assert!(!dialled);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn a_stop_during_the_first_pause_ends_the_run_after_one_start() {
        let start = TunnelStart::Dial(vec!["-N".into()]);
        let mut lines: Vec<String> = Vec::new();
        let started = run(&start, Path::new("ssh"), &mut |_, _| Some(0), &mut |d| { assert_eq!(d, RESTART_DELAY); false }, &mut |l| lines.push(l.to_string()));
        assert_eq!(started, 1);
        assert_eq!(lines.len(), 1);
        assert!(lines[0].contains("ssh exited 0") && lines[0].contains("10s"), "{lines:?}");
    }

    #[test]
    fn a_hold_stops_at_once_when_the_first_nap_says_stop() {
        let mut lines: Vec<String> = Vec::new();
        let mut naps = 0;
        let started = run(&TunnelStart::Hold("why"), Path::new("ssh"), &mut |_, _| panic!("no dial"), &mut |_| { naps += 1; false }, &mut |l| lines.push(l.to_string()));
        assert_eq!((started, naps, lines.len()), (0, 1, 1));
    }

    #[test]
    fn a_record_that_cannot_be_used_is_said_with_its_file_and_never_taken_for_none() {
        let (root, dirs) = set_up("unusable");
        fs::write(dirs.tunnel_key(), "k").unwrap();
        fs::write(dirs.tunnel_known_hosts(), "h").unwrap();
        for (case, bytes) in [
            ("cut off", br#"{"dns_name": "remote.exa"#.to_vec()),
            ("empty", Vec::new()),
            ("not text", vec![0xff, 0xfe, 0xfd]),
            ("a list", b"[]".to_vec()),
            ("NaN", br#"{"dns_name": "box.invalid", "node_peer": true, "x": NaN}"#.to_vec()),
            ("Infinity", br#"{"dns_name": "box.invalid", "node_peer": true, "x": -Infinity}"#.to_vec()),
            ("no box", b"{}".to_vec()),
            ("wrong type", br#"{"dns_name": ["box.invalid"]}"#.to_vec()),
            ("no DNS name", br#"{"dns_name": "-oProxyCommand=x"}"#.to_vec()),
        ] {
            fs::write(dirs.record(), &bytes).unwrap();
            let NotRun::Unusable(why) = start_here(&dirs, Some("0"), false).unwrap_err() else {
                panic!("{case} was taken for absent");
            };
            assert!(why.contains(&dirs.record().display().to_string()), "{case}: {why}");
            assert_eq!(fs::read(dirs.record()).unwrap(), bytes, "{case}: left as it was");
        }
        fs::remove_file(dirs.record()).unwrap();
        assert_eq!(start_here(&dirs, Some("0"), false).unwrap_err(), NotRun::NotSetUp);
        let _ = fs::remove_dir_all(root);
    }
}
