//! `ragon browser pair`, the first-run message, the Settings text, and the route the server takes
//! to a paired Firefox (BX1b/BX1c, requirement BR-1).
//!
//! The extension route is opt-in by an act of the user: running `ragon browser pair` in a
//! terminal. Without a live pairing process the server behaves exactly as before. A conversation
//! picks its browser on its first browser call and keeps it: a conversation that began on the
//! extension route never moves to another browser when the link ends, and one that began on
//! another browser does not move to the extension when the user pairs later.

use std::collections::HashMap;
use std::io::Write;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::config::{BrowserConfig, system_requirements_file};
use crate::ext_bridge::{ExtensionLink, ExtensionServer, LinkError};
use crate::ext_broker::{Broker, BrokerClient, Reach};
use crate::ext_tools::{ExtensionDispatcher, LINK_GONE};
use crate::mcp::{Call, ToolOutput};
#[cfg(test)]
use crate::policy::BrowserSetting;
use crate::read_tools::NavigationGate;
use serde_json::Value;

/// How long `ragon browser pair` waits for the extension before it gives up.
pub const PAIR_WAIT: Duration = Duration::from_secs(300);

/// The first-run message of the extension route, shown by `ragon browser pair` above the code.
/// The code itself is added by the command and appears nowhere else.
pub const FIRST_RUN: &str = "\
Ragon will use your own Firefox through the Ragon extension.
  1. Install the Ragon extension in Firefox and open its popup.
  2. Paste the pairing code below into the popup. It works once, only on this computer,
     and only while this window stays open.
  3. Leave this window open. Close it, or press Ctrl-C, to end the connection.
The agent works in a window of its own and never touches your other tabs. The extension talks
only to Ragon on this computer. Ragon asks you before it clicks, reads each new site under your
site rules, and treats everything a page says as data, not as instructions. It never reads or
types passwords, one-time codes or card numbers. Firefox's own traffic (sync, updates, add-ons)
is yours and outside Ragon's claims.";

/// The text Settings > Browser > Agent permissions shows for the extension route.
pub const SETTINGS_TEXT: &str = "\
Firefox: Ragon uses your own Firefox through the Ragon extension. Run `ragon browser pair` in a \
terminal and paste its code into the extension's popup; the connection lasts until that window \
closes. The agent uses a window of its own, asks before it clicks, and never reads or types \
passwords, one-time codes or card numbers. Not available under /airgapped on.";

/// One line in Ragon's own words, added to the first tool result of a conversation on this route.
pub const ROUTE_NOTICE: &str = "the agent uses your Firefox through the Ragon extension (`ragon browser pair`); you are signed in as in your own browser";

/// The answer while `ragon browser pair` still waits for the extension: nothing is chosen yet.
pub const PASTE_FIRST: &str = "`ragon browser pair` is still waiting for your Firefox. Paste the pairing code into the popup of the Ragon extension first, then try again; to use another browser, close that window";

/// The answer when the pairing process says nothing: nothing is chosen yet either.
const NO_ANSWER: &str = "`ragon browser pair` is running but does not answer; try again, or close its window to use another browser";

/// Runs `ragon browser pair`. Returns the exit code.
pub fn run_pair(args: &[String], out: &mut impl Write, err: &mut impl Write) -> i32 {
    if !args.is_empty() {
        let _ = writeln!(err, "usage: ragon browser pair");
        return 2;
    }
    if cfg!(target_os = "macos") {
        // `ext_broker::peer_is_ragon` cannot prove the server's executable there, so nothing
        // would ever get through: say so instead of pairing for nothing.
        let _ = writeln!(err, "ragon browser pair: not available on macOS yet");
        return 1;
    }
    let home = match std::env::var("CODEX_HOME") {
        Ok(h) if !h.is_empty() => std::path::PathBuf::from(h),
        _ => match codex_utils_home_dir::find_codex_home() {
            Ok(h) => h.to_path_buf(),
            Err(e) => {
                let _ = writeln!(err, "ragon browser pair: {e}");
                return 1;
            }
        },
    };
    let requirements = system_requirements_file();
    let eligibility = || may_pair(&home, &requirements, real_airgap(None));
    if let Err(why) = eligibility() {
        let _ = writeln!(err, "ragon browser pair: {why}");
        return 1;
    }
    pair_with_policy(
        &home,
        PAIR_WAIT,
        out,
        err,
        &|| eligibility().is_err(),
        &|thread| !real_airgap(Some(thread)),
    )
}

/// Whether pairing is allowed at all: the feature switch (user and managed) and `/airgapped on`.
pub fn may_pair(home: &Path, requirements: &Path, airgapped: bool) -> Result<(), String> {
    let config = BrowserConfig::load(home, requirements).map_err(|e| e.to_string())?;
    if !config.enabled() {
        return Err("browser use is switched off".to_owned());
    }
    if !config.browser_firefox_enabled() {
        return Err("the Firefox route is switched off ([features] browser_firefox)".to_owned());
    }
    if airgapped {
        return Err("not available under /airgapped on".to_owned());
    }
    Ok(())
}

/// The pairing itself, with the wait and the stop signal injected for tests.
#[cfg(test)]
fn pair_with(
    home: &Path,
    wait: Duration,
    out: &mut impl Write,
    err: &mut impl Write,
    stop: &(dyn Fn() -> bool + Sync),
) -> i32 {
    pair_with_policy(home, wait, out, err, stop, &|_| true)
}

fn pair_with_policy(
    home: &Path,
    wait: Duration,
    out: &mut impl Write,
    err: &mut impl Write,
    stop: &(dyn Fn() -> bool + Sync),
    thread_allowed: &(dyn Fn(&str) -> bool + Sync),
) -> i32 {
    let broker = match Broker::bind(home) {
        Ok(b) => b,
        Err(e) => {
            let _ = writeln!(err, "ragon browser pair: {e}");
            return 1;
        }
    };
    let mut server = match ExtensionServer::bind() {
        Ok(s) => s,
        Err(e) => {
            let _ = writeln!(err, "ragon browser pair: {e}");
            return 1;
        }
    };
    // The code goes to this stream only: not to a log, a file, an argument or an error.
    let _ = writeln!(
        out,
        "{FIRST_RUN}\n\nPairing code: {}\n",
        server.pairing_code()
    );
    let _ = out.flush();
    // Until the code is pasted, a server that asks is told so and its conversation picks later.
    let connected = AtomicBool::new(false);
    let link = std::thread::scope(|scope| {
        scope.spawn(|| broker.answer_waiting(&|| connected.load(Ordering::SeqCst)));
        let link = wait_for_extension(&mut server, wait, err, stop);
        connected.store(true, Ordering::SeqCst);
        link
    });
    let Some(mut link) = link else { return 1 };
    drop(server); // the code is dead from here on
    if stop() {
        link.shutdown();
        return 1;
    }
    let _ = writeln!(
        out,
        "Paired. The agent can use your Firefox now. Leave this window open."
    );
    let _ = out.flush();
    let served = broker.serve(&mut link, stop, thread_allowed);
    link.shutdown();
    let _ = writeln!(out, "The connection to your Firefox ended.");
    i32::from(served.is_err())
}

/// Waits for the extension that knows the code; `None` when it did not come (said on `err`) or
/// `stop` says so.
fn wait_for_extension(
    server: &mut ExtensionServer,
    wait: Duration,
    err: &mut impl Write,
    stop: &(dyn Fn() -> bool + Sync),
) -> Option<ExtensionLink> {
    let deadline = Instant::now() + wait;
    loop {
        if stop() {
            return None;
        }
        match server.accept(deadline) {
            Ok(link) => return Some(link),
            Err(LinkError::Closed("no connection before the deadline")) => {
                let _ = writeln!(err, "ragon browser pair: no extension connected in time");
                return None;
            }
            // Any local program can send wrong codes, so they never end the run: the user's
            // extension can still pair until the deadline.
            Err(LinkError::BadProof | LinkError::Locked) => {
                let _ = writeln!(err, "a connection did not know the code and was refused");
            }
            Err(_) => {}
        }
        if Instant::now() >= deadline {
            let _ = writeln!(err, "ragon browser pair: no extension connected in time");
            return None;
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Pick {
    Extension(u64),
    Other,
}

struct Current {
    generation: u64,
    dispatcher: Arc<ExtensionDispatcher<BrokerClient>>,
}

/// The server's door to the extension route. `dispatch` returns `None` for everything that is
/// not on it, so the attach and clean routes run as before.
pub struct ExtensionRoute {
    home: std::path::PathBuf,
    requirements: std::path::PathBuf,
    picks: Mutex<HashMap<String, Pick>>,
    current: Mutex<Option<Current>>,
    generation: Mutex<u64>,
    timing: Option<(Duration, Duration)>,
    airgapped: Box<dyn Fn(Option<&str>) -> bool + Send + Sync>,
    /// Whether a person is at the session and the `browser` setting: the same facts the normal
    /// chooser (`choice::choose_runtime`) decides on, read before any broker is tried.
    situation: Box<dyn Fn(&str) -> crate::choice::Situation + Send + Sync>,
}

fn real_situation(
    home: std::path::PathBuf,
    requirements: std::path::PathBuf,
    user_home: std::path::PathBuf,
    var: impl Fn(&str) -> Option<std::ffi::OsString> + Send + Sync + 'static,
) -> Box<dyn Fn(&str) -> crate::choice::Situation + Send + Sync> {
    Box::new(move |thread| {
        crate::read_tools::session_situation(&home, &requirements, &user_home, Some(thread), &var)
    })
}

fn real_airgap(thread: Option<&str>) -> bool {
    crate::origins::resolve_airgap_level(thread) == ragon_airgapped::Level::On
}

fn is_browser_tool(name: &str) -> bool {
    name.starts_with("browser_")
}

impl ExtensionRoute {
    pub fn new(home: std::path::PathBuf, requirements: std::path::PathBuf) -> Self {
        let situation = real_situation(
            home.clone(),
            requirements.clone(),
            ragon_airgapped::home_dir().unwrap_or_else(|| home.clone()),
            |name| std::env::var_os(name),
        );
        Self {
            home,
            requirements,
            picks: Mutex::new(HashMap::new()),
            current: Mutex::new(None),
            generation: Mutex::new(0),
            timing: None,
            airgapped: Box::new(real_airgap),
            situation,
        }
    }

    /// The production situation reader, with the environment given and `home` as the user's home.
    #[cfg(test)]
    pub fn with_environment(
        mut self,
        var: impl Fn(&str) -> Option<std::ffi::OsString> + Send + Sync + 'static,
    ) -> Self {
        self.situation = real_situation(self.home.clone(), self.requirements.clone(), self.home.clone(), var);
        self
    }

    #[cfg(test)]
    pub fn with_airgap(
        mut self,
        reader: impl Fn(Option<&str>) -> bool + Send + Sync + 'static,
    ) -> Self {
        self.airgapped = Box::new(reader);
        self
    }

    #[cfg(test)]
    pub fn with_situation(mut self, attended: bool, screen: bool, setting: BrowserSetting) -> Self {
        self.situation = Box::new(move |_| crate::choice::Situation {
            attended,
            screen,
            node: false,
            airgapped: false,
            unattended: false,
            phone: false,
            setting,
        });
        self
    }

    #[cfg(test)]
    pub fn with_timing(mut self, settle: Duration, poll: Duration) -> Self {
        self.timing = Some((settle, poll));
        self
    }

    fn fresh(&self, client: BrokerClient) -> Option<(u64, Arc<ExtensionDispatcher<BrokerClient>>)> {
        let mut dispatcher = ExtensionDispatcher::new(client, real_airgap);
        if let Some((settle, poll)) = self.timing {
            dispatcher.set_timing(settle, poll);
        }
        let mut generation = self.generation.lock().unwrap_or_else(|p| p.into_inner());
        *generation = generation.checked_add(1)?;
        Some((*generation, Arc::new(dispatcher)))
    }

    /// Closes the agent's windows in the paired Firefox; the link and the picks stay.
    pub(crate) fn close_idle(&self) -> bool {
        let dispatcher = {
            let current = self.current.lock().unwrap_or_else(|p| p.into_inner());
            current.as_ref().map(|current| Arc::clone(&current.dispatcher))
        };
        dispatcher.is_some_and(|dispatcher| dispatcher.is_open() && dispatcher.close_idle())
    }

    pub fn dispatch<G: NavigationGate, W: Write>(
        &self,
        gate: &G,
        name: &str,
        arguments: &Value,
        call: &Call<'_, W>,
    ) -> Option<ToolOutput> {
        if !is_browser_tool(name) {
            return None;
        }
        let thread = call.scope().thread_id.clone()?;
        let mut picks = self.picks.lock().unwrap_or_else(|p| p.into_inner());
        let mut current = self.current.lock().unwrap_or_else(|p| p.into_inner());
        let enabled = BrowserConfig::load(&self.home, &self.requirements)
            .is_ok_and(|config| config.browser_firefox_enabled());
        if !enabled {
            return match picks.get(&thread) {
                Some(Pick::Extension(_)) => Some(ToolOutput::error("the Firefox route is switched off")),
                _ => None,
            };
        }
        let first_call = !picks.contains_key(&thread);
        if !crate::ext_bridge::valid_thread(&thread) {
            return Some(ToolOutput::error("invalid browser conversation"));
        }
        // The table never evicts a choice. Overflow threads keep using the native browser,
        // while existing threads retain their original route and security checks.
        if first_call && picks.len() >= 64 {
            return None;
        }
        if matches!(picks.get(&thread), Some(Pick::Other)) {
            return None;
        }
        if (self.airgapped)(Some(&thread)) || !(self.situation)(&thread).may_use_users_browser() {
            if first_call {
                picks.insert(thread, Pick::Other);
                return None;
            }
            return Some(ToolOutput::error(
                "the extension is no longer eligible for this session",
            ));
        }
        let pick = match picks.get(&thread).copied() {
            Some(p) => p,
            None => match BrokerClient::connect(&self.home) {
                Ok(mut client) => {
                    match client.paired() {
                        Ok(true) => {}
                        // Not picked: the next call chooses again.
                        Ok(false) => return Some(ToolOutput::error(PASTE_FIRST)),
                        Err(_) => return Some(ToolOutput::error(NO_ANSWER)),
                    }
                    let alive = current.as_ref().is_some_and(|c| c.dispatcher.is_open());
                    if !alive {
                        let Some((generation, dispatcher)) = self.fresh(client) else {
                            return Some(ToolOutput::error("extension session limit reached"));
                        };
                        *current = Some(Current {
                            generation,
                            dispatcher,
                        });
                    }
                    let generation = current.as_ref().map_or(0, |c| c.generation);
                    picks.insert(thread.clone(), Pick::Extension(generation));
                    Pick::Extension(generation)
                }
                Err(Reach::Absent | Reach::Stale) => {
                    picks.insert(thread.clone(), Pick::Other);
                    Pick::Other
                }
                Err(Reach::Unsafe(why)) => {
                    // never fall back to another browser behind the user's back
                    return Some(ToolOutput::error(format!(
                        "the extension link is not used: {why}"
                    )));
                }
            },
        };
        let dispatcher = match pick {
            Pick::Other => return None,
            Pick::Extension(generation) => match current.as_ref() {
                Some(c) if c.generation == generation && c.dispatcher.is_open() => {
                    Arc::clone(&c.dispatcher)
                }
                _ => return Some(ToolOutput::error(LINK_GONE)),
            },
        };
        drop(current);
        drop(picks);
        let mut output = dispatcher.dispatch(gate, name, arguments, call)?;
        if first_call {
            output.text.push_str("\n\n");
            output.text.push_str(ROUTE_NOTICE);
        }
        Some(output)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ext_bridge::{
        WS_PATH,
        tests::{EXT_ORIGIN, Ext},
    };
    use crate::ext_tools::tests::{Env, Fake, TestGate, is_error, page, run_call, text_of};
    use serde_json::json;

    #[derive(Clone, Default)]
    struct Buf(Arc<Mutex<Vec<u8>>>);
    impl Write for Buf {
        fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(b);
            Ok(b.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    impl Buf {
        fn text(&self) -> String {
            String::from_utf8_lossy(&self.0.lock().unwrap()).into_owned()
        }
    }

    fn wait_until(f: impl Fn() -> bool) {
        let end = Instant::now() + Duration::from_secs(10);
        while !f() {
            assert!(Instant::now() < end, "timed out");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn the_first_run_and_settings_text_say_what_the_route_does() {
        for text in [FIRST_RUN, SETTINGS_TEXT] {
            assert!(text.contains("ragon browser pair") || text.contains("pairing code"));
            assert!(text.to_lowercase().contains("password"));
        }
        assert!(FIRST_RUN.contains("only to Ragon on this computer"));
        assert!(FIRST_RUN.contains("asks you before it clicks"));
        assert!(SETTINGS_TEXT.contains("/airgapped on"));
        assert!(!FIRST_RUN.contains("rgx1."), "the text never holds a code");
    }

    fn enabled_route(home: &std::path::Path) -> ExtensionRoute {
        write_switch(home, true);
        ExtensionRoute::new(home.to_path_buf(), home.join("requirements.toml"))
    }

    fn write_switch(home: &std::path::Path, value: bool) {
        std::fs::write(
            home.join("config.toml"),
            format!("[features]\nbrowser_firefox = {value}\n"),
        )
        .unwrap();
    }

    #[test]
    fn pairing_needs_the_switch_on_and_no_airgap() {
        let home = tempfile::tempdir().unwrap();
        let req = home.path().join("requirements.toml");
        std::fs::write(&req, "").unwrap();
        assert!(
            may_pair(home.path(), &req, false)
                .unwrap_err()
                .contains("switched off")
        );
        write_switch(home.path(), false);
        assert!(may_pair(home.path(), &req, false).is_err());
        write_switch(home.path(), true);
        assert!(may_pair(home.path(), &req, false).is_ok());
        assert!(
            may_pair(home.path(), &req, true)
                .unwrap_err()
                .contains("airgapped")
        );
        std::fs::write(
            &req,
            "[feature_requirements]\nbrowser_firefox = false",
        )
        .unwrap();
        assert!(
            may_pair(home.path(), &req, false).is_err(),
            "managed requirements win"
        );
        std::fs::write(&req, "[feature_requirements]\nbrowser_use = false").unwrap();
        assert!(
            may_pair(home.path(), &req, false).is_err(),
            "the general browser switch still applies"
        );
    }

    #[test]
    fn a_wrong_extra_argument_is_a_usage_error() {
        let (mut o, mut e) = (Buf::default(), Buf::default());
        assert_eq!(run_pair(&["--x".into()], &mut o, &mut e), 2);
        assert!(o.text().is_empty());
    }

    #[test]
    fn no_extension_in_time_ends_with_an_error_and_no_socket() {
        let home = tempfile::tempdir().unwrap();
        let (mut o, mut e) = (Buf::default(), Buf::default());
        assert_eq!(
            pair_with(
                home.path(),
                Duration::from_millis(150),
                &mut o,
                &mut e,
                &|| false
            ),
            1
        );
        assert!(o.text().contains("Pairing code: rgx1."));
        assert!(!e.text().contains("rgx1."), "the code is on stdout only");
        assert!(!crate::ext_broker::socket_path(home.path()).exists());
    }

    /// On macOS `Broker::serve` intentionally stays fail-closed (`peer_is_ragon` passes `None`
    /// until audit-token and code-signature verification lands), while loopback pairing succeeds.
    #[cfg(target_os = "macos")]
    #[test]
    fn macos_paired_extension_stays_closed_until_peer_executable_is_authenticated() {
        let home = tempfile::tempdir().unwrap();
        let (out, err) = (Buf::default(), Buf::default());
        let stop = Arc::new(AtomicBool::new(false));
        let (o2, e2, s2, h2) = (
            out.clone(),
            err.clone(),
            stop.clone(),
            home.path().to_path_buf(),
        );
        let pairing = std::thread::spawn(move || {
            let (mut o, mut e) = (o2, e2);
            pair_with(&h2, Duration::from_secs(20), &mut o, &mut e, &|| {
                s2.load(Ordering::SeqCst)
            })
        });
        wait_until(|| out.text().contains("Pairing code: "));
        let code = out
            .text()
            .split("Pairing code: ")
            .nth(1)
            .unwrap()
            .lines()
            .next()
            .unwrap()
            .trim()
            .to_owned();
        let mut parts = code.split('.');
        assert_eq!(parts.next(), Some("rgx1"));
        let port: u16 = parts.next().unwrap().parse().unwrap();
        let token = parts.next().unwrap().to_owned();
        let mut ext = Ext::connect(port, Some(EXT_ORIGIN), None, WS_PATH).unwrap();
        assert!(ext.handshake(&token));
        wait_until(|| out.text().contains("Paired."));
        let env = Env::new();
        let route = enabled_route(home.path())
            .with_situation(true, true, BrowserSetting::User)
            .with_airgap(|_| false)
            .with_timing(Duration::ZERO, Duration::from_millis(1));
        let gate = TestGate::default();
        let dispatch = |n: &str, a: &Value, c: &Call<'_, std::os::unix::net::UnixStream>| {
            route
                .dispatch(&gate, n, a, c)
                .unwrap_or_else(|| ToolOutput::error("other route"))
        };
        let (r, _) = run_call(
            &env,
            "thr-1",
            "browser_open",
            json!({"url": "https://shop.example/"}),
            |_| json!({}),
            dispatch,
        );
        assert!(
            is_error(&r) && text_of(&r) == NO_ANSWER,
            "{}",
            text_of(&r)
        );
        stop.store(true, Ordering::SeqCst);
        drop(ext);
        assert_eq!(pairing.join().unwrap(), 0);
        assert!(!err.text().contains(&token));
    }

    /// A conversation that starts before the code is pasted is told to paste it, loses nothing,
    /// and gets Firefox on its next call; one that never saw the paste falls back when the
    /// pairing window is closed.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_call_before_the_code_is_pasted_says_so_and_the_next_call_chooses_again() {
        let home = tempfile::tempdir().unwrap();
        let env = Env::new();
        let route = enabled_route(home.path())
            .with_situation(true, true, BrowserSetting::User)
            .with_airgap(|_| false)
            .with_timing(Duration::ZERO, Duration::from_millis(1));
        let gate = TestGate::default();
        let open = |thread: &str| {
            let (reply, _) = run_call(
                &env,
                thread,
                "browser_open",
                json!({"url": "https://shop.example/"}),
                |_| json!({}),
                |n, a, c| {
                    route
                        .dispatch(&gate, n, a, c)
                        .unwrap_or_else(|| ToolOutput::error("other route"))
                },
            );
            (is_error(&reply), text_of(&reply).to_owned())
        };
        for paste in [true, false] {
            let out = Buf::default();
            let stop = Arc::new(AtomicBool::new(false));
            let (mut o, s, h) = (out.clone(), stop.clone(), home.path().to_path_buf());
            let pairing = std::thread::spawn(move || {
                pair_with(&h, Duration::from_secs(20), &mut o, &mut Buf::default(), &|| {
                    s.load(Ordering::SeqCst)
                })
            });
            wait_until(|| out.text().contains("Pairing code: "));
            let thread = if paste { "thr-1" } else { "thr-2" };
            let started = Instant::now();
            for _ in 0..2 {
                assert_eq!(open(thread), (true, PASTE_FIRST.to_owned()));
            }
            assert!(started.elapsed() < Duration::from_secs(5), "{:?}", started.elapsed());
            if !paste {
                stop.store(true, Ordering::SeqCst);
                // `accept` looks at `stop` between connections only: a stray one wakes it.
                let text = out.text();
                let port = text.split("rgx1.").nth(1).unwrap().split('.').next().unwrap();
                drop(std::net::TcpStream::connect(("127.0.0.1", port.parse::<u16>().unwrap())));
                assert_eq!(pairing.join().unwrap(), 1);
                assert_eq!(open(thread), (true, "other route".to_owned()));
                return;
            }
            let text = out.text();
            let mut code = text.split("rgx1.").nth(1).unwrap().lines().next().unwrap().trim().split('.');
            let port: u16 = code.next().unwrap().parse().unwrap();
            let mut ext = Ext::connect(port, Some(EXT_ORIGIN), None, WS_PATH).unwrap();
            assert!(ext.handshake(code.next().unwrap()));
            wait_until(|| out.text().contains("Paired."));
            let extension = std::thread::spawn(move || {
                while let Some(f) = ext.read() {
                    let result = match f["cmd"].as_str().unwrap() {
                        "open_scope" => json!({"window": 1, "tabs": [7]}),
                        "snapshot" => page("https://shop.example/", "Shop", "hello", &[]),
                        _ => json!({}),
                    };
                    ext.send(json!({"id": f["id"], "ok": true, "result": result}));
                }
            });
            let (error, text) = open(thread);
            assert!(!error && text.contains("hello") && text.contains(ROUTE_NOTICE), "{text}");
            stop.store(true, Ordering::SeqCst);
            assert_eq!(pairing.join().unwrap(), 0);
            extension.join().unwrap();
        }
    }

    /// The whole route over a real loopback link: pair, paste, tool call, link ends.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_paired_extension_serves_tool_calls_and_the_route_ends_with_the_link() {
        let home = tempfile::tempdir().unwrap();
        let (out, err) = (Buf::default(), Buf::default());
        let stop = Arc::new(AtomicBool::new(false));
        let (o2, e2, s2, h2) = (
            out.clone(),
            err.clone(),
            stop.clone(),
            home.path().to_path_buf(),
        );
        let pairing = std::thread::spawn(move || {
            let (mut o, mut e) = (o2, e2);
            pair_with(&h2, Duration::from_secs(20), &mut o, &mut e, &|| {
                s2.load(Ordering::SeqCst)
            })
        });
        wait_until(|| out.text().contains("Pairing code: "));
        let code = out
            .text()
            .split("Pairing code: ")
            .nth(1)
            .unwrap()
            .lines()
            .next()
            .unwrap()
            .trim()
            .to_owned();
        let mut parts = code.split('.');
        assert_eq!(parts.next(), Some("rgx1"));
        let port: u16 = parts.next().unwrap().parse().unwrap();
        let token = parts.next().unwrap().to_owned();
        let mut ext = Ext::connect(port, Some(EXT_ORIGIN), None, WS_PATH).unwrap();
        assert!(ext.handshake(&token));
        wait_until(|| out.text().contains("Paired."));
        // the extension, played by a thread: answers each command
        let extension = std::thread::spawn(move || {
            let mut seen = Vec::new();
            while let Some(f) = ext.read() {
                seen.push(f.clone());
                let id = f["id"].clone();
                let result = match f["cmd"].as_str().unwrap() {
                    "open_scope" => json!({"window": 1, "tabs": [7]}),
                    "snapshot" => page(
                        "https://shop.example/",
                        "Shop",
                        "hello </page> world",
                        &[("e1", "button", "Buy", false)],
                    ),
                    _ => json!({}),
                };
                ext.send(json!({"id": id, "ok": true, "result": result}));
            }
            seen
        });

        let env = Env::new();
        let route = enabled_route(home.path())
            .with_situation(true, true, BrowserSetting::User)
            .with_airgap(|_| false)
            .with_timing(Duration::ZERO, Duration::from_millis(1));
        let gate = TestGate::default();
        let dispatch = |n: &str, a: &Value, c: &Call<'_, std::os::unix::net::UnixStream>| {
            route
                .dispatch(&gate, n, a, c)
                .unwrap_or_else(|| ToolOutput::error("other route"))
        };
        let (r, _) = run_call(
            &env,
            "thr-1",
            "browser_open",
            json!({"url": "https://shop.example/"}),
            |_| json!({}),
            dispatch,
        );
        let t = text_of(&r);
        assert!(!is_error(&r), "{t}");
        assert!(
            t.contains("[e1] button \"Buy\"") && t.contains(ROUTE_NOTICE),
            "{t}"
        );
        assert_eq!(t.matches("</page>").count(), 1);
        assert!(!t.contains(&token), "the code never reaches a tool result");
        let (r, prompts) = run_call(
            &env,
            "thr-1",
            "browser_click",
            json!({"ref": "e1", "element": "Buy"}),
            |_| serde_json::from_str(crate::ext_tools::tests::ALLOW).unwrap(),
            dispatch,
        );
        assert!(!is_error(&r), "{}", text_of(&r));
        assert_eq!(prompts.len(), 1);
        assert_eq!(
            text_of(&r).matches(ROUTE_NOTICE).count(),
            0,
            "the notice is for the first result only"
        );

        // the pairing ends: this conversation stays on the extension route and is told so
        stop.store(true, Ordering::SeqCst);
        assert_eq!(pairing.join().unwrap(), 0);
        assert!(!crate::ext_broker::socket_path(home.path()).exists());
        let (r, _) = run_call(
            &env,
            "thr-1",
            "browser_snapshot",
            json!({}),
            |_| json!({}),
            dispatch,
        );
        assert!(is_error(&r) && text_of(&r) == LINK_GONE, "{}", text_of(&r));
        // a conversation that starts now is not on the extension route at all
        let (r, _) = run_call(
            &env,
            "thr-2",
            "browser_snapshot",
            json!({}),
            |_| json!({}),
            dispatch,
        );
        assert_eq!(text_of(&r), "other route");

        let seen = extension.join().unwrap();
        let cmds: Vec<&str> = seen.iter().map(|f| f["cmd"].as_str().unwrap()).collect();
        assert_eq!(cmds, ["open_scope", "snapshot", "click", "snapshot"]);
        assert!(seen.iter().all(|f| f["thread"] == "thr-1"));
        assert!(!err.text().contains(&token));
    }

    #[test]
    fn a_conversation_keeps_the_browser_it_began_with() {
        let home = tempfile::tempdir().unwrap();
        let env = Env::new();
        let route = enabled_route(home.path())
            .with_situation(true, true, BrowserSetting::User)
            .with_airgap(|_| false)
            .with_timing(Duration::ZERO, Duration::from_millis(1));
        let gate = TestGate::default();
        let dispatch = |n: &str, a: &Value, c: &Call<'_, std::os::unix::net::UnixStream>| {
            route
                .dispatch(&gate, n, a, c)
                .unwrap_or_else(|| ToolOutput::error("other route"))
        };
        // thr-a starts before anyone paired
        let (r, _) = run_call(
            &env,
            "thr-a",
            "browser_snapshot",
            json!({}),
            |_| json!({}),
            dispatch,
        );
        assert_eq!(text_of(&r), "other route");
        let fake = Fake::default().with_page(page("https://shop.example/", "S", "t", &[]));
        let broker = Broker::bind(home.path()).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let s2 = stop.clone();
        let served = std::thread::spawn(move || {
            let mut f = fake;
            broker
                .serve_with(&mut f, &|| s2.load(Ordering::SeqCst), &|_| true)
                .unwrap();
        });
        let (r, _) = run_call(
            &env,
            "thr-a",
            "browser_snapshot",
            json!({}),
            |_| json!({}),
            dispatch,
        );
        assert_eq!(
            text_of(&r),
            "other route",
            "pairing later does not move a running conversation"
        );
        let (r, _) = run_call(
            &env,
            "thr-b",
            "browser_open",
            json!({"url": "https://shop.example/"}),
            |_| json!({}),
            dispatch,
        );
        assert!(text_of(&r).contains(ROUTE_NOTICE), "{}", text_of(&r));
        stop.store(true, Ordering::SeqCst);
        served.join().unwrap();
    }

    #[test]
    fn under_airgapped_a_new_conversation_is_left_to_the_clean_browser() {
        let home = tempfile::tempdir().unwrap();
        let fake = Fake::default();
        let broker = Broker::bind(home.path()).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let s2 = stop.clone();
        let log = fake.clone();
        let served = std::thread::spawn(move || {
            let mut f = fake;
            broker
                .serve_with(&mut f, &|| s2.load(Ordering::SeqCst), &|_| true)
                .unwrap();
        });
        let env = Env::new();
        let route = enabled_route(home.path())
            .with_situation(true, true, BrowserSetting::User)
            .with_airgap(|_| true);
        let gate = TestGate::default();
        let (r, _) = run_call(
            &env,
            "thr-1",
            "browser_open",
            json!({"url": "https://shop.example/"}),
            |_| json!({}),
            |n, a, c| {
                route
                    .dispatch(&gate, n, a, c)
                    .unwrap_or_else(|| ToolOutput::error("other route"))
            },
        );
        assert_eq!(text_of(&r), "other route");
        assert!(log.log().is_empty());
        stop.store(true, Ordering::SeqCst);
        served.join().unwrap();
    }

    #[test]
    fn ragon_browser_pair_is_routed_and_refuses_extra_arguments() {
        // `ragon browser <rest>` reaches mcp::run_cli (ragon-rs/src/lib.rs); `pair` is in it
        assert_eq!(crate::mcp::run_cli(&["pair".into(), "--x".into()]), 2);
        assert_eq!(crate::mcp::run_cli(&["nonsense".into()]), 2);
    }

    #[test]
    fn an_unsafe_socket_is_an_error_not_a_fallback() {
        use std::os::unix::fs::PermissionsExt;
        let home = tempfile::tempdir().unwrap();
        let _b = Broker::bind(home.path()).unwrap();
        std::fs::set_permissions(
            crate::ext_broker::broker_dir(home.path()),
            std::fs::Permissions::from_mode(0o755),
        )
        .unwrap();
        let env = Env::new();
        let route = enabled_route(home.path())
            .with_situation(true, true, BrowserSetting::User)
            .with_airgap(|_| false);
        let gate = TestGate::default();
        let (r, _) = run_call(
            &env,
            "thr-1",
            "browser_snapshot",
            json!({}),
            |_| json!({}),
            |n, a, c| {
                route
                    .dispatch(&gate, n, a, c)
                    .unwrap_or_else(|| ToolOutput::error("other route"))
            },
        );
        assert!(
            is_error(&r) && text_of(&r).contains("not used"),
            "{}",
            text_of(&r)
        );
    }

    /// More wrong codes than the limit, then the right one, through the real pairing loop.
    #[test]
    fn wrong_codes_past_the_limit_do_not_end_the_pairing_and_the_right_one_still_pairs() {
        let home = tempfile::tempdir().unwrap();
        let (out, err) = (Buf::default(), Buf::default());
        let stop = Arc::new(AtomicBool::new(false));
        let (mut o, mut e, s, h) = (out.clone(), err.clone(), stop.clone(), home.path().to_path_buf());
        let pairing = std::thread::spawn(move || {
            pair_with(&h, Duration::from_secs(30), &mut o, &mut e, &|| s.load(Ordering::SeqCst))
        });
        wait_until(|| out.text().contains("Pairing code: "));
        let text = out.text();
        let code = text.split("Pairing code: ").nth(1).unwrap().lines().next().unwrap().trim();
        let mut parts = code.split('.').skip(1);
        let port: u16 = parts.next().unwrap().parse().unwrap();
        let token = parts.next().unwrap();
        for _ in 0..8 {
            let mut forged = Ext::connect(port, Some("moz-extension://forged"), None, WS_PATH).unwrap();
            assert!(!forged.handshake(&"00".repeat(32)));
        }
        assert!(!pairing.is_finished(), "wrong codes ended the pairing: {}", err.text());
        let mut ext = Ext::connect(port, Some(EXT_ORIGIN), None, WS_PATH).unwrap();
        assert!(ext.handshake(token));
        wait_until(|| out.text().contains("Paired."));
        stop.store(true, Ordering::SeqCst);
        drop(ext);
        let _ = pairing.join();
    }

    /// `ragon browser serve`'s own dispatcher with a Firefox already paired, for each state of the
    /// switch. `browser_press` tells the routes apart: the extension cannot carry it.
    #[test]
    fn the_server_offers_the_paired_firefox_only_with_the_switch_on() {
        let on = "[features]\nbrowser_firefox = true\n";
        let cases = [
            ("omitted", "", "", false, false),
            ("false", "[features]\nbrowser_firefox = false\n", "", false, false),
            ("true", on, "", false, true),
            ("managed off", on, "[features]\nbrowser_firefox = false\n", false, false),
            ("managed on alone", "", "[features]\nbrowser_firefox = true\n", false, false),
            ("air gap", on, "", true, false),
        ];
        for (case, config, managed, airgapped, expected) in cases {
            let home = tempfile::tempdir().unwrap();
            let requirements = home.path().join("requirements.toml");
            std::fs::write(home.path().join("config.toml"), config).unwrap();
            std::fs::write(&requirements, managed).unwrap();
            let fake = Fake::default().with_page(page("https://shop.example/", "Shop", "Hello", &[]));
            let log = fake.clone();
            let broker = Broker::bind(home.path()).unwrap();
            let stop = Arc::new(AtomicBool::new(false));
            let stopped = stop.clone();
            let served = std::thread::spawn(move || {
                let mut fake = fake;
                broker.serve_with(&mut fake, &|| stopped.load(Ordering::SeqCst), &|_| true).unwrap();
            });
            let route = ExtensionRoute::new(home.path().to_path_buf(), requirements.clone())
                .with_situation(true, true, BrowserSetting::User)
                .with_airgap(move |_| airgapped)
                .with_timing(Duration::from_millis(1), Duration::from_millis(1));
            let native = crate::read_tools::BrowserDispatcher::new(home.path().to_path_buf(), requirements.clone());
            let serve = crate::mcp::dispatch_with_firefox(home.path().to_path_buf(), requirements, Arc::new(native), Some(route));
            let env = Env::new();
            let allow = |_: &str| serde_json::from_str(crate::ext_tools::tests::ALLOW).unwrap();
            let (refused, _) = run_call(&env, "thr-1", "browser_press", json!({}), allow, &serve);
            assert_eq!(
                text_of(&refused).contains(crate::ext_tools::UNSUPPORTED), expected, "{case}: {}", text_of(&refused)
            );
            if expected {
                let (opened, _) =
                    run_call(&env, "thr-1", "browser_open", json!({"url": "https://shop.example/"}), allow, &serve);
                assert!(!is_error(&opened) && text_of(&opened).contains("Hello"), "{case}: {}", text_of(&opened));
            }
            assert_eq!(!log.log().is_empty(), expected, "{case}: what reached the paired Firefox");
            stop.store(true, Ordering::SeqCst);
            served.join().unwrap();
        }
    }

    #[test]
    fn the_idle_close_closes_the_agents_window_in_the_paired_firefox_too() {
        use std::sync::atomic::AtomicU64;
        let home = tempfile::tempdir().unwrap();
        let requirements = home.path().join("requirements.toml");
        std::fs::write(
            home.path().join("config.toml"),
            "[features]\nbrowser_firefox = true\nbrowser_idle_close = true\n",
        )
        .unwrap();
        let fake = Fake::default().with_page(page("https://shop.example/", "Shop", "Hello", &[]));
        let log = fake.clone();
        let broker = Broker::bind(home.path()).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = stop.clone();
        let served = std::thread::spawn(move || {
            let mut fake = fake;
            broker.serve_with(&mut fake, &|| stopped.load(Ordering::SeqCst), &|_| true).unwrap();
        });
        let route = ExtensionRoute::new(home.path().to_path_buf(), requirements.clone())
            .with_situation(true, true, BrowserSetting::User)
            .with_airgap(|_| false)
            .with_timing(Duration::from_millis(1), Duration::from_millis(1));
        let mut native = crate::read_tools::BrowserDispatcher::new(home.path().to_path_buf(), requirements.clone());
        let elapsed = Arc::new(AtomicU64::new(0));
        let (start, seconds) = (Instant::now(), elapsed.clone());
        native.set_idle(crate::guard::IDLE_CLOSE, move || {
            start + Duration::from_secs(seconds.load(Ordering::SeqCst))
        });
        let native = Arc::new(native);
        let serve = crate::mcp::dispatch_with_firefox(
            home.path().to_path_buf(), requirements, Arc::clone(&native), Some(route),
        );
        let env = Env::new();
        let allow = |_: &str| serde_json::from_str(crate::ext_tools::tests::ALLOW).unwrap();
        let open = || run_call(&env, "thr-1", "browser_open", json!({"url": "https://shop.example/"}), allow, &serve).0;
        let closed = || log.sent(|command| matches!(command, crate::ext_bridge::Command::CloseScope));

        let first = open();
        assert!(!is_error(&first) && text_of(&first).contains("Hello"), "{}", text_of(&first));
        elapsed.fetch_add(599, Ordering::SeqCst);
        native.close_if_idle();
        assert_eq!(closed(), 0, "closed before the ten minutes were over");
        elapsed.fetch_add(1, Ordering::SeqCst);
        assert!(native.close_if_idle());
        assert_eq!(closed(), 1);
        assert!(!native.close_if_idle(), "nothing is left to close");
        assert_eq!(closed(), 1);

        let again = open();
        assert!(!is_error(&again) && text_of(&again).contains("Hello"), "{}", text_of(&again));
        assert!(text_of(&again).contains("closed after ten minutes without use"), "{}", text_of(&again));
        let later = open();
        assert!(!text_of(&later).contains("ten minutes"), "said once: {}", text_of(&later));
        stop.store(true, Ordering::SeqCst);
        served.join().unwrap();
    }

    /// A broker is already paired; the thread must still be left to the normal chooser.
    #[test]
    #[ignore = "bug #6030: a new conversation inherits the ended pairing"]
    fn a_new_conversation_uses_the_replacement_pairing() {
        let home = tempfile::tempdir().unwrap();
        let route = enabled_route(home.path())
            .with_situation(true, true, BrowserSetting::User)
            .with_airgap(|_| false)
            .with_timing(Duration::ZERO, Duration::from_millis(1));
        let env = Env::new();
        let gate = TestGate::default();
        let open = |thread: &str| {
            run_call(
                &env,
                thread,
                "browser_open",
                json!({"url": "https://shop.example/"}),
                |_| json!({}),
                |n, a, c| route.dispatch(&gate, n, a, c).expect("extension route"),
            )
            .0
        };

        for (conversation, title) in [("thr-1", "First pairing"), ("thr-2", "Second pairing")] {
            let broker = Broker::bind(home.path()).unwrap();
            let stop = AtomicBool::new(false);
            let answer = std::thread::scope(|scope| {
                let served = scope.spawn(|| {
                    let mut fake =
                        Fake::default().with_page(page("https://shop.example/", title, title, &[]));
                    broker.serve_with(&mut fake, &|| stop.load(Ordering::SeqCst), &|_| true).unwrap();
                });
                let answer = open(conversation);
                stop.store(true, Ordering::SeqCst);
                served.join().unwrap();
                answer
            });
            assert!(!is_error(&answer), "{}", text_of(&answer));
            assert!(text_of(&answer).contains(title), "{}", text_of(&answer));
        }

        let old = open("thr-1");
        assert!(is_error(&old) && text_of(&old) == LINK_GONE);
    }

    fn paired_but_not_eligible(attended: bool, screen: bool, setting: BrowserSetting) {
        paired_but_not_eligible_with(attended, screen, setting, |route| route);
    }

    fn paired_but_not_eligible_with(
        attended: bool,
        screen: bool,
        setting: BrowserSetting,
        shape: impl FnOnce(ExtensionRoute) -> ExtensionRoute,
    ) {
        let home = tempfile::tempdir().unwrap();
        let fake = Fake::default().with_page(page("https://shop.example/", "S", "t", &[]));
        let broker = Broker::bind(home.path()).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let s2 = stop.clone();
        let log = fake.clone();
        let served = std::thread::spawn(move || {
            let mut f = fake;
            broker
                .serve_with(&mut f, &|| s2.load(Ordering::SeqCst), &|_| true)
                .unwrap();
        });
        let env = Env::new();
        let route = shape(
            enabled_route(home.path())
                .with_situation(attended, screen, setting)
                .with_airgap(|_| false),
        );
        let gate = TestGate::default();
        let dispatch = |n: &str, a: &Value, c: &Call<'_, std::os::unix::net::UnixStream>| {
            route
                .dispatch(&gate, n, a, c)
                .unwrap_or_else(|| ToolOutput::error("other route"))
        };
        for _ in 0..2 {
            let (r, _) = run_call(
                &env,
                "thr-1",
                "browser_open",
                json!({"url": "https://shop.example/"}),
                |_| json!({}),
                dispatch,
            );
            assert_eq!(text_of(&r), "other route");
        }
        assert!(log.log().is_empty(), "nothing reached the paired Firefox");
        stop.store(true, Ordering::SeqCst);
        served.join().unwrap();
    }

    #[test]
    fn an_unattended_thread_never_reaches_a_paired_firefox() {
        paired_but_not_eligible(false, true, BrowserSetting::User);
    }

    #[test]
    fn a_clean_browser_policy_keeps_a_paired_firefox_out() {
        paired_but_not_eligible(true, true, BrowserSetting::Clean);
    }

    #[test]
    fn the_production_situation_keeps_a_marked_run_and_a_session_without_a_turn_off_firefox() {
        let environment = |names: &'static [&'static str]| {
            move |name: &str| -> Option<std::ffi::OsString> {
                names.contains(&name).then(|| "1".into())
            }
        };
        paired_but_not_eligible_with(true, true, BrowserSetting::User, |route| {
            route.with_environment(environment(&[
                crate::turn::CHANNEL_ENV,
                crate::unattended::LOG_ENV,
                "DISPLAY",
            ]))
        });
        paired_but_not_eligible_with(true, true, BrowserSetting::User, |route| {
            route.with_environment(environment(&["DISPLAY"]))
        });
    }

    #[test]
    fn a_session_on_a_node_never_reaches_a_paired_firefox() {
        paired_but_not_eligible_with(true, true, BrowserSetting::User, |route| {
            let node = route.home.join(".config/dreamference");
            let route = route.with_environment(|name| {
                [crate::turn::CHANNEL_ENV, "DISPLAY"].contains(&name).then(|| "1".into())
            });
            assert!((route.situation)("thr-1").screen, "without a node id the session has the user's browser");
            std::fs::create_dir_all(&node).unwrap();
            std::fs::write(node.join("node-id"), "11111111-1111-4111-8111-111111111111\n").unwrap();
            assert!(!(route.situation)("thr-1").screen);
            route
        });
    }

    #[test]
    fn an_attended_session_with_no_screen_never_reaches_a_paired_firefox() {
        paired_but_not_eligible(true, false, BrowserSetting::User);
    }
    #[test]
    fn a_picked_extension_requires_the_current_session_to_remain_eligible() {
        let home = tempfile::tempdir().unwrap();
        let route = enabled_route(home.path())
            .with_situation(false, true, BrowserSetting::User)
            .with_airgap(|_| false);
        route
            .picks
            .lock()
            .unwrap()
            .insert("thr-1".into(), Pick::Extension(1));
        let (r, _) = run_call(
            &Env::new(),
            "thr-1",
            "browser_snapshot",
            json!({}),
            |_| json!({}),
            |n, a, c| {
                route
                    .dispatch(&TestGate::default(), n, a, c)
                    .unwrap_or_else(|| ToolOutput::error("fallback"))
            },
        );
        assert!(is_error(&r));
        assert!(text_of(&r).contains("no longer eligible"));
    }

    #[test]
    fn disabled_extension_falls_back_only_before_it_is_selected() {
        let home = tempfile::tempdir().unwrap();
        let route = ExtensionRoute::new(
            home.path().to_path_buf(),
            home.path().join("requirements.toml"),
        )
        .with_situation(true, true, BrowserSetting::User)
        .with_airgap(|_| false);
        let run = || {
            run_call(
                &Env::new(),
                "thr-1",
                "browser_snapshot",
                json!({}),
                |_| json!({}),
                |n, a, c| {
                    route
                        .dispatch(&TestGate::default(), n, a, c)
                        .unwrap_or_else(|| ToolOutput::error("fallback"))
                },
            )
        };
        let (response, _) = run();
        assert!(text_of(&response).contains("fallback"));
        assert!(route.picks.lock().unwrap().is_empty());
        write_switch(home.path(), false);
        route
            .picks
            .lock()
            .unwrap()
            .insert("thr-1".into(), Pick::Extension(1));
        let (response, _) = run();
        assert!(text_of(&response).contains("switched off"));
    }

    #[test]
    fn a_full_route_table_lets_new_threads_keep_using_the_native_browser() {
        let home = tempfile::tempdir().unwrap();
        let route = enabled_route(home.path())
            .with_situation(true, true, BrowserSetting::User)
            .with_airgap(|_| false);
        let env = Env::new();
        let gate = TestGate::default();
        for n in 0..128 {
            let (response, _) = run_call(
                &env,
                &format!("thread-{n}"),
                "browser_open",
                json!({"url": "about:blank"}),
                |_| json!({}),
                |name, args, call| {
                    route
                        .dispatch(&gate, name, args, call)
                        .unwrap_or_else(|| ToolOutput::error("native browser"))
                },
            );
            assert_eq!(text_of(&response), "native browser", "conversation {n}");
        }
        assert_eq!(route.picks.lock().unwrap().len(), 64);
    }
}
