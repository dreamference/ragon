//! A node without Python, for tests/test_cluster_certificates.py: `cluster_node <home> <what>`.
//!
//! - `authorize`: pins the primary whose pairing key is on standard input, as `ragon node authorize`;
//! - `certificate-read`, `certificate-install`: what `ragon node serve-job` answers;
//! - `port`: the node port on loopback; prints its number, then one line for each connection.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::Path;

use ragon_remote_node::cluster_certificate::{ClusterNode, directory};
use ragon_remote_node::cluster_port::NodePort;
use ragon_remote_node::primary_pin;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [home, what] = &args[..] else { panic!("cluster_node <home> <what>") };
    let home = Path::new(home);
    let id = std::fs::read_to_string(home.join(".config").join("dreamference").join("node-id")).ok().map(|text| text.trim().to_string());
    match what.as_str() {
        "port" => port(&NodePort::new(&directory(home))),
        "authorize" => {
            let mut key = String::new();
            std::io::stdin().read_to_string(&mut key).expect("the key");
            if let Err(reason) = primary_pin::keep(&primary_pin::path(home), &key, id.as_deref(), || Ok(())) {
                eprintln!("{reason}");
                std::process::exit(1);
            }
        }
        operation => {
            let node = ClusterNode::new(home, id);
            std::process::exit(node.serve(operation, &mut std::io::stdin(), &mut std::io::stdout(), &mut std::io::stderr()));
        }
    }
}

fn port(port: &NodePort) {
    port.config().expect("a usable certificate");
    let listener = TcpListener::bind(("127.0.0.1", 0)).expect("a port");
    println!("{}", listener.local_addr().expect("its address").port());
    for stream in listener.incoming() {
        let served = stream.map_err(|error| error.to_string()).and_then(|mut stream| {
            let mut link = rustls::ServerConnection::new(port.config()?).map_err(|error| error.to_string())?;
            while link.is_handshaking() {
                link.complete_io(&mut stream).map_err(|error| error.to_string())?;
            }
            link.writer().write_all(b"served").map_err(|error| error.to_string())?;
            link.send_close_notify();
            link.complete_io(&mut stream).map_err(|error| error.to_string())?;
            Ok(())
        });
        match served {
            Ok(()) => println!("accepted"),
            Err(reason) => println!("refused: {reason}"),
        }
    }
}
