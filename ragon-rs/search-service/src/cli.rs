//! Listener configuration shared by the search binary and its offline conformance example.
use std::net::{Ipv4Addr, SocketAddr};

use clap::Parser;

use crate::{Engine, EngineCtx, core::router};

#[derive(Parser)]
pub struct Args {
    #[arg(long, default_value_t = SocketAddr::from((Ipv4Addr::LOCALHOST, 8888)))]
    listen: SocketAddr,
}

/// Listen and serve the search API over the supplied engines.
pub async fn serve(
    args: Args,
    engines: Vec<Box<dyn Engine>>,
    ctx: EngineCtx,
) -> Result<(), Box<dyn std::error::Error>> {
    let app = router(engines, ctx)?;
    let socket = tokio::net::TcpListener::bind(args.listen).await.map_err(|err| {
        let listen = args.listen;
        format!("cannot listen on {listen}: {err}. If the port is in use, stop the program that holds it or choose another with --listen.")
    })?;
    if args.listen.port() == 0 {
        println!("listening http://{}", socket.local_addr()?);
    }
    axum::serve(socket, app).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_listens_on_loopback_by_default() {
        let args = Args::try_parse_from(["ragon-search-service"]).unwrap();
        assert_eq!(args.listen, SocketAddr::from((Ipv4Addr::LOCALHOST, 8888)));
    }
}
