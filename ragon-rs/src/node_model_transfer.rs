//! Native node model-sync entry points. Paired requests retain the established host key
//! pin and G10 remains the only component allowed to adopt a Windows model.
use crate::model_registry::ModelRegistry;
use crate::node_pairing;
use ragon_model_transfer::{HELLO, Source};
use std::io::{self, BufRead, BufReader};
use std::path::Path;
use std::process::{Command, Stdio};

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

fn send(peer: &str, key: &str) -> Result<()> {
    use crate::node::{Browser, MdnsBrowser};
    let jobs = ragon_supervisor::job_cli::default_jobs_dir();
    let models = jobs.with_file_name("models");
    let source = Source::adopted(&models, &wanted(key)?)?;
    let home = node_pairing::home().ok_or("cannot locate the pairing records")?;
    let dir = node_pairing::nodes_dir(&home);
    let mut matched = Vec::new();
    for entry in std::fs::read_dir(&dir)? {
        let path = entry?.path();
        if path.extension().is_none_or(|s| s != "json") {
            continue;
        }
        let Ok(record) = serde_json::from_slice::<serde_json::Value>(&std::fs::read(path)?) else {
            continue;
        };
        let id = record["node"].as_str().unwrap_or_default();
        if node_pairing::is_node_id(id)
            && (peer == id
                || record["name"]
                    .as_str()
                    .is_some_and(|n| n.eq_ignore_ascii_case(peer)))
        {
            matched.push(record);
        }
    }
    let [record] = matched.as_slice() else {
        return Err("select one paired node by name or full id".into());
    };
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
    let addr = MdnsBrowser
        .browse(Some(&wanted))
        .into_iter()
        .find(|a| a.node.node == id)
        .map(|a| a.node.address)
        .or_else(|| {
            ragon_node_locator::remembered()
                .filter(|n| n.node == id)
                .map(|n| n.address)
        })
        .or_else(|| record["address"].as_str().map(str::to_owned))
        .or_else(|| record["name"].as_str().map(str::to_owned))
        .ok_or("no address for paired node")?;
    let options = node_pairing::ssh_options(
        &node_pairing::key_path(&home),
        &dir.join("known_hosts"),
        id,
        port,
        false,
    );
    let ssh = |op: String, has_input: bool| {
        let mut cmd = Command::new("ssh");
        cmd.args(&options);
        if !has_input {
            cmd.arg("-n");
        }
        cmd.arg("--").arg(format!("{user}@{addr}")).arg(op);
        cmd
    };
    let probe = ssh(format!("model-sync-version {key}"), false)
        .stdin(Stdio::null())
        .output()?;
    if probe.status.code() == Some(2) {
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
    let mut child = ssh(format!("model-sync-v2 {key}"), true)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    let mut reply = BufReader::new(child.stdout.take().ok_or("missing model response")?);
    let copied = source.send(
        &mut reply,
        &mut child.stdin.take().ok_or("missing model stream")?,
    );
    if copied.is_err() {
        let _ = child.kill();
    }
    let mut result = String::new();
    let read = std::io::Read::take(reply, 4096).read_line(&mut result);
    let exit = child.wait()?;
    copied?;
    read?;
    let reply: serde_json::Value = serde_json::from_str(&result)?;
    if !exit.success() || reply["adopted"] != true {
        return Err("paired node did not adopt the model".into());
    }
    println!("Model {key} copied to {peer}. {}", reply["transfer"]);
    Ok(())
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
    fn model_upload_and_download_of_an_unknown_key_fail_without_touching_the_hub() {
        let hub = tempfile::tempdir().unwrap();
        let hub_path = hub.path().to_str().unwrap();
        for cmd in ["model-upload", "model-download"] {
            assert_eq!(command(&args(&[cmd, "no-such-model", hub_path])), Some(1));
        }
        assert_eq!(std::fs::read_dir(hub.path()).unwrap().count(), 0);
    }
}
