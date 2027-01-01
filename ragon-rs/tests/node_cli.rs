use std::path::Path;
use std::process::Command;

fn node_command(home: &Path) -> Command {
    let mut command = Command::new(std::env::current_exe().unwrap());
    command
        .args(["--exact", "node_cli_child", "--nocapture"])
        .env("HOME", home)
        .env("USERPROFILE", home)
        .env("CODEX_HOME", home.join(".ragon"))
        .current_dir(home);
    command
}

#[test]
fn node_cli_child() {
    if let Ok(args) = std::env::var("RAGON_NODE_CLI_TEST_ARGS") {
        let args = args.split_whitespace().map(str::to_owned).collect::<Vec<_>>();
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        std::process::exit(runtime.block_on(ragon_launcher::node::run_cli(&args)));
    }
}

#[test]
#[ignore = "bug #5256: node help omits the request command"]
fn node_help_lists_request_only_when_enabled() {
    let home = tempfile::tempdir().unwrap();
    let config = home.path().join(".config/dreamference/config.toml");
    std::fs::create_dir_all(config.parent().unwrap()).unwrap();
    for enabled in [false, true] {
        std::fs::write(&config, format!("[features]\nnode_pairing_v2 = {enabled}\n")).unwrap();
        let out = node_command(home.path())
            .env("RAGON_NODE_CLI_TEST_ARGS", "--help")
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        let stdout = String::from_utf8(out.stdout).unwrap();
        assert_eq!(stdout.contains("ragon node request"), enabled, "{stdout}");
    }
}
