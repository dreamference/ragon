//! `ragon exec-server --remote URL` at `/airgapped on` (docs/dev/airgapped.md).
//!
//! Codex's own command: it registers this machine with the registry at URL, whose clients then run
//! commands and read files here, outside any sandbox. As for attaching from another machine
//! (specs/DREAMFERENCE_RAGON_REMOTE_SESSIONS.md §1, row 10), `on` allows it on the user's own network
//! or overlay only. The transport (`--remote-transport`) makes no difference.
//!
//! At every level: the saved sign-in, which Codex sends as a bearer credential, leaves only for a
//! server this computer has proof of ([`prepare_exec_server_remote`]).

use crate::airgapped::Level;
use ragon_airgapped::private_ip;
use crate::{auth, destination, node, proxy};
use anyhow::{Context as _, bail};
use rustls::pki_types::{CertificateDer, pem::PemObject as _};
use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, ToSocketAddrs};
use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

/// The addresses `host` has now, as the connection would look them up.
pub fn addresses(host: &str, port: u16) -> io::Result<Vec<IpAddr>> {
    Ok((host, port).to_socket_addrs()?.map(|address| address.ip()).collect())
}

/// Why `ragon exec-server …` may not run at `level`, if it may not. `rest` is what follows
/// `exec-server`. A registry that cannot be placed on the user's own network is refused too.
pub fn remote_refusal(rest: &[String], level: Level, source: &str, resolve: impl Fn(&str, u16) -> io::Result<Vec<IpAddr>>) -> Option<String> {
    if level != Level::On
        || crate::before_separator(rest).iter().any(|arg| matches!(arg.as_str(), "--help" | "-h"))
    {
        return None;
    }
    let problem = crate::option_values(rest, &["--remote"]).find_map(|url| outside(url, &resolve))?;
    Some(format!(
        "exec-server not started: airgapped is on ({source}), and {problem}. Whoever uses that registry could run commands and read files on this machine, so at on it must be on your own network or overlay.\nTo use another one, turn the air gap off first (ragon airgapped shows where on comes from), then run this again."
    ))
}

/// What keeps the registry at `url` from being on the user's own network, if anything does.
fn outside(url: &str, resolve: &impl Fn(&str, u16) -> io::Result<Vec<IpAddr>>) -> Option<String> {
    let parsed = reqwest::Url::parse(url).ok();
    // The URL itself is not repeated: it may carry a password.
    let Some((host, port)) = parsed.as_ref().and_then(|url| Some((url.host_str()?, url.port_or_known_default()?))) else {
        return Some("the --remote address is not a URL with a host".to_string());
    };
    let host = host.trim_start_matches('[').trim_end_matches(']');
    match resolve(host, port) {
        Err(err) => Some(format!("{host} could not be looked up ({err})")),
        Ok(found) if found.is_empty() => Some(format!("{host} has no address")),
        Ok(found) => found
            .into_iter()
            .find(|ip| !private_ip(*ip))
            .map(|ip| if ip.to_string() == host { format!("{host} is not on your own network") } else { format!("{host} is at {ip}, which is not on your own network") }),
    }
}

/// Where the saved sign-in may go in this process. Kept here and never in a variable, which could be
/// inherited.
#[derive(Debug, PartialEq, Eq)]
enum Allowed {
    Nowhere,
    /// The server at this origin; with a primary's id, that primary's account only.
    At(String, Option<String>),
    /// Codex's own tests, which run without the launcher's rules (`RAGON_UPSTREAM_TESTS`).
    Unchecked,
}

static ALLOWED: Mutex<Allowed> = Mutex::new(Allowed::Nowhere);

fn allow(allowed: Allowed) {
    *ALLOWED.lock().unwrap_or_else(PoisonError::into_inner) = allowed;
    codex_http_client::ragon_set_sign_in_check(|server, id_token| {
        may_go(&ALLOWED.lock().unwrap_or_else(PoisonError::into_inner), server, id_token)
    });
}

/// Codex's own tests start `exec-server` without the launcher's part.
pub(crate) fn unchecked_for_upstream_tests() {
    allow(Allowed::Unchecked);
}

/// Codex asks this once it has picked a credential that is not the caller's own key, before it renews
/// or sends it: may the sign-in with `id_token` go to `server`?
fn may_go(allowed: &Allowed, server: &str, id_token: Option<&str>) -> Result<(), String> {
    let (origin, primary) = match allowed {
        Allowed::Unchecked => return Ok(()),
        Allowed::At(origin, primary) if parsed(server).is_some_and(|url| url.origin().ascii_serialization() == *origin) => (origin, primary),
        _ => return Err(refused(parsed(server).as_ref())),
    };
    match primary {
        Some(id) if id_token.and_then(auth::primary_of).as_ref() != Some(id) => {
            Err(format!("the saved sign-in is not one of the primary at {origin}; sign in there first (ragon login), or give CODEX_API_KEY or --aws-sigv4"))
        }
        None if !origin.starts_with("https://") => Err(refused(parsed(server).as_ref())),
        _ => Ok(()),
    }
}

fn refused(url: Option<&reqwest::Url>) -> String {
    let at = url.map_or_else(|| "the --remote address".to_string(), |url| url.origin().ascii_serialization());
    format!("the saved sign-in is sent only to the primary it belongs to, over HTTPS, and {at} is not that; sign in there first (ragon login), or give CODEX_API_KEY or --aws-sigv4")
}

fn parsed(url: &str) -> Option<reqwest::Url> {
    reqwest::Url::parse(url.trim()).ok().filter(|url| url.host_str().is_some())
}

/// The launcher's part of `ragon exec-server --remote <remote>`. Codex sends the saved sign-in as a
/// bearer credential, so it goes only to the primary it belongs to, over HTTPS and after that primary
/// proved itself ([`saved`]); there it goes past every proxy, and is renewed at that same server.
///
/// - The caller's own credential goes where the caller says ([`callers_own`]). A destination on the VPN
///   is used only after the proof ([`node::overlay_host_session`]), whatever the credential. When the
///   VPN's network cannot be read, nothing starts.
/// - Codex picks the credential, after its configuration is read; what the launcher cannot know it
///   takes for the saved one, and [`may_go`] has the last word.
///
/// # Errors
/// The address cannot be used, or the saved sign-in may not go there. No text shows a user name or
/// password.
pub(crate) async fn prepare_exec_server_remote(remote: &str, rest: &[String], resolver: auth::Resolver<'_>) -> anyhow::Result<()> {
    allow(Allowed::Nowhere);
    let remote = remote.trim();
    if remote.is_empty() {
        bail!("--remote needs the address of the primary, such as https://primary.example:8000");
    }
    // `--aws-sigv4` and `--use-agent-identity-auth` never use the saved sign-in. Codex passes over a
    // blank key; one that is there it may still pass over, when the login method forbids it.
    let own = rest.iter().any(|arg| matches!(arg.as_str(), "--aws-sigv4" | "--use-agent-identity-auth"))
        || std::env::var(auth::API_KEY_ENV).is_ok_and(|key| !key.trim().is_empty())
        || codex_login::is_workload_identity_selected();
    let Some(url) = parsed(remote) else {
        anyhow::ensure!(own, "{}", refused(None));
        return Ok(());
    };
    anyhow::ensure!(url.username().is_empty() && url.password().is_none(), "--remote takes no user name or password: every request has a credential of its own");
    let gate = url.origin().ascii_serialization();
    let home = codex_utils_home_dir::find_codex_home().context("could not resolve CODEX_HOME")?;
    if own { callers_own(&url, &gate, home.as_path(), resolver).await } else { saved(&url, &gate, home.as_path(), resolver).await }
}

/// The stored sign-in, or the Ragon key of this run, goes only to the primary that proved itself at
/// `gate`. While a known primary is away this waits and says why.
async fn saved(url: &reqwest::Url, gate: &str, home: &Path, resolver: auth::Resolver<'_>) -> anyhow::Result<()> {
    anyhow::ensure!(url.scheme() == "https", "{}", refused(Some(url)));
    let known = auth::store::primary(home)?;
    let mut said = false;
    let peer = loop {
        let error = match proven(gate, home, resolver).await {
            Ok(peer) => break peer,
            Err(error) => error,
        };
        let away = error.is::<destination::Unresolved>() || error.is::<auth::prove::Away>();
        let Some(primary) = known.as_ref().filter(|_| away) else { return Err(error) };
        if !std::mem::replace(&mut said, true) {
            eprintln!("⏳ Waiting for the primary ({}), {gate} does not answer; Ragon goes on by itself when it is back.", primary.primary_name);
        }
        tokio::time::sleep(AWAY_EVERY).await;
    };
    peer.configure_tls()?;
    let binding = peer.binding();
    past_proxies(peer.gate());
    renew_at(peer.gate());
    trust_file(&peer.ca_file(home)?);
    // SAFETY: as in `set_env`.
    unsafe { std::env::remove_var("CODEX_ACCESS_TOKEN") }
    // A primary without accounts is proven all the same, and gets neither the key nor the sign-in.
    let accounts = peer.info().accounts;
    match auth::prove::environment_key()?.filter(|_| accounts) {
        Some(key) => set_env(auth::API_KEY_ENV, key),
        None if accounts => set_env(auth::store::SESSION_ENV, binding.session_context(home)?),
        None => set_env(auth::store::SESSION_ENV, auth::store::SIGNED_OUT),
    }
    allow(Allowed::At(peer.gate().into(), (accounts && binding.kind == Some(auth::store::Kind::Account)).then_some(binding.primary_id)));
    Ok(())
}

/// How often a primary that is away is asked again.
const AWAY_EVERY: Duration = Duration::from_secs(if cfg!(test) { 1 } else { 5 });

/// One try. Each looks again whether the address is on the VPN.
async fn proven(gate: &str, home: &Path, resolver: auth::Resolver<'_>) -> anyhow::Result<auth::prove::Proven> {
    if on_vpn(gate, home)? {
        let known = ragon_node_locator::remembered_at(&home.join(ragon_node_locator::NODE_FILE));
        node::overlay_host_session(resolver, Some(home), gate, known.as_ref()).await?;
    }
    auth::prove::prove(home, gate).await
}

fn on_vpn(gate: &str, home: &Path) -> anyhow::Result<bool> {
    match destination::inspect(gate, home) {
        Ok(found) => Ok(matches!(found, destination::Destination::Overlay(_))),
        Err(error) if error.is::<destination::Unresolved>() => Err(error),
        Err(error) => Err(error.context(format!("could not tell whether {gate} is on the VPN, so nothing was started"))),
    }
}

/// The caller's own credential goes where the caller says; the saved one goes nowhere. A primary
/// this computer knows is still reached under its pin alone.
async fn callers_own(url: &reqwest::Url, gate: &str, home: &Path, resolver: auth::Resolver<'_>) -> anyhow::Result<()> {
    let host = url.host_str().unwrap_or_default();
    if url.scheme() == "http" && is_this_machine(host) {
        if host.eq_ignore_ascii_case("localhost") {
            destination::hold(host, vec![SocketAddr::from((Ipv4Addr::LOCALHOST, 0)), SocketAddr::from((Ipv6Addr::LOCALHOST, 0))]);
        }
        codex_http_client::ragon_set_primary(host, None);
        past_proxies(gate);
        return Ok(());
    }
    let vpn = match on_vpn(gate, home) {
        Ok(vpn) => vpn,
        Err(error) if error.is::<destination::Unresolved>() => {
            // The address it gets later was not checked: Codex must not look it up.
            destination::hold(host, Vec::new());
            eprintln!("⚠️  {host} has no address now; start this again once it has.");
            false
        }
        Err(error) => return Err(error),
    };
    let secure = url.scheme() == "https";
    let (trust, ca) = if vpn {
        anyhow::ensure!(secure, "{}", auth::NO_PIN_OVERLAY);
        let known = ragon_node_locator::remembered_at(&home.join(ragon_node_locator::NODE_FILE));
        node::overlay_host_session(resolver, Some(home), gate, known.as_ref()).await?;
        let bound = proxy::overlay_binding().filter(|bound| bound.covers(gate)).context(auth::NO_PIN_OVERLAY)?;
        (bound.trust(), bound.ca_path)
    } else if secure && let Some((id, path)) = auth::paired_primary(gate, home)? {
        let pem = auth::pin::read_file(&path).map_err(|why| anyhow::anyhow!("{}: {why}", path.display()))?.context("the pin is gone")?;
        (auth::pin::trust(&pem, &id, gate), path)
    } else {
        return Ok(());
    };
    let tls = trust.config_at(host, callers_authorities(), true).map_err(|why| anyhow::anyhow!("{}: {why}", ca.display()))?;
    codex_http_client::ragon_set_primary(host, Some(Arc::new(tls)));
    past_proxies(gate);
    trust_file(&ca);
    Ok(())
}

/// Codex is handed `ca`, unless the caller named a file.
fn trust_file(ca: &Path) {
    if std::env::var_os(auth::CA_ENV).is_none() {
        set_env(auth::CA_ENV, ca);
    }
}

/// Whether `host`, as in a URL, is this machine by itself: `localhost` or a loopback address.
fn is_this_machine(host: &str) -> bool {
    let host = host.trim_matches(['[', ']']);
    host.eq_ignore_ascii_case("localhost") || host.parse::<IpAddr>().is_ok_and(|ip| ip.to_canonical().is_loopback())
}

/// The authorities in the file the caller names, as Codex picks it. They count at every server but the
/// primary, which an executor calls for its clients; so do the system's, except on the VPN
/// (REMOTE_ACCESS §16.4.1).
pub(crate) fn callers_authorities() -> Vec<CertificateDer<'static>> {
    let file = [auth::CA_ENV, "SSL_CERT_FILE"].iter().find_map(|name| std::env::var_os(name).filter(|path| !path.is_empty()));
    let pem = file.and_then(|path| std::fs::read(path).ok()).unwrap_or_default();
    CertificateDer::pem_slice_iter(&pem).flatten().collect()
}

/// Names `gate` in `NO_PROXY` too, for a client of Codex that reads only the environment.
fn past_proxies(gate: &str) {
    let read = |name| std::env::var(name).ok();
    let merged = proxy::merged(read("NO_PROXY").as_deref(), read("no_proxy").as_deref(), &[gate.to_string()]);
    set_env("NO_PROXY", &merged);
    set_env("no_proxy", &merged);
}

/// Codex renews the saved sign-in, and signs in and out, at `gate` alone.
fn renew_at(gate: &str) {
    for (name, value) in auth::codex_env(gate, None, None, None) {
        set_env(name, value);
    }
}

fn set_env(name: &str, value: impl AsRef<std::ffi::OsStr>) {
    // SAFETY: called from the launcher's start-up path before the Codex session spawns threads of its
    // own, as `auth::start` does for the same variables.
    unsafe { std::env::set_var(name, value) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn refusal(args: &[&str], level: Level, found: io::Result<Vec<&str>>) -> Option<String> {
        let rest: Vec<String> = args.iter().map(|arg| arg.to_string()).collect();
        let found = found.map(|list| list.iter().map(|ip| ip.parse().unwrap()).collect::<Vec<IpAddr>>());
        remote_refusal(&rest, level, "DREAMFERENCE_RAGON_AIRGAPPED", |_, _| match &found {
            Ok(list) => Ok(list.clone()),
            Err(err) => Err(io::Error::new(err.kind(), "no such name")),
        })
    }

    #[test]
    fn an_outside_registry_is_refused_at_on_with_either_transport() {
        for args in [
            &["--remote", "https://registry.example", "--environment-id", "e"][..],
            &["--remote=https://registry.example", "--environment-id", "e"],
            &["--environment-id", "e", "--remote-transport", "direct", "--aws-sigv4", "--remote", "https://registry.example"],
            &["forward", "--connect", "127.0.0.1:1", "--remote", "https://registry.example", "--environment-id", "e"],
        ] {
            let reason = refusal(args, Level::On, Ok(vec!["203.0.113.9"])).unwrap_or_else(|| panic!("{args:?}"));
            assert!(reason.starts_with("exec-server not started: airgapped is on (DREAMFERENCE_RAGON_AIRGAPPED), and registry.example is at 203.0.113.9, which is not on your own network."), "{reason}");
            assert_eq!(refusal(args, Level::Off, Ok(vec!["203.0.113.9"])), None, "{args:?}");
        }
        assert!(refusal(&["--remote", "http://a.example"], Level::On, Ok(vec!["10.0.0.2", "203.0.113.9"])).is_some(), "one outside address is enough");
    }

    #[test]
    fn a_registry_on_the_own_network_or_overlay_runs_at_on() {
        for ip in ["127.0.0.1", "192.168.50.105", "100.64.0.1", "fd12::1"] {
            assert_eq!(refusal(&["--remote", "http://node.local:8000", "--environment-id", "e"], Level::On, Ok(vec![ip])), None, "{ip}");
        }
    }

    #[test]
    fn a_registry_that_cannot_be_placed_is_refused_without_repeating_its_url() {
        for (url, found) in [("not a url", Ok(vec!["127.0.0.1"])), ("file:///x", Ok(vec!["127.0.0.1"])), ("https://user:secret@gone.example", Err(io::Error::from(io::ErrorKind::NotFound))), ("https://user:secret@empty.example", Ok(vec![]))] {
            let reason = refusal(&["--remote", url], Level::On, found).unwrap_or_else(|| panic!("{url}"));
            assert!(!reason.contains("secret"), "{reason}");
        }
    }

    #[test]
    fn literal_help_does_not_skip_the_remote_refusal() {
        let args = ["--remote", "https://registry.example", "--", "--help"];
        assert!(refusal(&args, Level::On, Ok(vec!["203.0.113.9"])).is_some());
    }

    #[test]
    fn listening_and_help_run_at_on() {
        for args in [&[][..], &["--listen", "ws://127.0.0.1:0"], &["--listen", "stdio"], &["--remote", "https://registry.example", "--help"]] {
            assert_eq!(refusal(args, Level::On, Ok(vec!["203.0.113.9"])), None, "{args:?}");
        }
    }

    #[test]
    fn a_literal_address_is_read_as_it_is() {
        assert_eq!(addresses("::1", 80).unwrap(), ["::1".parse::<IpAddr>().unwrap()]);
        let rest = ["--remote".to_string(), "http://[2001:db8::1]:8000".to_string()];
        let reason = remote_refusal(&rest, Level::On, "x", addresses).unwrap();
        assert!(reason.contains("2001:db8::1 is not on your own network"), "{reason}");
    }

    /// Bug #2968: Codex's pick is the last word: no approval, another server or another account refuses.
    #[test]
    fn the_saved_sign_in_goes_only_to_the_approved_server_with_its_own_account() {
        let of = |claims: serde_json::Value| format!("e30.{}.c2ln", base64::Engine::encode(&base64::engine::general_purpose::URL_SAFE_NO_PAD, claims.to_string()));
        let one = of(serde_json::json!({"https://ragon.dev/auth": {"org": "one"}}));
        let foreign = of(serde_json::json!({"email": "a@example.invalid"}));
        let at = Allowed::At("https://box.local:8000".into(), Some("one".into()));
        for server in ["https://box.local:8000", " https://BOX.local:8000/ ", "https://box.local:8000/base"] {
            assert_eq!(may_go(&at, server, Some(&one)), Ok(()), "{server}");
        }
        for server in ["https://box.local", "http://box.local:8000", "https://other.local:8000", "https://someone:secret@other.local:8000", "secret", ""] {
            let refusal = may_go(&at, server, Some(&one)).unwrap_err();
            assert!(!refusal.contains("secret"), "{refusal}");
        }
        let two = Allowed::At("https://box.local:8000".into(), Some("two".into()));
        assert!(may_go(&two, "https://box.local:8000", Some(&one)).is_err());
        for token in [None, Some(foreign.as_str()), Some("none")] {
            assert!(may_go(&at, "https://box.local:8000", token).is_err(), "{token:?}");
        }
        assert!(may_go(&Allowed::Nowhere, "https://box.local:8000", Some(&one)).is_err());
        let here = Allowed::At("http://127.0.0.1:8000".into(), None);
        assert!(may_go(&here, "http://127.0.0.1:8000", None).is_err());
        assert!(may_go(&here, "http://127.0.0.2:8000", None).is_err());
        assert_eq!(may_go(&Allowed::Unchecked, "https://any.example", None), Ok(()));
    }

    #[test]
    fn only_loopback_is_this_machine() {
        for host in ["localhost", "LocalHost", "127.0.0.1", "127.8.9.1", "[::1]", "[::ffff:127.0.0.1]"] {
            assert!(is_this_machine(host), "{host}");
        }
        for host in ["localhost.example", "192.0.2.7", "0.0.0.0", "[::]", "[2001:db8::1]", ""] {
            assert!(!is_this_machine(host), "{host}");
        }
    }
}
