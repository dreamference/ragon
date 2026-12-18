//! A bare `ragon --remote` goes to the primary (specs/DREAMFERENCE_RAGON_REMOTE_SESSIONS.md §3.4,
//! A5, named difference D12; row RS17).
//!
//! Codex needs an address after `--remote`; Ragon gives the bare flag one: the primary's gate,
//! as the launcher already reaches and trusts it, with the signed-in account's token in a variable
//! named by `--remote-auth-token-env`. Every form Codex accepts, and every form it refuses, goes
//! to Codex unchanged (rule R1, test T2): only `--remote` as the last argument, or followed by
//! another flag, is bare.
//!
//! Two steps, because the gate is known only after the account start (`auth::start`):
//!
//! * [`mark`], before the subcommand is read: the bare flag gets [`PLACEHOLDER`], so the word
//!   after it is not taken for its value. The placeholder is an address in `.invalid`, which never
//!   resolves: if it ever reached Codex, the dial would fail and nothing would be sent.
//! * [`fill`], after the account start: the placeholder becomes the gate's session address, but
//!   only when the gate is the pinned primary, it is `wss://` (or `ws://` on this machine), and a
//!   sign-in exists. Then Codex trusts the primary's pinned CA (`CODEX_CA_CERTIFICATE`, A6) and
//!   reads the token from [`TOKEN_ENV`], unless the user named a variable of their own.
//!
//! An explicit address never gets the account's token: the user chose where it goes, and Codex's
//! own `--remote-auth-token-env` is how they send one.

use std::ffi::OsString;
use std::time::Duration;

/// The address a bare `--remote` holds between [`mark`] and [`fill`]. Never resolvable (RFC 6761).
pub const PLACEHOLDER: &str = "wss://ragon-primary.invalid:8000/";

/// The variable Codex reads the account's token from for a bare `--remote`. Set only for that
/// session, and only by [`fill`]; the saved sign-in is in no variable otherwise.
pub const TOKEN_ENV: &str = "RAGON_REMOTE_AUTH_TOKEN";

const TOKEN_FLAG: &str = "--remote-auth-token-env";

/// A bare `--remote` found in the user's arguments.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Bare {
    /// Its index in the user's arguments (program name not counted).
    pub index: usize,
    /// Whether the user named a token variable of their own (`--remote-auth-token-env`).
    pub own_token: bool,
}

/// The first bare `--remote`: the last argument, or followed by a word that starts with `-`.
/// Words after `--` are the prompt and are never read. `--remote=<value>` and `--remote <word>`
/// are Codex's, whatever the value. `--help` and `--version` leave everything to Codex.
pub fn find_bare(user_args: &[String]) -> Option<Bare> {
    let options = user_args.iter().position(|arg| arg == "--").map_or(user_args, |end| &user_args[..end]);
    if options.iter().any(|arg| matches!(arg.as_str(), "--help" | "-h" | "--version" | "-V")) {
        return None;
    }
    let index = (0..options.len()).find(|&i| {
        options[i] == "--remote" && user_args.get(i + 1).is_none_or(|next| next.starts_with('-'))
    })?;
    let own_token = options.iter().any(|arg| arg == TOKEN_FLAG || arg.starts_with(&format!("{TOKEN_FLAG}=")));
    Some(Bare { index, own_token })
}

/// The arguments (program name first) with [`PLACEHOLDER`] after a bare `--remote` and, unless the
/// user named their own, `--remote-auth-token-env` [`TOKEN_ENV`] beside it, in the same
/// subcommand's place. Unchanged when there is no bare `--remote`.
pub fn mark(args: Vec<OsString>, user_args: &[String]) -> (Vec<OsString>, Option<Bare>) {
    let Some(bare) = find_bare(user_args) else {
        return (args, None);
    };
    let mut args = args;
    let at = bare.index + 2;
    let mut added: Vec<OsString> = vec![PLACEHOLDER.into()];
    if !bare.own_token {
        added.extend([TOKEN_FLAG.into(), TOKEN_ENV.into()]);
    }
    args.splice(at..at, added);
    (args, Some(bare))
}

/// The session address of `gate`, the launcher's gate URL: `https://h:p` gives `wss://h:p/`, and
/// plain `http://` only on this machine gives `ws://h:p/`. The port is always written (Codex
/// needs it).
pub fn session_address(gate: &str) -> Result<String, String> {
    let gate = crate::reachable_gate(gate.trim());
    let url = reqwest::Url::parse(gate.trim_end_matches('/')).map_err(|_| format!("The node address {gate} is not a URL."))?;
    let host = url.host_str().filter(|h| !h.is_empty()).ok_or_else(|| format!("The node address {gate} has no host."))?;
    let port = url.port_or_known_default().ok_or_else(|| format!("The node address {gate} has no port."))?;
    let bare_host = host.trim_start_matches('[').trim_end_matches(']');
    let loopback = bare_host.eq_ignore_ascii_case("localhost") || bare_host.parse::<std::net::IpAddr>().is_ok_and(|ip| ip.is_loopback());
    let scheme = match url.scheme() {
        "https" => "wss",
        "http" if loopback => "ws",
        "http" => return Err(format!(
            "This client reaches its node over plain HTTP ({gate}), and a session across machines needs wss://: sign in to the node with ragon login, or give the address: ragon --remote wss://<primary>:<port>/"
        )),
        _ => return Err(format!("The node address {gate} is neither https nor http.")),
    };
    Ok(format!("{scheme}://{host}:{port}/"))
}

/// The node the launcher's gate is, against the pinned primary: the bare form goes to the primary
/// only, never to whichever node this client happens to use.
pub fn check_primary(node_id: Option<&str>, node_name: &str, primary: Option<&str>) -> Result<(), String> {
    let Some(primary) = primary else {
        return Err("A bare --remote goes to your primary, and this client has none pinned: sign in with ragon login, or give the address: ragon --remote wss://<host>:<port>/".into());
    };
    match node_id {
        Some(id) if id == primary => Ok(()),
        Some(_) => Err(format!(
            "A bare --remote goes to your primary {primary}, but this client uses the node {node_name}: run ragon node use {primary}, or give the primary's address: ragon --remote wss://<primary>:<port>/"
        )),
        None => Err("A bare --remote goes to your primary, and the node this client uses did not say which node it is: try again when it answers, or give the address: ragon --remote wss://<primary>:<port>/".into()),
    }
}

/// [`PLACEHOLDER`] replaced by `address`; an error when it is not there (nothing was marked).
pub fn replace(args: Vec<OsString>, address: &str) -> Result<Vec<OsString>, String> {
    let mut args = args;
    let slot = args.iter().position(|arg| arg == PLACEHOLDER).ok_or("The bare --remote was lost before its address was set.")?;
    args[slot] = address.into();
    Ok(args)
}

/// The second step (see the module): the gate `host` checked as the pinned primary, the address
/// set, and the CA and token handed to Codex. Called after `auth::start`, before Codex starts any
/// thread of its own.
pub async fn fill(args: Vec<OsString>, bare: &Bare, host: &str) -> anyhow::Result<Vec<OsString>> {
    use crate::remote_attach::{Refusal, parse_target, prepare};
    let home = crate::auth::local::ragon_home().ok_or_else(|| anyhow::anyhow!("The Ragon home cannot be found (HOME is not set)."))?;
    let primary = crate::auth::switcher::read_state(&home).ok().and_then(|state| state.active);
    let address = session_address(host).map_err(anyhow::Error::msg)?;
    // Asked under the CAs the account start trusts: the gate names itself over a verified connection.
    let client = crate::proxy::direct_client(Duration::from_secs(5))?;
    let gate = crate::reachable_gate(host.trim());
    let info = crate::auth::fetch_info(&client, gate.trim_end_matches('/')).await;
    let name = info.as_ref().map_or_else(|| gate.clone(), |info| info.node_name.clone());
    check_primary(info.as_ref().map(|info| info.node_id.as_str()), &name, primary.as_deref()).map_err(anyhow::Error::msg)?;
    let id = primary.unwrap_or_default();
    let bearer = crate::auth::local::current_bearer().filter(|b| !b.trim().is_empty());
    if !bare.own_token && bearer.is_none() {
        anyhow::bail!("{}", Refusal::NoBearer);
    }
    // The user's own token variable is theirs to fill: only the pin and the address are checked.
    let presence = if bare.own_token { Some("-") } else { bearer.as_deref() };
    let pin = if parse_target(&address).map_err(|refusal| anyhow::anyhow!("{refusal}"))?.secure {
        Some(prepare(std::env::consts::OS, &home, &id, &address, presence, None).map_err(|refusal| anyhow::anyhow!("{refusal}"))?.pin)
    } else {
        // `ws://` on this machine (`parse_target` refuses it elsewhere): no certificate to trust.
        None
    };
    let args = replace(args, &address).map_err(anyhow::Error::msg)?;
    // SAFETY: on the launcher's start-up path, before the Codex session spawns threads of its own,
    // as `auth::start` does for the same variables.
    unsafe {
        for (name, value) in pin.iter().flat_map(|pin| pin.env()) {
            std::env::set_var(name, value);
        }
        if !bare.own_token
            && let Some(bearer) = bearer
        {
            std::env::set_var(TOKEN_ENV, bearer);
        }
    }
    Ok(args)
}

/// For a command that never reaches the account start: the bare form needs the gate, so it is
/// refused with the explicit form to use instead.
pub fn refusal_without_session() -> String {
    "A bare --remote is for sessions (ragon --remote, ragon resume --remote): give this command the address, --remote wss://<primary>:<port>/".into()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(list: &[&str]) -> Vec<String> {
        list.iter().map(|w| w.to_string()).collect()
    }

    fn marked(list: &[&str]) -> Vec<String> {
        let user = words(list);
        let mut args: Vec<OsString> = vec!["ragon".into()];
        args.extend(user.iter().map(OsString::from));
        mark(args, &user).0.into_iter().skip(1).map(|a| a.to_string_lossy().into_owned()).collect()
    }

    #[test]
    fn only_a_flag_with_no_value_is_bare() {
        assert_eq!(find_bare(&words(&["--remote"])), Some(Bare { index: 0, own_token: false }));
        assert_eq!(find_bare(&words(&["--remote", "--model", "m"])), Some(Bare { index: 0, own_token: false }));
        assert_eq!(find_bare(&words(&["resume", "--last", "--remote"])), Some(Bare { index: 2, own_token: false }));
        assert_eq!(find_bare(&words(&["--remote", "--", "fix it"])), Some(Bare { index: 0, own_token: false }));
        assert_eq!(find_bare(&words(&["--remote", "--remote-auth-token-env", "MINE"])), Some(Bare { index: 0, own_token: true }));
        assert_eq!(find_bare(&words(&["--remote-auth-token-env=MINE", "--remote"])), Some(Bare { index: 1, own_token: true }));
    }

    /// T2 (R1): every form Codex accepts or refuses reaches Codex unchanged, so its own checks and
    /// messages answer. Only the truly bare flag is Ragon's (D12).
    #[test]
    fn every_other_form_goes_to_codex_unchanged() {
        let cases: &[&[&str]] = &[
            &["--remote", "wss://p:8000/"],
            &["--remote", "ws://127.0.0.1:4222/"],
            &["--remote", "unix://"],
            &["--remote", "primary.local:8000"],
            &["--remote", "wss://p/"],
            &["--remote", "http://p:8000/"],
            &["--remote", "resume"],
            &["--remote", "fix the bug"],
            &["--remote="],
            &["--remote=wss://p:8000/"],
            &["--remote", "--help"],
            &["-h", "--remote"],
            &["--version", "--remote"],
            &["--", "--remote"],
            &["exec", "--", "--remote"],
            &["--remote-auth-token-env", "X"],
            &["fix", "it"],
        ];
        for case in cases {
            assert_eq!(find_bare(&words(case)), None, "{case:?}");
            assert_eq!(marked(case), words(case), "{case:?}");
        }
    }

    #[test]
    fn the_mark_sits_after_the_flag_with_the_token_variable_beside_it() {
        assert_eq!(marked(&["--remote"]), words(&["--remote", PLACEHOLDER, "--remote-auth-token-env", TOKEN_ENV]));
        assert_eq!(
            marked(&["resume", "--remote", "--last"]),
            words(&["resume", "--remote", PLACEHOLDER, "--remote-auth-token-env", TOKEN_ENV, "--last"])
        );
        assert_eq!(marked(&["--remote", "--", "hi"]), words(&["--remote", PLACEHOLDER, "--remote-auth-token-env", TOKEN_ENV, "--", "hi"]));
        // The user's own variable wins: nothing of the account is added.
        assert_eq!(
            marked(&["--remote", "--remote-auth-token-env", "MINE"]),
            words(&["--remote", PLACEHOLDER, "--remote-auth-token-env", "MINE"])
        );
    }

    #[test]
    fn the_placeholder_never_resolves() {
        let url = reqwest::Url::parse(PLACEHOLDER).unwrap();
        assert!(url.host_str().unwrap().ends_with(".invalid"));
        assert!(crate::remote_attach::parse_target(PLACEHOLDER).is_ok());
    }

    #[test]
    fn the_session_address_is_the_gate_itself() {
        assert_eq!(session_address("https://10.1.2.3:8000").unwrap(), "wss://10.1.2.3:8000/");
        assert_eq!(session_address("https://spark-1.local:8000/").unwrap(), "wss://spark-1.local:8000/");
        assert_eq!(session_address("https://[fd00::7]:8000").unwrap(), "wss://[fd00::7]:8000/");
        assert_eq!(session_address("https://node.example").unwrap(), "wss://node.example:443/");
        assert_eq!(session_address("http://127.0.0.1:8000").unwrap(), "ws://127.0.0.1:8000/");
        assert_eq!(session_address("http://localhost:8000").unwrap(), "ws://localhost:8000/");
        assert!(session_address("http://10.1.2.3:8000").unwrap_err().contains("wss://"));
        assert!(session_address("ftp://p:21").is_err());
        assert!(session_address("not a url").is_err());
        for gate in ["https://10.1.2.3:8000", "http://127.0.0.1:8000", "https://[fd00::7]:8000"] {
            assert!(crate::remote_attach::parse_target(&session_address(gate).unwrap()).is_ok(), "{gate}");
        }
    }

    #[test]
    fn only_the_pinned_primary_gets_the_bare_form() {
        assert!(check_primary(Some("P"), "spark-1", Some("P")).is_ok());
        let other = check_primary(Some("S"), "spark-2", Some("P")).unwrap_err();
        assert!(other.contains("ragon node use P") && other.contains("spark-2"), "{other}");
        assert!(check_primary(None, "spark-1", Some("P")).is_err());
        assert!(check_primary(Some("P"), "spark-1", None).unwrap_err().contains("ragon login"));
    }

    #[test]
    fn the_placeholder_is_replaced_in_place() {
        let args: Vec<OsString> = ["ragon", "--remote", PLACEHOLDER, "--last"].iter().map(OsString::from).collect();
        let done = replace(args, "wss://p:8000/").unwrap();
        assert_eq!(done, ["ragon", "--remote", "wss://p:8000/", "--last"].iter().map(OsString::from).collect::<Vec<_>>());
        assert!(replace(vec!["ragon".into()], "wss://p:8000/").is_err());
    }
}
