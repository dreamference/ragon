#[cfg(test)]
#[macro_use]
extern crate ragon_test_home_macros;
#[cfg(test)]
#[path = "../test_home.rs"]
mod launcher_test_home;

use base64::Engine;
use ragon_launcher::auth::slash::{self, Plan};

fn token(claims: &serde_json::Value) -> String {
    let enc = |v: &[u8]| base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(v);
    format!("{}.{}.sig", enc(b"{}"), enc(claims.to_string().as_bytes()))
}

fn entry(role: &str) -> serde_json::Value {
    let id = token(&serde_json::json!({
        "email": "ann",
        "https://api.openai.com/auth": {"chatgpt_plan_type": role},
        "https://ragon.dev/auth": {"primary_name": "Box"},
    }));
    serde_json::json!({"tokens": {"id_token": id, "access_token": "tok"}})
}

#[test]
fn the_account_is_the_stored_one() {
    let account = slash::account_from_entry(&entry("admin")).unwrap();
    assert_eq!((account.user.as_str(), account.role.as_str(), account.node.as_deref()), ("ann", "admin", Some("Box")));
    assert_eq!(slash::item(Some(&account)).as_deref(), Some("ann @ Box"));
    assert_eq!(slash::whoami(Some(&account), false), "Signed in as ann (admin) at Box");
}

#[test]
fn no_entry_means_no_item_and_not_signed_in() {
    let old = serde_json::json!({"version": 2, "active": "p1", "entries": {"p1": entry("admin")}});
    assert!(slash::account_from_entry(&old).is_none());
    assert_eq!(slash::item(None), None);
    assert_eq!(slash::whoami(None, false), "Not signed in. Run ragon login.");
    assert!(slash::whoami(None, true).starts_with("Using API key"));
}

fn asked(cmd: &str, args: &str, user: Option<&str>) -> (String, String, Option<serde_json::Value>) {
    match slash::plan(cmd, args, user) {
        Plan::Ask(r) => (r.method.to_string(), r.path, r.body),
        Plan::Say(lines) => panic!("expected a request, got {lines:?}"),
    }
}

#[test]
fn every_command_maps_to_its_endpoint() {
    assert_eq!(asked("password", "old new", None), ("POST".into(), "/ragon/v1/users/me/password".into(), Some(serde_json::json!({"current": "old", "new": "new"}))));
    assert_eq!(asked("apikey", "", None).1, "/ragon/v1/users/me/keys");
    assert_eq!(asked("apikey", "new ci", None).2, Some(serde_json::json!({"name": "ci"})));
    assert_eq!(asked("apikey", "revoke ci", None), ("DELETE".into(), "/ragon/v1/users/me/keys/ci".into(), None));
    assert_eq!(asked("sessions", "revoke --all", None).1, "/ragon/v1/users/me/sessions");
    assert_eq!(asked("sessions", "revoke s1", None).1, "/ragon/v1/users/me/sessions/s1");
    assert_eq!(asked("users", "", None).1, "/ragon/v1/users");
}

/// A request for `/users <action> <name>`: the name and the password are in the body, never in the URL.
fn named(action: &str, name: &str, password: &str) -> (String, String, Option<serde_json::Value>) {
    ("POST".into(), format!("/ragon/v1/users/named/{action}"), Some(serde_json::json!({"username": name, "password": password})))
}

#[test]
fn a_named_action_never_asks_for_the_own_account() {
    // Every one is a legal account name; the URL library folds `.` and `..`, and `me` is the caller.
    for name in ["bob", "me", "ME", "mel", "named", "remove", ".", "..", "...", "-x"] {
        for action in ["reset", "promote", "demote", "remove"] {
            for user in [None, Some("ann"), Some("me")] {
                assert_eq!(asked("users", &format!("{action} {name} pw"), user), named(action, name, "pw"));
            }
        }
    }
    // The own removal stays one of its own, under its own word, for a person called me as well.
    assert_eq!(asked("delete-account", "me", Some("me")), ("DELETE".into(), "/ragon/v1/users/me".into(), None));
    assert!(matches!(slash::plan("delete-account", "me", Some("ann")), Plan::Say(_)));
}

#[test]
fn the_password_is_sent_byte_for_byte() {
    // One blank ends the name; everything after it is the password.
    for password in ["pw", " pw", "pw ", "  my pass  word  ", "\tpw\t", " ", "p\u{e4}ss\u{a0}", "\"quoted\"", "bob", "remove bob pw", "pw\n"] {
        assert_eq!(asked("users", &format!("remove bob {password}"), None), named("remove", "bob", password), "{password:?}");
    }
    assert_eq!(asked("users", " reset  bob pw", None), named("reset", "bob", "pw"));
    // Without a password, or with a name that is none, nothing is sent.
    for args in ["remove", "remove ", "remove bob", "remove bob ", "remove a/b pw", "remove ../bob pw", "remove a%2fb pw", "delete bob pw"] {
        assert!(matches!(slash::plan("users", args, Some("ann")), Plan::Say(_)), "{args:?}");
    }
}

#[test]
fn a_command_line_is_taken_as_typed_or_not_at_all() {
    let typed = |cmd: &str, composer: &str, prepared: &str| slash::as_typed(cmd, composer, prepared.to_string());
    // Codex hands over the arguments with both ends cut; the composer still has them.
    assert_eq!(typed("users", "/users remove bob  pw ", "remove bob  pw"), " remove bob  pw ");
    assert_eq!(asked("users", &typed("users", "/users remove bob  pw ", "remove bob  pw"), None), named("remove", "bob", " pw "));
    assert_eq!(typed("password", "/password old new", "old new"), " old new");
    // A queued line has left the composer, a long paste stands in it as a placeholder.
    for (cmd, args) in [("users", "remove bob pw"), ("password", "old new")] {
        for composer in ["".into(), "something else".into(), format!("/{cmd} [Pasted Content 2000 chars]"), format!("/{cmd} {args} more")] {
            let Plan::Say(said) = slash::plan(cmd, &typed(cmd, &composer, args), Some("ann")) else { panic!("sent with {composer:?}") };
            assert!(said[0].starts_with(&format!("/{cmd} was not sent")), "{said:?}");
        }
    }
    // The commands without a password keep what Codex prepared.
    assert_eq!(typed("apikey", "", "new laptop"), "new laptop");
}

#[test]
fn a_new_password_is_never_sent_changed() {
    assert_eq!(asked("password", " old new", None).2, Some(serde_json::json!({"current": "old", "new": "new"})));
    // Which blank belongs to which password cannot be told, so nothing is guessed.
    for args in ["old new ", "old  new", "old new\t", "old my new", "old "] {
        assert!(matches!(slash::plan("password", args, Some("ann")), Plan::Say(_)), "{args:?}");
    }
}

#[test]
fn no_name_folds_into_another_route() {
    // `/ragon/v1/users/me/keys/..` is sent as `/ragon/v1/users/me/`: the caller's own removal.
    assert_eq!(asked("apikey", "revoke ..", None), ("DELETE".into(), "/ragon/v1/users/me/keys/~2".into(), None));
    assert_eq!(asked("apikey", "revoke .", None), ("DELETE".into(), "/ragon/v1/users/me/keys/~1".into(), None));
    assert_eq!(asked("apikey", "revoke ...", None).1, "/ragon/v1/users/me/keys/...");
    for id in [".", "..", "../..", "%2e%2e", "", "7/.."] {
        assert!(matches!(slash::plan("sessions", &format!("revoke {id}"), Some("ann")), Plan::Say(_)), "{id:?}");
    }
    for cmd in ["users", "apikey", "sessions"] {
        for word in ["reset", "promote", "demote", "remove", "revoke"] {
            for name in ["me", ".", "..", "...", "me pw", ". pw", ".. pw"] {
                let Plan::Ask(request) = slash::plan(cmd, &format!("{word} {name}"), Some("ann")) else { continue };
                let sent = reqwest::Url::parse(&format!("http://gate{}", request.path)).unwrap();
                assert_eq!(sent.path(), request.path, "{cmd} {word} {name}");
                assert_ne!(sent.path().trim_end_matches('/'), "/ragon/v1/users/me", "{cmd} {word} {name}");
            }
        }
    }
}

#[test]
fn bad_arguments_get_a_usage_line_and_never_a_request() {
    for (cmd, args) in [("password", "only-one"), ("apikey", "revoke"), ("sessions", "x"), ("users", "promote"), ("users", "promote bob"), ("users", "remove ../x pw"), ("sessions", "revoke .."), ("whoami", "")] {
        assert!(matches!(slash::plan(cmd, args, Some("ann")), Plan::Say(_)), "{cmd} {args}");
    }
}

#[test]
fn delete_account_needs_the_own_username() {
    assert!(matches!(slash::plan("delete-account", "bob", Some("ann")), Plan::Say(_)));
    assert!(matches!(slash::plan("delete-account", "", Some("ann")), Plan::Say(_)));
    assert!(matches!(slash::plan("delete-account", "ann", None), Plan::Say(_)));
    assert_eq!(asked("delete-account", "ann", Some("ann")), ("DELETE".into(), "/ragon/v1/users/me".into(), None));
}

#[test]
fn answers_read_as_lines() {
    assert_eq!(slash::render("users", 403, "{}"), vec!["/users needs the admin role."]);
    assert!(slash::render("apikey", 401, "").pop().unwrap().contains("ragon login"));
    assert_eq!(slash::render("apikey", 200, r#"{"key":"sk-ragon-abc"}"#), vec!["New API key (shown once): sk-ragon-abc"]);
    assert_eq!(slash::render("sessions", 200, "[]"), vec!["Nothing to show."]);
    assert_eq!(slash::render("users", 200, r#"[{"name":"ann","role":"admin"}]"#), vec!["name=ann  role=admin"]);
    assert_eq!(slash::render("password", 400, r#"{"error":{"message":"wrong password"}}"#), vec!["/password: wrong password"]);
    assert_eq!(slash::render("delete-account", 204, ""), vec!["Done."]);
    let wrong = r#"{"error":{"code":"invalid_password","message":"The password is wrong."}}"#;
    assert_eq!(slash::render("users", 403, wrong), vec!["/users: The password is wrong."]);
    assert_eq!(slash::render("users", 200, r#"{"message":"bob is now admin."}"#), vec!["bob is now admin."]);
}

#[test]
fn wrapped_lists_show_only_display_fields_on_one_line_per_row() {
    for (cmd, field, label) in [("sessions", "sessions", "machine"), ("apikey", "keys", "name"), ("users", "users", "username")] {
        let row = serde_json::json!({(label): "one\u{001b}[2J\n\u{009b}two", "last_use": 1700000000.25,
            "key": "private-value", "prefix": "private-prefix", "tokens": [{"secret": "private-token"}]});
        let body = serde_json::json!({(field): [row.clone(), row], "key": "private-envelope"});
        let lines = slash::render(cmd, 200, &body.to_string());
        assert_eq!(lines.len(), 2, "{cmd}");
        for line in lines {
            assert!(line.contains("one") && line.contains("two") && line.contains("2023-11-14"));
            assert!(!line.contains("private") && !line.chars().any(char::is_control));
        }
    }
}
