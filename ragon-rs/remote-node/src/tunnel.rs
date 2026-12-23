//! The reverse tunnel from the node to the box (spec §2) as a native process.
//!
//! On Linux it is the user unit `ragon-remote-tunnel.service` (dreamference/remote/remote_tunnel.py
//! `render_unit`); systemd restarts it. Here the supervisor runs `ragon node remote tunnel`
//! (descriptor `netbird-tunnel.json`) and restarts it under its crash-loop rule. That command runs
//! the same `ssh` with the same options: the tunnel's own key and known-hosts file, no SSH
//! configuration, the box by its DNS name on port 22, and the one loopback forward its account may
//! hold; on the node's side it lands on the native control plane's port (33073, see
//! control_plane.rs). On Windows the client is the system's own OpenSSH (`System32\OpenSSH\ssh.exe`), which
//! takes `-F none` for "no configuration" where Linux passes `/dev/null`.

use std::path::{Path, PathBuf};

use crate::control_plane::CONTROL_PLANE_PORT;
use crate::paths::RemoteDirs;

/// Where the tunnel lands on the box (loopback), and the box's account that may hold only that.
pub const BOX_TUNNEL_PORT: u16 = 8443;
pub const BOX_TUNNEL_USER: &str = "ragon-tunnel";

/// The `ssh` client to run: Windows' own OpenSSH under the system folder, else `ssh` on PATH
/// (the unit's `shutil.which("ssh") or "/usr/bin/ssh"`).
pub fn ssh_program(windows: bool, system_root: Option<&Path>, path_ssh: Option<PathBuf>) -> PathBuf {
    if windows {
        let root = system_root.map(Path::to_path_buf).unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
        return root.join("System32").join("OpenSSH").join("ssh.exe");
    }
    path_ssh.unwrap_or_else(|| PathBuf::from("/usr/bin/ssh"))
}

/// What `ragon node remote tunnel` does at its start. The descriptor declares the tunnel
/// `outbound` (it needs the internet to reach the box), so it follows that class's lifecycle
/// (interfaces I1/I2): the supervisor gives it `RAGON_AIRGAPPED` and restarts it when the level
/// changes. While the node is air-gapped it does not dial; it holds, healthy, with the reason, and
/// the restart after the level drops starts the dial.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TunnelStart {
    Dial(Vec<String>),
    Hold(&'static str),
}

/// [`TunnelStart`] from `RAGON_AIRGAPPED`. Only an explicit `0` lets it dial: `1`, a missing
/// variable or anything else holds, so a node whose level is not known never reaches out.
pub fn tunnel_start(airgapped: Option<&str>, dirs: &RemoteDirs, dns_name: &str, windows: bool) -> TunnelStart {
    match airgapped.map(str::trim) {
        Some("0") => TunnelStart::Dial(ssh_args(dirs, dns_name, windows)),
        Some("1") => TunnelStart::Hold("air-gapped: the tunnel to the box waits until the node may reach the internet"),
        _ => TunnelStart::Hold("the air-gap level is not known (RAGON_AIRGAPPED): the tunnel to the box does not dial"),
    }
}

/// The variable the supervisor sets for `outbound` sidecars: `0` open, `1` air-gapped.
pub const AIRGAPPED_ENV: &str = "RAGON_AIRGAPPED";

/// [`tunnel_start`] for this process: reads [`AIRGAPPED_ENV`] as the supervisor left it. This is
/// what `ragon node remote tunnel` calls; a value that is not Unicode counts as not known.
pub fn tunnel_start_here(dirs: &RemoteDirs, dns_name: &str) -> TunnelStart {
    let airgapped = std::env::var(AIRGAPPED_ENV).ok();
    tunnel_start(airgapped.as_deref(), dirs, dns_name, cfg!(windows))
}

/// The tunnel's arguments (after the program), as the Linux unit's `ExecStart`.
/// A path as an `-o` option value: ssh splits the value at white space (`UserKnownHostsFile`
/// takes several files), so a path with a space is quoted; inside quotes ssh reads a backslash as
/// an escape, so on Windows the quoted path is written with forward slashes (which ssh.exe takes).
fn option_path(path: &str, windows: bool) -> String {
    if !path.chars().any(char::is_whitespace) {
        return path.to_string();
    }
    let path = if windows { path.replace('\\', "/") } else { path.to_string() };
    format!("\"{}\"", path.replace('"', "\\\""))
}

pub fn ssh_args(dirs: &RemoteDirs, dns_name: &str, windows: bool) -> Vec<String> {
    let no_config = if windows { "none" } else { "/dev/null" };
    let mut args: Vec<String> = vec![
        "-N".into(),
        "-i".into(),
        dirs.tunnel_key().to_string_lossy().into_owned(),
        "-F".into(),
        no_config.into(),
    ];
    for option in [
        "BatchMode=yes".to_string(),
        "IdentitiesOnly=yes".to_string(),
        "ExitOnForwardFailure=yes".to_string(),
        "ServerAliveInterval=15".to_string(),
        "ServerAliveCountMax=3".to_string(),
        "StrictHostKeyChecking=yes".to_string(),
        format!("UserKnownHostsFile={}", option_path(&dirs.tunnel_known_hosts().to_string_lossy(), windows)),
    ] {
        args.push("-o".into());
        args.push(option);
    }
    args.push("-R".into());
    args.push(format!("127.0.0.1:{BOX_TUNNEL_PORT}:127.0.0.1:{CONTROL_PLANE_PORT}"));
    args.push(format!("{BOX_TUNNEL_USER}@{dns_name}"));
    args
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_air_gapped_node_holds_its_tunnel_instead_of_dialling() {
        let dirs = RemoteDirs::unix(Path::new("/srv/node-a"));
        assert!(matches!(tunnel_start(Some("1"), &dirs, "remote.example.org", false), TunnelStart::Hold(why) if why.starts_with("air-gapped")));
        assert_eq!(tunnel_start(Some("0"), &dirs, "remote.example.org", false), TunnelStart::Dial(ssh_args(&dirs, "remote.example.org", false)));
        for unknown in [None, Some(""), Some("yes"), Some("01")] {
            assert!(matches!(tunnel_start(unknown, &dirs, "remote.example.org", true), TunnelStart::Hold(why) if why.contains("not known")), "{unknown:?}");
        }
    }

    /// The child half of the test below: run only inside the process it starts.
    #[test]
    fn report_the_start_this_process_would_make() {
        if std::env::var_os("RAGON_REMOTE_TUNNEL_CHILD").is_none() {
            return;
        }
        let dirs = RemoteDirs::unix(Path::new("/srv/node-a"));
        match tunnel_start_here(&dirs, "remote.example.org") {
            TunnelStart::Dial(_) => println!("START=dial"),
            TunnelStart::Hold(why) => println!("START=hold {why}"),
        }
    }

    /// The real environment path: this test binary, started again with the variable unset, empty,
    /// `1` and `0`, as the supervisor would start the sidecar.
    #[test]
    fn the_tunnel_reads_the_level_the_supervisor_left_in_its_environment() {
        let start = |level: Option<&str>| {
            let mut child = std::process::Command::new(std::env::current_exe().unwrap());
            child.args(["--exact", "tunnel::tests::report_the_start_this_process_would_make", "--nocapture", "--test-threads=1"]);
            child.env("RAGON_REMOTE_TUNNEL_CHILD", "1").env_remove(AIRGAPPED_ENV);
            if let Some(level) = level {
                child.env(AIRGAPPED_ENV, level);
            }
            let out = child.output().unwrap();
            assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
            let text = String::from_utf8_lossy(&out.stdout).into_owned();
            text.lines().find_map(|line| line.split_once("START=").map(|(_, start)| start.to_string())).unwrap_or_else(|| panic!("no START line: {text}"))
        };
        assert!(start(None).starts_with("hold the air-gap level is not known"));
        assert!(start(Some("")).starts_with("hold the air-gap level is not known"));
        assert!(start(Some("1")).starts_with("hold air-gapped"));
        assert_eq!(start(Some("0")), "dial");
    }

    // A Linux unit's command with Linux paths: built with the host's separators, so it holds on
    // Unix only; Windows has its own test below (the system's client, no ssh configuration).
    #[cfg(unix)]
    #[test]
    fn linux_runs_the_units_exact_command() {
        let dirs = RemoteDirs::unix(Path::new("/srv/node-a"));
        let args = ssh_args(&dirs, "remote.example.org", false);
        let joined = args.join(" ");
        assert_eq!(
            joined,
            "-N -i /srv/node-a/.config/dreamference/remote/tunnel_ed25519 -F /dev/null -o BatchMode=yes \
             -o IdentitiesOnly=yes -o ExitOnForwardFailure=yes -o ServerAliveInterval=15 \
             -o ServerAliveCountMax=3 -o StrictHostKeyChecking=yes \
             -o UserKnownHostsFile=/srv/node-a/.config/dreamference/remote/known_hosts \
             -R 127.0.0.1:8443:127.0.0.1:33073 ragon-tunnel@remote.example.org"
        );
    }

    #[test]
    fn windows_reads_no_ssh_configuration_and_uses_the_systems_client() {
        let dirs = RemoteDirs::windows(Path::new(r"C:\ProgramData\Ragon"));
        let args = ssh_args(&dirs, "remote.example.org", true);
        let f = args.iter().position(|a| a == "-F").unwrap();
        assert_eq!(args[f + 1], "none");
        assert!(args.iter().any(|a| a.starts_with("UserKnownHostsFile=") && a.contains("netbird")));
        assert_eq!(args.last().unwrap(), "ragon-tunnel@remote.example.org");
        let ssh = ssh_program(true, Some(Path::new(r"D:\Win")), None);
        assert!(ssh.to_string_lossy().ends_with("ssh.exe"));
        assert!(ssh.starts_with(r"D:\Win"));
    }

    #[test]
    fn linux_falls_back_to_the_usual_ssh() {
        assert_eq!(ssh_program(false, None, None), PathBuf::from("/usr/bin/ssh"));
        assert_eq!(ssh_program(false, None, Some(PathBuf::from("/opt/bin/ssh"))), PathBuf::from("/opt/bin/ssh"));
    }

    #[test]
    fn a_state_folder_with_a_space_keeps_the_known_hosts_file_one_path() {
        // ssh reads an unquoted value at a space as a second file, so the box's key is not found
        // and StrictHostKeyChecking=yes refuses every dial.
        let dirs = RemoteDirs::unix(Path::new("/Users/user name"));
        let args = ssh_args(&dirs, "remote.example.org", false);
        // Joined with the separators of the machine the test runs on.
        let known_hosts = args.iter().find(|arg| arg.starts_with("UserKnownHostsFile=")).unwrap().replace('\\', "/");
        assert_eq!(known_hosts, "UserKnownHostsFile=\"/Users/user name/.config/dreamference/remote/known_hosts\"");
        let windows = RemoteDirs::windows(Path::new(r"D:\Node Data\Ragon"));
        let args = ssh_args(&windows, "remote.example.org", true);
        assert!(args.contains(&"UserKnownHostsFile=\"D:/Node Data/Ragon/netbird/known_hosts\"".to_string()), "{args:?}");
    }

    #[test]
    fn windows_without_a_system_folder_uses_the_default_windows_folder_and_ignores_a_path_ssh() {
        let ssh = ssh_program(true, None, Some(PathBuf::from("/opt/bin/ssh")));
        assert_eq!(ssh, PathBuf::from(r"C:\Windows").join("System32").join("OpenSSH").join("ssh.exe"));
    }
}
