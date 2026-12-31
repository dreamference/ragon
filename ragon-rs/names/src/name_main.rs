//! `ragon-name --airgapped off [--service URL] [--state DIR] claim|update|release ...`: the node's
//! name commands (PW-17 to PW-19), run by `ragon-admin web public name`. It fails closed: every
//! `--airgapped` given must say `off`, and with none, or any other word, it refuses before a socket
//! opens. There is no default service address: `--service` or `RAGON_NAME_SERVICE` must set it,
//! https only except on loopback.

use ragon_names::client::{self, HttpTransport, NodeNames};
use ragon_names::http;
use std::path::PathBuf;

fn fail(message: &str, code: i32) -> ! {
    eprintln!("{message}");
    std::process::exit(code);
}

fn main() {
    let mut service = std::env::var("RAGON_NAME_SERVICE")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let mut state = ragon_node_locator::home_dir().map(|home| home.join(".config/dreamference/name"));
    let (mut level_seen, mut level_off) = (false, true);
    let mut words: Vec<String> = Vec::new();
    let mut args = std::env::args().skip(1);
    // The flags are read wherever they stand: `ragon-admin` puts some before the verb and some after.
    while let Some(a) = args.next() {
        if !matches!(a.as_str(), "--service" | "--state" | "--airgapped") {
            words.push(a);
            continue;
        }
        let value = args.next().filter(|v| !v.starts_with("--")).unwrap_or_else(|| fail(&format!("{a} needs a value"), 2));
        match a.as_str() {
            "--service" => service = Some(value.trim().to_string()).filter(|s| !s.is_empty()),
            "--state" => state = Some(PathBuf::from(value)),
            _ => {
                level_seen = true;
                level_off &= value == "off";
            }
        }
    }
    let Some(dir) = state else { fail("there is no home folder; pass --state DIR", 1) };
    let airgapped_on = !(level_seen && level_off);
    // The air-gap refusal comes before the missing-address one, and both before any connection.
    if !airgapped_on && service.is_none() {
        fail("no name service address is set: pass --service https://<host> or set RAGON_NAME_SERVICE=https://<host>", 1);
    }
    let transport = HttpTransport { base: service.unwrap_or_default() };
    let node = NodeNames { dir, transport: &transport, airgapped_on };
    match client::run(&words, &node, http::now_secs()) {
        Ok(text) => println!("{text}"),
        Err(e) => fail(&e, 1),
    }
}
