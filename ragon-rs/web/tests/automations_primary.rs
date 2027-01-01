//! Production `PairedOwners` primary provider and Web handler registration
//! (`specs/DREAMFERENCE_RAGON_AUTOMATIONS.md` §§3.3, 4.1, 4.3).
//!
//! Covers:
//! 1. Authenticated client -> Primary `ragon web` -> TLS-pinned Owner `ragon web` full lifecycle
//!    (`create`, `index`/`list`, copied-foreign-entry filtering, `patch`, `run` admission receipt,
//!    `delete`, primary-local ID `owners`, and unscoped collision/foreign guards).
//! 2. Per-caller restrictions (`Origin`, `watch` device, phone bridge `binding` key pause/resume/run
//!    vs prompt-rewrite/create/delete refusal, unauthenticated callers, and cross-account isolation).
//! 3. Destination/hop authentication, unpaired/removed-node refusal, offline `last_known` views +
//!    fail-closed dispatch, revoked hop credential refusal, single-shot indeterminate response
//!    failure (zero retries), and member/local/corrupt `node-advertise.json` fail-closed behavior.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use axum::body::Body;
use axum::http::{HeaderMap, Request, StatusCode, header};
use ragon_automations_sched::Api;
use ragon_automations_sched::engine::Control;
use ragon_web_server::automations::{
    NODE_ID_HEADER, OwnerPairing, install as install_automations, remove_owner_pairing,
    save_owner_pairing,
};
use ragon_web_server::server::{self, Config, Server};
use ragon_web_server::{Environment, auth, run_cli, tls};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tower::ServiceExt;

const MEMBER_NODE_ID: &str = "00000000-0000-4000-8000-000000000001";
const OTHER_NODE_ID: &str = "00000000-0000-4000-8000-000000000002";
const PRIMARY_HOST: &str = "127.0.0.1:3100";
const PRIMARY_ORIGIN: &str = "http://127.0.0.1:3100";

struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn scratch(tag: &str) -> Scratch {
    let dir = PathBuf::from("/tmp").join(format!("lw-autop6-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    Scratch(dir)
}

fn make_tls_bundle(dir: &Path, dns_name: &str) -> (String, Arc<rustls::ServerConfig>) {
    let ca_key = rcgen::KeyPair::generate().unwrap();
    let mut ca_params = rcgen::CertificateParams::new(Vec::<String>::new()).unwrap();
    ca_params.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
    let ca = rcgen::CertifiedIssuer::self_signed(ca_params, ca_key).unwrap();
    let ca_pem = ca.pem();

    let server_key = rcgen::KeyPair::generate().unwrap();
    let mut params = rcgen::CertificateParams::new(vec![dns_name.to_string()]).unwrap();
    params
        .subject_alt_names
        .push(rcgen::SanType::IpAddress(std::net::Ipv4Addr::LOCALHOST.into()));
    let cert = params.signed_by(&server_key, &ca).unwrap();

    std::fs::create_dir_all(dir).unwrap();
    std::fs::write(dir.join("server.pem"), cert.pem()).unwrap();
    std::fs::write(dir.join("server.key"), server_key.serialize_pem()).unwrap();
    let tls_cfg = tls::load(dir).unwrap().expect("TLS config");
    (ca_pem, tls_cfg)
}

fn write_node_role(home: &Path, node_id: &str, advert_json: Value) {
    let cfg = home.join(".config/dreamference");
    std::fs::create_dir_all(&cfg).unwrap();
    std::fs::write(cfg.join("node-id"), format!("{node_id}\n")).unwrap();
    std::fs::write(cfg.join("node-advertise.json"), format!("{advert_json}\n")).unwrap();
}

fn write_paired_node_record(primary_home: &Path, member_id: &str) {
    let nodes = primary_home.join(".config/dreamference/nodes");
    std::fs::create_dir_all(&nodes).unwrap();
    std::fs::write(
        nodes.join(format!("{member_id}.json")),
        format!(
            "{}\n",
            json!({
                "node": member_id,
                "name": member_id,
                "user": "ragon",
                "ssh_port": 22
            })
        ),
    )
    .unwrap();
}

fn standalone_create(id: &str, cwd: &Path, node: Option<&str>) -> Value {
    let mut body = json!({
        "id": id,
        "kind": "cron",
        "name": format!("Task {id}"),
        "prompt": "check status",
        "status": "ACTIVE",
        "rrule": "RRULE:FREQ=DAILY;BYHOUR=9;BYMINUTE=0",
        "cwds": [cwd.to_string_lossy()],
    });
    if let Some(owner) = node {
        body["sidecar"] = json!({ "node": owner });
    }
    body
}

async fn call_router(
    server: &Arc<Server>,
    request: Request<Body>,
) -> (StatusCode, HeaderMap, Value) {
    let response = server::router(server.clone()).oneshot(request).await.unwrap();
    let status = response.status();
    let headers = response.headers().clone();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let parsed = serde_json::from_slice(&bytes)
        .unwrap_or_else(|_| json!({ "_raw": String::from_utf8_lossy(&bytes) }));
    (status, headers, parsed)
}

fn authed_req(method: &str, uri: &str, cookie: &str, body: Option<Value>) -> Request<Body> {
    let mut builder = Request::builder()
        .method(method)
        .uri(uri)
        .header(header::HOST, PRIMARY_HOST)
        .header(header::COOKIE, cookie);
    if !matches!(method, "GET" | "HEAD") {
        builder = builder.header(header::ORIGIN, PRIMARY_ORIGIN);
    }
    match body {
        Some(val) => builder
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(val.to_string()))
            .unwrap(),
        None => builder.body(Body::empty()).unwrap(),
    }
}

struct RunningOwner {
    port: u16,
    ca_pem: String,
    server: Arc<Server>,
    control: Arc<Control>,
    stop: Option<tokio::sync::oneshot::Sender<()>>,
    task: tokio::task::JoinHandle<std::io::Result<()>>,
}

impl RunningOwner {
    async fn stop(mut self) {
        if let Some(tx) = self.stop.take() {
            let _ = tx.send(());
        }
        let _ = self.task.await;
    }
}

async fn spawn_https_owner(root: &Path, node_id: &str, primary_id: &str) -> RunningOwner {
    let owner_dir = root.join(format!("owner-{node_id}"));
    let owner_home = owner_dir.join("home");
    let owner_codex = owner_dir.join("codex");
    write_node_role(
        &owner_home,
        node_id,
        json!({ "name": node_id, "primary": primary_id }),
    );
    let (ca_pem, tls_cfg) = make_tls_bundle(&owner_dir.join("tls"), "localhost");
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    // Darwin resolves `localhost` to ::1 first, so the same port is also served over IPv6 when the
    // host has it.
    let mut listeners = vec![listener];
    if let Ok(v6) = TcpListener::bind(("::1", port)).await {
        listeners.push(v6);
    }
    let server = Server::new(Config::for_test(&owner_dir, owner_codex.clone(), port)).unwrap();
    let control = Arc::new(Control::default());
    let api = Arc::new(Api::open(
        &owner_codex,
        node_id,
        control.clone(),
        Arc::new(|| {}),
        Arc::new(|| false),
    ));
    assert!(install_automations(&server, &owner_home, api));

    let (stop_tx, stop_rx) = tokio::sync::oneshot::channel::<()>();
    let srv = server.clone();
    let task = tokio::spawn(server::serve_with(
        srv,
        listeners,
        Some(tls_cfg),
        async move {
            let _ = stop_rx.await;
        },
    ));
    RunningOwner {
        port,
        ca_pem,
        server,
        control,
        stop: Some(stop_tx),
        task,
    }
}

/// An automation the node has from before nodes stopped taking new ones, written past its web routes.
fn seed_member(owner: &RunningOwner, create: Value) {
    let control = owner.control.clone();
    let api = Api::open(&owner.server.config.codex_home, "node-member", control, Arc::new(|| {}), Arc::new(|| false));
    let body = create.to_string();
    let reply = api.handle("POST", "/api/automations", &Default::default(), body.as_bytes(), 1_796_000_000_000).unwrap();
    assert_eq!(reply.status, 201, "{}", reply.body);
}

#[tokio::test]
async fn client_primary_owner_https_lifecycle_filters_copied_entries_and_preserves_owners_id() {
    let scratch = scratch("lifecycle");
    let repo = scratch.0.join("repo");
    std::fs::create_dir_all(&repo).unwrap();

    // 1. Start member owner `ragon web` over TLS with its own scheduler store and credential.
    let owner = spawn_https_owner(&scratch.0, "node-member", "node-primary").await;
    // The member issues the primary's hop credential (`ragon web owner-pairing issue`): a machine
    // credential of its own kind, since a paired browser's cookie opens nothing any more.
    let member = Environment {
        home: scratch.0.join("member-home"),
        codex_home: owner.server.config.codex_home.clone(),
        ragon: scratch.0.join("no-ragon"),
        child_env: vec![],
    };
    let issued = scratch.0.join("issued-hop-cookie");
    let issue = ["owner-pairing", "issue", "primary-hop", issued.to_str().unwrap()].map(str::to_owned);
    assert_eq!(run_cli(&issue, member.clone()).await, 0);
    assert_eq!(run_cli(&issue, member).await, 1, "an existing cookie file is never overwritten");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(issued.metadata().unwrap().permissions().mode() & 0o777, 0o600);
    }
    let hop_devices = auth::load_devices(&owner.server.config.state_dir);
    assert_eq!(hop_devices.len(), 1);
    assert_eq!((hop_devices[0].name.as_str(), hop_devices[0].kind), ("primary-hop", auth::DeviceKind::Node));
    let owner_hop_token = std::fs::read_to_string(&issued).unwrap().trim().strip_prefix("ragon_device=").unwrap().to_owned();

    // Seed a copied foreign folder on `node-member` claiming `node-other`: `views()` must filter it out!
    let copied_auto = owner
        .server
        .config
        .codex_home
        .join("automations/copied-foreign");
    let copied_sidecar = owner
        .server
        .config
        .codex_home
        .join("ragon-automations/copied-foreign");
    std::fs::create_dir_all(&copied_auto).unwrap();
    std::fs::create_dir_all(&copied_sidecar).unwrap();
    std::fs::write(
        copied_auto.join("automation.toml"),
        format!(
            "version = 1\nid = \"copied-foreign\"\nkind = \"cron\"\nname = \"Copied\"\nprompt = \"noop\"\nstatus = \"ACTIVE\"\nrrule = \"RRULE:FREQ=DAILY;BYHOUR=6;BYMINUTE=0\"\ncwds = [{:?}]\ncreated_at = 1796000000000\nupdated_at = 1796000000000\n",
            repo.to_string_lossy()
        ),
    )
    .unwrap();
    std::fs::write(copied_sidecar.join("ragon.toml"), "node = \"node-other\"\n").unwrap();

    // 2. Start primary `ragon web` with separate client device credential + authorized pairing.
    let primary_dir = scratch.0.join("primary");
    let primary_home = primary_dir.join("home");
    let primary_codex = primary_dir.join("codex");
    write_node_role(
        &primary_home,
        "node-primary",
        json!({ "name": "Primary", "auth": "primary" }),
    );
    write_paired_node_record(&primary_home, MEMBER_NODE_ID);
    let nodes_dir = primary_home.join(".config/dreamference/nodes");
    let direct_record = nodes_dir.join(format!("{MEMBER_NODE_ID}.json"));
    let fallback_record = nodes_dir.join("legacy-member.json");
    std::fs::write(nodes_dir.join("other.json"), "not JSON").unwrap();

    let primary = Server::new(Config::for_test(&primary_dir, primary_codex.clone(), 3100)).unwrap();
    let primary_api = Arc::new(Api::open(
        &primary_codex,
        "node-primary",
        Arc::default(),
        Arc::new(|| {}),
        Arc::new(|| false),
    ));
    assert!(install_automations(&primary, &primary_home, primary_api));

    // The browser's own credential on the primary: the node's owner session (a paired browser
    // device opens nothing now).
    let client_cookie = format!("{}={}", auth::SESSION_COOKIE, primary.mint_internal_session());
    // What the primary would send a member as its own credential: a device cookie the member
    // never paired.
    let (_client_dev_id, client_token) = auth::add_device(&primary.config.state_dir, "laptop-client").unwrap();
    let client_device_cookie = format!("ragon_device={client_token}");

    // Client credential must NOT authenticate directly against `node-member`.
    let wrong_hop = OwnerPairing {
        owner: "node-member".into(),
        node_id: Some(MEMBER_NODE_ID.into()),
        url: format!("https://localhost:{}", owner.port),
        device_cookie: client_device_cookie,
        ca_pem: Some(owner.ca_pem.clone()),
        account_id: None,
        require_node_pairing: Some(true),
    };
    save_owner_pairing(&primary.config.state_dir, &wrong_hop).unwrap();
    let (bad_status, _, _) = call_router(
        &primary,
        authed_req("GET", "/api/automations/index", &client_cookie, None),
    )
    .await;
    assert_eq!(bad_status, StatusCode::BAD_GATEWAY);

    // Register the scheduler alias with a dedicated member credential and an inline CA pin.
    let environment = Environment {
        home: primary_home.clone(),
        codex_home: primary_codex.clone(),
        ragon: primary_dir.join("no-ragon"),
        child_env: vec![],
    };
    let cookie_path = primary_dir.join("hop-cookie");
    auth::write_private(&cookie_path, &format!("ragon_device={owner_hop_token}\n")).unwrap();
    let ca_path = primary_dir.join("hop-ca.pem");
    std::fs::write(&ca_path, &owner.ca_pem).unwrap();
    let url = format!("https://localhost:{}", owner.port);
    let register = [
        "owner-pairing", "register", "node-member", MEMBER_NODE_ID, &url,
        cookie_path.to_str().unwrap(), ca_path.to_str().unwrap(),
    ].map(str::to_owned);
    assert_eq!(run_cli(&register, environment.clone()).await, 0);

    let owners_dir = primary.config.state_dir.join("owners");
    let owner_record = owners_dir.join("node-member.json");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(owners_dir.metadata().unwrap().permissions().mode() & 0o777, 0o700);
        assert_eq!(owner_record.metadata().unwrap().permissions().mode() & 0o777, 0o600);
    }
    let pairing: OwnerPairing = serde_json::from_slice(&std::fs::read(&owner_record).unwrap()).unwrap();
    assert_eq!(pairing.node_id.as_deref(), Some(MEMBER_NODE_ID));
    assert_eq!(pairing.require_node_pairing, Some(true));

    // A malformed unrelated record is harmless on both the direct and legacy lookup paths.
    // The target's own canonical file, when present, must still fail closed.
    std::fs::rename(&direct_record, &fallback_record).unwrap();
    std::fs::write(&direct_record, "not JSON").unwrap();
    let (st, _, _) = call_router(
        &primary,
        authed_req("GET", "/api/automations/index", &client_cookie, None),
    )
    .await;
    assert_eq!(st, StatusCode::SERVICE_UNAVAILABLE);
    std::fs::remove_file(&direct_record).unwrap();

    // 3. Create automation on `node-member` through primary's owner-scoped route.
    let (status, headers, created) = call_router(
        &primary,
        authed_req(
            "POST",
            "/api/automations/owners/node-member/entries",
            &client_cookie,
            Some(standalone_create("srv-task", &repo, Some("node-member"))),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{created}");
    assert_eq!(headers[NODE_ID_HEADER], "node-primary");
    let refused = created["error"].as_str().unwrap();
    assert!(refused.contains("cannot run on a node") && refused.contains("run on the primary, node-primary,"), "{refused}");
    let member_file = owner.server.config.codex_home.join("automations/srv-task/automation.toml");
    assert!(!member_file.exists());
    // One the node had before that rule stays listed, and can be changed and deleted.
    seed_member(&owner, standalone_create("srv-task", &repo, Some("node-member")));
    assert!(member_file.is_file());
    assert!(
        !primary_codex
            .join("automations/srv-task/automation.toml")
            .exists()
    );

    // 4. Primary index merges primary + verified `node-member` views and filters `copied-foreign`.
    let (status, _, index) = call_router(
        &primary,
        authed_req("GET", "/api/automations/index", &client_cookie, None),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{index}");
    assert_eq!(index["machine"], "node-primary");
    let ids: Vec<&str> = index["automations"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, vec!["srv-task"], "copied-foreign must be filtered: {index}");
    assert_eq!(index["automations"][0]["owner"], "node-member");
    assert_eq!(index["automations"][0]["foreign"], true);

    // 5. Unscoped mutations on primary for `srv-task` fail closed with 409 `owned by node-member`.
    for (method, path, body) in [
        ("PATCH", "/api/automations/srv-task", Some(json!({ "status": "PAUSED" }))),
        ("POST", "/api/automations/srv-task/run", Some(json!({}))),
        ("DELETE", "/api/automations/srv-task", None),
    ] {
        let (st, _, res) =
            call_router(&primary, authed_req(method, path, &client_cookie, body)).await;
        assert_eq!(st, StatusCode::CONFLICT, "{method} {path}: {res}");
        assert_eq!(res["error"], "owned by node-member");
    }

    // 6. Owner-scoped PATCH, manual RUN admission (`request_run` -> 202 receipt), and primary-local ID `owners`.
    let (st, _, patched) = call_router(
        &primary,
        authed_req(
            "PATCH",
            "/api/automations/owners/node-member/entries/srv-task",
            &client_cookie,
            Some(json!({ "name": "Updated member task" })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{patched}");
    assert_eq!(patched["automation"]["file"]["name"], "Updated member task");

    let (st, _, run_res) = call_router(
        &primary,
        authed_req(
            "POST",
            "/api/automations/owners/node-member/entries/srv-task/run",
            &client_cookie,
            Some(json!({})),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT, "{run_res}");
    assert!(run_res["error"].as_str().unwrap().contains("run on the primary, node-primary,"), "{run_res}");
    assert!(owner.control.take_requested().is_empty());

    // Primary-local automation with valid ID `owners` coexists with `/owners/<peer>/entries/...`.
    let (st, _, _) = call_router(
        &primary,
        authed_req(
            "POST",
            "/api/automations",
            &client_cookie,
            Some(standalone_create("owners", &repo, Some("node-primary"))),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let (st, _, local_owners_run) = call_router(
        &primary,
        authed_req(
            "POST",
            "/api/automations/owners/run",
            &client_cookie,
            Some(json!({})),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::ACCEPTED, "{local_owners_run}");
    assert_eq!(local_owners_run["accepted"], true);

    // 7. Offline owner serves `last_known` views on index read, and a change of one fails closed 503.
    owner.stop().await;
    let (st, _, offline_index) = call_router(
        &primary,
        authed_req("GET", "/api/automations/index", &client_cookie, None),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{offline_index}");
    assert!(
        offline_index["automations"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v["id"] == "srv-task" && v["owner"] == "node-member")
    );
    let (st, _, offline_patch) = call_router(
        &primary,
        authed_req(
            "PATCH",
            "/api/automations/owners/node-member/entries/srv-task",
            &client_cookie,
            Some(json!({ "status": "PAUSED" })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::SERVICE_UNAVAILABLE, "{offline_patch}");

    // 8. Removing the fleet record evicts the cache and refuses dispatch even if another node
    //    advertises the removed node's canonical ID as its display name.
    std::fs::rename(&fallback_record, &direct_record).unwrap();
    std::fs::remove_file(&direct_record).unwrap();
    std::fs::write(
        nodes_dir.join("legacy-other.json"),
        json!({"node": OTHER_NODE_ID, "name": MEMBER_NODE_ID, "user": "ragon"}).to_string(),
    ).unwrap();
    let (st, _, unpaired_index) = call_router(
        &primary,
        authed_req("GET", "/api/automations/index", &client_cookie, None),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(
        !unpaired_index["automations"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v["id"] == "srv-task")
    );
    let (st, _, unpaired_create) = call_router(
        &primary,
        authed_req(
            "POST",
            "/api/automations/owners/node-member/entries",
            &client_cookie,
            Some(standalone_create("another", &repo, Some("node-member"))),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN, "{unpaired_create}");
    assert_eq!(run_cli(&register, environment.clone()).await, 1);
    let remove = ["owner-pairing", "remove", "node-member"].map(str::to_owned);
    assert_eq!(run_cli(&remove, environment.clone()).await, 0);
    assert!(!owner_record.exists());
    assert_eq!(run_cli(&remove, environment).await, 0);
}

#[tokio::test]
async fn offline_uncached_owner_preserves_local_index() {
    let scratch = scratch("offline-cold-index");
    let primary_home = scratch.0.join("home");
    let codex_home = scratch.0.join("codex");
    write_node_role(
        &primary_home,
        "node-primary",
        json!({ "name": "Primary", "auth": "primary" }),
    );
    write_paired_node_record(&primary_home, MEMBER_NODE_ID);

    let owner = spawn_https_owner(&scratch.0, "node-member", "node-primary").await;
    let (_device_id, hop_token) =
        auth::add_device_of(&owner.server.config.state_dir, "primary-hop", auth::DeviceKind::Node).unwrap();
    // A bound socket without a listener reserves the port while refusing connections.
    let offline_socket = tokio::net::TcpSocket::new_v4().unwrap();
    offline_socket
        .bind((std::net::Ipv4Addr::LOCALHOST, 0).into())
        .unwrap();
    let offline_addr = offline_socket.local_addr().unwrap();
    let pairing = OwnerPairing {
        owner: "node-member".into(),
        node_id: Some(MEMBER_NODE_ID.into()),
        url: format!("https://{offline_addr}"),
        device_cookie: format!("ragon_device={hop_token}"),
        ca_pem: Some(owner.ca_pem.clone()),
        account_id: None,
        require_node_pairing: Some(true),
    };
    owner.stop().await;
    let contender = tokio::net::TcpSocket::new_v4().unwrap();
    let bind_error = contender
        .bind(offline_addr)
        .expect_err("the offline owner port must stay reserved");
    assert_eq!(bind_error.kind(), std::io::ErrorKind::AddrInUse);

    let primary = Server::new(Config::for_test(&scratch.0, codex_home.clone(), 3100)).unwrap();
    let control = Arc::new(Control::default());
    let api = Arc::new(Api::open(
        &codex_home,
        "node-primary",
        control.clone(),
        Arc::new(|| {}),
        Arc::new(|| false),
    ));
    assert!(install_automations(&primary, &primary_home, api));
    save_owner_pairing(&primary.config.state_dir, &pairing).unwrap();
    let cookie = format!("{}={}", auth::SESSION_COOKIE, primary.mint_internal_session());

    let (status, _, created) = call_router(
        &primary,
        authed_req(
            "POST",
            "/api/automations",
            &cookie,
            Some(standalone_create("local-job", &scratch.0, Some("node-primary"))),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{created}");

    for path in ["/api/automations", "/api/automations/index"] {
        let (status, _, index) = call_router(&primary, authed_req("GET", path, &cookie, None)).await;
        assert_eq!(status, StatusCode::OK, "{index}");
        assert_eq!(index["automations"][0]["id"], "local-job");
        assert_eq!(index["unavailable_owners"], json!(["node-member"]));
    }

    let (status, _, reply) = call_router(
        &primary,
        authed_req("POST", "/api/automations/local-job/run", &cookie, Some(json!({}))),
    )
    .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{reply}");
    assert!(control.take_requested().is_empty());
}

#[tokio::test]
async fn caller_permissions_tls_pin_and_indeterminate_responses_fail_closed_without_retry() {
    let scratch = scratch("security");
    let repo = scratch.0.join("repo");
    std::fs::create_dir_all(&repo).unwrap();

    // Stand-in accounts server for binding-key verification (`sk-ragon-bk1` = user `7` bound,
    // `sk-ragon-unbound` = `binding_verified: false`).
    let acct_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let acct_addr = acct_listener.local_addr().unwrap().to_string();
    tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = acct_listener.accept().await else {
                return;
            };
            tokio::spawn(async move {
                let mut buf = [0u8; 4096];
                let n = stream.read(&mut buf).await.unwrap_or(0);
                let text = String::from_utf8_lossy(&buf[..n]);
                let (status, body) = if text.contains("Authorization: Bearer sk-ragon-bk1") {
                    (
                        200,
                        json!({
                            "username": "ann",
                            "user_id": "7",
                            "role": "admin",
                            "key_name": "bridge-0123456789abcdef",
                            "binding_verified": true
                        }),
                    )
                } else if text.contains("Authorization: Bearer sk-ragon-unbound") {
                    (
                        200,
                        json!({
                            "username": "ann",
                            "user_id": "7",
                            "role": "admin",
                            "key_name": "bridge-0123456789abcdef",
                            "binding_verified": false
                        }),
                    )
                } else if text.contains("Authorization: Bearer jwt-session") {
                    // ann's browser session, as accounts_oauth.py answers it: no binding.
                    (
                        200,
                        json!({
                            "username": "ann",
                            "user_id": "7",
                            "role": "admin",
                            "binding_verified": false
                        }),
                    )
                } else if text.contains("Authorization: Bearer sk-ragon-own") {
                    (
                        200,
                        json!({
                            "username": "ann",
                            "user_id": "7",
                            "role": "admin",
                            "key_name": "laptop",
                            "binding_verified": false
                        }),
                    )
                } else {
                    (401, json!({ "error": "invalid_token" }))
                };
                let payload = body.to_string();
                let resp = format!(
                    "HTTP/1.1 {status} OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",
                    payload.len()
                );
                let _ = stream.write_all(resp.as_bytes()).await;
            });
        }
    });

    let owner = spawn_https_owner(&scratch.0, "node-member", "node-primary").await;
    let (owner_dev_id, owner_hop_token) =
        auth::add_device_of(&owner.server.config.state_dir, "primary-hop", auth::DeviceKind::Node).unwrap();

    // Member/secondary `ragon web` must fail closed on `/api/automations/index`, `/owners/...`, and foreign creates.
    let owner_cookie = format!("ragon_device={owner_hop_token}");
    let owner_req = |method: &str, uri: &str, body: Option<Value>| {
        let host = format!("127.0.0.1:{}", owner.port);
        let origin = format!("http://{host}");
        let mut b = Request::builder()
            .method(method)
            .uri(uri)
            .header(header::HOST, host)
            .header(header::COOKIE, &owner_cookie);
        if method != "GET" {
            b = b.header(header::ORIGIN, origin);
        }
        match body {
            Some(v) => b
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(v.to_string()))
                .unwrap(),
            None => b.body(Body::empty()).unwrap(),
        }
    };
    assert_eq!(
        call_router(&owner.server, owner_req("GET", "/api/automations/index", None))
            .await
            .0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        call_router(
            &owner.server,
            owner_req(
                "POST",
                "/api/automations/owners/other/entries",
                Some(standalone_create("x", &repo, Some("other")))
            )
        )
        .await
        .0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        call_router(
            &owner.server,
            owner_req(
                "POST",
                "/api/automations",
                Some(standalone_create("foreign-on-member", &repo, Some("node-primary")))
            )
        )
        .await
        .0,
        StatusCode::CONFLICT
    );
    // Nor does a node take one of its own, or start a run of one it has.
    for (uri, body) in [
        ("/api/automations", standalone_create("own-on-member", &repo, None)),
        ("/api/automations/old-job/run", json!({})),
    ] {
        let (status, _, refused) = call_router(&owner.server, owner_req("POST", uri, Some(body))).await;
        assert_eq!(status, StatusCode::CONFLICT, "{uri}: {refused}");
        assert!(refused["error"].as_str().unwrap().contains("run on the primary, node-primary,"), "{uri}: {refused}");
    }
    // The rest is about a user's own computer, which keeps its automations.
    write_node_role(&scratch.0.join("owner-node-member/home"), "node-member", json!({ "name": "node-member" }));

    // Primary setup serving account `7`.
    let primary_dir = scratch.0.join("primary");
    let primary_home = primary_dir.join("home");
    let primary_codex = primary_dir.join("codex");
    write_node_role(
        &primary_home,
        "node-primary",
        json!({ "name": "Primary", "auth": "primary" }),
    );
    let mut cfg = Config::for_test(&primary_dir, primary_codex.clone(), 3100);
    cfg.accounts_addr = acct_addr;
    let primary = Server::new(cfg).unwrap();
    std::fs::write(
        primary.config.state_dir.join("served-account.json"),
        r#"{"user_id":"7","username":"ann"}"#,
    )
    .unwrap();
    let primary_api = Arc::new(Api::open(
        &primary_codex,
        "node-primary",
        Arc::default(),
        Arc::new(|| {}),
        Arc::new(|| false),
    ));
    assert!(install_automations(&primary, &primary_home, primary_api));

    // The callers on the primary: device cookies that still open its API are the Signal bridges'
    // (a paired browser opens nothing any more), one with `control` and one with `watch`.
    let (_, ctl_tok) = auth::add_device(&primary.config.state_dir, "signal-ctl").unwrap();
    let ctl_cookie = format!("ragon_device={ctl_tok}");
    let (watch_id, watch_tok) = auth::add_device(&primary.config.state_dir, "signal-watch").unwrap();
    auth::set_scope(&primary.config.state_dir, &watch_id, auth::Scope::Watch).unwrap();
    let watch_cookie = format!("ragon_device={watch_tok}");

    save_owner_pairing(
        &primary.config.state_dir,
        &OwnerPairing {
            owner: "node-member".into(),
            node_id: None,
            url: format!("https://localhost:{}", owner.port),
            device_cookie: format!("ragon_device={owner_hop_token}"),
            ca_pem: Some(owner.ca_pem.clone()),
            account_id: Some("7".into()),
            require_node_pairing: Some(false),
        },
    )
    .unwrap();

    // Create `peer-job` on `node-member` via control device.
    assert_eq!(
        call_router(
            &primary,
            authed_req(
                "POST",
                "/api/automations/owners/node-member/entries",
                &ctl_cookie,
                Some(standalone_create("peer-job", &repo, Some("node-member"))),
            ),
        )
        .await
        .0,
        StatusCode::CREATED
    );

    // Unauthenticated & bad Origin requests fail closed before touching `PairedOwners`.
    let unauth = Request::builder()
        .method("GET")
        .uri("/api/automations/index")
        .header(header::HOST, PRIMARY_HOST)
        .body(Body::empty())
        .unwrap();
    assert_eq!(call_router(&primary, unauth).await.0, StatusCode::UNAUTHORIZED);

    let bad_origin = Request::builder()
        .method("POST")
        .uri("/api/automations/owners/node-member/entries/peer-job/run")
        .header(header::HOST, PRIMARY_HOST)
        .header(header::ORIGIN, "https://evil.example")
        .header(header::COOKIE, &ctl_cookie)
        .body(Body::from("{}"))
        .unwrap();
    assert_eq!(call_router(&primary, bad_origin).await.0, StatusCode::FORBIDDEN);

    // Watch device can read index, cannot mutate or run on owner.
    assert_eq!(
        call_router(
            &primary,
            authed_req("GET", "/api/automations/index", &watch_cookie, None)
        )
        .await
        .0,
        StatusCode::OK
    );
    assert_eq!(
        call_router(
            &primary,
            authed_req(
                "POST",
                "/api/automations/owners/node-member/entries/peer-job/run",
                &watch_cookie,
                Some(json!({})),
            )
        )
        .await
        .0,
        StatusCode::FORBIDDEN
    );

    // Binding key: unbound key refused 401; bound key (`sk-ragon-bk1`) can pause/resume/run on owner,
    // but CANNOT rewrite prompt, create, or delete on owner!
    let bearer_req = |method: &str, uri: &str, token: &str, body: Option<Value>| {
        let mut b = Request::builder()
            .method(method)
            .uri(uri)
            .header(header::HOST, PRIMARY_HOST)
            .header(header::AUTHORIZATION, format!("Bearer {token}"));
        if method != "GET" {
            b = b.header(header::ORIGIN, PRIMARY_ORIGIN);
        }
        match body {
            Some(v) => b
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(v.to_string()))
                .unwrap(),
            None => b.body(Body::empty()).unwrap(),
        }
    };
    assert_eq!(
        call_router(
            &primary,
            bearer_req("GET", "/api/automations/index", "sk-ragon-unbound", None)
        )
        .await
        .0,
        StatusCode::UNAUTHORIZED
    );
    // A person's session JWT or own key is accepted by Accounts but is no binding: the paired
    // owners' routes stay closed to it.
    for person in ["jwt-session", "sk-ragon-own"] {
        assert_eq!(
            call_router(&primary, bearer_req("GET", "/api/automations/index", person, None)).await.0,
            StatusCode::UNAUTHORIZED,
            "{person}"
        );
        assert_eq!(
            call_router(
                &primary,
                bearer_req(
                    "PATCH",
                    "/api/automations/owners/node-member/entries/peer-job",
                    person,
                    Some(json!({ "status": "PAUSED" })),
                )
            )
            .await
            .0,
            StatusCode::UNAUTHORIZED,
            "{person}"
        );
    }
    assert_eq!(
        call_router(
            &primary,
            bearer_req(
                "PATCH",
                "/api/automations/owners/node-member/entries/peer-job",
                "sk-ragon-bk1",
                Some(json!({ "status": "PAUSED" })),
            )
        )
        .await
        .0,
        StatusCode::OK
    );
    assert_eq!(
        call_router(
            &primary,
            bearer_req(
                "PATCH",
                "/api/automations/owners/node-member/entries/peer-job",
                "sk-ragon-bk1",
                Some(json!({ "status": "ACTIVE" })),
            )
        )
        .await
        .0,
        StatusCode::OK
    );
    assert_eq!(
        call_router(
            &primary,
            bearer_req(
                "PATCH",
                "/api/automations/owners/node-member/entries/peer-job",
                "sk-ragon-bk1",
                Some(json!({ "prompt": "hijacked prompt" })),
            )
        )
        .await
        .0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        call_router(
            &primary,
            bearer_req(
                "POST",
                "/api/automations/owners/node-member/entries/peer-job/run",
                "sk-ragon-bk1",
                Some(json!({})),
            )
        )
        .await
        .0,
        StatusCode::ACCEPTED
    );
    assert_eq!(
        call_router(
            &primary,
            bearer_req(
                "POST",
                "/api/automations/owners/node-member/entries",
                "sk-ragon-bk1",
                Some(standalone_create("bridge-create", &repo, Some("node-member"))),
            )
        )
        .await
        .0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        call_router(
            &primary,
            bearer_req(
                "DELETE",
                "/api/automations/owners/node-member/entries/peer-job",
                "sk-ragon-bk1",
                None,
            )
        )
        .await
        .0,
        StatusCode::UNAUTHORIZED
    );
    // Primary-local P5 `automation_update` mutations with `sk-ragon-bk1` succeed on unscoped local routes.
    assert_eq!(
        call_router(
            &primary,
            bearer_req(
                "POST",
                "/api/automations",
                "sk-ragon-bk1",
                Some(standalone_create("bridge-local", &repo, None)),
            )
        )
        .await
        .0,
        StatusCode::CREATED
    );
    assert_eq!(
        call_router(
            &primary,
            bearer_req(
                "PATCH",
                "/api/automations/bridge-local",
                "sk-ragon-bk1",
                Some(json!({ "prompt": "updated after phone YES" })),
            )
        )
        .await
        .0,
        StatusCode::OK
    );
    // A finished run of an automation whose phone reports are off: `desktop=1` opens its report to
    // a person's own session and to no phone bridge, by binding key, device cookie or `bridge=1`.
    let runs = primary_codex.join("ragon-automations/bridge-local/runs");
    std::fs::create_dir_all(&runs).unwrap();
    std::fs::write(
        runs.join("run-1.json"),
        json!({
            "run_id": "run-1",
            "automation_id": "bridge-local",
            "scheduled_at_ms": 1_000,
            "ended_at_ms": 2_000,
            "state": "done",
            "findings": true,
            "final_message": "the whole report"
        })
        .to_string(),
    )
    .unwrap();
    let person = format!("{}={}", auth::SESSION_COOKIE, primary.mint_internal_session());
    let code = auth::issue_login_code(&primary.config.state_dir).unwrap();
    let login = Request::builder()
        .uri(format!("/login?code={code}&bridge=1"))
        .header(header::HOST, PRIMARY_HOST)
        .body(Body::empty())
        .unwrap();
    let (_, headers, _) = call_router(&primary, login).await;
    let chat = headers[header::SET_COOKIE].to_str().unwrap().split(';').next().unwrap();
    let reports = "/api/automations/reports?after=0&desktop=1";
    for (who, request, whole) in [
        ("person", authed_req("GET", reports, &person, None), true),
        ("chat bridge", authed_req("GET", reports, chat, None), false),
        ("signal bridge", authed_req("GET", reports, &ctl_cookie, None), false),
        ("binding key", bearer_req("GET", reports, "sk-ragon-bk1", None), false),
    ] {
        let (status, _, body) = call_router(&primary, request).await;
        assert_eq!(status, StatusCode::OK, "{who}: {body}");
        assert_eq!(body["reports"].as_array().unwrap().len(), usize::from(whole), "{who}: {body}");
        assert_eq!(body.to_string().contains("the whole report"), whole, "{who}: {body}");
    }
    assert_eq!(
        call_router(
            &primary,
            bearer_req("DELETE", "/api/automations/bridge-local", "sk-ragon-bk1", None)
        )
        .await
        .0,
        StatusCode::OK
    );

    // Cross-account isolation: pairing bound to account `8` is invisible & forbidden to account `7`.
    save_owner_pairing(
        &primary.config.state_dir,
        &OwnerPairing {
            owner: "node-member".into(),
            node_id: None,
            url: format!("https://localhost:{}", owner.port),
            device_cookie: format!("ragon_device={owner_hop_token}"),
            ca_pem: Some(owner.ca_pem.clone()),
            account_id: Some("8".into()),
            require_node_pairing: Some(false),
        },
    )
    .unwrap();
    let (_, _, acct_filtered) = call_router(
        &primary,
        authed_req("GET", "/api/automations/index", &ctl_cookie, None),
    )
    .await;
    assert!(acct_filtered["automations"].as_array().unwrap().is_empty());
    assert_eq!(
        call_router(
            &primary,
            authed_req(
                "POST",
                "/api/automations/owners/node-member/entries",
                &ctl_cookie,
                Some(standalone_create("denied-acct", &repo, Some("node-member"))),
            )
        )
        .await
        .0,
        StatusCode::FORBIDDEN
    );

    // Wrong TLS CA pin fails closed with 502.
    let (other_ca_pem, _) = make_tls_bundle(&scratch.0.join("other-ca"), "localhost");
    save_owner_pairing(
        &primary.config.state_dir,
        &OwnerPairing {
            owner: "node-member".into(),
            node_id: None,
            url: format!("https://localhost:{}", owner.port),
            device_cookie: format!("ragon_device={owner_hop_token}"),
            ca_pem: Some(other_ca_pem),
            account_id: Some("7".into()),
            require_node_pairing: Some(false),
        },
    )
    .unwrap();
    assert_eq!(
        call_router(
            &primary,
            authed_req(
                "POST",
                "/api/automations/owners/node-member/entries",
                &ctl_cookie,
                Some(standalone_create("wrong-ca", &repo, Some("node-member"))),
            )
        )
        .await
        .0,
        StatusCode::BAD_GATEWAY
    );

    // Restore CA pin, then revoke hop device on owner -> dispatch relays 401 fail-closed!
    save_owner_pairing(
        &primary.config.state_dir,
        &OwnerPairing {
            owner: "node-member".into(),
            node_id: None,
            url: format!("https://localhost:{}", owner.port),
            device_cookie: format!("ragon_device={owner_hop_token}"),
            ca_pem: Some(owner.ca_pem.clone()),
            account_id: Some("7".into()),
            require_node_pairing: Some(false),
        },
    )
    .unwrap();
    auth::revoke_device_by_id(&owner.server.config.state_dir, &owner_dev_id).unwrap();
    assert_eq!(
        call_router(
            &primary,
            authed_req(
                "POST",
                "/api/automations/owners/node-member/entries",
                &ctl_cookie,
                Some(standalone_create("revoked-hop", &repo, Some("node-member"))),
            )
        )
        .await
        .0,
        StatusCode::UNAUTHORIZED
    );
    owner.stop().await;
    remove_owner_pairing(&primary.config.state_dir, "node-member").unwrap();

    // Indeterminate responses (disconnect, truncated Content-Length, incomplete chunked trailer,
    // missing x-ragon-node-id) MUST fail closed with 502 and send ONCE (attempts == 1, zero retries).
    let replies: Arc<Mutex<Vec<Vec<u8>>>> = Arc::new(Mutex::new(vec![
        // 1. Immediate EOF after reading request
        Vec::new(),
        // 2. Truncated Content-Length 202
        b"HTTP/1.1 202 Accepted\r\nx-ragon-node-id: flaky-owner\r\nContent-Type: application/json\r\nContent-Length: 99\r\n\r\n{\"accepted\":true,\"run_id\":\"r1\"}".to_vec(),
        // 3. Truncated chunked 202 (missing final CRLF after trailer)
        b"HTTP/1.1 202 Accepted\r\nx-ragon-node-id: flaky-owner\r\nTransfer-Encoding: chunked\r\n\r\n1f\r\n{\"accepted\":true,\"run_id\":\"r1\"}\r\n0\r\nX-Test: 1\r\n".to_vec(),
        // 4. Complete 201 missing x-ragon-node-id destination header
        b"HTTP/1.1 201 Created\r\nContent-Type: application/json\r\nContent-Length: 55\r\n\r\n{\"automation\":{\"id\":\"t\",\"owner\":\"flaky-owner\"}}".to_vec(),
    ]));
    let attempts = Arc::new(AtomicUsize::new(0));
    let flaky_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let flaky_port = flaky_listener.local_addr().unwrap().port();
    let replies_bg = replies.clone();
    let attempts_bg = attempts.clone();
    tokio::spawn(async move {
        loop {
            let Ok((mut s, _)) = flaky_listener.accept().await else {
                return;
            };
            attempts_bg.fetch_add(1, Ordering::SeqCst);
            let next = replies_bg.lock().unwrap().remove(0);
            tokio::spawn(async move {
                let mut req_buf = [0u8; 4096];
                let _ = s.read(&mut req_buf).await;
                if !next.is_empty() {
                    let _ = s.write_all(&next).await;
                }
            });
        }
    });

    save_owner_pairing(
        &primary.config.state_dir,
        &OwnerPairing {
            owner: "flaky-owner".into(),
            node_id: None,
            url: format!("http://127.0.0.1:{flaky_port}"),
            device_cookie: "ragon_device=loopback-hop".into(),
            ca_pem: None,
            account_id: Some("7".into()),
            require_node_pairing: Some(false),
        },
    )
    .unwrap();

    for expected_attempts in 1..=4 {
        let (st, _, res) = call_router(
            &primary,
            authed_req(
                "POST",
                "/api/automations/owners/flaky-owner/entries",
                &ctl_cookie,
                Some(standalone_create("once-only", &repo, Some("flaky-owner"))),
            ),
        )
        .await;
        assert_eq!(st, StatusCode::BAD_GATEWAY, "attempt {expected_attempts}: {res}");
        assert_eq!(
            attempts.load(Ordering::SeqCst),
            expected_attempts,
            "dispatch must never retry an indeterminate response"
        );
    }

    // A node of the cluster takes calls from no other machine and runs no automation: the
    // primary's own list goes on without it, and a call meant for it says why.
    let closed_home = scratch.0.join("closed/home");
    write_node_role(&closed_home, "flaky-owner", json!({ "primary": "node-primary" }));
    let certificates = ragon_remote_node::cluster_certificate::directory(&closed_home);
    std::fs::create_dir_all(&certificates).unwrap();
    for name in ["node.pem", "trust.pem"] {
        std::fs::write(certificates.join(name), "x").unwrap();
    }
    let closed_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let closed_port = closed_listener.local_addr().unwrap().port();
    let closed = Server::new(Config::for_test(&scratch.0.join("closed"), closed_home.join(".ragon"), closed_port)).unwrap();
    closed.primary.follow(&closed_home);
    // The router is given no peer, so the primary counts as another machine, as it is.
    tokio::spawn(async move { axum::serve(closed_listener, server::router(closed)).await });
    save_owner_pairing(
        &primary.config.state_dir,
        &OwnerPairing {
            owner: "flaky-owner".into(),
            node_id: None,
            url: format!("http://127.0.0.1:{closed_port}"),
            device_cookie: "ragon_device=loopback-hop".into(),
            ca_pem: None,
            account_id: Some("7".into()),
            require_node_pairing: Some(false),
        },
    )
    .unwrap();
    let (st, _, res) = call_router(&primary, authed_req("GET", "/api/automations", &ctl_cookie, None)).await;
    assert_eq!(st, StatusCode::OK, "{res}");
    let create = authed_req(
        "POST",
        "/api/automations/owners/flaky-owner/entries",
        &ctl_cookie,
        Some(standalone_create("on-a-node", &repo, Some("flaky-owner"))),
    );
    let (st, _, res) = call_router(&primary, create).await;
    assert_eq!((st, res.pointer("/error/code").and_then(Value::as_str)), (StatusCode::FORBIDDEN, Some("primary_only")), "{res}");

    // Corrupt `node-advertise.json` fails closed with 503.
    std::fs::write(
        primary_home.join(".config/dreamference/node-advertise.json"),
        "{not-json",
    )
    .unwrap();
    assert_eq!(
        call_router(
            &primary,
            authed_req("GET", "/api/automations", &ctl_cookie, None)
        )
        .await
        .0,
        StatusCode::SERVICE_UNAVAILABLE
    );
}

/// Tracker #2507: a machine that was the primary of the cluster still has a certificate with the
/// cluster's names. The credential of an owner goes to the node of that pairing, and to no other.
#[tokio::test]
async fn an_owners_credential_never_reaches_a_former_primary() {
    use rcgen::{BasicConstraints, CertificateParams, DnType, IsCa, Issuer, KeyPair};

    let scratch = scratch("former");
    let home = scratch.0.join("home");
    write_node_role(&home, "node-primary", json!({ "name": "Primary", "auth": "primary" }));
    write_paired_node_record(&home, MEMBER_NODE_ID);
    let codex = scratch.0.join("codex");
    let primary = Server::new(Config::for_test(&scratch.0, codex.clone(), 3100)).unwrap();
    let api = Api::open(&codex, "node-primary", Arc::default(), Arc::new(|| {}), Arc::new(|| false));
    assert!(install_automations(&primary, &home, Arc::new(api)));
    let cookie = format!("{}={}", auth::SESSION_COOKIE, primary.mint_internal_session());

    let mut params = CertificateParams::default();
    params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    let key = KeyPair::generate().unwrap();
    let ca = params.self_signed(&key).unwrap().pem();
    let issuer = Issuer::new(params, key);
    let pin = codex.join("nodes").join(MEMBER_NODE_ID).join("ca.pem");
    std::fs::create_dir_all(pin.parent().unwrap()).unwrap();
    std::fs::write(&pin, &ca).unwrap();

    // The authority from the node's pin, and the one written into the pairing.
    for ca_pem in [None, Some(ca)] {
        for (node, reached) in [(MEMBER_NODE_ID, true), (OTHER_NODE_ID, false)] {
            let dir = scratch.0.join(node);
            let key = KeyPair::generate().unwrap();
            let mut params = CertificateParams::new(vec!["localhost".into(), format!("{node}.node.ragon.internal")]).unwrap();
            params.distinguished_name.push(DnType::OrganizationName, "ragon-primary");
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("server.pem"), params.signed_by(&key, &issuer).unwrap().pem()).unwrap();
            std::fs::write(dir.join("server.key"), key.serialize_pem()).unwrap();
            let acceptor = tokio_rustls::TlsAcceptor::from(tls::load(&dir).unwrap().unwrap());
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let port = listener.local_addr().unwrap().port();
            let sent = Arc::new(AtomicUsize::new(0));
            let count = sent.clone();
            let machine = tokio::spawn(async move {
                while let Ok((tcp, _)) = listener.accept().await {
                    let Ok(mut tls) = acceptor.accept(tcp).await else { continue };
                    count.fetch_add(tls.read(&mut [0u8; 4096]).await.unwrap_or(0), Ordering::SeqCst);
                    let _ = tls.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}").await;
                    let _ = tls.shutdown().await;
                }
            });
            let pairing = OwnerPairing {
                owner: "node-member".into(),
                node_id: Some(MEMBER_NODE_ID.into()),
                url: format!("https://localhost:{port}"),
                device_cookie: "ragon_device=a-credential".into(),
                ca_pem: ca_pem.clone(),
                account_id: None,
                require_node_pairing: Some(true),
            };
            save_owner_pairing(&primary.config.state_dir, &pairing).unwrap();
            call_router(&primary, authed_req("GET", "/api/automations/index", &cookie, None)).await;
            assert_eq!(sent.load(Ordering::SeqCst) > 0, reached, "{node}, pinned in the pairing: {}", ca_pem.is_some());
            machine.abort();
        }
    }
}
