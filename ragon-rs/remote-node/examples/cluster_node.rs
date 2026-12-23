//! A node without Python, for tests/test_cluster_certificates.py and tests/test_node_report.py:
//! `cluster_node <home> <what>`.
//!
//! - `authorize`: pins the primary whose pairing key is on standard input, as `ragon node authorize`;
//! - `certificate-read`, `certificate-install`: what `ragon node serve-job` answers;
//! - `port`: the node port on loopback; prints its number, then one line for each connection;
//! - `doors <model port> <link port> <engine port> <version> <build>`: both ports of the node as
//!   its service holds them. A caller from 127.0.0.2 stands for another machine.

use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, TcpListener};
use std::path::Path;
use std::time::Duration;

use ragon_remote_node::cluster_certificate::{ClusterNode, directory};
use ragon_remote_node::cluster_port::NodePort;
use ragon_remote_node::link_report::Identity;
use ragon_remote_node::node_doors::{NodeDoors, Ports};
use ragon_remote_node::primary_pin;

const ANOTHER_MACHINE: IpAddr = IpAddr::V4(Ipv4Addr::new(127, 0, 0, 2));

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [home, what, rest @ ..] = &args[..] else { panic!("cluster_node <home> <what>") };
    let home = Path::new(home);
    let id = std::fs::read_to_string(home.join(".config").join("dreamference").join("node-id")).ok().map(|text| text.trim().to_string());
    match what.as_str() {
        "doors" => doors(home, id, rest),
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

fn doors(home: &Path, node_id: Option<String>, rest: &[String]) {
    let [model, link, engine, version, build] = rest else { panic!("doors <model> <link> <engine> <version> <build>") };
    let number = |text: &String| text.parse().expect("a port");
    let ports = Ports {
        address: IpAddr::from([127, 0, 0, 1]),
        link: number(link),
        engine: number(engine),
        own: |peer, _| peer != ANOTHER_MACHINE,
        ..Ports::of(number(model))
    };
    let identity = Identity { node_id, version: version.clone(), build: Some(build.clone()) };
    let mut doors = NodeDoors::new(home, ports, identity, Box::new(|line| println!("{line}")));
    loop {
        doors.follow(true);
        std::thread::sleep(Duration::from_millis(200));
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
