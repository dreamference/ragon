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
    let value = json::parse(record).ok()?;
    let name = value.get("dns_name").and_then(Value::as_str)?.trim();
    crate::box_deploy::valid_dns_name(name).then(|| name.to_string())
}

/// Why the tunnel did not run at all.
#[derive(Debug, PartialEq, Eq)]
pub enum NotRun {
    /// No `remote.json` with a box: remote access is not set up here.
    NotSetUp,
    /// The tunnel's key or known-hosts file is missing: setup did not finish.
    NoKey,
}

/// The tunnel's start for this node from its files: the record's box, the key and known hosts.
/// It dials only on an explicit `RAGON_AIRGAPPED=0` (API.md, AGENTS.md's fail-closed air gap):
/// `1`, a missing value or anything else holds, whatever [`tunnel_start`] would say.
pub fn start_here(dirs: &RemoteDirs, airgapped: Option<&str>, windows: bool) -> Result<TunnelStart, NotRun> {
    let record = std::fs::read_to_string(dirs.record()).map_err(|_| NotRun::NotSetUp)?;
    let dns = dns_name(&record).ok_or(NotRun::NotSetUp)?;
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
        assert_eq!(start_here(&dirs, Some("0"), false).unwrap_err(), NotRun::NotSetUp);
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
}
