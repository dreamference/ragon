//! Serve the shipped web router on a disposable loopback socket for SC11.
use std::{future, net::Ipv4Addr, path::PathBuf};

use ragon_web_server::server::{self, Config, Server};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let dir = PathBuf::from(std::env::var("HOME")?);
    let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    let mut config = Config::for_test(&dir, dir.join("ragon"), listener.local_addr()?.port());
    config.forge_url = Some(std::env::var("SC11_FORGE_URL")?);
    server::serve(Server::new(config)?, vec![listener], future::pending()).await?;
    Ok(())
}
