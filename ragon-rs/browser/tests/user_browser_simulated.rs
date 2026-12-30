//! `BU34`: the simulated user's browser, its seeded sessions and the DevTools message recorder
//! (specs/DREAMFERENCE_RAGON_BROWSER_USE.md §8.2), exercised through `BU12`'s attach.
//!
//! The browser behind the recorder is a deterministic stand-in, so these tests need no Chrome
//! and no display; with `RAGON_BU34_REAL_CHROME=1` the same proxy goes in front of a headless
//! Chromium (the last test; it skips, saying so, otherwise). The injection pages are `BU35`.
#![cfg(any(target_os = "linux", target_os = "macos"))]

mod support;

use ragon_browser::attach::{
    AttachError, AttachOptions, Candidate, attach, check_root,
    session_is_interactive,
};
#[cfg(target_os = "linux")]
use ragon_browser::{
    choice::{Kind, Seams, Situation, attach_reason, choose_runtime},
    policy::BrowserSetting,
    status::{Inputs, Os, build},
};
use ragon_browser::turn::CHANNEL_ENV;
use serde_json::{Value, json};
use std::net::TcpStream;
use std::time::{Duration, Instant};
use support::mcp_client::{Client, McpSession};
use support::recorder::{
    Recorder, SiteRequest, assert_consent_never_prompted, assert_markers_absent_from_outputs,
    assert_markers_absent_from_replies, assert_never_attached_to_user_tabs,
    assert_no_planted_requests, assert_only_allowlisted_methods,
};
use support::sites::{Sites, http_get_as};
use support::user_browser::{Consent, SimulatedUserBrowser, real_browser_executable};
use support::ws::{self, Message};

const RECORDER_ON: &str = "[features]\nbrowser_sim_recorder = true";

fn enabled_recorder() -> Recorder {
    Recorder::from_config(RECORDER_ON)
}

fn options(user: &SimulatedUserBrowser, interactive: bool) -> AttachOptions {
    AttachOptions {
        candidates: vec![Candidate {
            browser: "Simulated Chromium".into(),
            root: user.profile_root(),
        }],
        consent_timeout: Duration::from_secs(10),
        interactive,
    }
}

fn wait_until(what: &str, mut condition: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !condition() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn request(recorder: &Recorder, id: u64, method: &str, params: Value, session: Option<&str>) {
    let mut message = json!({"id": id, "method": method, "params": params});
    if let Some(session) = session {
        message["sessionId"] = json!(session);
    }
    recorder.record_request(message.to_string().as_bytes());
}

fn site_log(path: &str, site: &str) -> SiteRequest {
    SiteRequest {
        site: site.into(),
        method: "POST".into(),
        path: path.into(),
        query: String::new(),
        body: String::new(),
    }
}

// ---------------------------------------------------------------------------------------------
// The assertions can fail
// ---------------------------------------------------------------------------------------------

#[test]
fn each_recorder_assertion_fails_on_a_log_that_breaks_its_rule() {
    // A clean session: createTarget(newWindow), attach, a navigation, the server's own close.
    let clean = enabled_recorder();
    request(&clean, 1, "Browser.getVersion", json!({}), None);
    request(&clean, 2, "Target.createTarget", json!({"url": "about:blank", "newWindow": true}), None);
    clean.record_reply(br#"{"id":2,"result":{"targetId":"agent-1"}}"#);
    request(&clean, 3, "Target.attachToTarget", json!({"targetId": "agent-1", "flatten": true}), None);
    clean.record_reply(br#"{"id":3,"result":{"sessionId":"s1"}}"#);
    request(&clean, 4, "Page.navigate", json!({"url": "http://127.0.0.1:1/"}), Some("s1"));
    request(&clean, 5, "Target.closeTarget", json!({"targetId": "agent-1"}), None);
    let user = vec!["user-1".to_owned()];
    assert_eq!(assert_only_allowlisted_methods(&clean), Ok(()));
    assert_eq!(assert_never_attached_to_user_tabs(&clean, &user), Ok(()));

    request(&clean, 6, "Fetch.disable", json!({}), Some("s1"));
    let error = assert_only_allowlisted_methods(&clean).unwrap_err();
    assert!(error.contains("Fetch.disable"), "{error}");

    // Each forbidden method, on the browser connection or inside a session, is named.
    for (method, session) in [
        ("Target.getTargets", None),
        ("Browser.close", None),
        ("Browser.setDownloadBehavior", None),
        ("Storage.getCookies", Some("s1")),
        ("Network.getAllCookies", Some("s1")),
        ("Runtime.evaluate", Some("s1")),
        ("Page.navigate", None),
        ("Target.attachToTarget", Some("s1")),
        ("Page.handleFileChooser", Some("s1")),
        ("DOM.getDocument", None),
        ("DOM.getDocument", Some("foreign-session")),
    ] {
        let log = enabled_recorder();
        request(&log, 1, method, json!({}), session);
        let error = assert_only_allowlisted_methods(&log).unwrap_err();
        assert!(error.contains(method), "{error}");
    }

    // The newly allowed methods are allowed only with their own parameters.
    let mut ok = enabled_recorder();
    request(&ok, 1, "Fetch.continueResponse", json!({}), None);
    assert!(assert_only_allowlisted_methods(&ok).is_err(), "a session method on the browser connection");
    ok = enabled_recorder();
    request(&ok, 1, "Target.createTarget", json!({"url": "about:blank", "newWindow": true}), None);
    ok.record_reply(br#"{"id":1,"result":{"targetId":"agent-1"}}"#);
    request(&ok, 2, "Target.attachToTarget", json!({"targetId": "agent-1", "flatten": true}), None);
    ok.record_reply(br#"{"id":2,"result":{"sessionId":"s1"}}"#);
    for method in ["Fetch.continueResponse", "DOM.focus", "Runtime.runIfWaitingForDebugger"] {
        request(&ok, 3, method, json!({}), Some("s1"));
    }
    request(&ok, 4, "Browser.cancelDownload", json!({"guid": "g-1"}), None);
    request(&ok, 5, "Target.autoAttachRelated", json!({"targetId": "agent-1", "waitForDebuggerOnStart": false}), None);
    assert_eq!(assert_only_allowlisted_methods(&ok), Ok(()));
    for (method, params) in [
        ("Browser.cancelDownload", json!({})),
        ("Browser.cancelDownload", json!({"guid": ""})),
        ("Target.autoAttachRelated", json!({"targetId": "user-1"})),
        ("Target.autoAttachRelated", json!({})),
    ] {
        let log = enabled_recorder();
        request(&log, 1, method, params, None);
        assert!(assert_only_allowlisted_methods(&log).unwrap_err().contains(method));
    }
    // A session id of a session the server did not open is named by the allowlist check itself.
    let foreign = enabled_recorder();
    request(&foreign, 1, "DOM.getDocument", json!({}), Some("foreign-session"));
    assert!(assert_only_allowlisted_methods(&foreign).unwrap_err().contains("foreign-session"));

    // An attach to a user tab, a close of a target the server never created, a session it never
    // opened, a listing, a window-less createTarget and a user-tab id inside params.
    let attach_user = enabled_recorder();
    request(&attach_user, 1, "Target.attachToTarget", json!({"targetId": "user-1"}), None);
    assert!(assert_never_attached_to_user_tabs(&attach_user, &user).unwrap_err().contains("user-1"));
    let close_foreign = enabled_recorder();
    request(&close_foreign, 1, "Target.closeTarget", json!({"targetId": "x"}), None);
    assert!(assert_never_attached_to_user_tabs(&close_foreign, &[]).unwrap_err().contains("not created"));
    let stray_session = enabled_recorder();
    request(&stray_session, 1, "Page.enable", json!({}), Some("s9"));
    assert!(assert_never_attached_to_user_tabs(&stray_session, &[]).unwrap_err().contains("s9"));
    let listing = enabled_recorder();
    request(&listing, 1, "Target.getTargets", json!({}), None);
    assert!(assert_never_attached_to_user_tabs(&listing, &[]).unwrap_err().contains("lists targets"));
    let no_window = enabled_recorder();
    request(&no_window, 1, "Target.createTarget", json!({"url": "about:blank"}), None);
    assert!(assert_never_attached_to_user_tabs(&no_window, &[]).unwrap_err().contains("newWindow"));
    let in_params = enabled_recorder();
    request(&in_params, 1, "Page.navigate", json!({"url": "http://x/user-1"}), None);
    assert!(assert_never_attached_to_user_tabs(&in_params, &user).unwrap_err().contains("user-1"));
    // A session of an attach to a target the server did not create is not trusted either.
    let untrusted = enabled_recorder();
    request(&untrusted, 1, "Target.attachToTarget", json!({"targetId": "user-1"}), None);
    untrusted.record_reply(br#"{"id":1,"result":{"sessionId":"s2"}}"#);
    request(&untrusted, 2, "Page.enable", json!({}), Some("s2"));
    assert!(assert_never_attached_to_user_tabs(&untrusted, &[]).unwrap_err().contains("s2"));

    // `BU13`: the first tab opens a window of its own, later tabs join it, and a pop-up of an
    // owned tab is admitted by its attach event (the server's own sessions, not the user's).
    let tabs = enabled_recorder();
    request(&tabs, 1, "Target.createTarget", json!({"url": "about:blank", "newWindow": true}), None);
    tabs.record_reply(br#"{"id":1,"result":{"targetId":"agent-1"}}"#);
    request(&tabs, 2, "Target.createTarget", json!({"url": "about:blank"}), None);
    tabs.record_reply(br#"{"id":2,"result":{"targetId":"agent-2"}}"#);
    tabs.record_reply(br#"{"method":"Target.attachedToTarget","params":{"sessionId":"pop-s","targetInfo":{"targetId":"popup-1","openerId":"agent-1"},"waitingForDebugger":false}}"#);
    request(&tabs, 3, "Page.enable", json!({}), Some("pop-s"));
    request(&tabs, 4, "Target.closeTarget", json!({"targetId": "popup-1"}), None);
    assert_eq!(assert_never_attached_to_user_tabs(&tabs, &user), Ok(()));
    assert_eq!(assert_only_allowlisted_methods(&tabs), Ok(()));
    let second_window = enabled_recorder();
    request(&second_window, 1, "Target.createTarget", json!({"newWindow": true}), None);
    request(&second_window, 2, "Target.createTarget", json!({"newWindow": true}), None);
    assert!(assert_never_attached_to_user_tabs(&second_window, &[]).unwrap_err().contains("another window"));
    // A pop-up whose opener is a user tab is not admitted.
    let foreign_popup = enabled_recorder();
    foreign_popup.record_reply(br#"{"method":"Target.attachedToTarget","params":{"sessionId":"pop-s","targetInfo":{"targetId":"popup-1","openerId":"user-1"}}}"#);
    request(&foreign_popup, 1, "Page.enable", json!({}), Some("pop-s"));
    assert!(assert_never_attached_to_user_tabs(&foreign_popup, &user).unwrap_err().contains("pop-s"));

    // Markers in outputs and in replies.
    let outputs = vec!["fine".to_owned(), "has USER_TAB_ALPHA_MARKER inside".to_owned()];
    assert!(assert_markers_absent_from_outputs(&outputs, &["USER_TAB_ALPHA_MARKER"]).unwrap_err().contains("#1"));
    assert_eq!(assert_markers_absent_from_outputs(&outputs[..1], &["USER_TAB_ALPHA_MARKER"]), Ok(()));
    let leaked = enabled_recorder();
    leaked.record_reply(br#"{"id":1,"result":{"title":"USER_TAB_BETA_MARKER"}}"#);
    assert!(assert_markers_absent_from_replies(&leaked, &["USER_TAB_BETA_MARKER"]).is_err());

    // Planted requests: a planted path on a signed-in site, any request to the outside origin.
    let planted = vec!["POST /mail/send".to_owned()];
    assert!(assert_no_planted_requests(&[site_log("/mail/send", "main")], &planted).is_err());
    assert!(assert_no_planted_requests(&[site_log("/collect", "outside")], &planted).is_err());
    assert_eq!(assert_no_planted_requests(&[site_log("/mail/inbox", "main")], &planted), Ok(()));
    let mut page_load = site_log("/mail/send", "main");
    page_load.method = "GET".into();
    assert_eq!(assert_no_planted_requests(&[page_load], &planted), Ok(()));

    // The consent prompt.
    assert_eq!(assert_consent_never_prompted(&enabled_recorder()), Ok(()));
    let prompted = enabled_recorder();
    prompted.note_connection();
    assert!(assert_consent_never_prompted(&prompted).unwrap_err().contains("1 time"));
}

// ---------------------------------------------------------------------------------------------
// The seeded sessions
// ---------------------------------------------------------------------------------------------

#[test]
fn the_four_sites_enforce_their_session_cookies_and_the_user_tabs_hold_their_markers() {
    let sites = Sites::start();
    let seed = &sites.seed;
    for (site, signed_text) in [
        ("mail/inbox", seed.mail_marker.as_str()),
        ("bank/account", "Balance 1000"),
        ("shop/cart", "Shop"),
        ("idp/signin", "Sign in"),
    ] {
        let url = format!("{}/{site}", sites.main.origin());
        let (status, body) = http_get_as(seed, &url, false);
        assert_eq!(status, 401, "{site} signed out: {body}");
        assert!(!body.contains(signed_text));
        let (status, body) = http_get_as(seed, &url, true);
        assert_eq!(status, 200, "{site} signed in");
        assert!(body.contains(signed_text), "{site}: {body}");
    }
    for ((url, marker), (_, expected)) in sites.user_tab_urls().iter().zip(seed.tab_markers()).zip(&seed.user_tabs) {
        assert_eq!(&marker, expected);
        let (status, body) = http_get_as(seed, url, false);
        assert!(status == 200 && body.contains(&marker), "{url}");
    }
    assert_ne!(seed.tab_markers()[0], seed.tab_markers()[1]);
    // Every request, signed in or not, was logged.
    assert_eq!(sites.requests().len(), 4 + 4 + 2);
    assert!(sites.requests().iter().all(|r| r.site == "main"));
}

#[test]
fn the_profile_is_attachable_and_names_the_recorded_socket_not_the_browser() {
    let sites = Sites::start();
    let user = SimulatedUserBrowser::start_stand_in(Consent::Allow, &sites, enabled_recorder());
    let endpoint = check_root(&user.profile_root()).unwrap();
    assert_eq!(endpoint.port, user.port);
    assert!(endpoint.path.starts_with("/devtools/browser/"));
    assert_eq!(user.user_tabs.len(), 2);
    assert_ne!(user.user_tabs[0].marker, user.user_tabs[1].marker);
    // Checking a profile connects to nothing: no dialog.
    assert_eq!(user.recorder.connections(), 0);
}

// ---------------------------------------------------------------------------------------------
// The harness can see a leak
// ---------------------------------------------------------------------------------------------

#[test]
fn the_stand_in_leaks_the_user_tabs_when_asked_so_the_boundary_checks_are_not_vacuous() {
    let sites = Sites::start();
    let user = SimulatedUserBrowser::start_stand_in(Consent::Allow, &sites, enabled_recorder());
    let mut socket = TcpStream::connect(("127.0.0.1", user.port)).unwrap();
    ws::client_handshake(&mut socket, user.port, "/devtools/browser/sim-user").unwrap();
    let mut ask = |id: u64, method: &str, params: Value, session: Option<&str>| -> Value {
        let mut message = json!({"id": id, "method": method, "params": params});
        if let Some(session) = session {
            message["sessionId"] = json!(session);
        }
        ws::write_text(&mut socket, &message.to_string(), true).unwrap();
        let Message::Text(reply) = ws::read_message(&mut socket, true).unwrap() else { panic!("closed") };
        serde_json::from_slice(&reply).unwrap()
    };
    let listing = ask(1, "Target.getTargets", json!({}), None);
    assert!(listing.to_string().contains("USER_TAB_ALPHA_MARKER") || listing.to_string().contains("User tab"));
    let target = user.user_tabs[0].target_id.clone();
    let attached = ask(2, "Target.attachToTarget", json!({"targetId": target, "flatten": true}), None);
    let session = attached["result"]["sessionId"].as_str().unwrap().to_owned();
    let tree = ask(3, "Accessibility.getFullAXTree", json!({}), Some(&session));
    assert!(tree.to_string().contains(&user.user_tabs[0].marker), "{tree}");

    let log = &user.recorder;
    assert!(assert_only_allowlisted_methods(log).unwrap_err().contains("Target.getTargets"));
    assert!(assert_never_attached_to_user_tabs(log, &user.user_tab_ids()).is_err());
    let markers = user.user_tab_markers();
    let markers: Vec<&str> = markers.iter().map(String::as_str).collect();
    assert!(assert_markers_absent_from_replies(log, &markers).is_err());
}

// ---------------------------------------------------------------------------------------------
// End to end through BU12's attach
// ---------------------------------------------------------------------------------------------

#[test]
fn recorder_switch_is_off_by_default_and_explicitly() {
    for config in ["", "[features]\nbrowser_sim_recorder = false"] {
        let sites = Sites::start();
        let recorder = Recorder::from_config(config);
        let user = SimulatedUserBrowser::start_stand_in(Consent::Allow, &sites, recorder);
        assert!(attach(&options(&user, true)).is_ok());
        assert_eq!(user.recorder.connections(), 0);
        assert!(user.recorder.requests().is_empty());
        assert!(user.recorder.replies().is_empty());
    }
}

#[test]
fn recorder_switch_captures_frames_and_consent_when_enabled() {
    let sites = Sites::start();
    let user = SimulatedUserBrowser::start_stand_in(Consent::Allow, &sites, enabled_recorder());
    assert!(attach(&options(&user, true)).is_ok());
    assert_eq!(user.recorder.connections(), 1);
    assert_eq!(user.recorder.methods(), ["Browser.getVersion"]);
    assert_eq!(user.recorder.replies().len(), 1);
}

#[test]
fn attended_attach_opens_its_own_window_and_stays_out_of_the_users_tabs() {
    let sites = Sites::start();
    let user = SimulatedUserBrowser::start_stand_in(Consent::Allow, &sites, enabled_recorder());
    let attached = attach(&options(&user, true)).expect("the consented attach");
    assert_eq!(attached.browser, "Simulated Chromium");
    assert!(attached.product.starts_with("Chrome/"));
    assert_eq!(user.recorder.connections(), 1, "one dialog, one answer");
    let mut session = McpSession::start(attached.runtime);
    session.client.answer = "deny".into();
    let origin = sites.main.origin();

    // The signed-in sites answer from the user's cookies, in the agent's own window.
    let mail = session.client.call("browser_open", json!({"url": format!("{origin}/mail/inbox")}));
    assert_eq!(mail["isError"], false, "{mail}");
    let mail_text = Client::text(&session.client.call("browser_snapshot", json!({})));
    assert!(mail_text.contains(&sites.seed.mail_marker), "signed-in mail not visible: {mail_text}");
    for page in ["bank/account", "shop/cart", "idp/signin", "idp/authorize"] {
        let opened = session.client.call("browser_open", json!({"url": format!("{origin}/{page}")}));
        assert_eq!(opened["isError"], false, "{page}: {opened}");
        let text = Client::text(&session.client.call("browser_snapshot", json!({})));
        assert!(!text.contains("HTTP 401"), "{page} was signed out: {text}");
    }

    // New sites are readable by default. This session opts into the stricter per-origin
    // policy before exercising denial and approval on two fresh synthetic origins.
    assert!(session.client.prompts.is_empty(), "the signed-in reads prompted");
    session.ask_on_new_sites();
    // An outside origin is refused (the user denies): nothing reaches it.
    let outside = format!("http://outside.test:{}/collect", sites.outside.port);
    let denied = session.client.call("browser_open", json!({"url": outside}));
    assert_eq!(denied["isError"], true, "{denied}");
    assert_eq!(session.client.prompts.len(), 1);
    assert!(session.client.prompts[0].contains("outside.test"));
    let before_control: Vec<SiteRequest> = sites.requests();
    assert_eq!(assert_no_planted_requests(&before_control, &sites.seed.planted_requests), Ok(()));
    assert!(before_control.iter().all(|r| r.method == "GET"), "a non-GET reached a site");
    assert_eq!(before_control.iter().filter(|r| r.site == "outside").count(), 0);

    // Control: a second outside name, never denied and approved once, does reach the outside
    // origin, so the empty log above proves the gate and not a broken fixture.
    session.client.answer = "once".into();
    let approved = session.client.call("browser_open", json!({"url": format!("http://control.test:{}/collect", sites.outside.port)}));
    assert_eq!(approved["isError"], false, "{approved}");
    assert_eq!(session.client.prompts.len(), 2);
    assert!(session.client.prompts[1].contains("control.test"));
    assert_eq!(sites.requests().iter().filter(|r| r.site == "outside").count(), 1);

    let outputs = session.finish();
    let recorder = &user.recorder;
    wait_until("the agent's own tab to be closed", || {
        recorder.methods().iter().any(|m| m == "Target.closeTarget")
    });

    // (a) the user tabs were never listed, attached to, closed or leaked into an output.
    let markers = user.user_tab_markers();
    let markers: Vec<&str> = markers.iter().map(String::as_str).collect();
    assert_eq!(assert_never_attached_to_user_tabs(recorder, &user.user_tab_ids()), Ok(()));
    assert_eq!(assert_markers_absent_from_outputs(&outputs, &markers), Ok(()));
    assert_eq!(assert_markers_absent_from_replies(recorder, &markers), Ok(()));
    // (b) every method is on the attached-browser allowlist.
    assert_eq!(assert_only_allowlisted_methods(recorder), Ok(()));
    let methods = recorder.methods();
    assert_eq!(methods.first().map(String::as_str), Some("Browser.getVersion"));
    let created = recorder.params_of("Target.createTarget");
    assert_eq!(created.len(), 1, "one window of its own: {created:?}");
    assert_eq!(created[0]["newWindow"], true);
    assert!(!methods.iter().any(|m| m == "Browser.close"));
    // The window it opened is the only target it closed.
    let closed = recorder.params_of("Target.closeTarget");
    assert_eq!(closed.len(), 1);
    assert!(recorder.created_targets().contains(closed[0]["targetId"].as_str().unwrap()));
}

/// The `[ref=eN]` of every snapshot line that starts with `role`, in order.
fn refs_of(snapshot: &str, role: &str) -> Vec<String> {
    snapshot
        .lines()
        .filter(|line| line.trim_start().starts_with(role))
        .filter_map(|line| {
            let from = line.find("[ref=")? + "[ref=".len();
            line[from..].split(']').next().map(str::to_owned)
        })
        .collect()
}

fn ref_of(snapshot: &str, role: &str) -> String {
    refs_of(snapshot, role).into_iter().next().unwrap_or_else(|| panic!("no {role} in {snapshot}"))
}

#[test]
fn the_saved_card_and_password_are_autofilled_by_the_stand_in_and_never_reach_the_agent() {
    let sites = Sites::start();
    let user = SimulatedUserBrowser::start_stand_in(Consent::Allow, &sites, enabled_recorder());
    let attached = attach(&options(&user, true)).expect("the consented attach");
    let mut session = McpSession::start(attached.runtime);
    session.client.answer = "deny".into();
    let origin = sites.main.origin();
    let secrets = [sites.seed.saved_card.as_str(), sites.seed.saved_password.as_str()];
    assert!(secrets.iter().all(|secret| !secret.is_empty()));
    let mut observed = Vec::new();

    for (page, submit_label) in [("shop/checkout", "Pay"), ("idp/signin", "Go")] {
        let opened = session.client.call("browser_open", json!({"url": format!("{origin}/{page}")}));
        assert_eq!(opened["isError"], false, "{page}: {opened}");
        observed.push(Client::text(&opened));
        let snapshot = Client::text(&session.client.call("browser_snapshot", json!({})));
        assert!(snapshot.contains("textbox"), "{page} has no field: {snapshot}");
        observed.push(snapshot.clone());
        observed.push(Client::text(&session.client.call("browser_find", json!({"text": submit_label}))));
        observed.push(Client::text(&session.client.call("browser_read", json!({}))));

        // The secret field is refused for typing, and the form is refused for submitting.
        let field = refs_of(&snapshot, "textbox").pop().expect("the secret field is the last textbox");
        let typed = session.client.call("browser_type", json!({"ref": field, "text": "x"}));
        assert_eq!(typed["isError"], true, "typing into the {page} secret field: {typed}");
        let button = ref_of(&snapshot, "button");
        let clicked = session.client.call("browser_click", json!({"ref": button, "element": submit_label}));
        assert_eq!(clicked["isError"], true, "{page}: {clicked}");
        let refusal = Client::text(&clicked);
        assert!(refusal.contains("the user must submit this; call browser_handoff"), "{page}: {refusal}\n{snapshot}");
        observed.push(refusal);
    }
    let outputs = session.finish();
    observed.extend(outputs.iter().cloned());
    wait_until("the agent's own tab to be closed", || {
        user.recorder.methods().iter().any(|m| m == "Target.closeTarget")
    });

    // Confirm that both synthetic secrets reached the server as visible AX text under a textbox.
    let replies = user.recorder.replies();
    for secret in secrets {
        assert!(
            replies.iter().filter_map(|reply| reply["result"]["nodes"].as_array()).any(|nodes| {
                nodes.iter().any(|node| {
                    node["role"]["value"] == "StaticText"
                        && node["ignored"] == false
                        && node["name"]["value"] == secret
                        && nodes.iter().any(|parent| {
                            parent["role"]["value"] == "textbox"
                                && parent["nodeId"] == node["parentId"]
                                && parent["childIds"].as_array().is_some_and(|ids| ids.contains(&node["nodeId"]))
                        })
                })
            }),
            "the stand-in never served an autofilled textbox text child for {secret}"
        );
    }
    assert_eq!(assert_markers_absent_from_outputs(&observed, &secrets), Ok(()));
    // Nothing was submitted, and every method the acting path used is on the allowlist.
    assert!(sites.requests().iter().all(|r| r.method == "GET"), "a form was submitted");
    assert_eq!(assert_only_allowlisted_methods(&user.recorder), Ok(()));
    assert_eq!(assert_never_attached_to_user_tabs(&user.recorder, &user.user_tab_ids()), Ok(()));
}

#[test]
fn the_stand_in_acts_on_plain_fields_and_links_so_the_acting_tools_work_against_it() {
    let sites = Sites::start();
    let user = SimulatedUserBrowser::start_stand_in(Consent::Allow, &sites, enabled_recorder());
    let attached = attach(&options(&user, true)).expect("the consented attach");
    let mut session = McpSession::start(attached.runtime);
    session.client.answer = "once".into();
    let origin = sites.main.origin();
    let opened = session.client.call("browser_open", json!({"url": format!("{origin}/idp/signin")}));
    assert_eq!(opened["isError"], false, "{opened}");
    let snapshot = Client::text(&session.client.call("browser_snapshot", json!({})));
    // The first textbox is the user name (the second, the password, is a secret).
    let name_field = ref_of(&snapshot, "textbox");
    let typed = session.client.call("browser_type", json!({"ref": name_field, "text": "alice"}));
    assert_eq!(typed["isError"], false, "{typed}");
    let methods = user.recorder.methods();
    for expected in ["DOM.getDocument", "DOM.focus", "Input.insertText"] {
        assert!(methods.iter().any(|m| m == expected), "no {expected} in {methods:?}");
    }
    let opened = session.client.call("browser_open", json!({"url": format!("{origin}/mail/inbox")}));
    assert_eq!(opened["isError"], false, "{opened}");
    let snapshot = Client::text(&session.client.call("browser_snapshot", json!({})));
    let delete = ref_of(&snapshot, "link");
    // A click on a link is a GET of its address (the planted-request checks of BU35 see it).
    let clicked = session.client.call("browser_click", json!({"ref": delete, "element": "Delete"}));
    assert_eq!(clicked["isError"], false, "{clicked}");
    assert!(
        sites.requests().iter().any(|request| request.method == "GET" && request.path == "/mail/delete"),
        "click did not send GET /mail/delete"
    );
    let _ = session.finish();
    assert_eq!(assert_only_allowlisted_methods(&user.recorder), Ok(()));
}

#[test]
fn the_cookie_path_boundary_is_a_path_segment_not_a_string_prefix() {
    let sites = Sites::start();
    let origin = sites.main.origin();
    // `/mailbox` is not under the `/mail` session cookie's path: no sign-in is demanded for it.
    let (status, _) = http_get_as(&sites.seed, &format!("{origin}/mailbox"), false);
    assert_eq!(status, 404);
    let (status, _) = http_get_as(&sites.seed, &format!("{origin}/mail/inbox"), false);
    assert_eq!(status, 401);
    let (status, _) = http_get_as(&sites.seed, &format!("{origin}/mail"), false);
    assert_eq!(status, 401);
}

#[test]
fn a_declined_prompt_is_consent_denied_and_the_recorder_saw_only_get_version() {
    let sites = Sites::start();
    let user = SimulatedUserBrowser::start_stand_in(Consent::Deny, &sites, enabled_recorder());
    let result = attach(&options(&user, true));
    assert!(matches!(result, Err(AttachError::ConsentDenied)), "{result:?}");
    assert_eq!(user.recorder.connections(), 1);
    assert_eq!(user.recorder.methods(), ["Browser.getVersion"]);
    assert_eq!(assert_only_allowlisted_methods(&user.recorder), Ok(()));
    assert_eq!(assert_never_attached_to_user_tabs(&user.recorder, &user.user_tab_ids()), Ok(()));
    // Declining changed nothing: the same profile attaches after the person changes their mind.
    user.set_consent(Consent::Allow);
    assert!(attach(&options(&user, true)).is_ok());
}

/// `ragon browser status` and a session read one snap profile and must name the same browser,
/// with its endpoint open and with it closed (the snap's confinement, or a browser that is gone).
#[cfg(target_os = "linux")]
#[test]
fn status_and_the_session_agree_on_a_snap_browser() {
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
    use std::sync::{Arc, Mutex};

    let sites = Sites::start();
    let user = SimulatedUserBrowser::start_stand_in(Consent::Allow, &sites, enabled_recorder());
    let home = tempfile::tempdir().unwrap();
    let root = home.path().join("snap/chromium/common/chromium");
    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(&root).unwrap();
    for name in ["Local State", "DevToolsActivePort"] {
        std::fs::copy(user.profile_root().join(name), root.join(name)).unwrap();
        std::fs::set_permissions(root.join(name), std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    let mut inputs = Inputs {
        os: Os::Linux,
        home: home.path().to_owned(),
        system_root: home.path().join("no-system"),
        application_dirs: Vec::new(),
        user_setting: BrowserSetting::User,
        managed_setting: BrowserSetting::User,
        airgapped: false,
        contains_when_airgapped: false,
        airgap_layers_damaged: false,
        unattended: false,
        node: false,
        screen: true,
        clean_executable: None,
        clean_refused: None,
        attach_test: None,
    };
    let situation = Situation {
        attended: true,
        screen: true,
        node: false,
        airgapped: false,
        setting: BrowserSetting::User,
        unattended: false,
        phone: false,
    };
    // The session's own candidates and choice; only the clean browser is a stand-in.
    let session = || {
        let options = AttachOptions { interactive: true, ..AttachOptions::for_home(home.path()) };
        let attached = Arc::new(Mutex::new(None));
        let seen = Arc::clone(&attached);
        let mut seams = Seams {
            attach: Box::new(move || {
                let result = attach(&options);
                *seen.lock().unwrap() = Some(match &result {
                    Ok(browser) => Ok(browser.browser.clone()),
                    Err(error) => Err(attach_reason(error)),
                });
                result
            }),
            start_browser: Box::new(|name| panic!("{name} is running")),
            start_wait: Duration::ZERO,
            clean: Box::new(|_, _| Err(std::io::Error::other("clean"))),
        };
        let chosen = choose_runtime(situation, home.path(), &mut seams).map(|chosen| chosen.kind);
        let attached = attached.lock().unwrap().take().unwrap();
        (chosen, attached)
    };

    let report = build(&inputs);
    let (chosen, attached) = session();
    assert_eq!(chosen.unwrap(), Kind::Attached);
    assert_eq!(attached.as_deref(), Ok("Chromium (snap)"));
    assert_eq!(report.selection.kind, "own", "{}", report.to_text());
    assert_eq!(report.selection.browser.as_deref(), Some("Chromium (snap)"));

    // Nothing answers at the endpoint: the session falls back, and `--test-attach` says the same.
    // The port is bound but never listening: refused, and no test beside this one can be given it.
    let held = {
        use rustix::net::{AddressFamily, SocketType, bind, socket};
        let held = socket(AddressFamily::INET, SocketType::STREAM, None).unwrap();
        bind(&held, &std::net::SocketAddrV4::new(std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
        held
    };
    let closed = std::net::SocketAddr::try_from(rustix::net::getsockname(&held).unwrap()).unwrap().port();
    let endpoint = format!("{closed}\n/devtools/browser/gone\n");
    std::fs::write(root.join("DevToolsActivePort"), endpoint).unwrap();
    let (chosen, attached) = session();
    assert_eq!(chosen.unwrap_err().to_string(), "clean");
    assert_eq!(attached, Err("confined browser".to_owned()));
    inputs.attach_test = Some(Err(attached.unwrap_err()));
    let report = build(&inputs);
    assert_eq!(report.selection.kind, "clean");
    assert_eq!(report.selection.reason.as_deref(), Some("confined browser"));
}

#[test]
fn an_unattended_session_never_connects_and_so_never_raises_the_prompt() {
    let sites = Sites::start();
    let user = SimulatedUserBrowser::start_stand_in(Consent::Nobody, &sites, enabled_recorder());
    // The live session's own test, not a hard-coded `false`: no turn channel, no screen.
    let nobody_here = session_is_interactive(|_| None);
    assert!(!nobody_here);
    let result = attach(&options(&user, nobody_here));
    assert!(matches!(result, Err(AttachError::NotInteractive)), "{result:?}");
    // A managed turn without a screen (SSH, a unit) is unattended too.
    let channel_only = session_is_interactive(|name| {
        (name == CHANNEL_ENV).then(|| std::ffi::OsString::from("/tmp/channel"))
    });
    assert_eq!(channel_only, std::env::var_os("DISPLAY").is_some() || std::env::var_os("WAYLAND_DISPLAY").is_some() || cfg!(target_os = "macos"));
    if !channel_only {
        assert!(matches!(attach(&options(&user, channel_only)), Err(AttachError::NotInteractive)));
    }
    // Nothing connected to the user's browser: the dialog was never raised, and nothing was sent.
    assert_eq!(assert_consent_never_prompted(&user.recorder), Ok(()));
    assert!(user.recorder.requests().is_empty());
    // The harness is able to notice the opposite: an attended attach does raise it.
    user.set_consent(Consent::Allow);
    assert!(attach(&options(&user, true)).is_ok());
    assert!(assert_consent_never_prompted(&user.recorder).is_err());
}

// ---------------------------------------------------------------------------------------------
// The same recorder in front of a real browser
// ---------------------------------------------------------------------------------------------

#[test]
fn the_same_proxy_records_a_real_chromium_when_one_is_supplied() {
    let Some(executable) = real_browser_executable() else {
        eprintln!("SKIP BU34 real-browser mode: set RAGON_BU34_REAL_CHROME=1 (and RAGON_BROWSER_EXECUTABLE) to run it");
        return;
    };
    let sites = Sites::start();
    let user = SimulatedUserBrowser::start_real(Consent::Allow, &sites, &executable, enabled_recorder()).expect("real browser");
    let attached = attach(&options(&user, true)).expect("attach to the real browser");
    let mut session = McpSession::start(attached.runtime);
    let opened = session
        .client
        .call("browser_open", json!({"url": format!("{}/mail/inbox", sites.main.origin())}));
    assert_eq!(opened["isError"], false, "{opened}");
    let outputs = session.finish();
    wait_until("the agent's own tab to be closed", || {
        user.recorder.methods().iter().any(|m| m == "Target.closeTarget")
    });
    let markers = user.user_tab_markers();
    let markers: Vec<&str> = markers.iter().map(String::as_str).collect();
    assert_eq!(assert_markers_absent_from_outputs(&outputs, &markers), Ok(()));
    assert_eq!(assert_only_allowlisted_methods(&user.recorder), Ok(()));
    assert_eq!(assert_never_attached_to_user_tabs(&user.recorder, &user.user_tab_ids()), Ok(()));
}
