//! `ragon-names-service --listen ADDR --zone SUFFIX --data DIR`: the subdomain service over plain
//! HTTP, writing the zone as an include file (`DIR/zone.inc`) an authoritative server loads. The
//! TLS front, the authoritative server and the deployment are later rows.

use ragon_names::dns::ZoneFile;
use ragon_names::http;
use ragon_names::service::{Config, Service};
use ragon_names::store::Store;
use std::sync::{Arc, Mutex};

fn main() {
    let mut listen = "127.0.0.1:8053".to_string();
    let mut zone = None;
    let mut data = None;
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--listen" => listen = args.next().unwrap_or_default(),
            "--zone" => zone = args.next(),
            "--data" => data = args.next(),
            _ => {
                eprintln!("usage: ragon-names-service --listen ADDR --zone SUFFIX --data DIR");
                std::process::exit(2);
            }
        }
    }
    let (Some(zone), Some(data)) = (zone, data) else {
        eprintln!("--zone and --data are required");
        std::process::exit(2);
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
    if let Err(e) = svc.restore_zone(http::now_secs()) {
        eprintln!("cannot write the zone: {e}");
        std::process::exit(1);
    }
    let listener = std::net::TcpListener::bind(&listen).unwrap_or_else(|e| {
        eprintln!("cannot listen on {listen}: {e}");
        std::process::exit(1);
    });
    if !listener.local_addr().is_ok_and(|a| a.ip().is_loopback()) {
        eprintln!("{listen} is not a loopback address: the service is only offered on loopback, behind a TLS front");
        std::process::exit(1);
    }
    http::serve(listener, Arc::new(Mutex::new(svc)));
}
