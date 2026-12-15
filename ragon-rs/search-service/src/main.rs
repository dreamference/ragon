use clap::Parser;
use ragon_search_service::{
    EngineCtx,
    core::{router, settings},
    engines,
};
use std::net::{Ipv4Addr, SocketAddr};

#[derive(Parser)]
struct Args {
    #[arg(long,default_value_t=SocketAddr::from((Ipv4Addr::LOCALHOST,8888)))]
    listen: SocketAddr,
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args = Args::parse();
    settings::Settings::read()?;
    let ctx =
        EngineCtx::new(settings::keys().map_err(|_| "Cannot read private search credentials")?)?;
    let app = router(engines::engines(), ctx)?;
    let socket = tokio::net::TcpListener::bind(args.listen).await?;
    axum::serve(socket, app).await?;
    Ok(())
}
