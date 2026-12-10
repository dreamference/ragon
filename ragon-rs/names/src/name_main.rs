//! `ragon-name [--service URL] [--state DIR] --airgapped off|on <claim|update|release ...>` (the flags may stand anywhere): the
//! node's name commands (PW-17 to PW-19), run by `ragon-admin web public name`. Fails closed: the
//! air-gap level must be the word `off` to connect (anything else, or no level, counts as on and
//! refuses before any socket opens), and there is no default service address, because the
//! project's domain is not chosen yet: `--service` or `RAGON_NAME_SERVICE` names it, https only
//! except loopback.

use ragon_names::client::{self, HttpTransport, NodeNames};
use ragon_names::http;
use std::path::PathBuf;

fn fail(message: &str, code: i32) -> ! {
    eprintln!("{message}");
    std::process::exit(code);
}

fn main() {
    let mut service = std::env::var("RAGON_NAME_SERVICE").ok().filter(|s| !s.is_empty());
    let mut state: Option<PathBuf> = None;
    // Level words: every `--airgapped` must say `off`; any other value, in any position, wins as on.
    let mut level_off = true;
    let mut level_seen = false;
    let mut rest: Vec<String> = Vec::new();
    let mut args = std::env::args().skip(1);
    // The flags are read wherever they stand: `ragon-admin` sends `--airgapped off <verb> ... --service URL`.
    while let Some(a) = args.next() {
        match a.as_str() {
            "--service" => service = args.next(),
            "--state" => state = args.next().map(PathBuf::from),
            "--airgapped" => {
                level_seen = true;
                level_off &= args.next().as_deref() == Some("off");
            }
            _ => rest.push(a),
        }
    }
    let airgapped_off = level_seen && level_off;
    let state = state.or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config/dreamference/name")));
    let Some(dir) = state else { fail("HOME is not set; pass --state DIR", 1) };
    let base = service.unwrap_or_default();
    let transport = HttpTransport { base: base.clone() };
    let node = NodeNames { dir, transport: &transport, airgapped_on: !airgapped_off };
    // The air-gap refusal comes before the missing-address one, and both before any connection.
    if !node.airgapped_on && base.is_empty() {
        fail("no name service address: pass --service https://<host> or set RAGON_NAME_SERVICE", 1);
    }
    match client::run_with(&rest, &node, http::now_secs(), &mut |t| println!("{t}")) {
        Ok(text) => println!("{text}"),
        Err(e) => fail(&e, 1),
    }
}
