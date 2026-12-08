//! `ragon-names-service --listen ADDR --zone SUFFIX --data DIR [--tls-cert PEM --tls-key PEM]`: the
//! subdomain service, writing the zone as an include file (`DIR/zone.inc`) an authoritative server
//! loads. With a certificate and key it serves HTTPS (TLS 1.2 and 1.3); without them it serves
//! plain HTTP on a loopback address only and refuses any other. One of the two TLS flags alone, or
//! a file that cannot be loaded, stops the start: it never falls back to plain. The authoritative
//! server, the live certificate and the deployment are later rows.

use ragon_names::dns::ZoneFile;
use ragon_names::http;
use ragon_names::service::{Config, Service};
use ragon_names::store::Store;
use std::sync::{Arc, Mutex};

fn main() {
    let mut listen = "127.0.0.1:8053".to_string();
    let mut zone = None;
    let mut data = None;
    let mut cert = None;
    let mut tls_key = None;
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--listen" => listen = args.next().unwrap_or_default(),
            "--zone" => zone = args.next(),
            "--data" => data = args.next(),
            "--tls-cert" => cert = args.next(),
            "--tls-key" => tls_key = args.next(),
            _ => {
                eprintln!("usage: ragon-names-service --listen ADDR --zone SUFFIX --data DIR [--tls-cert PEM --tls-key PEM]");
                std::process::exit(2);
            }
        }
    }
    let (Some(zone), Some(data)) = (zone, data) else {
        eprintln!("--zone and --data are required");
        std::process::exit(2);
    };
    let tls_cfg = match (cert, tls_key) {
        (None, None) => None,
        (Some(c), Some(k)) => Some(ragon_names::tls::server_config(std::path::Path::new(&c), std::path::Path::new(&k)).unwrap_or_else(|e| {
            eprintln!("TLS: {e}");
            std::process::exit(1);
        })),
        _ => {
            eprintln!("--tls-cert and --tls-key go together");
            std::process::exit(2);
        }
    };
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
    if let Err(e) = svc.reconcile() {
        eprintln!("cannot write the zone: {e}");
        std::process::exit(1);
    }
    let listener = std::net::TcpListener::bind(&listen).unwrap_or_else(|e| {
        eprintln!("cannot listen on {listen}: {e}");
        std::process::exit(1);
    });
    let svc = Arc::new(Mutex::new(svc));
    match tls_cfg {
        Some(cfg) => http::serve_tls(listener, cfg, svc),
        None if http::is_loopback_listener(&listener) => http::serve(listener, svc),
        None => {
            eprintln!("{listen} is not a loopback address: give --tls-cert and --tls-key, the service is not served unencrypted");
            std::process::exit(2);
        }
    }
}
