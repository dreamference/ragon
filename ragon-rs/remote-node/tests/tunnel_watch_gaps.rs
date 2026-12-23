//! Edge cases of the tunnel's key and known-hosts files and of the watcher's client call that the
//! unit tests leave out: a key pair with no usable public half, host keys that are not keys, and a
//! client whose output is not its status or that never answers.

use std::fs;
use std::path::{Path, PathBuf};

use ragon_remote_node::paths::RemoteDirs;
use ragon_remote_node::peer::Observed;
use ragon_remote_node::public_cert::RunOutput;
use ragon_remote_node::tunnel_key::{known_hosts_line, public_key, write_known_host};
use ragon_remote_node::watch::ask_client;

fn scratch(name: &str) -> (PathBuf, RemoteDirs) {
    let root = std::env::temp_dir().join(format!("ragon-remote-gaps-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).unwrap();
    let dirs = RemoteDirs::unix(&root);
    fs::create_dir_all(&dirs.state).unwrap();
    (root, dirs)
}

#[test]
fn a_key_with_no_public_half_or_an_empty_one_is_an_error_not_an_empty_line() {
    let (root, dirs) = scratch("pub");
    // ssh-keygen "succeeds" but leaves no .pub file.
    let mut no_pub = |argv: &[String]| {
        fs::write(argv.last().unwrap(), "private").unwrap();
        RunOutput::default()
    };
    let error = public_key(&dirs, Path::new("ssh-keygen"), &mut no_pub).unwrap_err();
    assert!(error.contains("could not read the public key"), "{error}");
    // The private key exists already and its .pub is blank: only a read-back runs, and one that
    // gives nothing is an error.
    fs::write(format!("{}.pub", dirs.tunnel_key().display()), "  \n").unwrap();
    let mut silent = |argv: &[String]| -> RunOutput {
        assert!(argv.iter().any(|a| a == "-y"), "the key exists, no new key is made: {argv:?}");
        RunOutput::default()
    };
    let error = public_key(&dirs, Path::new("ssh-keygen"), &mut silent).unwrap_err();
    assert!(error.contains("could not read the public key"), "{error}");
    let _ = fs::remove_dir_all(root);
}

#[test]
fn a_failed_keygen_reports_its_trimmed_error_text() {
    let (root, dirs) = scratch("keygen");
    let mut failing = |_: &[String]| RunOutput { code: 1, stdout: String::new(), stderr: "  boom\n".into() };
    let error = public_key(&dirs, Path::new("ssh-keygen"), &mut failing).unwrap_err();
    assert!(error.ends_with(": boom"), "{error}");
    let _ = fs::remove_dir_all(root);
}

#[test]
fn only_ssh_and_ecdsa_key_lines_become_known_hosts_lines() {
    assert_eq!(known_hosts_line("b.example.org", "ecdsa-sha2-nistp256 AAAA c").unwrap(), "b.example.org ecdsa-sha2-nistp256 AAAA\n");
    assert_eq!(known_hosts_line("b.example.org", "ssh-rsa AAAA").unwrap(), "b.example.org ssh-rsa AAAA\n");
    assert!(known_hosts_line("b.example.org", "ssh-ed25519").is_none(), "a type with no key");
    assert!(known_hosts_line("b.example.org", "Permission denied (publickey)").is_none(), "an error text is not a key");
    assert!(known_hosts_line("b.example.org", "# ssh-ed25519 AAAA").is_none(), "a comment is not a key");
}

#[test]
fn a_refused_host_key_leaves_the_known_hosts_file_untouched() {
    let (root, dirs) = scratch("known");
    let path = write_known_host(&dirs, "a.example.org", "ssh-ed25519 FIRST root@box").unwrap();
    let error = write_known_host(&dirs, "a.example.org", "cat: no such file").unwrap_err();
    assert!(error.contains("no ed25519 host key"), "{error}");
    assert_eq!(fs::read_to_string(&path).unwrap(), "a.example.org ssh-ed25519 FIRST\n");
    // A second good key replaces the file and leaves no partial file behind.
    write_known_host(&dirs, "a.example.org", "ssh-ed25519 SECOND").unwrap();
    assert_eq!(fs::read_to_string(&path).unwrap(), "a.example.org ssh-ed25519 SECOND\n");
    assert!(!path.with_extension("new").exists());
    let _ = fs::remove_dir_all(root);
}

/// A stand-in client, written by a child process. If this process had the file open for writing, a child
/// that another test starts at that moment would inherit it, and the kernel would refuse to run the script
/// ("Text file busy").
#[cfg(unix)]
fn script(name: &str, body: &str) -> (PathBuf, PathBuf) {
    let dir = std::env::temp_dir().join(format!("ragon-remote-gaps-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let fake = dir.join("netbird");
    let wrote = std::process::Command::new("sh")
        .args(["-c", "printf %s \"$2\" > \"$1\" && chmod 755 \"$1\"", "sh"])
        .arg(&fake)
        .arg(body)
        .status()
        .unwrap();
    assert!(wrote.success(), "{wrote}");
    (dir, fake)
}

#[cfg(unix)]
#[test]
fn a_client_that_prints_something_else_is_a_service_that_does_not_answer() {
    let (dir, fake) = script("garbage", "#!/bin/sh\necho 'Error: daemon is not running'\n");
    match ask_client(&fake) {
        Observed::NoClient(reason) => assert_eq!(reason, "its service does not answer"),
        other => panic!("{other:?}"),
    }
    let _ = fs::remove_dir_all(dir);
}

#[cfg(unix)]
#[test]
fn a_client_that_never_answers_is_stopped_after_the_time_limit() {
    let (dir, fake) = script("hang", "#!/bin/sh\nexec sleep 60\n");
    let asked = std::time::Instant::now();
    match ask_client(&fake) {
        Observed::NoClient(reason) => assert!(reason.starts_with("no answer in "), "{reason}"),
        other => panic!("{other:?}"),
    }
    let took = asked.elapsed();
    assert!(took >= std::time::Duration::from_secs(4) && took < std::time::Duration::from_secs(20), "{took:?}");
    let _ = fs::remove_dir_all(dir);
}
