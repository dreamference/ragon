//! Interactive setup for the supervisor's single linked device. The service never prompts.
use std::fs::OpenOptions;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use qrcodegen::{QrCode, QrCodeEcc};
use serde_json::Value;

use crate::{agent, cli, gate, setup, state, unit};

type Error = Box<dyn std::error::Error>;

/// The installer creates this directory. Refuse inherited public access before
/// handing the directory to Java or loading any bridge credential from it.
pub(crate) fn private_directory(path: &Path) -> Result<(), String> {
    let shell =
        PathBuf::from(std::env::var_os("SystemRoot").ok_or("missing Windows system directory")?)
            .join("System32/WindowsPowerShell/v1.0/powershell.exe");
    let status = Command::new(shell)
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            include_str!("../windows/check_state.ps1"),
        ])
        .env("RAGON_SIGNAL_CHECK_DIR", path)
        .status()
        .map_err(|err| format!("cannot verify private Signal data directory: {err}"))?;
    if status.success() {
        Ok(())
    } else {
        Err("Signal data must be private to the engine service, SYSTEM and administrators; repair the node installation".into())
    }
}

fn output(cmd: &mut Command, operation: &str) -> Result<String, Error> {
    let result = cmd.stderr(Stdio::inherit()).output()?;
    if !result.status.success() {
        return Err(format!("{operation} failed ({})", result.status).into());
    }
    Ok(String::from_utf8(result.stdout)?)
}

fn show_link(uri: &str) -> Result<(), Error> {
    let qr = QrCode::encode_text(uri, QrCodeEcc::Medium)?;
    println!("In Signal, open Settings > Linked devices > Link new device. Scan this code:");
    // Black modules on a white field, with a four-module quiet zone.
    for y in (-4..qr.size() + 4).step_by(2) {
        let row: String = (-4..qr.size() + 4)
            .map(|x| match (qr.get_module(x, y), qr.get_module(x, y + 1)) {
                (true, true) => '█',
                (true, false) => '▀',
                (false, true) => '▄',
                (false, false) => ' ',
            })
            .collect();
        println!("\x1b[30;47m{row}\x1b[0m");
    }
    Ok(())
}

fn scan(cmd: &mut Command) -> Result<(), Error> {
    let mut child = cmd.stdout(Stdio::piped()).spawn()?;
    let result = (|| {
        for line in BufReader::new(child.stdout.take().ok_or("missing link output")?).lines() {
            let line = line?;
            if line.starts_with("sgnl://") {
                show_link(&line)?;
            }
        }
        Ok::<(), Error>(())
    })();
    if result.is_err() {
        let _ = child.kill();
    }
    let status = child.wait()?;
    result?;
    if !status.success() {
        return Err("Signal linking was not completed".into());
    }
    Ok(())
}

fn account(cmd: &mut Command) -> Result<Option<(String, String)>, Error> {
    let output = output(cmd, "listAccounts")?;
    let accounts: Vec<Value> = serde_json::from_str(&output)?;
    match accounts.as_slice() {
        [] => Ok(None),
        [account] => Ok(Some((
            account["number"]
                .as_str()
                .filter(|v| setup::valid_number(v))
                .ok_or("missing linked number")?
                .into(),
            account["aci"]
                .as_str()
                .filter(|v| !v.is_empty())
                .ok_or("missing linked account ID")?
                .into(),
        ))),
        _ => Err("more than one account in the Signal sidecar store".into()),
    }
}

const USAGE: &str = "ragon-signal.exe setup [--port WEB_PORT] [--dry-run] | start | stop | status";

pub(crate) fn command(name: &str, args: &[String]) -> Result<(), Error> {
    match name {
        "setup" => setup(args),
        "help" | "--help" | "-h" => {
            println!("{USAGE}");
            Ok(())
        }
        "start" | "stop" | "status" if args.is_empty() => {
            let launcher = std::env::current_exe()?.with_file_name("ragon.exe");
            let mut supervisor = Command::new(launcher);
            supervisor.arg("server");
            if name == "status" {
                let text = output(supervisor.arg("status"), "node status")?;
                let line = text
                    .lines()
                    .find(|line| line.contains("(bridge-signal):"))
                    .ok_or("Signal is absent from the supervisor status")?;
                println!("{line}");
            } else if !supervisor
                .args(["sidecar", name, "bridge-signal"])
                .status()?
                .success()
            {
                return Err(format!("the supervisor could not {name} Signal").into());
            }
            Ok(())
        }
        _ => Err(USAGE.into()),
    }
}

/// Existing provisioning tools write these files over stdin under the private
/// state directory. A failed or mismatched binding must never select a cookie.
fn pair_web(state_dir: &Path, ragon: &Path, number: &str, port: u16) -> Result<(), Error> {
    let runtime = cli::runtime();
    if state_dir.join("binding.json").try_exists()? {
        let binding = state::load_binding(state_dir)
            .filter(|b| b.identity == number)
            .ok_or("provisioned binding does not match the linked Signal account")?;
        runtime.block_on(agent::probe(
            port,
            &binding.credential(),
            None,
            std::time::Duration::from_secs(30),
        ))?;
        state::remove_cookie(state_dir)?;
        return Ok(());
    }
    if let Some(cookie) = state::load_cookie(state_dir) {
        runtime.block_on(agent::probe(
            port,
            &cookie,
            None,
            std::time::Duration::from_secs(30),
        ))?;
        return Ok(());
    }
    let binding = cli::account_binding_with(ragon, number, state_dir).map_err(|_| {
        "web account binding failed; provision this bridge with account-bind, or pair on a node without accounts, then repeat setup"
    })?;
    if let Some(text) = binding {
        let binding = state::AccountBinding::from_json(&serde_json::from_str(&text)?)
            .filter(|b| b.identity == number)
            .ok_or("web binding does not match the Signal identity")?;
        state::save_binding(state_dir, &binding)?;
    } else {
        let pair = output(Command::new(ragon).args(["web", "pair"]), "web pair")?;
        let code = setup::pairing_code_in(&pair).ok_or("no web pairing code")?;
        let cookie = runtime.block_on(agent::pair(port, &code, agent::DEVICE_NAME))?;
        state::save_cookie(state_dir, &cookie)?;
    }
    Ok(())
}

fn setup(args: &[String]) -> Result<(), Error> {
    let mut port = 3100;
    let mut dry_run = false;
    let mut words = args.iter();
    while let Some(word) = words.next() {
        match word.as_str() {
            "--port" => {
                port = words
                    .next()
                    .and_then(|p| p.parse::<u16>().ok())
                    .filter(|p| *p != 0)
                    .ok_or("invalid web port")?
            }
            "--dry-run" => dry_run = true,
            _ => {
                return Err(
                    "Windows linked-device setup takes [--port WEB_PORT] [--dry-run]".into(),
                );
            }
        }
    }

    let exe = std::env::current_exe()?;
    let install = exe.parent().ok_or("missing installation directory")?;
    let ragon = install.join("ragon.exe");
    let runtime = install.join("signal-runtime");
    let java = runtime.join("jre/bin/java.exe");
    let libs = runtime.join("signal-cli/lib");
    let root = std::env::var_os("RAGON_NODE_DIR")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("ProgramData").map(|v| Path::new(&v).join("Ragon")))
        .ok_or("cannot locate the node data directory")?;
    let state_dir = root.join("bridge-signal");
    // The supervisor provisions this directory with the engine account's private ACL.
    if !state_dir.is_dir()
        || !java.is_file()
        || !libs
            .join(format!("signal-cli-{}.jar", setup::SIGNAL_CLI_VERSION))
            .is_file()
        || !ragon.is_file()
    {
        return Err("install the signed Signal runtime and provision the bridge-signal data directory first".into());
    }
    if dry_run {
        println!("Link one Signal device and pair it with the local web service on port {port}.");
        return Ok(());
    }

    private_directory(&state_dir)?;
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(state_dir.join("setup.lock"))?;
    lock.try_lock()
        .map_err(|_| "another Signal setup is active")?;
    if state_dir.join("bridge.json").try_exists()? {
        return Err("this bridge is already configured".into());
    }
    let prefix = vec![
        format!("-Xmx{}", unit::HEAP),
        "--enable-native-access=ALL-UNNAMED".into(),
        "-cp".into(),
        libs.join("*").to_string_lossy().into_owned(),
        "org.asamk.signal.Main".into(),
    ];
    let signal = || {
        let mut command = Command::new(&java);
        command
            .args(&prefix)
            .arg("--config")
            .arg(state_dir.join("signal-cli"));
        command
    };
    let list = || account(signal().args(["-o", "json", "listAccounts"]));
    // A previous attempt can have finished linking before the web pairing was completed.
    let (number, aci) = match list()? {
        Some(found) => found,
        None => {
            scan(signal().args(["link", "-n", "Ragon"]))?;
            list()?.ok_or("no linked Signal account after QR scan")?
        }
    };
    let devices = output(signal().args(["-a", &number, "listDevices"]), "listDevices")?;
    let own_device = setup::this_device(&devices).ok_or("cannot identify the linked device")?;
    pair_web(&state_dir, &ragon, &number, port)?;
    state::Config {
        mode: gate::Mode::Linked { own_device },
        account: number,
        own_uuid: Some(aci.clone()),
        owner: Some(gate::Owner {
            aci,
            fingerprint: String::new(),
        }),
        binding: None,
        port,
        node: std::env::var("COMPUTERNAME").unwrap_or_default(),
        signal_cli: java,
        signal_cli_args: prefix,
        signal_cli_env: vec![],
        signal_cli_version: setup::SIGNAL_CLI_VERSION.into(),
        vision: false,
        instance: Some(unit::DEFAULT_INSTANCE.into()),
        user: None,
        delivery: Default::default(),
    }
    .save(&state_dir)?;
    println!("Linked. Send /help to Note to Self in Signal.");
    Ok(())
}
