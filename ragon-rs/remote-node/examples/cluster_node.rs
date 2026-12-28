//! A node without Python, for tests/test_cluster_certificates.py and tests/test_node_report.py:
//! `cluster_node <home> <what>`.
//!
//! - `authorize`: pins the primary whose pairing key is on standard input, as `ragon node authorize`;
//! - `certificate-read`, `certificate-install`: what `ragon node serve-job` answers;
//! - `service <account's home>`: keeps the files below `<home>` for that account, as an installed Mac
//!   node's service; prints a line when it can be asked. With `RAGON_NODE_SERVICE=<that home>` the
//!   operations above, run with the account's home, ask it;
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
    #[cfg(unix)]
    if what == "service" {
        return service(home, Path::new(&rest[0]));
    }
    #[cfg(unix)]
    if let Some(state) = std::env::var_os("RAGON_NODE_SERVICE").filter(|_| !["doors", "port"].contains(&what.as_str())) {
        std::process::exit(ask(Path::new(&state), what));
    }
    match what.as_str() {
        "sidecar-start" => {
            let [id] = rest else { panic!("sidecar-start <descriptor id>") };
            std::process::exit(sidecar_start(home, id));
        }
        "watch" => {
            let address = rest[0].parse().expect("watch address");
            if let Err(message) = ragon_remote_node::watch::serve(address, || panic!("observer started before binding")) {
                eprintln!("{message}");
                std::process::exit(1);
            }
        }
        "advisor" => {
            let front = rest[0].parse().expect("front port");
            let words = ["--stage", "0", "--model-dir", ".", "--peer", "peer"].map(String::from);
            let stop = std::sync::atomic::AtomicBool::new(false);
            let code = ragon_supervisor::advisor_stage::run(home, &words, (1, front), &|_| None, &stop);
            std::process::exit(code);
        }
        "doors" => doors(home, id, rest, None),
        "doors-once" => {
            let (companion, args) = rest.split_last().expect("companion port");
            doors(home, id, args, Some(companion.parse().expect("companion port")));
        }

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

#[cfg(unix)]
fn service(state: &Path, account: &Path) {
    use ragon_remote_node::node_account::{NodeKeeper, SOCKET_NAME, administers};
    let id = account.join(".config").join("dreamference").join("node-id");
    NodeKeeper::new(state, &id, administers).open(&state.join(SOCKET_NAME)).expect("the socket");
    println!("ready");
    loop {
        std::thread::park();
    }
}

#[cfg(unix)]
fn ask(state: &Path, what: &str) -> i32 {
    let service = ragon_remote_node::node_account::ServiceNode::new(state);
    if what != "authorize" {
        return service.serve(what, &mut std::io::stdin(), &mut std::io::stdout(), &mut std::io::stderr());
    }
    let mut key = String::new();
    std::io::stdin().read_to_string(&mut key).expect("the key");
    match service.keep(&key, || Ok(())) {
        Ok(()) => 0,
        Err(reason) => {
            eprintln!("{reason}");
            1
        }
    }
}

/// Drive the same fleet admission and status writer as the platform supervisor.
fn sidecar_start(home: &Path, id: &str) -> i32 {
    use ragon_supervisor::{fleet::Answer, sidecar_run};
    let state = home.join("state");
    let mut fleet = sidecar_run::build(&state, Some(&home.join("descriptors")), Vec::new(), None, &|line| eprintln!("{line}"));
    assert!(fleet.member(id).is_some(), "descriptor was not loaded");
    let now = std::time::Instant::now();
    fleet.request_start(id);
    fleet.tick(now);
    // Cross multiple port rechecks without waiting on the test clock.
    let later = now + Duration::from_secs(300);
    fleet.tick(later);
    sidecar_run::write_status(&state, &fleet, later, &mut String::new());
    match fleet.request_start(id) {
        Answer::Done => 0,
        Answer::Refused(why) => {
            eprintln!("{why}");
            1
        }
    }
}

fn doors(home: &Path, node_id: Option<String>, rest: &[String], companion: Option<u16>) {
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
    if let Some(port) = companion {
        // Check before dropping NodeDoors: process exit would otherwise release every socket.
        doors.follow(true);
        match TcpListener::bind((Ipv4Addr::LOCALHOST, port)) {
            Ok(_) => println!("companion released"),
            Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => println!("companion retained"),
            Err(e) => panic!("checking companion: {e}"),
        }
        return;
    }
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
