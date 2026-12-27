//! `ragon server public-service --config <service.json> [--check]`: the host of the Windows public
//! web service (`ragon-public-web`, written by `RemoteWindowsService.install_script`). It has no
//! engine and probes no `/v1/models`: it keeps the box's ssh tunnel up, from the argv in the
//! configuration file, and starts it again `restart_seconds` after it ends. On Windows it runs under
//! the service control dispatcher (stop and shutdown end the tunnel); elsewhere it runs in the
//! foreground. `--check` reads the configuration, prints the tunnel's program and exits.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// The operation's name: the install script's command line carries it (tests/test_remote_windows_service.py
/// compares the two).
pub const COMMAND: &str = "public-service";
/// The service's name in the service manager.
pub const SERVICE_NAME: &str = "ragon-public-web";

#[derive(Debug, PartialEq)]
pub struct Config {
    pub tunnel: Vec<String>,
    pub restart: Duration,
}

pub fn parse_config(text: &str) -> Result<Config, String> {
    let doc = crate::json::parse(text)?;
    let tunnel: Vec<String> = doc
        .get("tunnel")
        .and_then(|v| v.as_array())
        .ok_or("the configuration has no `tunnel` list")?
        .iter()
        .map(|v| v.as_str().map(str::to_string).ok_or("a `tunnel` word is not text"))
        .collect::<Result<_, _>>()?;
    if tunnel.is_empty() {
        return Err("the `tunnel` list is empty".into());
    }
    let restart = doc.get("restart_seconds").and_then(|v| v.as_u64()).unwrap_or(10).max(1);
    Ok(Config { tunnel, restart: Duration::from_secs(restart) })
}

/// `(config path, check)` from the arguments after `public-service`.
pub fn parse_args(args: &[String]) -> Result<(PathBuf, bool), String> {
    let (mut config, mut check) = (None, false);
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--config" => config = Some(PathBuf::from(it.next().ok_or("--config needs a value")?)),
            "--check" => check = true,
            other => return Err(format!("unknown public-service argument {other:?}")),
        }
    }
    Ok((config.ok_or("public-service needs --config <service.json>")?, check))
}

fn load(path: &Path) -> Result<Config, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    parse_config(&text)
}

/// Keeps the tunnel up until `stop` is set; returns 0.
pub fn supervise(config: &Config, stop: &AtomicBool) -> i32 {
    while !stop.load(Ordering::SeqCst) {
        match ragon_safegit::programs::given(&config.tunnel[0]).and_then(|mut command| command.args(&config.tunnel[1..]).spawn()) {
            Ok(mut child) => loop {
                if stop.load(Ordering::SeqCst) {
                    let _ = child.kill();
                    let _ = child.wait();
                    return 0;
                }
                match child.try_wait() {
                    Ok(None) => std::thread::sleep(Duration::from_millis(200)),
                    _ => break,
                }
            },
            Err(e) => eprintln!("public-service: cannot start {}: {e}", config.tunnel[0]),
        }
        let until = Instant::now() + config.restart;
        while Instant::now() < until && !stop.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(200));
        }
    }
    0
}

/// The operation, `args` being what follows `public-service`.
pub fn run_cli(args: &[String]) -> i32 {
    let (path, check) = match parse_args(args) {
        Ok(parsed) => parsed,
        Err(message) => {
            eprintln!("{message}");
            return 2;
        }
    };
    let config = match load(&path) {
        Ok(config) => config,
        Err(message) => {
            eprintln!("{message}");
            return 2;
        }
    };
    if check {
        println!("{}", config.tunnel[0]);
        return 0;
    }
    #[cfg(windows)]
    {
        let body = Box::new(move |stop: std::sync::Arc<AtomicBool>| supervise(&config, &stop));
        return match crate::windows_service::run_as_service(SERVICE_NAME, body) {
            Ok(code) => code,
            Err(e) => {
                eprintln!("server {COMMAND}: not started by the service manager: {e}");
                1
            }
        };
    }
    #[cfg(not(windows))]
    {
        supervise(&config, &AtomicBool::new(false))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DOC: &str = r#"{"service":"ragon-public-web","tunnel":["ssh","-N","host"],"restart_seconds":3}"#;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn the_configuration_the_install_script_writes_is_read() {
        let config = parse_config(DOC).unwrap();
        assert_eq!(config.tunnel, args(&["ssh", "-N", "host"]));
        assert_eq!(config.restart, Duration::from_secs(3));
        assert!(parse_config(r#"{"tunnel":[]}"#).is_err());
        assert!(parse_config("{}").is_err());
    }

    #[test]
    fn the_command_line_the_install_script_writes_is_accepted_and_a_bogus_subcommand_is_not() {
        let dir = std::env::temp_dir().join(format!("public-service-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("service.json");
        std::fs::write(&file, DOC).unwrap();
        let path = file.display().to_string();
        // `ragon server public-service --config <file>`, as `command_line` spells it (+ --check).
        let ok = crate::cli::run(&args(&[COMMAND, "--config", &path, "--check"]));
        let bogus = crate::cli::run(&args(&["bogus-subcommand", "--config", &path, "--check"]));
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(ok, 0);
        assert_eq!(bogus, 2);
    }

    #[test]
    fn it_restarts_a_tunnel_that_ends_and_stops_on_the_flag() {
        let stop = std::sync::Arc::new(AtomicBool::new(false));
        let flag = stop.clone();
        let started = Instant::now();
        let timer = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(600));
            flag.store(true, Ordering::SeqCst);
        });
        let config = Config { tunnel: args(&["/nonexistent/tunnel-program"]), restart: Duration::from_secs(30) };
        assert_eq!(supervise(&config, &stop), 0);
        timer.join().unwrap();
        assert!(started.elapsed() < Duration::from_secs(10));
    }
}
