use clap::Parser;
use ragon_search_service::{EngineCtx, cli, core::settings, engines};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args = cli::Args::parse();
    settings::Settings::read()?;
    cli::serve(args, engines::engines(), EngineCtx::from_node()?).await
}
