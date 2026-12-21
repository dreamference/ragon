//! First launch of the Telegram Mini App against the real `ragon web` with accounts on.
//!
//! The shipped web server runs on loopback TCP with a configured HTTPS front, the node's
//! `ragon chat` folder holds the bot token and the shipped bindings file binds Telegram ids to
//! accounts, and the shipped accounts service stands behind it. The launching webview is played by
//! raw HTTP requests carrying what Telegram's webview and the front proxy send (`Host`, `Origin`,
//! `initData` signed with the bot token by an independent HMAC in Python). Nothing answers for the
//! web server: a forged, stale, unbound or other account's launch is refused by the real routes,
//! and the device credential is handed out once, only after the bot's approval.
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

/// A Mini App's first launch: the front serves the page script and the launch check refuses an
/// unpaired webview; a forged, stale, unbound or other account's `initData` is refused; the bound
/// user's launch waits for the bot's approval, and then the device credential comes once and
/// opens the app.
#[tokio::test(flavor = "multi_thread")]
async fn a_first_launch_waits_for_the_bots_approval_and_then_gets_one_device_credential() {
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

    // The page script is served on the front's name only.
    let on_front = http(&fx, "GET", "/bridge.js", FRONT, &[], None).await;
    assert_eq!(on_front.status, 200, "bridge.js on the front: {}", on_front.headers);
    assert!(on_front.body.contains("launch-pair"), "the page script is not bridge.js");
    assert_eq!(http(&fx, "GET", "/bridge.js", "127.0.0.1", &[], None).await.status, 421, "bridge.js is served off the front");

    // A first launch has no credential: the check answers 401, which sends bridge.js to pairing.
    let good = init_data(TOKEN, 42, now());
    let check = http(&fx, "POST", "/api/telegram/check", FRONT, &[origin()], Some(json!({ "initData": good }))).await;
    assert_eq!(check.status, 401, "{}", check.body);

    // Refused launches: forged hash, stale, the legacy list's user (accounts mode ignores it), a
    // user bound to another account, and another bot's signature.
    let forged = good.replace("hash=", "hash=00");
    let stale = init_data(TOKEN, 42, now() - 7 * 24 * 3600);
    for (what, data) in [
        ("forged", forged),
        ("stale", stale),
        ("legacy-list user", init_data(TOKEN, 99, now())),
        ("another account's user", init_data(TOKEN, 43, now())),
        ("another bot's token", init_data("1:other", 42, now())),
    ] {
        let refused = http(&fx, "POST", "/api/telegram/launch-pair", FRONT, &[origin()], Some(json!({ "initData": data }))).await;
        assert_eq!(refused.status, 403, "{what} launch was not refused: {}", refused.body);
    }
    // Only the front, and only from the front's origin.
    let off_front = http(&fx, "POST", "/api/telegram/launch-pair", "127.0.0.1", &[("Origin", "https://127.0.0.1".into())], Some(json!({ "initData": good }))).await;
    assert_eq!(off_front.status, 421, "launch pairing off the front: {}", off_front.body);
    let foreign = http(&fx, "POST", "/api/telegram/launch-pair", FRONT, &[("Origin", "https://evil.example".into())], Some(json!({ "initData": good }))).await;
    assert_eq!(foreign.status, 403, "{}", foreign.body);

    // The bound user's launch is recorded and waits.
    let pair = http(&fx, "POST", "/api/telegram/launch-pair", FRONT, &[origin()], Some(json!({ "initData": good }))).await;
    assert_eq!(pair.status, 200, "{}", pair.body);
    let pending = json_of(&pair)["pending"].as_str().expect("a pending id").to_string();
    let path = format!("/api/telegram/launch-pair?pending={pending}");
    let poll = |data: String| {
        let (fx, path) = (&fx, path.clone());
        async move { http(fx, "GET", &path, FRONT, &[origin(), ("X-Telegram-Init-Data", data)], None).await }
    };
    let waiting = poll(good.clone()).await;
    assert_eq!(json_of(&waiting)["status"], "pending", "{}", waiting.body);
    assert!(!waiting.headers.to_ascii_lowercase().contains("set-cookie"), "a credential before the approval");
    // Another webview's initData cannot claim this request.
    let other = poll(init_data(TOKEN, 42, now() + 1)).await;
    assert_eq!(other.status, 403, "{}", other.body);

    // The bot's Approve callback: the bridge's authenticated call to the web route (what the hub's
    // `launch_pair_decide` sends), not the storage helper. A made-up key is refused and leaves the
    // request pending; the bound account's key approves it.
    let (forged, commands) = AgentHandle::channel();
    let (events, _events) = tokio::sync::mpsc::unbounded_channel();
    tokio::spawn(ragon_chat::agent::run_link(WebTarget { state: fx.state.clone(), ragon: None, key: Some("sk-ragon-not-a-key".into()) }, commands, events));
    assert!(forged.web("/api/telegram/pending-pairs/approve", Some(json!({ "id": pending }))).await.is_err(), "a made-up key approved the pairing");
    assert_eq!(json_of(&poll(good.clone()).await)["status"], "pending", "the request left pending without a valid approval");
    let bridge = fx.link("alice");
    let answer = bridge.web("/api/telegram/pending-pairs/approve", Some(json!({ "id": pending }))).await;
    assert!(answer.is_ok(), "the bridge's approval was refused: {answer:?}");
    let approved = poll(good.clone()).await;
    assert_eq!(json_of(&approved)["status"], "approved", "{}", approved.body);
    let cookie = approved
        .headers
        .lines()
        .find_map(|line| line.to_ascii_lowercase().starts_with("set-cookie:").then(|| line[11..].trim().split(';').next().unwrap().to_string()))
        .expect("the device credential");
    assert!(cookie.starts_with("ragon_device="), "{cookie}");
    // Once: the same request does not hand it out again.
    assert_ne!(json_of(&poll(good.clone()).await)["status"], "approved", "the credential was handed out twice");

    // The credential opens the app: the check now says the launch is the bot's paired user.
    let opened = http(&fx, "POST", "/api/telegram/check", FRONT, &[origin(), ("Cookie", cookie.clone())], Some(json!({ "initData": good }))).await;
    assert_eq!(opened.status, 200, "{}", opened.body);
    assert_eq!(json_of(&opened)["ok"], true, "{}", opened.body);
    // A paired device does not ask for a second credential.
    let again = http(&fx, "POST", "/api/telegram/launch-pair", FRONT, &[origin(), ("Cookie", cookie)], Some(json!({ "initData": good }))).await;
    assert_eq!(again.status, 403, "{}", again.body);
}
