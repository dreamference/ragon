//! Enter the shipped web CLI with the fixture's disposable home.
use std::path::PathBuf;

use ragon_web_server::cli::{self, Environment};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let home = PathBuf::from(std::env::var("HOME")?);
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    if let [mode, tls, http] = args.as_slice() {
        if mode == "public-ports" {
            use ragon_web_server::public_wiring::{self, Front};
            let interval = std::time::Duration::from_secs(60);
            // The public page has two fixed ports in the CLI. Use its startup function's
            // address arguments so concurrent fixtures can each hold their own pair.
            let page = public_wiring::start_on(
                &home,
                Front::deny(),
                tls.parse()?,
                http.parse()?,
                std::sync::Arc::new(|| false),
                interval,
                interval,
            )
            .await?;
            assert!(page.is_some(), "public page was not enabled");
            return Ok(());
        }
    }
    if let [mode, address] = args.as_slice() {
        if mode == "accounts-forward" {
            cli::prepare_accounts_forward(&home, &home.join("profile"), address).await?;
            return Ok(());
        }
    }
    let environment = Environment {
        codex_home: home.join("ragon"),
        home,
        ragon: std::env::current_exe()?,
        child_env: Vec::new(),
    };
    std::process::exit(cli::run_cli(&args, environment).await);
}
