//! First launch of the Telegram Mini App against the real `ragon web` with accounts on.
//!
//! The shipped web server runs on loopback TCP with a configured HTTPS front, the node's
//! `ragon chat` folder holds the bot token and the shipped bindings file binds Telegram ids to
//! accounts, and the shipped accounts service stands behind it. The launching webview is played by
//! raw HTTP requests carrying what Telegram's webview and the front proxy send (`Host`, `Origin`,
//! `initData` signed with the bot token by an independent HMAC in Python). Nothing answers for the
//! web server: the launch check sends a first launch to sign in, and the retired launch pairing
//! (the route and the bot's approval through the authenticated bridge) hands out no credential.
//!
//! Gated: `RAGON_E2E_MESSENGERS=1` (see `real_web.rs`).

mod real;

use ragon_chat::bindings::Binding;
use ragon_chat::bindings::Bindings;
use ragon_chat::agent::AgentHandle;
use ragon_chat::agent::WebTarget;
use real::Fixture;
use real::enabled;
use real::fixture_with;
use real::python;
use serde_json::Value;
use serde_json::json;
use tokio::io::AsyncReadExt;
use tokio::io::AsyncWriteExt;

const FRONT: &str = "node.example.ts.net";
const TOKEN: &str = "7000:e2e-bot-token";

fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs()
}

/// `initData` as Telegram signs it: `hash` = HMAC(HMAC("WebAppData", token), sorted `k=v` lines).
fn init_data(token: &str, user: i64, auth_date: u64) -> String {
    let script = "import hmac,hashlib,sys,urllib.parse as u\n\
        token,user,date=sys.argv[1],sys.argv[2],sys.argv[3]\n\
        fields={'auth_date':date,'user':'{\"id\":'+user+'}'}\n\
        check='\\n'.join(f'{k}={v}' for k,v in sorted(fields.items()))\n\
        secret=hmac.new(b'WebAppData',token.encode(),hashlib.sha256).digest()\n\
        fields['hash']=hmac.new(secret,check.encode(),hashlib.sha256).hexdigest()\n\
        print(u.urlencode(fields,quote_via=u.quote))";
    let out = python().args(["-c", script, token, &user.to_string(), &auth_date.to_string()]).output().unwrap();
    assert!(out.status.success(), "signing failed: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8(out.stdout).unwrap().trim().to_string()
}

struct Reply {
    status: u16,
    headers: String,
    body: String,
}

async fn http(fx: &Fixture, method: &str, path: &str, host: &str, extra: &[(&str, String)], body: Option<Value>) -> Reply {
    let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", fx.port)).await.unwrap();
    let payload = body.map(|body| body.to_string()).unwrap_or_default();
    let mut request = format!("{method} {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n");
    for (name, value) in extra {
        request.push_str(&format!("{name}: {value}\r\n"));
    }
    if method == "POST" {
        request.push_str(&format!("Content-Type: application/json\r\nContent-Length: {}\r\n", payload.len()));
    }
    request.push_str("\r\n");
    request.push_str(&payload);
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).await.unwrap();
    let text = String::from_utf8_lossy(&raw).to_string();
    let (head, body) = text.split_once("\r\n\r\n").unwrap_or((&text, ""));
    let status = head.split_whitespace().nth(1).and_then(|code| code.parse().ok()).unwrap_or(0);
    Reply { status, headers: head.to_string(), body: body.to_string() }
}

fn json_of(reply: &Reply) -> Value {
    // Chunked or not, the JSON object is the part between the first `{` and the last `}`.
    match (reply.body.find('{'), reply.body.rfind('}')) {
        (Some(start), Some(end)) if start < end => serde_json::from_str(&reply.body[start..=end]).unwrap_or(Value::Null),
        _ => Value::Null,
    }
}

fn origin() -> (&'static str, String) {
    ("Origin", format!("https://{FRONT}"))
}

/// A Mini App's first launch: the front serves the page script and the launch check sends an
/// uncredentialed webview to the sign-in form. Launch pairing is retired (the Mini App signs in
/// with the account's username and password): the launch-pair route answers 410 and hands out no
/// credential for any `initData`, and the bridge's authenticated approval (what the hub's
/// `launch_pair_decide` sends) is refused too, so nothing becomes claimable.
#[tokio::test(flavor = "multi_thread")]
async fn a_first_launch_is_sent_to_sign_in_and_launch_pairing_is_retired_even_for_the_bridge() {
    if !enabled() {
        return;
    }
    let fx = fixture_with("tgapp", "alice", Some(FRONT)).await;
    // The home's account has a name (`ragon web` writes both), and the bot is Telegram's.
    std::fs::write(fx.state.join("served-account.json"), json!({ "user_id": fx.users["alice"]["user_id"], "username": "alice" }).to_string()).unwrap();
    let chat = fx.dir.join("home").join("chat");
    std::fs::create_dir_all(&chat).unwrap();
    std::fs::write(chat.join("telegram.json"), json!({ "token": TOKEN, "consented": 1, "users": [99] }).to_string()).unwrap();
    let mut bindings = Bindings::default();
    bindings.bind("telegram", "42", Binding { username: "alice".into(), key: fx.key("alice"), chat: "telegram:42".into() });
    bindings.bind("telegram", "43", Binding { username: "bob".into(), key: fx.key("bob"), chat: "telegram:43".into() });
    bindings.save(&chat).unwrap();

    // The page script is served on the front's name only, and no longer pairs.
    let on_front = http(&fx, "GET", "/bridge.js", FRONT, &[], None).await;
    assert_eq!(on_front.status, 200, "bridge.js on the front: {}", on_front.headers);
    assert!(on_front.body.contains("/api/telegram/check"), "the page script is not bridge.js");
    assert!(!on_front.body.contains("launch-pair"), "bridge.js still pairs");
    assert_eq!(http(&fx, "GET", "/bridge.js", "127.0.0.1", &[], None).await.status, 421, "bridge.js is served off the front");

    // A first launch has no credential: the check answers 401, which sends the page to sign in.
    let good = init_data(TOKEN, 42, now());
    let check = http(&fx, "POST", "/api/telegram/check", FRONT, &[origin()], Some(json!({ "initData": good }))).await;
    assert_eq!(check.status, 401, "{}", check.body);

    // Launch pairing is retired: the route answers 410 for the bound user, and for every refused
    // kind of launch, and records and hands out nothing.
    for (what, data) in [
        ("bound user", good.clone()),
        ("forged", good.replace("hash=", "hash=00")),
        ("another account's user", init_data(TOKEN, 43, now())),
    ] {
        let pair = http(&fx, "POST", "/api/telegram/launch-pair", FRONT, &[origin()], Some(json!({ "initData": data }))).await;
        assert_eq!(pair.status, 410, "{what}: launch pairing is not retired: {}", pair.body);
        assert!(!pair.headers.to_ascii_lowercase().contains("set-cookie"), "{what}: a credential from a retired pairing");
        assert!(json_of(&pair).get("pending").is_none(), "{what}: a pending request was recorded: {}", pair.body);
    }

    // The bot's Approve callback through the authenticated bridge is refused as well, so nothing
    // becomes claimable; the pending list is gone for the bridge's poller.
    let bridge = fx.link("alice");
    let approved = bridge.web_request("POST", "/api/telegram/pending-pairs/approve", Some(json!({ "id": "anything" }))).await;
    assert!(approved.is_err(), "the retired approval route answered: {approved:?}");
    let listed = bridge.web_request("GET", "/api/telegram/pending-pairs", None).await;
    assert!(listed.is_err(), "the retired pending list answered: {listed:?}");
    // The route still demands the bridge's key: a made-up one is refused too.
    let (forged, commands) = AgentHandle::channel();
    let (events, _events) = tokio::sync::mpsc::unbounded_channel();
    tokio::spawn(ragon_chat::agent::run_link(WebTarget { state: fx.state.clone(), ragon: None, key: Some("sk-ragon-not-a-key".into()) }, commands, events));
    assert!(forged.web_request("POST", "/api/telegram/pending-pairs/approve", Some(json!({ "id": "anything" }))).await.is_err(), "a made-up key reached the approval route");
}
