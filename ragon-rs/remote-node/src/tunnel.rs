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

/// [`TunnelStart`] from `RAGON_AIRGAPPED` (`1` air-gapped, anything else or unset: not).
pub fn tunnel_start(airgapped: Option<&str>, dirs: &RemoteDirs, dns_name: &str, windows: bool) -> TunnelStart {
    if airgapped.map(str::trim) == Some("1") {
        return TunnelStart::Hold("air-gapped: the tunnel to the box waits until the node may reach the internet");
    }
    TunnelStart::Dial(ssh_args(dirs, dns_name, windows))
}

/// The tunnel's arguments (after the program), as the Linux unit's `ExecStart`.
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
        format!("UserKnownHostsFile={}", dirs.tunnel_known_hosts().to_string_lossy()),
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
        let dirs = RemoteDirs::unix(Path::new("/home/n"));
        assert!(matches!(tunnel_start(Some("1"), &dirs, "remote.example.org", false), TunnelStart::Hold(why) if why.starts_with("air-gapped")));
        assert_eq!(tunnel_start(Some("0"), &dirs, "remote.example.org", false), TunnelStart::Dial(ssh_args(&dirs, "remote.example.org", false)));
        assert!(matches!(tunnel_start(None, &dirs, "remote.example.org", true), TunnelStart::Dial(_)));
    }

    #[test]
    fn linux_runs_the_units_exact_command() {
        let dirs = RemoteDirs::unix(Path::new("/home/n"));
        let args = ssh_args(&dirs, "remote.example.org", false);
        let joined = args.join(" ");
        assert_eq!(
            joined,
            "-N -i /home/n/.config/dreamference/remote/tunnel_ed25519 -F /dev/null -o BatchMode=yes \
             -o IdentitiesOnly=yes -o ExitOnForwardFailure=yes -o ServerAliveInterval=15 \
             -o ServerAliveCountMax=3 -o StrictHostKeyChecking=yes \
             -o UserKnownHostsFile=/home/n/.config/dreamference/remote/known_hosts \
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
}
