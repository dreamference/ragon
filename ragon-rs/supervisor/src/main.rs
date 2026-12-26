//! `ragon-supervisor [server] <start|stop|status|run|install|uninstall> ...`: the supervisor without
//! the launcher, for the drills and for nodes that do not install the launcher. The launcher runs
//! the same code as `ragon server ...` on Windows, the sender's operations (`job-*` and the two git
//! services) included.

use ragon_supervisor::job_cli;
use ragon_supervisor::jobs::Store;

fn main() {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("server") {
        args.remove(0);
    }
    if let Some((operation, rest)) = args.split_first()
        && (operation.starts_with("job-") || job_cli::GIT_SERVICES.contains(&operation.as_str()))
    {
        let code = job_cli::serve(&Store::new(job_cli::default_jobs_dir()), operation, rest).unwrap_or_else(|| {
            eprintln!("{}", job_cli::REFUSAL);
            2
        });
        std::process::exit(code);
    }
    #[cfg(feature = "drill-panic")]
    if let Ok(opts) = ragon_supervisor::cli::parse(&args) {
        std::process::exit(ragon_supervisor::cli::run_with_owned(&args, Box::new(drill::PanicOnFile(opts.state_dir))));
    }
    let state_dir = ragon_supervisor::cli::parse(&args).map_or_else(|_| ragon_supervisor::cli::default_state_dir(), |opts| opts.state_dir);
    std::process::exit(ragon_supervisor::cli::run_with_owned(&args, Box::new(Plain(state_dir))));
}

/// The node's air-gap level for its jobs: this account's own and the one Admin set in the web home beside
/// the state folder, the strictest of both.
fn airgapped(state_dir: &std::path::Path) -> bool {
    use ragon_airgapped::{Level, read_file, resolve, resolve_read};
    let admins = ragon_supervisor::node_home::web_home(state_dir).join(".config/dreamference/config.toml");
    let set = |text| resolve_read(None, None, &[(admins.clone(), text)]).level == Level::On;
    resolve(&[]).level == Level::On || read_file(&admins).is_some_and(set)
}

struct Plain(std::path::PathBuf);

impl ragon_supervisor::cli::NodeHooks for Plain {
    fn airgap_reader(&self) -> Option<ragon_supervisor::cli::AirgapReader> {
        let state_dir = self.0.clone();
        Some(std::sync::Arc::new(move || airgapped(&state_dir)))
    }
}

/// `--features drill-panic` (never in a release): the loop panics once `drill-panic` is in the state
/// directory, and takes the file away first, so the service the service manager starts again runs on.
#[cfg(feature = "drill-panic")]
mod drill {
    use std::time::Duration;

    pub struct PanicOnFile(pub std::path::PathBuf);

    impl ragon_supervisor::cli::NodeHooks for PanicOnFile {
        fn recheck(&self) -> Option<Duration> {
            Some(Duration::from_secs(1))
        }
        fn on_state(&mut self, _state: &str, _admitting: bool) {
            let file = self.0.join("drill-panic");
            if file.exists() {
                let _ = std::fs::remove_file(&file);
                panic!("drill: drill-panic found in the state directory");
            }
        }
    }
}
