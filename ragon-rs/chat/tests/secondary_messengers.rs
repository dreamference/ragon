//! `BRIDGES_ON_PRIMARY` §2.2 for the messengers `secondary.rs` leaves out: on a secondary, every
//! command that turns a bridge on, or sets one up, says the one sentence, exits 2 and writes
//! nothing, whether `[features] messenger_groups` is on or off (tracker #6871).

use std::path::Path;
use std::path::PathBuf;

use ragon_chat::Environment;
use ragon_chat::run_cli_with_browse;

/// The home the re-executed test runs its command in; the command's words, one a line.
const HOME: &str = "RAGON_CHAT_SECONDARY_HOME";
const WORDS: &str = "RAGON_CHAT_SECONDARY_WORDS";

struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn write(file: PathBuf, text: &str) {
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(file, text).unwrap();
}

/// Every file, with its bytes, and every folder under `dir`.
fn tree(dir: &Path) -> Vec<(PathBuf, Option<Vec<u8>>)> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        let bytes = if path.is_dir() {
            found.extend(tree(&path));
            None
        } else {
            Some(std::fs::read(&path).unwrap())
        };
        found.push((path, bytes));
    }
    found.sort();
    found
}

#[tokio::test]
async fn every_messenger_setup_is_refused_with_the_primarys_name() {
    if let (Ok(home), Ok(words)) = (std::env::var(HOME), std::env::var(WORDS)) {
        let home = PathBuf::from(home);
        let env = Environment {
            codex_home: home.join(".ragon"),
            ragon: home.join("bin/ragon"),
            home,
            accounts: None,
        };
        let args: Vec<String> = words.lines().map(str::to_string).collect();
        std::process::exit(
            run_cli_with_browse(&args, env, &|_| Some("primary-box".to_string())).await,
        );
    }

    let scratch =
        Scratch(std::env::temp_dir().join(format!("ragon-chat-sec-all-{}", std::process::id())));
    let role = "{\"primary\": \"7c1e0c7a-58a4-4b0c-9a7e-0d7a54f6b001\"}\n";
    // Supervised Matrix has its role in the node's own web home, beside its data.
    let node = scratch.0.join("node");
    write(
        node.join("web/.config/dreamference/node-advertise.json"),
        role,
    );
    let (data, state) = (node.join("matrix"), node.join("state"));
    let (data, state) = (data.to_str().unwrap(), state.to_str().unwrap());
    let mut wrong = Vec::new();
    for groups in ["", "[features]\nmessenger_groups = true\n"] {
        let home = scratch.0.join(if groups.is_empty() {
            "groups-off"
        } else {
            "groups-on"
        });
        write(home.join(".config/dreamference/node-advertise.json"), role);
        write(home.join(".config/dreamference/config.toml"), groups);
        for words in [
            &["wechat", "setup"][..],
            &["wecom", "setup"],
            &["kakao", "setup"],
            &["kakao", "relay", "on"],
            &["matrix", "group", "allow", "!r:x"],
            &["discord", "group", "allow", "1/2"],
            &["wecom", "group", "allow", "g"],
            &["serve", "--matrix-node", "bridge", "8009", data, state],
            &["serve", "--matrix-sidecar", "8009", data, "192.0.2.5"],
        ] {
            let before = tree(&scratch.0);
            let out = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "every_messenger_setup_is_refused_with_the_primarys_name",
                    "--nocapture",
                    "--include-ignored",
                ])
                .env(HOME, &home)
                .env(WORDS, words.join("\n"))
                .env_remove("DREAMFERENCE_CONFIG_PATH")
                .stdin(std::process::Stdio::null())
                .output()
                .unwrap();
            let said = String::from_utf8_lossy(&out.stderr).into_owned();
            let command = words.join(" ");
            let refusal = format!(
                "Phone bridges run only on the primary node, primary-box; run `ragon chat {command}` there.\n"
            );
            if (out.status.code(), &said) != (Some(2), &refusal) || tree(&scratch.0) != before {
                wrong.push((groups, command, out.status.code(), said));
            }
        }
    }
    assert!(
        wrong.is_empty(),
        "not refused as on a secondary: {wrong:#?}"
    );
}
