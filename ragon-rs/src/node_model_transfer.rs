//! Native node model-sync entry points. Paired requests retain the established host key
//! pin and G10 remains the only component allowed to adopt a Windows model.
use crate::model_registry::ModelRegistry;
use crate::node_pairing;
use ragon_model_transfer::{HELLO, Source};
use std::io::{self, BufRead, BufReader, Write};
use std::path::Path;
use std::process::Stdio;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

fn wanted(key: &str) -> Result<Vec<(String, String)>> {
    Ok(ModelRegistry::bundled()?
        .sync_folders(key)
        .ok_or("model is not in this node's registry")?)
}

fn status(result: Result<()>) -> i32 {
    if let Err(error) = result {
        eprintln!("Model sync: {error}");
        1
    } else {
        0
    }
}

pub(crate) fn command(args: &[String]) -> Option<i32> {
    match args {
        [cmd, key] if cmd == "model-sync-version" => {
            if wanted(key).is_err() {
                return Some(2);
            }
            println!("{HELLO}");
            Some(0)
        }
        [cmd, peer, key] if cmd == "sync-model" && cfg!(windows) => Some(status(send(peer, key))),
        [cmd, key, hub] if cmd == "model-upload" && cfg!(unix) => Some(status((|| {
            let source = Source::hub(Path::new(hub), &wanted(key)?)?;
            source.send(&mut io::stdin().lock(), &mut io::stdout().lock())?;
            Ok(())
        })())),
        #[cfg(unix)]
        [cmd, key, hub] if cmd == "model-download" => Some(status((|| {
            let wanted = wanted(key)?;
            let hub = Path::new(hub);
            let dir = hub.join(".ragon-model-transfer").join(key);
            let received = ragon_model_transfer::receive(
                &mut io::stdin().lock(),
                &mut io::stdout().lock(),
                &dir,
                &wanted,
                10 << 30,
                0,
            )?;
            received.source.install_hub(hub)?;
            let reply = serde_json::json!({"adopted": true, "transfer": received.counts});
            if let Err(err) = received.adopted() {
                eprintln!("Model adopted. Checkpoint cleanup failed: {err}");
            }
            println!("{reply}");
            Ok(())
        })())),
        _ => None,
    }
}

/// The record of the one paired node that `peer` names, by name or full id.
fn paired_record(dir: &std::path::Path, peer: &str) -> Result<serde_json::Value> {
    let mut matched = Vec::new();
    for entry in std::fs::read_dir(dir)? {
        let path = entry?.path();
        if path.extension().is_none_or(|s| s != "json") {
            continue;
        }
        let Ok(record) = serde_json::from_slice::<serde_json::Value>(&std::fs::read(path)?) else {
            continue;
        };
        let id = record["node"].as_str().unwrap_or_default();
        if crate::node_records::is_paired(&record)
            && node_pairing::is_node_id(id)
            && (peer == id
                || record["name"]
                    .as_str()
                    .is_some_and(|n| n.eq_ignore_ascii_case(peer)))
        {
            matched.push(record);
        }
    }
    match <[serde_json::Value; 1]>::try_from(matched) {
        Ok([record]) => Ok(record),
        Err(_) => Err("select one paired node by name or full id".into()),
    }
}

/// Where the paired node of `record` is reached: what the network `found` for its id, else what
/// the record says. The node's name on the overlay, when it resolves, comes before its bare host
/// name: a node paired over remote access has no `address`.
fn address_of(
    record: &serde_json::Value,
    resolves: impl Fn(&str) -> bool,
    found: impl FnOnce() -> Option<String>,
) -> Option<String> {
    found()
        .or_else(|| record["address"].as_str().map(str::to_owned))
        .or_else(|| {
            record["overlay_name"]
                .as_str()
                .filter(|name| !name.is_empty() && resolves(name))
                .map(str::to_owned)
        })
        .or_else(|| record["name"].as_str().map(str::to_owned))
}

fn resolves(name: &str) -> bool {
    use std::net::ToSocketAddrs;
    (name, 22)
        .to_socket_addrs()
        .is_ok_and(|mut found| found.next().is_some())
}

/// Makes the `ssh` commands to a paired node: one request each, and whether it has input. A pairing of an
/// older release is checked first.
fn connect(
    home: &Path,
    record: &serde_json::Value,
    id: &str,
    user: &str,
    port: u16,
    addr: &str,
) -> Result<impl Fn(String, bool) -> ragon_safegit::programs::Given> {
    crate::node_records::check_old_pairing(home, id, record.as_object().ok_or("invalid pairing record")?, addr)?;
    let options = node_pairing::ssh_options(
        &node_pairing::key_path(home),
        &node_pairing::nodes_dir(home).join("known_hosts"),
        id,
        port,
    );
    let target = format!("{user}@{addr}");
    Ok(move |op: String, has_input: bool| {
        let mut cmd = ragon_safegit::programs::start("ssh");
        cmd.args(&options);
        if !has_input {
            cmd.arg("-n");
        }
        cmd.arg("--").arg(&target).arg(op);
        cmd
    })
}

/// Whether the node refused a request its forced command does not know: exit code 2, or 1 with the
/// refusal's words, because PowerShell as sshd's shell ends with 1 for every program that failed
/// (dreamference/node/node_refusal.py).
fn refused(code: Option<i32>, stderr: &[u8]) -> bool {
    code == Some(2)
        || code == Some(1)
            && String::from_utf8_lossy(stderr).lines().any(|line| {
                ["ragon node", "ragon-admin node"].iter().any(|program| {
                    line.strip_prefix(program)
                        .is_some_and(|rest| rest.starts_with(" serve-job: this key may only ask for Ragon node operations "))
                })
            })
}

fn send(peer: &str, key: &str) -> Result<()> {
    use crate::node::{Browser, MdnsBrowser};
    let jobs = ragon_supervisor::job_cli::default_jobs_dir();
    let models = jobs.with_file_name("models");
    let source = Source::adopted(&models, &wanted(key)?)?;
    let home = node_pairing::home().ok_or("cannot locate the pairing records")?;
    let dir = node_pairing::nodes_dir(&home);
    let record = paired_record(&dir, peer)?;
    let id = record["node"].as_str().ok_or("missing paired node id")?;
    let user = record["user"]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or("missing paired user")?;
    let port = u16::try_from(record["ssh_port"].as_u64().unwrap_or(22))?;
    let wanted = ragon_node_locator::Node {
        node: id.into(),
        ..Default::default()
    };
    let addr = address_of(&record, resolves, || {
        MdnsBrowser
            .browse(Some(&wanted))
            .into_iter()
            .find(|a| a.node.node == id)
            .map(|a| a.node.address)
            .or_else(|| {
                ragon_node_locator::remembered()
                    .filter(|n| n.node == id)
                    .map(|n| n.address)
            })
    })
    .ok_or("no address for paired node")?;
    let ssh = connect(&home, &record, id, user, port, &addr)?;
    let probe = ssh(format!("model-sync-version {key}"), false)
        .stdin(Stdio::null())
        .output()?;
    if refused(probe.status.code(), &probe.stderr) {
        source.verify()?;
        let mut child = ssh(
            format!("model-receive {key} {}", source.archive_bytes()),
            true,
        )
        .stdin(Stdio::piped())
        .spawn()?;
        let copied = source.archive(child.stdin.take().ok_or("missing model stream")?);
        if copied.is_err() {
            let _ = child.kill();
        }
        let result = child.wait()?;
        copied?;
        return if result.success() {
            Ok(())
        } else {
            Err("paired node refused the model".into())
        };
    }
    if !probe.status.success() || probe.stdout != format!("{HELLO}\n").as_bytes() {
        return Err("the paired node did not confirm model sync".into());
    }
    let mut child = None;
    let transfer = send_resumable(&source, key, |request| {
        let child = child.insert(
            ssh(request, true)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()?,
        );
        let reader = BufReader::new(child.stdout.take().ok_or("missing model response")?);
        let writer = child.stdin.take().ok_or("missing model stream")?;
        Ok((reader, writer))
    });
    let exit = if let Some(mut child) = child {
        if transfer.is_err() {
            let _ = child.kill();
        }
        Some(child.wait()?)
    } else {
        None
    };
    let reply = transfer?;
    if !exit.is_some_and(|status| status.success()) {
        return Err("paired node did not adopt the model".into());
    }
    println!("Model {key} copied to {peer}. {}", reply["transfer"]);
    Ok(())
}

fn send_resumable<R: BufRead, W: Write>(
    source: &Source,
    key: &str,
    connect: impl FnOnce(String) -> Result<(R, W)>,
) -> Result<serde_json::Value> {
    let (mut reply, mut input) = connect(format!("model-sync-v2 {key}"))?;
    source.send(&mut reply, &mut input)?;
    drop(input);
    let mut result = String::new();
    std::io::Read::take(reply, 4096).read_line(&mut result)?;
    let reply: serde_json::Value = serde_json::from_str(&result)?;
    if reply["adopted"] != true {
        return Err("paired node did not adopt the model".into());
    }
    Ok(reply)
}

#[cfg(not(windows))]
pub(crate) fn receive_windows(_key: &str, _tag: &str, _probe: bool) -> i32 {
    2
}

#[cfg(windows)]
pub(crate) fn receive_windows(key: &str, tag: &str, probe: bool) -> i32 {
    let Ok(folders) = wanted(key) else {
        return 2;
    };
    let jobs = ragon_supervisor::job_cli::default_jobs_dir();
    let root = jobs.join("model-resume");
    if node_pairing::route(&["model-receive".into(), key.into(), "1".into()]).is_none() {
        eprintln!("This installation needs the service model receiver.");
        return 1;
    }
    if probe {
        println!("{HELLO}");
        return 0;
    }
    status((|| {
        let _guards = ragon_model_transfer::windows::open_checkpoint(&jobs)?;
        let received = ragon_model_transfer::receive(
            &mut io::stdin().lock(),
            &mut io::stdout().lock(),
            &root.join(key),
            &folders,
            10 << 30,
            2,
        )?;
        ragon_model_transfer::windows::adopt(&received.source, key, tag)?;
        let reply = serde_json::json!({"adopted": true, "transfer": received.counts});
        if let Err(err) = received.adopted() {
            eprintln!("Model adopted. Checkpoint cleanup failed: {err}");
        }
        println!("{reply}");
        Ok(())
    })())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(parts: &[&str]) -> Vec<String> {
        parts.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn a_model_goes_to_no_node_whose_pairing_is_not_confirmed() {
        let dir = crate::node_pairing::home().unwrap().join("nodes");
        std::fs::create_dir_all(&dir).unwrap();
        let id = "11111111-1111-4111-8111-111111111111";
        let record = serde_json::json!({"node": id, "name": "spark", "user": "anna"});
        let save = |record: &serde_json::Value| std::fs::write(dir.join(format!("{id}.json")), record.to_string()).unwrap();
        save(&record);
        assert_eq!(paired_record(&dir, "Spark").unwrap(), record);
        assert_eq!(paired_record(&dir, id).unwrap(), record);
        // Not confirmed, or an account that gave the key back (tracker #1950).
        for mark in ["unconfirmed", "unpair_confirmed", "wipe_confirmed"] {
            let mut record = record.clone();
            record[mark] = true.into();
            save(&record);
            assert!(paired_record(&dir, "spark").is_err() && paired_record(&dir, id).is_err(), "{mark}");
        }
    }

    /// #948: a node paired over remote access has no address, only its name on the overlay.
    #[test]
    fn a_node_paired_over_remote_access_is_reached_at_its_overlay_name() {
        let record = serde_json::json!({"name": "spark", "overlay_name": "spark.overlay.invalid"});
        let at = |resolves: bool, found: Option<&str>| address_of(&record, |_| resolves, || found.map(str::to_owned));
        assert_eq!(at(true, None).as_deref(), Some("spark.overlay.invalid"));
        // An overlay name that does not resolve here does not take the host name's place.
        assert_eq!(at(false, None).as_deref(), Some("spark"));
        // What the network answers for the node's id still comes first.
        assert_eq!(at(true, Some("found.invalid")).as_deref(), Some("found.invalid"));
    }

    /// #1871: the first request of a copy is the question who the node is.
    #[cfg(unix)]
    #[test]
    fn a_model_goes_to_no_older_pairing_before_its_node_said_who_it_is() {
        use crate::night_send::tests::{NODE, OldPairing};
        let old = OldPairing::new();
        let home = crate::node_pairing::home().unwrap();
        old.says(r#"{"node": "99999999-2222-4333-8444-555555555555"}"#, "");
        assert!(connect(&home, &old.record(), NODE, "anna", 22, "node.invalid").is_err());
        assert_eq!((old.asked(), &old.record()["unconfirmed"]), (vec!["info".to_string()], &true.into()));
        let old = OldPairing::new();
        assert!(connect(&home, &old.record(), NODE, "anna", 22, "node.invalid").is_ok());
        assert_eq!((old.asked(), &old.record()["checked_after_upgrade"]), (vec!["info".to_string()], &true.into()));
    }

    #[test]
    fn a_model_key_outside_the_registry_has_no_folders_and_is_refused() {
        assert!(wanted("no-such-model").is_err());
        let key = ModelRegistry::bundled().unwrap().default_model;
        assert!(!wanted(&key).unwrap().is_empty());
    }

    #[test]
    fn model_sync_version_answers_2_for_an_unknown_key_and_0_for_the_default() {
        assert_eq!(command(&args(&["model-sync-version", "no-such-model"])), Some(2));
        let key = ModelRegistry::bundled().unwrap().default_model;
        assert_eq!(command(&args(&["model-sync-version", &key])), Some(0));
    }

    #[test]
    fn other_argument_shapes_are_not_this_modules_commands() {
        assert_eq!(command(&[]), None);
        assert_eq!(command(&args(&["model-sync-version"])), None);
        assert_eq!(command(&args(&["model-sync-version", "k", "extra"])), None);
        assert_eq!(command(&args(&["unknown", "k"])), None);
        // sync-model only runs on Windows, model-upload and model-download only on unix.
        if cfg!(not(windows)) {
            assert_eq!(command(&args(&["sync-model", "peer", "k"])), None);
        }
        if cfg!(windows) {
            assert_eq!(command(&args(&["model-upload", "k", "hub"])), None);
            assert_eq!(command(&args(&["model-download", "k", "hub"])), None);
        }
    }

    #[test]
    fn status_maps_ok_to_0_and_an_error_to_1() {
        assert_eq!(status(Ok(())), 0);
        assert_eq!(status(Err("boom".into())), 1);
    }

    #[cfg(unix)]
    #[test]
    fn powershell_refusal_falls_back_to_the_legacy_model_receiver() -> Result<()> {
        use crate::night_send::tests::{NODE, OldPairing};
        use std::{fs, os::unix::fs::PermissionsExt};

        let pairing = OldPairing::new();
        let home = node_pairing::home().unwrap();
        // A Mac's jobs folder is the system's: this case keeps its own, so its models are its own too.
        let jobs = home.join("jobs");
        // SAFETY: the case is a process of its own (test_home.rs), and no other thread runs yet.
        unsafe { std::env::set_var(ragon_supervisor::job_cli::JOBS_DIR_ENV, &jobs) };
        let key = ModelRegistry::bundled()?.default_model;
        let models = jobs.with_file_name("models");
        let hash = "239f59ed55e737c77147cf55ad0c1b030b6d7ee748a7426952f9b852d5a935e5";
        for (repo, revision) in wanted(&key)? {
            let folder = models.join(repo.split_once('/').unwrap().1);
            fs::create_dir_all(&folder)?;
            fs::write(folder.join("part"), b"payload")?;
            fs::write(
                folder.join(".ragon-model.tsv"),
                format!("{repo}\t{revision}\npart\t{hash}\t7\n"),
            )?;
        }
        let mut record = pairing.record();
        record["checked_after_upgrade"] = true.into();
        fs::write(
            node_pairing::nodes_dir(&home).join(format!("{NODE}.json")),
            serde_json::to_vec(&record)?,
        )?;
        let ssh = home.join("bin/ssh");
        fs::write(
            &ssh,
            r#"#!/bin/sh
for request; do :; done
case "$request" in
    "model-sync-version "*) cat "$HOME/refusal" >&2; exit 1 ;;
    "model-receive "*) cat > "$HOME/received" ;;
    *) exit 99 ;;
esac
"#,
        )?;
        fs::set_permissions(&ssh, fs::Permissions::from_mode(0o755))?;

        let refusal = home.join("refusal");
        let received = home.join("received");
        fs::write(&refusal, "unrelated SSH failure\n")?;
        assert!(send(NODE, &key).is_err());
        assert!(!received.exists(), "an unrelated exit 1 must not start a copy");

        fs::write(&refusal, format!("{}\n", node_pairing::REFUSAL))?;
        let sent = send(NODE, &key);
        assert!(sent.is_ok(), "the PowerShell refusal did not fall back: {sent:?}");
        assert!(!fs::read(received)?.is_empty(), "the legacy receiver got no archive");
        Ok(())
    }

    #[test]
    fn paired_sender_streams_an_adopted_model_over_pipes() -> Result<()> {
        const HASH: &str = "239f59ed55e737c77147cf55ad0c1b030b6d7ee748a7426952f9b852d5a935e5";
        let store = tempfile::tempdir()?;
        let checkpoint = tempfile::tempdir()?;
        let model = store.path().join("weights");
        std::fs::create_dir(&model)?;
        std::fs::write(model.join("part"), b"payload")?;
        std::fs::write(
            model.join(".ragon-model.tsv"),
            format!("fixture/weights\trevision\npart\t{HASH}\t7\n"),
        )?;
        let wanted = vec![("fixture/weights".to_owned(), "revision".to_owned())];
        let source = Source::adopted(store.path(), &wanted)?;
        std::thread::scope(|scope| {
            let reply = send_resumable(&source, "fixture", |request| {
                let words = request.split_whitespace().map(str::to_owned).collect::<Vec<_>>();
                assert!(
                    matches!(
                        node_pairing::route(&words),
                        Some(node_pairing::Served::ModelTransfer { key, probe: false }) if key == "fixture"
                    ),
                    "peer refused paired transfer request {request:?}"
                );
                let (input, writer) = io::pipe()?;
                let (reader, mut output) = io::pipe()?;
                let checkpoint = checkpoint.path();
                let wanted = &wanted;
                scope.spawn(move || {
                    let received = ragon_model_transfer::receive(
                        &mut BufReader::new(input),
                        &mut output,
                        checkpoint,
                        wanted,
                        0,
                        2,
                    )
                    .unwrap();
                    assert_eq!(std::fs::read(checkpoint.join(HASH)).unwrap(), b"payload");
                    let reply = serde_json::json!({"adopted": true, "transfer": received.counts});
                    received.adopted().unwrap();
                    writeln!(output, "{reply}").unwrap();
                });
                Ok((BufReader::new(reader), writer))
            })?;
            assert_eq!(reply["transfer"]["received_files"], 1);
            assert!(!checkpoint.path().join(HASH).exists());
            Ok(())
        })
    }

    #[cfg(unix)]
    #[test]
    fn model_upload_and_download_of_an_unknown_key_fail_without_touching_the_hub() {
        let hub = tempfile::tempdir().unwrap();
        let hub_path = hub.path().to_str().unwrap();
        for cmd in ["model-upload", "model-download"] {
            assert_eq!(command(&args(&[cmd, "no-such-model", hub_path])), Some(1));
        }
        assert_eq!(std::fs::read_dir(hub.path()).unwrap().count(), 0);
    }
}
