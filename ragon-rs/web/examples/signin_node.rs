//! A throwaway `ragon web` for the browser sign-in tests (tests/test_web_signin_real.py and
//! desktop/electron/e2e/web-signin.e2e.ts): the real server and router over the real accounts
//! service the caller started, on a loopback port, with its own scratch home. It never touches the
//! machine's `ragon`, its ports (3100, 8000, 18000) or its home.
//!
//! `signin_node <port> <accounts host:port> <scratch dir> [--lan]` prints `listening <addr>` once
//! serving. `--lan` binds every address, so a client can come from the machine's home-network address.
use std::net::SocketAddr;
use std::path::PathBuf;

use ragon_web_server::server::{self, Config, Server};

#[tokio::main]
async fn main() {
    let args: Vec<String> = std::env::args().collect();
    let port: u16 = args.get(1).and_then(|p| p.parse().ok()).expect("port");
    let accounts = args.get(2).expect("accounts host:port").clone();
    let dir = PathBuf::from(args.get(3).expect("scratch dir"));
    let lan = args.iter().any(|a| a == "--lan");
    std::fs::create_dir_all(&dir).expect("scratch dir");
    let config = Config { accounts_addr: accounts, ..Config::for_test(&dir, dir.join("home"), port) };
    let server = Server::new(config).expect("server");
    let host = if lan { "0.0.0.0" } else { "127.0.0.1" };
    let listener = tokio::net::TcpListener::bind((host, port)).await.expect("bind");
    println!("listening {}", listener.local_addr().unwrap());
    let app = server::router(server).into_make_service_with_connect_info::<SocketAddr>();
    axum::serve(listener, app).await.expect("serve");
}
