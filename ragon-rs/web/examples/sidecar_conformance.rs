//! Enter the shipped web CLI with the fixture's disposable home.
use std::path::PathBuf;

use ragon_web_server::cli::{self, Environment};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let home = PathBuf::from(std::env::var("HOME")?);
    let environment = Environment {
        codex_home: home.join("ragon"),
        home,
        ragon: std::env::current_exe()?,
        child_env: Vec::new(),
    };
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    std::process::exit(cli::run_cli(&args, environment).await);
}
