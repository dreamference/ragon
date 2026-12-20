//! `telegram_app::bot` reads `RAGON_NODE_DIR` itself. This file is its own test binary, so setting
//! the variable here cannot reach the unit tests that call `bot()` without it.

use ragon_web_server::telegram_app::bot;

#[test]
fn bot_reads_the_node_folder_named_by_the_environment() {
    let home = std::env::temp_dir().join(format!("ragon-web-tg-env-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    let node = home.join("node");
    std::fs::create_dir_all(node.join("bridge-telegram")).unwrap();
    std::fs::create_dir_all(node.join("secrets")).unwrap();
    std::fs::write(node.join("bridge-telegram").join("telegram.json"), r#"{"consented":1,"users":[5]}"#).unwrap();
    std::fs::write(node.join("secrets").join("telegram-bot-token"), "9:node\n").unwrap();
    // Without the variable the codex home (which has no chat folder) yields no bot.
    unsafe { std::env::remove_var("RAGON_NODE_DIR") };
    assert_eq!(bot(&home), None);
    unsafe { std::env::set_var("RAGON_NODE_DIR", &node) };
    let found = bot(&home);
    unsafe { std::env::remove_var("RAGON_NODE_DIR") };
    assert_eq!(found, Some(("9:node".to_string(), vec![5])));
    let _ = std::fs::remove_dir_all(&home);
}
