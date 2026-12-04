//! Production startup for short, unprivileged actions on the node hosting this web primary.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::Command;

use super::{Boxed, Fleet, NodeInfo, RunAnswer, RunRequest, Runner};
use crate::policy::AdminCatalogue;
use crate::server::Server;

const RESPONSE_CAP: u64 = 8 * 1024 * 1024;
const ACTION_TIMEOUT: Duration = Duration::from_secs(90);

pub(crate) fn install(server: &Server, home: &Path) {
    let runtime = Arc::new(LocalRuntime {
        home: home.to_path_buf(),
        executable: home.join(".local/bin/ragon-admin"),
        catalogue: server.policy.admin_actions.clone(),
    });
    server.admin.set_parts(move |parts| {
        parts.fleet = runtime.clone();
        parts.runner = runtime;
    });
}

#[derive(Clone)]
struct LocalRuntime {
    home: PathBuf,
    executable: PathBuf,
    catalogue: AdminCatalogue,
}

impl Fleet for LocalRuntime {
    fn nodes(&self) -> Vec<NodeInfo> {
        let config = self.home.join(".config/dreamference");
        let Some(id) = std::fs::read_to_string(config.join("node-id")).ok() else {
            return Vec::new();
        };
        let id = id.trim();
        if !crate::policy::admin_node_id(id) {
            return Vec::new();
        }
        let name = std::fs::read(config.join("node-advertise.json"))
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
            .and_then(|record| {
                record["name"]
                    .as_str()
                    .filter(|name| !name.is_empty())
                    .map(str::to_owned)
            })
            .unwrap_or_else(|| id.to_string());
        vec![NodeInfo {
            id: id.into(),
            name,
        }]
    }
}

impl Runner for LocalRuntime {
    fn run(&self, request: RunRequest) -> Boxed<RunAnswer> {
        let runtime = self.clone();
        Box::pin(async move {
            if !runtime.nodes().iter().any(|node| node.id == request.node)
                || request.job
                || runtime
                    .catalogue
                    .effective(&request.action, &request.inputs)
                    .root
                    != "none"
            {
                return RunAnswer::Unavailable;
            }
            runtime.short_action(request).await
        })
    }
}

impl LocalRuntime {
    async fn short_action(&self, request: RunRequest) -> RunAnswer {
        let payload = json!({ "action": request.action, "inputs": request.inputs }).to_string();
        let Ok(mut child) = Command::new(&self.executable)
            .arg("admin-exec")
            .current_dir(&self.home)
            .kill_on_drop(true)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
        else {
            return RunAnswer::Unavailable;
        };
        let collect = async {
            let mut input = child.stdin.take().ok_or(())?;
            let stdout = child.stdout.take().ok_or(())?;
            let send = async {
                input.write_all(payload.as_bytes()).await.map_err(|_| ())?;
                drop(input);
                Ok::<_, ()>(())
            };
            let receive = async {
                let mut bytes = Vec::new();
                stdout
                    .take(RESPONSE_CAP + 1)
                    .read_to_end(&mut bytes)
                    .await
                    .map_err(|_| ())?;
                if bytes.len() as u64 > RESPONSE_CAP {
                    return Err(());
                }
                Ok(bytes)
            };
            let (_, bytes) = tokio::try_join!(send, receive)?;
            if !child.wait().await.map_err(|_| ())?.success() {
                return Err(());
            }
            let result: Value = serde_json::from_slice(&bytes).map_err(|_| ())?;
            result["ok"].as_bool().ok_or(())?;
            Ok::<_, ()>(result)
        };
        match tokio::time::timeout(ACTION_TIMEOUT, collect).await {
            Ok(Ok(result)) => RunAnswer::Done { result },
            _ => {
                // A child that started may already have applied the action. Keep the nonce answer.
                RunAnswer::Done {
                    result: json!({ "ok": false, "summary": "The node did not confirm the action's result." }),
                }
            }
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;
    use crate::server::Config;

    #[tokio::test]
    async fn startup_dispatches_only_the_local_node_through_admin_exec() {
        let home =
            std::env::temp_dir().join(format!("ragon-admin-runtime-{}", rand::random::<u64>()));
        let config = home.join(".config/dreamference");
        let bin = home.join(".local/bin");
        let result = async {
            std::fs::create_dir_all(&config)?;
            std::fs::create_dir_all(&bin)?;
            let id = "11111111-1111-4111-8111-111111111111";
            std::fs::write(config.join("node-id"), id)?;
            let script = bin.join("ragon-admin");
            std::fs::write(&script, r#"#!/bin/sh
[ "$#" = 1 ] && [ "$1" = admin-exec ] || exit 1
request=$(cat)
case "$request" in
  '{"action":"labs.list","inputs":{}}')
    printf '{"ok":true,"fields":{"switches":[]}}\n'
    ;;
  *)
    exit 1
    ;;
esac
"#)?;
            std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700))?;
            let server = Server::new(Config::for_test(&home, home.join("ragon"), 3100))?;
            install(&server, &home);
            let parts = server.admin.parts();
            assert_eq!(parts.fleet.nodes()[0].id, id);
            let request = RunRequest {
                node: id.into(), action: "labs.list".into(), inputs: json!({}),
                risk: "read".into(), job: false, admin_id: "sample".into(), admin_name: "sample".into(),
            };
            assert!(matches!(parts.runner.run(request.clone()).await, RunAnswer::Done { result } if result["ok"] == true));
            let remote = RunRequest { node: "22222222-2222-4222-8222-222222222222".into(), ..request.clone() };
            assert!(matches!(parts.runner.run(remote).await, RunAnswer::Unavailable));
            let job = RunRequest { job: true, ..request };
            assert!(matches!(parts.runner.run(job).await, RunAnswer::Unavailable));
            Ok::<_, std::io::Error>(())
        }.await;
        let _ = std::fs::remove_dir_all(&home);
        result.unwrap();
    }
}
