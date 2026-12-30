//! The `ragon chat` commands the operator types, run through `run_cli`, with what they print and what they leave
//! on disk. The commands print to the process's own streams, so this test runs itself again as a child process
//! and reads what the child wrote.
use std::path::Path;
use std::path::PathBuf;
use std::process::Command;
use std::process::Stdio;

use ragon_chat::bindings::Binding;
use ragon_chat::bindings::Bindings;
use ragon_chat::cli::Environment;
use ragon_chat::cli::SupervisedDirs;
use ragon_chat::cli::run_cli_with_browse_supervised;
use ragon_chat::grouplog;
use ragon_chat::hooks;
use ragon_chat::hooks::HooksConfig;
use ragon_chat::kakao::KakaoConfig;
use ragon_chat::relay_client::ClientConfig;
use ragon_chat::relay_client::Endpoint;
use ragon_chat::store::WecomConfig;

const CHILD_HOME: &str = "RAGON_TEST_OPERATOR_HOME";
const FIXTURE_PRIMARY_ID: &str = "7c1e0c7a-58a4-4b0c-9a7e-0d7a54f6b001";
const FIXTURE_PRIMARY_NAME: &str = "fixture-primary";
const CHILD_ARGS: &str = "RAGON_TEST_OPERATOR_ARGS";
const CHILD_STATE: &str = "RAGON_TEST_OPERATOR_STATE";

fn environment(home: &Path) -> Environment {
    Environment { codex_home: home.join(".ragon"), home: home.to_path_buf(), ragon: home.join("no-ragon"), accounts: Some(false) }
}

/// The child's side: run the command on the folder the parent prepared, and say how it ended.
#[tokio::test]
async fn child_runs_the_command() {
    let Some(home) = std::env::var_os(CHILD_HOME) else { return };
    let args: Vec<String> = std::env::var(CHILD_ARGS).unwrap().split('\n').map(str::to_owned).collect();
    let browse = |id: &str| (id == FIXTURE_PRIMARY_ID).then(|| FIXTURE_PRIMARY_NAME.to_owned());
    let dirs = SupervisedDirs { state_dir: std::env::var_os(CHILD_STATE).map(PathBuf::from), ..Default::default() };
    let code = run_cli_with_browse_supervised(&args, environment(Path::new(&home)), dirs, &browse).await;
    println!("\nEXIT={code}");
}

/// A scratch home, removed when dropped. `messenger_groups` is on, as the WeCom and relay commands ask.
struct Home(tempfile::TempDir);

impl Home {
    fn new() -> Home {
        let home = tempfile::tempdir().unwrap();
        let settings = home.path().join(".config/dreamference");
        std::fs::create_dir_all(&settings).unwrap();
        std::fs::write(settings.join("config.toml"), "[features]\nmessenger_groups = true\n").unwrap();
        std::fs::create_dir_all(environment(home.path()).dir()).unwrap();
        Home(home)
    }

    fn dir(&self) -> PathBuf {
        environment(self.0.path()).dir()
    }

    fn child(&self, words: &[&str]) -> Command {
        let mut child = Command::new(std::env::current_exe().unwrap());
        child
            .args(["child_runs_the_command", "--exact", "--nocapture", "--test-threads=1"])
            .env(CHILD_HOME, self.0.path())
            .env(CHILD_ARGS, words.join("\n"))
            // Where a Windows node's service keeps its role: the machine's own must not reach the test.
            .env("ProgramData", self.0.path().join("ProgramData"));
        child
    }

    /// Runs `ragon chat <words>`: its exit code, and everything it printed.
    fn run(&self, words: &[&str]) -> (i32, String) {
        ended(self.child(words).stdin(Stdio::null()).output().unwrap())
    }
}

fn ended(output: std::process::Output) -> (i32, String) {
    let text = format!("{}{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
    let code = text.lines().find_map(|line| line.strip_prefix("EXIT=")).unwrap_or_else(|| panic!("the command did not end: {text}"));
    (code.parse().unwrap(), text.clone())
}

fn bound(username: &str, chat: &str) -> Binding {
    Binding { username: username.into(), key: "sk-secret".into(), chat: chat.into() }
}

fn files_named(under: &Path, name: &str) -> usize {
    let Ok(entries) = std::fs::read_dir(under) else { return 0 };
    entries
        .flatten()
        .map(|entry| {
            let here = usize::from(entry.file_name() == name);
            here + if entry.path().is_dir() { files_named(&entry.path(), name) } else { 0 }
        })
        .sum()
}

#[test]
#[ignore = "bug #4834"]
fn secondary_status_names_primary() {
    let home = Home::new();
    let role = home.0.path().join(".config/dreamference/node-advertise.json");
    std::fs::write(role, serde_json::json!({ "primary": FIXTURE_PRIMARY_ID }).to_string()).unwrap();

    // Use scratch supervisor state so status never queries the host's service manager.
    let run = |words: &[&str]| {
        let output = home.child(words)
            .env(CHILD_STATE, home.0.path().join("node"))
            .stdin(Stdio::null())
            .output()
            .unwrap();
        ended(output)
    };
    let (start_code, start_text) = run(&["start"]);
    assert_eq!(start_code, 2, "{start_text}");
    assert!(start_text.contains(FIXTURE_PRIMARY_NAME), "{start_text}");

    let (status_code, status_text) = run(&["status"]);
    assert_eq!(status_code, 0, "{status_text}");
    assert!(
        status_text.contains(&format!("Phone bridges run on the primary {FIXTURE_PRIMARY_NAME}."))
            && !status_text.contains("not running (`ragon chat start`)"),
        "secondary status should direct the operator to {FIXTURE_PRIMARY_NAME}: {status_text}",
    );
}

#[test]
fn kakao_pair_users_remove_and_off_work_on_the_saved_setup() {
    let home = Home::new();
    let dir = home.dir();
    let (code, shown) = home.run(&["kakao", "pair"]);
    assert!(code == 1 && shown.contains("KakaoTalk is off"), "{shown}");

    KakaoConfig {
        bot_id: "bot".into(),
        consented: 1,
        setup_id: "setup".into(),
        pairing_revision: 0,
        users: ["first-key".to_string(), "second-key".to_string()].into(),
        callback_hosts: Vec::new(),
    }
    .save(&dir)
    .unwrap();
    let (code, shown) = home.run(&["kakao", "pair"]);
    assert_eq!(code, 0, "{shown}");
    let pairing = shown.lines().find_map(|line| line.trim().strip_prefix("/pair ")).unwrap_or_else(|| panic!("no code: {shown}"));
    assert!(pairing.len() == 8 && pairing.bytes().all(|c| c.is_ascii_digit()), "{shown}");
    // The printed code is the one that is waiting to be redeemed.
    let waiting = ragon_web_server::auth::sha256_hex(pairing);
    assert_eq!(files_named(home.0.path(), &waiting), 1, "the printed code is not on disk");

    let (code, shown) = home.run(&["kakao", "users"]);
    assert!(code == 0 && shown.contains("first-key\n") && shown.contains("second-key\n"), "{shown}");

    let (code, shown) = home.run(&["kakao", "remove", "first-key"]);
    assert_eq!(code, 0, "{shown}");
    assert_eq!(KakaoConfig::load(&dir).unwrap().users.into_iter().collect::<Vec<_>>(), ["second-key"]);
    let (_, shown) = home.run(&["kakao", "users"]);
    assert!(!shown.contains("first-key") && shown.contains("second-key\n"), "{shown}");

    // Once a chat is bound to an account, the bindings are the paired users.
    let mut bindings = Bindings::default();
    bindings.bind("kakao", "bound-key", bound("ada", "kakao:bound-key"));
    bindings.bind("kakao", "kept-key", bound("cy", "kakao:kept-key"));
    bindings.bind("telegram", "4242", bound("bob", "telegram:4242"));
    bindings.save(&dir).unwrap();
    let (code, shown) = home.run(&["kakao", "users"]);
    assert!(code == 0 && shown.contains("bound-key\n") && !shown.contains("second-key") && !shown.contains("sk-secret"), "{shown}");
    let (code, shown) = home.run(&["kakao", "remove", "bound-key"]);
    assert_eq!(code, 0, "{shown}");
    let (_, shown) = home.run(&["kakao", "users"]);
    assert!(!shown.contains("bound-key") && shown.contains("kept-key\n"), "{shown}");

    let (code, shown) = home.run(&["kakao", "off"]);
    assert_eq!(code, 0, "{shown}");
    assert!(!KakaoConfig::path(&dir).exists(), "the setup is gone");
    assert_eq!(files_named(home.0.path(), &waiting), 0, "the pending code is gone");
    let left = Bindings::load(&dir);
    assert!(left.get("kakao", "kept-key").is_none(), "the Kakao pairing is gone");
    assert!(left.get("telegram", "4242").is_some(), "another messenger's pairing stays");
    let (_, shown) = home.run(&["kakao", "users"]);
    assert!(shown.contains("KakaoTalk is off."), "{shown}");
}

#[test]
fn kakao_relay_status_says_whether_the_shared_relay_is_on_and_who_reads() {
    let status = |home: &Home| {
        let (code, shown) = home.run(&["kakao", "relay", "status"]);
        assert_eq!(code, 0, "{shown}");
        let who_reads = "The shared relay run by the Ragon project reads your KakaoTalk messages and the answers while it passes them on. \
                         It stores none of them. Use your own relay box to keep them from it.";
        assert!(shown.contains(who_reads), "who reads the messages is not said: {shown}");
        shown
    };
    assert!(status(&Home::new()).contains("The shared relay is off."));

    // A node with a relay box of its own uses no shared relay.
    let own = Home::new();
    install_relay_box(own.0.path());
    assert!(HooksConfig::load(own.0.path()).is_some(), "the fixture is not a relay box the product loads");
    assert!(status(&own).contains("The shared relay is off."));

    let home = Home::new();
    ClientConfig {
        endpoint: Endpoint { url: "wss://relay.example.org:443".into(), domain: "relay.example.org".into() },
        name: "quiet-name".into(),
        token: "relay-token".into(),
        secret: "0123456789abcdef0123456789abcdef".into(),
    }
    .save(&home.dir())
    .unwrap();
    let shown = status(&home);
    assert!(shown.contains("The shared relay is on (name quiet-name, relay.example.org)."), "{shown}");
    assert!(!shown.contains("relay-token") && !shown.contains("0123456789abcdef"), "a secret was printed: {shown}");
}

/// The files of a relay box of one's own, as the listener's loader reads them.
fn install_relay_box(home: &Path) {
    let folder = hooks::folder(home);
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join(hooks::SETTINGS_FILE), r#"{"enabled":true,"port":3110,"name":"box.example.org"}"#).unwrap();
    std::fs::write(folder.join(hooks::CERT_FILE), "").unwrap();
    std::fs::write(folder.join(hooks::KEY_FILE), "").unwrap();
    let secret = folder.join(hooks::SECRET_FILE);
    std::fs::write(&secret, "a".repeat(43)).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&secret, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    #[cfg(windows)]
    make_private(&secret);
}

/// Only this account, the system and the administrators may open the file: the scratch folder can
/// hand down a grant to other accounts, and the loader refuses such a secret (#4004).
#[cfg(windows)]
fn make_private(path: &Path) {
    let user = Command::new("whoami.exe").args(["/user", "/fo", "csv", "/nh"]).output().unwrap();
    assert!(user.status.success(), "could not get the fixture owner's SID");
    let csv = String::from_utf8_lossy(&user.stdout);
    let sid = csv.trim().rsplit_once(',').unwrap().1.trim_matches('"');
    assert!(sid.starts_with("S-1-"), "expected a SID: {sid}");
    let acl = Command::new("icacls.exe")
        .arg(path)
        .args(["/inheritance:r", "/grant:r", &format!("*{sid}:(F)"), "*S-1-5-18:(F)", "*S-1-5-32-544:(F)", "/Q"])
        .output()
        .unwrap();
    assert!(acl.status.success(), "could not make the fixture's secret private");
}

#[test]
fn wecom_users_lists_the_allowed_members_and_not_the_secret() {
    let home = Home::new();
    let (code, shown) = home.run(&["wecom", "users"]);
    assert!(code == 0 && !shown.contains("member_one"), "{shown}");
    WecomConfig {
        bot_id: "bot_fixture".into(),
        secret: "wecom-secret-value".into(),
        consented: 1,
        users: vec!["member_one".into(), "member_two".into()],
        bot_name: "Ragon".into(),
    }
    .save(&home.dir())
    .unwrap();
    let (code, shown) = home.run(&["wecom", "users"]);
    assert_eq!(code, 0, "{shown}");
    assert!(shown.contains("member_one\n") && shown.contains("member_two\n"), "{shown}");
    assert!(!shown.contains("wecom-secret-value"), "{shown}");
}

#[test]
fn group_log_shows_the_owners_changes_and_group_history_the_kept_messages() {
    let home = Home::new();
    let dir = home.dir();
    for words in [&["telegram", "group", "allow", "-100123", "Team"][..], &["telegram", "group", "members", "add", "-100123", "555"]] {
        let (code, shown) = home.run(words);
        assert_eq!(code, 0, "{shown}");
    }
    let now = ragon_chat::store::now_secs();
    grouplog::record(&dir, now, "telegram:-100123", "555", "member", grouplog::Way::In, "the older question");
    grouplog::record(&dir, now, "telegram:-100123", "555", "member", grouplog::Way::In, "the newer question");
    grouplog::record(&dir, now, "telegram:-100999", "777", "member", grouplog::Way::In, "another group's words");

    let (code, shown) = home.run(&["telegram", "group", "log", "-100123"]);
    assert_eq!(code, 0, "{shown}");
    let changes: Vec<&str> = shown.lines().filter(|line| line.contains("allow") || line.contains("member-add")).collect();
    assert_eq!(changes.len(), 2, "{shown}");
    assert!(changes[0].contains("allow") && changes[1].contains("member-add") && changes[1].contains("555"), "{shown}");
    assert!(!shown.contains("question"), "the change log shows messages: {shown}");

    let (code, shown) = home.run(&["telegram", "group", "history", "-100123", "1"]);
    assert_eq!(code, 0, "{shown}");
    assert!(shown.contains("member 555: the newer question"), "{shown}");
    assert!(!shown.contains("the older question") && !shown.contains("another group"), "{shown}");
}

/// The two setup commands ask at a terminal and speak to the messenger's own host. Here the terminal is a pty,
/// and the host is a loopback proxy that ends the TLS with a certificate only the child trusts.
#[cfg(target_os = "linux")]
mod setup {
    use std::io::Read;
    use std::io::Write;
    use std::net::TcpListener;
    use std::net::TcpStream;
    use std::os::fd::FromRawFd;
    use std::os::unix::fs::PermissionsExt;
    use std::process::Stdio;
    use std::sync::Arc;
    use std::sync::Mutex;

    use ragon_chat::store::DiscordConfig;
    use ragon_chat::store::TelegramConfig;
    use rustls::pki_types::PrivateKeyDer;
    use serde_json::Value;
    use serde_json::json;

    use super::Home;
    use super::ended;

    /// How long a setup command may run before the test calls it stuck at a prompt it was not meant to reach.
    const LIMIT: std::time::Duration = std::time::Duration::from_secs(60);

    /// Runs `command` to its end and returns what it printed; a child still running after `limit` is killed and
    /// reaped, and the answer is an error saying so.
    fn output_within(mut command: std::process::Command, limit: std::time::Duration) -> Result<std::process::Output, String> {
        let child = command.stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().map_err(|error| error.to_string())?;
        let pid = child.id();
        let (done, answer) = std::sync::mpsc::channel();
        let waiter = std::thread::spawn(move || {
            let _ = done.send(child.wait_with_output());
        });
        let output = match answer.recv_timeout(limit) {
            Ok(output) => output.map_err(|error| error.to_string()),
            Err(_) => {
                // SAFETY: `pid` is a child this function started and whose waiter thread has not yet reaped it.
                unsafe { libc::kill(pid as i32, libc::SIGKILL) };
                Err(format!("the command did not end within {limit:?}: it is waiting for input it was not given"))
            }
        };
        // The waiter returns once the child is gone, so a killed child is reaped here.
        let _ = waiter.join();
        output
    }

    /// What the stand-in was asked: `HOST METHOD PATH`, the `Authorization` header, the body.
    #[derive(Clone, Debug)]
    struct Asked {
        line: String,
        authorization: String,
        body: String,
    }

    type Answer = fn(&str) -> (u16, Value);

    struct Stand {
        proxy: String,
        ca: tempfile::NamedTempFile,
        asked: Arc<Mutex<Vec<Asked>>>,
    }

    fn head(stream: &mut impl Read) -> Option<String> {
        let mut head = Vec::new();
        let mut byte = [0u8; 1];
        while !head.ends_with(b"\r\n\r\n") {
            if stream.read(&mut byte).ok()? == 0 {
                return None;
            }
            head.push(byte[0]);
        }
        String::from_utf8(head).ok()
    }

    fn serve(mut tcp: TcpStream, tls: Arc<rustls::ServerConfig>, answer: Answer, asked: &Mutex<Vec<Asked>>) -> Option<()> {
        let connect = head(&mut tcp)?;
        let host = connect.strip_prefix("CONNECT ")?.split(':').next()?.to_string();
        tcp.write_all(b"HTTP/1.1 200 Connection established\r\n\r\n").ok()?;
        let mut stream = rustls::StreamOwned::new(rustls::ServerConnection::new(tls).ok()?, tcp);
        let request = head(&mut stream)?;
        let header = |name: &str| {
            request.lines().filter_map(|line| line.split_once(':')).find(|(key, _)| key.eq_ignore_ascii_case(name)).map_or("", |(_, value)| value.trim()).to_string()
        };
        let mut body = vec![0u8; header("content-length").parse().unwrap_or(0)];
        stream.read_exact(&mut body).ok()?;
        let mut words = request.split_whitespace();
        let line = format!("{host} {} {}", words.next()?, words.next()?);
        let (status, value) = answer(&line);
        asked.lock().unwrap().push(Asked { line, authorization: header("authorization"), body: String::from_utf8_lossy(&body).into_owned() });
        let value = value.to_string();
        write!(stream, "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{value}", value.len()).ok()?;
        stream.conn.send_close_notify();
        stream.flush().ok()
    }

    fn stand(host: &str, answer: Answer) -> Stand {
        let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
        let made = rcgen::generate_simple_self_signed(vec![host.to_string()]).unwrap();
        let mut ca = tempfile::NamedTempFile::new().unwrap();
        ca.write_all(made.cert.pem().as_bytes()).unwrap();
        let key = PrivateKeyDer::Pkcs8(made.signing_key.serialize_der().into());
        let tls = Arc::new(rustls::ServerConfig::builder().with_no_client_auth().with_single_cert(vec![made.cert.der().clone()], key).unwrap());
        let socket = TcpListener::bind("127.0.0.1:0").unwrap();
        let proxy = format!("http://{}", socket.local_addr().unwrap());
        let asked: Arc<Mutex<Vec<Asked>>> = Arc::default();
        let seen = asked.clone();
        std::thread::spawn(move || {
            for tcp in socket.incoming().flatten() {
                serve(tcp, tls.clone(), answer, &seen);
            }
        });
        Stand { proxy, ca, asked }
    }

    impl Stand {
        /// Runs a setup command, typing `lines` at its terminal.
        fn run(&self, home: &Home, words: &[&str], lines: &[&str]) -> (i32, String) {
            let (mut master, mut slave) = (0, 0);
            // SAFETY: both pointers are to local integers, and the other three may be null.
            let made = unsafe { libc::openpty(&mut master, &mut slave, std::ptr::null_mut(), std::ptr::null(), std::ptr::null()) };
            assert_eq!(made, 0, "openpty");
            // SAFETY: `openpty` gave these two open descriptors, owned by nothing else.
            let (mut keyboard, terminal) = unsafe { (std::fs::File::from_raw_fd(master), std::fs::File::from_raw_fd(slave)) };
            for line in lines {
                writeln!(keyboard, "{line}").unwrap();
            }
            let mut child = home.child(words);
            child.stdin(terminal).env("HTTPS_PROXY", &self.proxy).env("SSL_CERT_FILE", self.ca.path());
            for name in ["https_proxy", "ALL_PROXY", "all_proxy", "NO_PROXY", "no_proxy", "SSL_CERT_DIR"] {
                child.env_remove(name);
            }
            ended(output_within(child, LIMIT).unwrap_or_else(|stuck| panic!("{stuck}")))
        }

        fn lines(&self) -> Vec<String> {
            self.asked.lock().unwrap().iter().map(|asked| asked.line.clone()).collect()
        }
    }

    fn mode(path: &std::path::Path) -> u32 {
        std::fs::metadata(path).unwrap().permissions().mode() & 0o777
    }

    #[test]
    fn a_child_that_waits_for_input_is_killed_at_the_deadline() {
        let began = std::time::Instant::now();
        let mut waits = std::process::Command::new("sleep");
        waits.arg("6");
        let stuck = output_within(waits, std::time::Duration::from_millis(500)).expect_err("a child still running at the deadline is an error");
        assert!(stuck.contains("did not end"), "{stuck}");
        assert!(began.elapsed() < std::time::Duration::from_secs(4), "the wait outlived its deadline: {:?}", began.elapsed());
    }

    const GOOD_BOT: &str = "123456:good-telegram-token";

    fn bot_api(line: &str) -> (u16, Value) {
        if line.contains(&format!("/bot{GOOD_BOT}/getMe")) {
            (200, json!({ "ok": true, "result": { "id": 123456, "is_bot": true, "username": "ragon_fixture_bot" } }))
        } else {
            (401, json!({ "ok": false, "error_code": 401, "description": "Unauthorized" }))
        }
    }

    #[test]
    fn telegram_setup_checks_the_token_saves_it_and_prints_the_next_step() {
        let stand = stand("api.telegram.org", bot_api);
        let home = Home::new();
        let config = TelegramConfig::path(&home.dir());

        let (code, shown) = stand.run(&home, &["telegram", "setup"], &["yes", "999:a-wrong-token"]);
        assert_eq!(code, 1, "{shown}");
        assert!(shown.contains("Telegram refused that token"), "{shown}");
        assert!(!config.exists(), "a refused token was saved");

        let (code, shown) = stand.run(&home, &["telegram", "setup"], &["yes", GOOD_BOT]);
        assert_eq!(code, 0, "{shown}");
        assert!(shown.contains("Telegram is on, as @ragon_fixture_bot. Next: `ragon pair telegram`, then `ragon chat start`."), "{shown}");
        assert!(!shown.contains(GOOD_BOT), "the token was printed: {shown}");
        let saved: Value = serde_json::from_str(&std::fs::read_to_string(&config).unwrap()).unwrap();
        assert_eq!(saved["token"], GOOD_BOT, "{saved}");
        assert_eq!(mode(&config), 0o600);
        assert_eq!(stand.lines(), ["api.telegram.org POST /bot999:a-wrong-token/getMe".to_string(), format!("api.telegram.org POST /bot{GOOD_BOT}/getMe")]);
    }

    const GOOD_DISCORD: &str = "good-discord-token-0123456789";
    const APPLICATION: &str = "111222333444555666";

    fn discord_api(line: &str) -> (u16, Value) {
        match line.split_once(' ').unwrap().1 {
            "GET /api/v10/users/@me" => (200, json!({ "id": "9", "username": "ragon-fixture" })),
            "GET /api/v10/applications/@me" => (200, json!({ "id": APPLICATION, "bot_public": false })),
            _ => (200, json!([])),
        }
    }

    fn refusing_discord(_: &str) -> (u16, Value) {
        (401, json!({ "message": "401: Unauthorized", "code": 0 }))
    }

    #[test]
    fn discord_setup_checks_the_token_and_saves_the_config() {
        let home = Home::new();
        let config = DiscordConfig::path(&home.dir());

        let refusing = stand("discord.com", refusing_discord);
        let (code, shown) = refusing.run(&home, &["discord", "setup"], &["yes", "wrong-discord-token-9876543210"]);
        assert_eq!(code, 1, "{shown}");
        assert!(shown.contains("Discord refused that token"), "{shown}");
        assert!(!config.exists(), "a refused token was saved");
        assert_eq!(refusing.lines(), ["discord.com GET /api/v10/users/@me"]);

        let stand = stand("discord.com", discord_api);
        let (code, shown) = stand.run(&home, &["discord", "setup"], &["yes", GOOD_DISCORD]);
        assert_eq!(code, 0, "{shown}");
        assert!(shown.contains("Discord is on, as ragon-fixture."), "{shown}");
        assert!(shown.contains(&format!("client_id={APPLICATION}")) && shown.contains("Next: `ragon pair discord`"), "{shown}");
        assert!(!shown.contains(GOOD_DISCORD), "the token was printed: {shown}");
        let saved = DiscordConfig::load(&home.dir()).expect("the saved config");
        assert_eq!((saved.token.as_str(), saved.application_id.as_str()), (GOOD_DISCORD, APPLICATION));
        assert_eq!(mode(&config), 0o600);
        let asked = stand.asked.lock().unwrap().clone();
        assert_eq!(
            stand.lines(),
            [
                "discord.com GET /api/v10/users/@me".to_string(),
                "discord.com GET /api/v10/applications/@me".to_string(),
                format!("discord.com PUT /api/v10/applications/{APPLICATION}/commands"),
            ]
        );
        assert!(asked.iter().all(|request| request.authorization == format!("Bot {GOOD_DISCORD}")), "{asked:?}");
        assert!(asked[2].body.contains("\"pair\""), "the commands were not sent: {}", asked[2].body);
    }
}
