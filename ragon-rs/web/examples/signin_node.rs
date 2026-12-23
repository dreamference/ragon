//! A throwaway `ragon web` for the browser sign-in tests (tests/test_web_signin_real.py and
//! desktop/electron/e2e/web-signin.e2e.ts): the real server and router over the real accounts
//! service the caller started, on a loopback port, with its own scratch home. It never touches the
//! machine's `ragon`, its ports (3100, 8000, 18000) or its home.
//!
//! `signin_node <port> <accounts host:port> <scratch dir> [--lan <address>]` prints
//! `listening <addr>` once serving. Port 0 selects a free port. The optional address lets a client
//! exercise LAN sign-in.
use std::net::{Ipv4Addr, SocketAddr};
use std::path::PathBuf;

use ragon_web_server::server::{self, Config, Server};

#[tokio::main]
async fn main() {
    let args: Vec<String> = std::env::args().collect();
    let port: u16 = args.get(1).and_then(|p| p.parse().ok()).expect("port");
    let accounts = args.get(2).expect("accounts host:port").clone();
    let dir = PathBuf::from(args.get(3).expect("scratch dir"));
    let lan = args.iter().position(|a| a == "--lan").map(|index| {
        args.get(index + 1)
            .and_then(|address| address.parse::<Ipv4Addr>().ok())
            .expect("LAN address")
    });
    std::fs::create_dir_all(&dir).expect("scratch dir");
    let host = if lan.is_some() {
        Ipv4Addr::UNSPECIFIED
    } else {
        Ipv4Addr::LOCALHOST
    };
    let listener = tokio::net::TcpListener::bind((host, port))
        .await
        .expect("bind");
    let addr = listener.local_addr().unwrap();
    let config = Config {
        accounts_addr: accounts,
        lan_names: lan.iter().map(ToString::to_string).collect(),
        ..Config::for_test(&dir, dir.join("home"), addr.port())
    };
    let server = Server::new(config).expect("server");
    println!("listening {addr}");
    let app = server::router(server).into_make_service_with_connect_info::<SocketAddr>();
    axum::serve(listener, app).await.expect("serve");
}
