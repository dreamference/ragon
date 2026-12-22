//! The reverse tunnel's own key and known-hosts file (spec §2, "The reverse tunnel"): the port of
//! the key half of dreamference/remote/remote_tunnel.py. The tunnel never uses the user's key or
//! configuration: an ed25519 key made once with `ssh-keygen` (Windows' own OpenSSH on Windows), a
//! known-hosts file holding the box's host key as read over the user's SSH at setup (never a
//! first-use scan), and the box's `authorized_keys` line ([`crate::box_deploy::authorized_line`])
//! that lets the key do nothing but listen on the box's loopback port.
//!
//! On Windows the tunnel runs as the engine's account (`NT SERVICE\ragon-node`, Q28), and Windows'
//! OpenSSH refuses a private key that anyone but its owner, SYSTEM and Administrators may read. So
//! the key and the known-hosts file get an ACL of their own ([`acl_commands`]): every explicit
//! entry dropped (`ssh-keygen.exe` grants the user who ran setup one), inheritance cut, owned by
//! the engine's account, which with SYSTEM and Administrators alone has access.

use std::fs;
use std::path::{Path, PathBuf};

use crate::paths::RemoteDirs;
use crate::public_cert::RunOutput;

/// The key's comment, as on Linux.
pub const KEY_COMMENT: &str = "ragon-remote-tunnel";
/// SYSTEM and the Administrators group, by SID, so the ACL does not depend on the language.
pub const SYSTEM_SID: &str = "*S-1-5-18";
pub const ADMINISTRATORS_SID: &str = "*S-1-5-32-544";

/// `ssh-keygen`: from System32\OpenSSH on Windows, never from the search path.
pub fn ssh_keygen_program(windows: bool, system_root: Option<&Path>) -> PathBuf {
    if windows {
        let root = system_root.map(Path::to_path_buf).unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
        return root.join("System32").join("OpenSSH").join("ssh-keygen.exe");
    }
    PathBuf::from("ssh-keygen")
}

/// `ssh-keygen -q -t ed25519 -N '' -C ragon-remote-tunnel -f <key>`.
pub fn keygen_argv(ssh_keygen: &Path, key: &Path) -> Vec<String> {
    let mut argv = vec![ssh_keygen.to_string_lossy().into_owned()];
    for part in ["-q", "-t", "ed25519", "-N", "", "-C", KEY_COMMENT, "-f"] {
        argv.push(part.to_string());
    }
    argv.push(key.to_string_lossy().into_owned());
    argv
}

/// The tunnel's public key line, making the key pair once. `run` runs a command line.
pub fn public_key(dirs: &RemoteDirs, ssh_keygen: &Path, run: &mut dyn FnMut(&[String]) -> RunOutput) -> Result<String, String> {
    let key = dirs.tunnel_key();
    if !key.is_file() {
        crate::ca::private_folder(&dirs.state, &dirs.state).map_err(|e| e.to_string())?;
        let made = run(&keygen_argv(ssh_keygen, &key));
        if made.code != 0 {
            return Err(format!("ssh-keygen could not make the tunnel's key: {}", made.stderr.trim()));
        }
    }
    let public = PathBuf::from(format!("{}.pub", key.to_string_lossy()));
    if fs::read_to_string(&public).map_or(true, |text| text.trim().is_empty()) {
        // The private key is there without its public half (ssh-keygen writes them one after the
        // other, and a stop or a full disk between them leaves this): the key stays, as the box
        // may already trust it, and its public half is read back out of it.
        let derived = run(&[ssh_keygen.to_string_lossy().into_owned(), "-y".into(), "-f".into(), key.to_string_lossy().into_owned()]);
        // Type and key only: newer ssh-keygen prints the comment stored in the private key too.
        let line = derived.stdout.split_whitespace().take(2).collect::<Vec<_>>().join(" ");
        if derived.code != 0 || line.is_empty() {
            return Err(format!("ssh-keygen could not read the public key out of {}: {}", key.display(), derived.stderr.trim()));
        }
        crate::ca::write_private(&public, format!("{line} {KEY_COMMENT}\n").as_bytes()).map_err(|e| e.to_string())?;
    }
    let text = fs::read_to_string(&public).map_err(|e| format!("Could not read {}: {e}", public.display()))?;
    let text = text.trim();
    if text.is_empty() { Err(format!("{} is empty.", public.display())) } else { Ok(text.to_string()) }
}

/// The known-hosts line for the box: its DNS name and the key type and key of its host key line
/// (`/etc/ssh/ssh_host_ed25519_key.pub` as [`crate::box_deploy::probe`] read it). None when the
/// line is not a key.
pub fn known_hosts_line(dns_name: &str, host_key: &str) -> Option<String> {
    let mut fields = host_key.split_whitespace();
    let (kind, key) = (fields.next()?, fields.next()?);
    (kind.starts_with("ssh-") || kind.starts_with("ecdsa-")).then(|| format!("{dns_name} {kind} {key}\n"))
}

/// Writes the tunnel's known-hosts file (private).
pub fn write_known_host(dirs: &RemoteDirs, dns_name: &str, host_key: &str) -> Result<PathBuf, String> {
    let line = known_hosts_line(dns_name, host_key).ok_or_else(|| "The box gave no ed25519 host key.".to_string())?;
    crate::ca::private_folder(&dirs.state, &dirs.state).map_err(|e| e.to_string())?;
    let path = dirs.tunnel_known_hosts();
    let partial = path.with_extension("new");
    crate::ca::write_private(&partial, line.as_bytes()).map_err(|e| e.to_string())?;
    fs::rename(&partial, &path).map_err(|e| format!("Could not replace {}: {e}", path.display()))?;
    Ok(path)
}

/// `icacls.exe` from System32.
pub fn icacls_program(system_root: Option<&Path>) -> PathBuf {
    system_root.map(Path::to_path_buf).unwrap_or_else(|| PathBuf::from(r"C:\Windows")).join("System32").join("icacls.exe")
}

/// The `icacls` arguments that close a tunnel file (the key, its `.pub`, the known-hosts file) to
/// everyone but `account` (the engine's, which owns it), SYSTEM and Administrators: first `/reset`,
/// which drops every explicit entry (`ssh-keygen.exe` leaves one for the user who ran setup, and
/// `/grant:r` replaces only the named accounts' entries), then the owner, then inheritance cut
/// with only those three granted. As install.ps1's Close-NodeDir does.
pub fn acl_commands(file: &Path, account: &str) -> [Vec<String>; 3] {
    let file = file.to_string_lossy().into_owned();
    [
        vec![file.clone(), "/reset".into()],
        vec![file.clone(), "/setowner".into(), account.into()],
        vec![
            file,
            "/inheritance:r".into(),
            "/grant:r".into(),
            format!("{account}:F"),
            "/grant:r".into(),
            format!("{SYSTEM_SID}:F"),
            "/grant:r".into(),
            format!("{ADMINISTRATORS_SID}:F"),
        ],
    ]
}

/// The files [`acl_commands`] closes.
pub fn tunnel_files(dirs: &RemoteDirs) -> [PathBuf; 3] {
    let key = dirs.tunnel_key();
    [PathBuf::from(format!("{}.pub", key.to_string_lossy())), dirs.tunnel_known_hosts(), key]
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    static NEXT: AtomicUsize = AtomicUsize::new(0);

    fn scratch() -> (PathBuf, RemoteDirs) {
        let n = NEXT.fetch_add(1, Ordering::SeqCst);
        let root = std::env::temp_dir().join(format!("ragon-remote-tunnel-key-{}-{n}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let dirs = RemoteDirs::unix(&root);
        // The installer's private state folder (on Windows the code refuses to make it).
        fs::create_dir_all(&dirs.state).unwrap();
        (root, dirs)
    }

    #[test]
    fn a_key_left_without_its_public_half_is_read_back_not_failed() {
        let (root, dirs) = scratch();
        fs::write(dirs.tunnel_key(), "private").unwrap();
        let mut calls: Vec<Vec<String>> = Vec::new();
        let mut keygen = |argv: &[String]| {
            calls.push(argv.to_vec());
            RunOutput { code: 0, stdout: "ssh-ed25519 AAAAexample\n".into(), stderr: String::new() }
        };
        let line = public_key(&dirs, Path::new("ssh-keygen"), &mut keygen).unwrap();
        assert_eq!(line, "ssh-ed25519 AAAAexample ragon-remote-tunnel");
        assert!(calls[0].contains(&"-y".to_string()), "reads the key, never makes a new one: {calls:?}");
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn the_key_is_made_once_with_the_linux_command() {
        let (root, dirs) = scratch();
        let mut calls: Vec<Vec<String>> = Vec::new();
        let mut keygen = |argv: &[String]| {
            calls.push(argv.to_vec());
            let key = argv.last().unwrap();
            fs::write(key, "private").unwrap();
            fs::write(format!("{key}.pub"), "ssh-ed25519 AAAAexample ragon-remote-tunnel\n").unwrap();
            RunOutput::default()
        };
        let line = public_key(&dirs, Path::new("ssh-keygen"), &mut keygen).unwrap();
        assert_eq!(line, "ssh-ed25519 AAAAexample ragon-remote-tunnel");
        public_key(&dirs, Path::new("ssh-keygen"), &mut keygen).unwrap();
        assert_eq!(calls.len(), 1, "made once");
        let expected = format!("ssh-keygen -q -t ed25519 -N  -C ragon-remote-tunnel -f {}", dirs.tunnel_key().display());
        assert_eq!(calls[0].join(" "), expected);
        assert_eq!(calls[0][5], "", "an empty passphrase, as its own argument");
        let _ = fs::remove_dir_all(root);

        let (root, dirs) = scratch();
        let mut failing = |_: &[String]| RunOutput { code: 1, stdout: String::new(), stderr: "no".into() };
        assert!(public_key(&dirs, Path::new("ssh-keygen"), &mut failing).unwrap_err().contains("could not make"));
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn a_key_left_without_its_public_half_is_read_back_not_refused_for_good() {
        let (root, dirs) = scratch();
        fs::write(dirs.tunnel_key(), "private").unwrap();
        let mut calls: Vec<Vec<String>> = Vec::new();
        let mut keygen = |argv: &[String]| {
            calls.push(argv.to_vec());
            assert!(argv.iter().any(|a| a == "-y"), "only a read-back may run, never a new key: {argv:?}");
            RunOutput { code: 0, stdout: "ssh-ed25519 AAAAexample ragon-remote-tunnel\n".into(), stderr: String::new() }
        };
        let line = public_key(&dirs, Path::new("ssh-keygen"), &mut keygen).unwrap();
        assert_eq!(line, "ssh-ed25519 AAAAexample ragon-remote-tunnel");
        assert_eq!(fs::read_to_string(dirs.tunnel_key()).unwrap(), "private", "the key the box may trust is kept");
        public_key(&dirs, Path::new("ssh-keygen"), &mut keygen).unwrap();
        assert_eq!(calls.len(), 1, "read back once");
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn windows_programs_come_from_system32() {
        assert_eq!(
            ssh_keygen_program(true, Some(Path::new(r"D:\Win"))),
            Path::new(r"D:\Win").join("System32").join("OpenSSH").join("ssh-keygen.exe")
        );
        assert_eq!(ssh_keygen_program(false, None), Path::new("ssh-keygen"));
        assert_eq!(icacls_program(None), Path::new(r"C:\Windows").join("System32").join("icacls.exe"));
    }

    #[test]
    fn the_known_host_is_the_box_name_and_its_key() {
        let (root, dirs) = scratch();
        assert_eq!(
            known_hosts_line("remote.example.org", "ssh-ed25519 AAAAhost root@box\n").unwrap(),
            "remote.example.org ssh-ed25519 AAAAhost\n"
        );
        assert!(known_hosts_line("remote.example.org", "").is_none(), "an empty probe answer");
        assert!(known_hosts_line("remote.example.org", "cat: no such file").is_none());
        let path = write_known_host(&dirs, "remote.example.org", "ssh-ed25519 AAAAhost root@box").unwrap();
        assert_eq!(path, dirs.tunnel_known_hosts());
        assert_eq!(fs::read_to_string(&path).unwrap(), "remote.example.org ssh-ed25519 AAAAhost\n");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        }
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn the_acl_leaves_the_engine_account_system_and_administrators() {
        let [reset, owner, grant] = acl_commands(Path::new(r"C:\ProgramData\Ragon\netbird\tunnel_ed25519"), r"NT SERVICE\ragon-node");
        assert_eq!(reset, [r"C:\ProgramData\Ragon\netbird\tunnel_ed25519", "/reset"], "explicit entries dropped first");
        assert_eq!(owner, [r"C:\ProgramData\Ragon\netbird\tunnel_ed25519", "/setowner", r"NT SERVICE\ragon-node"]);
        assert_eq!(
            grant,
            [
                r"C:\ProgramData\Ragon\netbird\tunnel_ed25519",
                "/inheritance:r",
                "/grant:r",
                r"NT SERVICE\ragon-node:F",
                "/grant:r",
                "*S-1-5-18:F",
                "/grant:r",
                "*S-1-5-32-544:F",
            ]
        );
        let dirs = RemoteDirs::windows(Path::new(r"C:\ProgramData\Ragon"));
        let files = tunnel_files(&dirs);
        assert_eq!(files[2], dirs.tunnel_key());
        assert_eq!(files[1], dirs.tunnel_known_hosts());
        assert!(files[0].to_string_lossy().ends_with("tunnel_ed25519.pub"));
    }

    /// Box proof (Windows box-proof list, row "remote tunnel key and ssh.exe"): run elevated on the
    /// installed node. A key made by System32\OpenSSH\ssh-keygen.exe, with an explicit entry for the
    /// signed-in user and one for Users added on top, keeps after [`acl_commands`] only SYSTEM,
    /// Administrators and service SIDs (NT SERVICE\ragon-node), owned by the engine's account.
    #[cfg(windows)]
    #[test]
    #[ignore = "box proof: elevated Windows, after install.ps1"]
    fn box_proof_the_key_acl_drops_ssh_keygens_user_entry() {
        use std::process::Command;
        let (root, dirs) = scratch();
        let keygen = ssh_keygen_program(true, std::env::var_os("SystemRoot").as_deref().map(Path::new));
        let key = dirs.tunnel_key();
        let made = Command::new(&keygen).args(&keygen_argv(&keygen, &key)[1..]).status().unwrap();
        assert!(made.success(), "ssh-keygen.exe made the key");
        let icacls = icacls_program(std::env::var_os("SystemRoot").as_deref().map(Path::new));
        let user = std::env::var("USERNAME").unwrap();
        for extra in [format!("{user}:R"), "*S-1-5-32-545:R".to_string()] {
            assert!(Command::new(&icacls).args([key.to_str().unwrap(), "/grant", &extra]).status().unwrap().success());
        }
        for command in acl_commands(&key, r"NT SERVICE\ragon-node") {
            assert!(Command::new(&icacls).args(&command).status().unwrap().success(), "{command:?}");
        }
        let script = format!("$a = Get-Acl -LiteralPath '{}'; $a.Owner; $a.Sddl", key.display());
        let out = Command::new("powershell.exe").args(["-NoProfile", "-NonInteractive", "-Command", &script]).output().unwrap();
        let text = String::from_utf8_lossy(&out.stdout).to_string();
        let mut lines = text.lines();
        assert_eq!(lines.next().unwrap_or_default().trim(), r"NT SERVICE\ragon-node");
        let sddl = lines.next().unwrap_or_default();
        let dacl = sddl.split("D:").nth(1).unwrap_or_default().split("S:").next().unwrap_or_default();
        let sids: Vec<String> = dacl
            .split('(')
            .map(|ace| ace.trim_end_matches(')').split(';').map(str::to_string).collect::<Vec<_>>())
            .filter(|f| f.len() == 6 && f[0] == "A" && !f[1].contains("IO"))
            .map(|f| f[5].clone())
            .collect();
        assert!(dacl.starts_with('P'), "protected DACL: {sddl}");
        assert!(!sids.is_empty());
        for sid in &sids {
            assert!(sid == "SY" || sid == "BA" || sid.starts_with("S-1-5-80-"), "{sid} left on the key: {sddl}");
        }
        let _ = fs::remove_dir_all(root);
    }
}
