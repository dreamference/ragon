//! `ragon exec-server --remote URL` at `/airgapped on` (docs/dev/airgapped.md).
//!
//! Codex's own command: it registers this machine with the registry at URL, whose clients then run
//! commands and read files here, outside any sandbox. As for attaching from another machine
//! (specs/DREAMFERENCE_RAGON_REMOTE_SESSIONS.md §1, row 10), `on` allows it on the user's own network
//! or overlay only. The transport (`--remote-transport`) makes no difference.

use crate::airgapped::Level;
use ragon_airgapped::private_ip;
use std::io;
use std::net::{IpAddr, ToSocketAddrs};

/// The addresses `host` has now, as the connection would look them up.
pub fn addresses(host: &str, port: u16) -> io::Result<Vec<IpAddr>> {
    Ok((host, port).to_socket_addrs()?.map(|address| address.ip()).collect())
}

/// Why `ragon exec-server …` may not run at `level`, if it may not. `rest` is what follows
/// `exec-server`. A registry that cannot be placed on the user's own network is refused too.
pub fn remote_refusal(rest: &[String], level: Level, source: &str, resolve: impl Fn(&str, u16) -> io::Result<Vec<IpAddr>>) -> Option<String> {
    if level != Level::On || rest.iter().any(|arg| matches!(arg.as_str(), "--help" | "-h")) {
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
}
