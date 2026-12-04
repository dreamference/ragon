//! Production startup for local Admin actions and the signed member hop.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::{Child, Command};
use tokio::sync::Semaphore;

use super::hop::{self, Hop};

use super::{Boxed, Fleet, NodeInfo, RunAnswer, RunRequest, Runner};
use crate::policy::AdminCatalogue;
use crate::server::Server;

const RESPONSE_CAP: u64 = 8 * 1024 * 1024;
const CONTROL_CAP: u64 = 8192;
const SIGN_TIMEOUT: Duration = Duration::from_secs(10);
const ACTION_TIMEOUT: Duration = Duration::from_secs(90);

pub(crate) fn install(server: &Server, home: &Path) {
    let runtime = Arc::new(LocalRuntime {
        home: home.to_path_buf(),
        executable: home.join(".local/bin/ragon-admin"),
        catalogue: server.policy.admin_actions.clone(),
        members: Arc::new(Semaphore::new(4)),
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
    members: Arc<Semaphore>,
}

impl Fleet for LocalRuntime {
    fn nodes(&self) -> Vec<NodeInfo> {
        let Some(local) = self.local_node() else {
            return Vec::new();
        };
        let mut nodes = Vec::new();
        if self.is_primary() {
            if let Ok(records) = std::fs::read_dir(self.config().join("nodes")) {
                for entry in records.filter_map(Result::ok) {
                    let path = entry.path();
                    let Some(id) = path.file_stem().and_then(|stem| stem.to_str()) else {
                        continue;
                    };
                    if id != local.id
                        && path.extension().is_some_and(|ext| ext == "json")
                        && crate::policy::admin_node_id(id)
                    {
                        if let Some(node) = self.member(id) {
                            nodes.push(node);
                        }
                    }
                }
            }
        }
        nodes.push(local);
        nodes.sort_by(|a, b| a.name.cmp(&b.name).then(a.id.cmp(&b.id)));
        nodes
    }

    fn primary(&self) -> Option<String> {
        let local = self.local_node()?;
        match self.advertisement()["primary"].as_str() {
            Some(id) if crate::policy::admin_node_id(id) => Some(id.to_owned()),
            _ => Some(local.id),
        }
    }
}

impl Runner for LocalRuntime {
    fn run(&self, request: RunRequest) -> Boxed<RunAnswer> {
        let runtime = self.clone();
        Box::pin(async move {
            // The ticket-issuing dispatcher must own root actions, including member jobs.
            if runtime
                .catalogue
                .effective(&request.action, &request.inputs)
                .root
                != "none"
            {
                return RunAnswer::Unavailable;
            }
            let Some(local) = runtime.local_node() else {
                return RunAnswer::Unavailable;
            };
            if request.node == local.id {
                return if request.job {
                    RunAnswer::Unavailable
                } else {
                    runtime.short_action(request).await
                };
            }
            if !runtime.is_primary() {
                return RunAnswer::Unavailable;
            }
            let Ok(_permit) = runtime.members.clone().try_acquire_owned() else {
                return RunAnswer::Unavailable;
            };
            let runtime = Arc::new(runtime);
            Hop {
                signer: runtime.clone(),
                clock: runtime.clone(),
                resolver: runtime.clone(),
                transport: runtime.clone(),
                ticket: None,
                names: Arc::new(move |id| {
                    runtime
                        .member(id)
                        .map_or_else(|| id.into(), |node| node.name)
                }),
            }
            .run(request)
            .await
        })
    }
}

impl LocalRuntime {
    fn config(&self) -> PathBuf {
        self.home.join(".config/dreamference")
    }

    fn advertisement(&self) -> Value {
        read_json(&self.config().join("node-advertise.json")).unwrap_or(Value::Null)
    }

    fn is_primary(&self) -> bool {
        let settings = self.advertisement();
        settings["auth"] == "primary" && settings["primary"].is_null()
    }

    fn local_node(&self) -> Option<NodeInfo> {
        let id = std::fs::read_to_string(self.config().join("node-id")).ok()?;
        let id = id.trim();
        if !crate::policy::admin_node_id(id) {
            return None;
        }
        let settings = self.advertisement();
        let name = settings["name"]
            .as_str()
            .filter(|name| !name.is_empty())
            .unwrap_or(id);
        Some(NodeInfo {
            id: id.into(),
            name: name.into(),
        })
    }

    fn member(&self, id: &str) -> Option<NodeInfo> {
        if !crate::policy::admin_node_id(id) {
            return None;
        }
        let record = read_json(&self.config().join("nodes").join(format!("{id}.json")))?;
        if record["node"] != id || record["user"].as_str().is_none_or(str::is_empty) {
            return None;
        }
        let name = record["name"]
            .as_str()
            .filter(|name| !name.is_empty())
            .unwrap_or(id);
        Some(NodeInfo {
            id: id.into(),
            name: name.into(),
        })
    }

    async fn control(&self, payload: Value) -> Result<Value, ()> {
        let mut child = self
            .command(&self.executable)
            .args(["node", "admin-hop"])
            .spawn()
            .map_err(|_| ())?;
        let output = collect(&mut child, &payload.to_string(), CONTROL_CAP).await?;
        // The resolver can emit its normal progress before its machine-readable last line.
        serde_json::from_str(output.lines().last().ok_or(())?).map_err(|_| ())
    }

    fn command(&self, program: impl AsRef<Path>) -> Command {
        let mut command = Command::new(program.as_ref());
        command
            .current_dir(&self.home)
            .env("HOME", &self.home)
            .kill_on_drop(true)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        command
    }

    async fn short_action(&self, request: RunRequest) -> RunAnswer {
        let payload = json!({ "action": request.action, "inputs": request.inputs }).to_string();
        let Ok(mut child) = self.command(&self.executable).arg("admin-exec").spawn() else {
            return RunAnswer::Unavailable;
        };
        let collect = async {
            let output = collect(&mut child, &payload, RESPONSE_CAP).await?;
            let result: Value = serde_json::from_str(&output).map_err(|_| ())?;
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

fn read_json(path: &Path) -> Option<Value> {
    serde_json::from_reader(std::fs::File::open(path).ok()?).ok()
}

async fn collect(child: &mut Child, payload: &str, cap: u64) -> Result<String, ()> {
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
            .take(cap + 1)
            .read_to_end(&mut bytes)
            .await
            .map_err(|_| ())?;
        if bytes.len() as u64 > cap {
            return Err(());
        }
        String::from_utf8(bytes).map_err(|_| ())
    };
    let (_, output) = tokio::try_join!(send, receive)?;
    if !child.wait().await.map_err(|_| ())?.success() {
        return Err(());
    }
    Ok(output)
}

impl hop::Clock for LocalRuntime {
    fn now(&self) -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs()
    }

    fn sleep(&self, duration: Duration) -> Boxed<()> {
        Box::pin(tokio::time::sleep(duration))
    }
}

impl hop::Signer for LocalRuntime {
    fn sign(&self, claims: Value) -> Boxed<Option<String>> {
        let runtime = self.clone();
        Box::pin(async move {
            let received = tokio::time::timeout(
                SIGN_TIMEOUT,
                runtime.control(json!({"op": "sign", "claims": claims})),
            )
            .await
            .ok()?
            .ok()?;
            received.as_str().map(str::to_owned)
        })
    }
}

impl hop::Resolver for LocalRuntime {
    fn resolve(&self, node: &str) -> Boxed<Result<Option<String>, ()>> {
        let node = node.to_string();
        let runtime = self.clone();
        Box::pin(async move {
            if runtime.member(&node).is_none() {
                return Err(());
            }
            let answer = runtime
                .control(json!({"op": "resolve", "node": node}))
                .await?;
            if answer.is_null() {
                return Ok(None);
            }
            if !answer.is_array() {
                return Err(());
            }
            Ok(Some(answer.to_string()))
        })
    }
}

impl hop::Transport for LocalRuntime {
    fn call(&self, address: &str, operation: &str, envelope: &str) -> Boxed<Result<String, ()>> {
        let command = serde_json::from_str::<Vec<String>>(address).map_err(|_| ());
        let operation = operation.to_string();
        let envelope = format!("{envelope}\n");
        let runtime = self.clone();
        Box::pin(async move {
            let command = command?;
            let (program, args) = command.split_first().ok_or(())?;
            let mut child = runtime
                .command(program)
                .args(args)
                .arg(operation)
                .spawn()
                .map_err(|_| ())?;
            tokio::time::timeout(ACTION_TIMEOUT, collect(&mut child, &envelope, RESPONSE_CAP))
                .await
                .map_err(|_| ())?
        })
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

    #[tokio::test]
    async fn t9_startup_registers_paired_inventory_and_the_member_hop() {
        let home = std::env::temp_dir().join(format!("ragon-admin-t9-{}", rand::random::<u64>()));
        let config = home.join(".config/dreamference");
        let bin = home.join(".local/bin");
        let result = async {
            std::fs::create_dir_all(config.join("nodes"))?;
            std::fs::create_dir_all(&bin)?;
            let primary = "11111111-1111-4111-8111-111111111111";
            let member = "22222222-2222-4222-8222-222222222222";
            let unpaired = "33333333-3333-4333-8333-333333333333";
            std::fs::write(config.join("node-id"), primary)?;
            std::fs::write(config.join("node-advertise.json"), r#"{"name":"Z Primary","auth":"primary"}"#)?;
            std::fs::write(
                config.join(format!("nodes/{member}.json")),
                json!({"node": member, "name":"A Member", "user":"sample"}).to_string(),
            )?;
            std::fs::write(
                config.join(format!("nodes/{unpaired}.json")),
                json!({"node": member, "name":"Wrong file", "user":"sample"}).to_string(),
            )?;
            let admin = bin.join("ragon-admin");
            let ssh = bin.join("fixture-ssh");
            std::fs::write(&admin, format!(r#"#!/bin/sh
[ "$*" = "node admin-hop" ] || exit 1
request=$(cat)
case "$request" in
  *'"node":"{member}"'*'"op":"resolve"'*) printf '%s\n' '["{}"]' ;;
  *'"iss":"ragon-primary"'*'"node":"{member}"'*'"op":"sign"'*) printf '%s\n' '"fixture-signature"' ;;
  *) exit 1 ;;
esac
"#, ssh.display()))?;
            std::fs::write(&ssh, r#"#!/bin/sh
request=$(cat)
case "$request" in
  *'"token":"fixture-signature"'*) ;;
  *) exit 2 ;;
esac
case "$1:$request" in
  admin-action:*'"action":"labs.list"'*) printf '%s\n' '{"ok":true,"summary":"member replied"}' ;;
  admin-action:*'"action":"dashboard.summary"'*) printf '%s\n' '{"ok":false,"refused":"update_node","summary":"This node runs 0.9.9; update it to use this page."}' ;;
  'admin-job start:'*'"action":"server.stop"'*) printf '%s\n' '{"ok":true,"job":"0123456789abcdef"}' ;;
  *) exit 3 ;;
esac
"#)?;
            for script in [&admin, &ssh] {
                std::fs::set_permissions(script, std::fs::Permissions::from_mode(0o700))?;
            }
            let server = Server::new(Config::for_test(&home, home.join("ragon"), 3100))?;
            install(&server, &home);
            let parts = server.admin.parts();
            assert_eq!(parts.fleet.nodes().into_iter().map(|node| node.id).collect::<Vec<_>>(), [member, primary]);
            let response = super::super::nodes(&server);
            let body = axum::body::to_bytes(response.into_body(), 4096).await.unwrap();
            let inventory: Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(inventory["primary"], primary);
            assert_eq!(inventory["nodes"][0]["id"], member);

            let request = RunRequest {
                node: member.into(), action: "labs.list".into(), inputs: json!({}),
                risk: "read".into(), job: false, admin_id: "sample".into(), admin_name: "sample".into(),
            };
            assert!(matches!(parts.runner.run(request.clone()).await, RunAnswer::Done { result } if result["summary"] == "member replied"));

            let old = RunRequest { action: "dashboard.summary".into(), ..request.clone() };
            // The public route vets actions against the primary policy before dispatch.
            assert!(matches!(parts.runner.run(old).await, RunAnswer::Failed { reason } if reason.contains("update it")));

            let job = RunRequest { action: "server.stop".into(), job: true, ..request.clone() };
            assert!(matches!(parts.runner.run(job).await, RunAnswer::Started { job, member: true } if job == "0123456789abcdef"));

            let missing = RunRequest { node: unpaired.into(), ..request.clone() };
            assert!(matches!(parts.runner.run(missing).await, RunAnswer::Failed { reason } if reason.contains("Pair ")));
            let root = RunRequest { action: "node.reboot".into(), ..request };
            assert!(matches!(parts.runner.run(root).await, RunAnswer::Unavailable));
            Ok::<_, std::io::Error>(())
        }.await;
        let _ = std::fs::remove_dir_all(&home);
        result.unwrap();
    }
}
