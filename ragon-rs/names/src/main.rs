//! `ragon-names-service --listen ADDR --zone SUFFIX --data DIR [--tls-cert PEM --tls-key PEM]`: the
//! subdomain service, writing the zone as an include file (`DIR/zone.inc`) an authoritative server
//! loads. With a certificate and key it serves HTTPS (TLS 1.2 and 1.3) and nothing else; without them
//! it serves plain HTTP on a loopback address only. One of the two flags alone, or a file that cannot
//! be loaded, stops the start: it never falls back to plain. The pair is read once, so a renewed one
//! needs a restart. The authoritative server and the deployment are later rows.

use ragon_names::dns::ZoneFile;
use ragon_names::{args, http, tls};
use ragon_names::service::{Config, Service};
use ragon_names::store::Store;
use std::sync::{Arc, Mutex};

fn main() {
    let args::ServiceArgs { listen, zone, data, tls: pair } = args::parse(std::env::args().skip(1)).unwrap_or_else(|(message, code)| {
        eprintln!("{message}");
        std::process::exit(code);
    });
    let tls_config = pair.map(|(cert, key)| {
        tls::server_config(cert.as_ref(), key.as_ref()).unwrap_or_else(|e| {
            eprintln!("TLS: {e}");
            std::process::exit(1);
        })
    });
    let data = std::path::PathBuf::from(data);
    if let Err(e) = std::fs::create_dir_all(&data) {
        eprintln!("cannot create the data folder: {e}");
        std::process::exit(1);
    }
    let store = Store::open(data.join("names.json")).unwrap_or_else(|e| {
        eprintln!("{e}");
        std::process::exit(1);
    });
    let mut svc = Service::new(Config::new(&zone), store, ZoneFile::new(data.join("zone.inc")));
    if let Err(e) = svc.restore_zone(http::now_secs()) {
        eprintln!("cannot write the zone: {e}");
        std::process::exit(1);
    }
    let listener = std::net::TcpListener::bind(&listen).unwrap_or_else(|e| {
        eprintln!("cannot listen on {listen}: {e}. If the port is in use, stop the program that holds it or choose another with --listen.");
        std::process::exit(1);
    });
    let svc = Arc::new(Mutex::new(svc));
    match tls_config {
        Some(config) => http::serve_tls(listener, config, svc),
        None if http::is_loopback_listener(&listener) => http::serve(listener, svc),
        None => {
            eprintln!("{listen} is not a loopback address: give --tls-cert and --tls-key, the service is not offered unencrypted");
            std::process::exit(1);
        }
    }
}
