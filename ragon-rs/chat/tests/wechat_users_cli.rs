//! `ragon chat wechat users` and `remove`: what the operator reads. The commands print to standard output, so this
//! test runs itself again as a child process and reads what the child wrote.
use std::path::Path;
use std::process::Command;

use ragon_chat::bindings::Binding;
use ragon_chat::bindings::Bindings;
use ragon_chat::cli::Environment;
use ragon_chat::cli::run_cli;
use ragon_chat::store::WechatConfig;

const CHILD: &str = "RAGON_TEST_WECHAT_USERS_HOME";
/// The user the child removes instead of listing.
const REMOVE: &str = "RAGON_TEST_WECHAT_USERS_REMOVE";
const ACCOUNTS: &str = "RAGON_TEST_WECHAT_USERS_ACCOUNTS";

fn environment(home: &Path, accounts: bool) -> Environment {
    Environment { codex_home: home.join(".ragon"), home: home.to_path_buf(), ragon: home.join("no-ragon"), accounts: Some(accounts) }
}

/// The child's side: run the command on the folder the parent prepared.
#[tokio::test]
async fn child_runs_the_command() {
    let Some(home) = std::env::var_os(CHILD) else { return };
    let accounts = std::env::var_os(ACCOUNTS).is_some();
    let args = match std::env::var(REMOVE) {
        Ok(user) => vec!["wechat".to_owned(), "remove".to_owned(), user],
        Err(_) => ["wechat", "users"].map(str::to_owned).to_vec(),
    };
    assert_eq!(run_cli(&args, environment(Path::new(&home), accounts)).await, 0);
}

fn command(home: &Path, accounts: bool, remove: Option<&str>) -> String {
    let mut child = Command::new(std::env::current_exe().unwrap());
    child.args(["child_runs_the_command", "--exact", "--nocapture", "--test-threads=1"]).env(CHILD, home).env_remove(ACCOUNTS).env_remove(REMOVE);
    if accounts {
        child.env(ACCOUNTS, "1");
    }
    if let Some(user) = remove {
        child.env(REMOVE, user);
    }
    let output = child.output().unwrap();
    let text = String::from_utf8_lossy(&output.stdout).into_owned();
    assert!(output.status.success() && text.contains("1 passed"), "{text}");
    text
}

fn listing(home: &Path, accounts: bool) -> String {
    command(home, accounts, None)
}

/// The user ids a listing names. The test runner's own words may stand before the first one.
fn listed(home: &Path, accounts: bool) -> Vec<String> {
    let shown = listing(home, accounts);
    shown.lines().filter_map(|line| line.split_whitespace().last()).filter(|word| word.ends_with("@im.wechat")).map(str::to_owned).collect()
}

#[test]
fn a_listing_after_a_removal_lacks_exactly_the_removed_user() {
    let home = std::env::temp_dir().join(format!("ragon-chat-wechat-removed-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    let dir = environment(&home, false).dir();
    std::fs::create_dir_all(&dir).unwrap();
    let users = ["first@im.wechat", "second@im.wechat", "third@im.wechat"];
    WechatConfig {
        bot_token: "secret-token".into(),
        ilink_bot_id: "bot@im.bot".into(),
        baseurl: "https://ilinkai.weixin.qq.com".into(),
        binder: "first@im.wechat".into(),
        consented: 1,
        users: users.map(str::to_owned).to_vec(),
    }
    .save(&dir)
    .unwrap();
    assert_eq!(listed(&home, false), users);
    command(&home, false, Some("second@im.wechat"));
    assert_eq!(listed(&home, false), ["first@im.wechat", "third@im.wechat"]);

    // With accounts the bindings are the paired users; the other messenger's binding stays.
    let mut bindings = Bindings::default();
    for (messenger, id) in [("wechat", "ada@im.wechat"), ("wechat", "bob@im.wechat"), ("telegram", "4242")] {
        bindings.bind(messenger, id, Binding { username: "ada".into(), key: "sk-secret".into(), chat: format!("{messenger}:{id}") });
    }
    bindings.save(&dir).unwrap();
    assert_eq!(listed(&home, true), ["ada@im.wechat", "bob@im.wechat"]);
    command(&home, true, Some("ada@im.wechat"));
    assert_eq!(listed(&home, true), ["bob@im.wechat"]);
    assert!(Bindings::load(&dir).get("telegram", "4242").is_some());

    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn the_listing_shows_who_is_paired_and_nothing_secret() {
    let home = std::env::temp_dir().join(format!("ragon-chat-wechat-users-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    let dir = environment(&home, false).dir();
    std::fs::create_dir_all(&dir).unwrap();

    assert!(listing(&home, false).contains("WeChat is off."));

    let mut config = WechatConfig {
        bot_token: "secret-token".into(),
        ilink_bot_id: "bot@im.bot".into(),
        baseurl: "https://ilinkai.weixin.qq.com".into(),
        binder: "first@im.wechat".into(),
        consented: 1,
        users: vec!["first@im.wechat".into(), "second@im.wechat".into()],
    };
    config.save(&dir).unwrap();
    let shown = listing(&home, false);
    assert!(shown.contains("first@im.wechat\n") && shown.contains("second@im.wechat\n"), "{shown}");
    assert!(!shown.contains("secret-token"), "{shown}");

    let everyone = std::mem::take(&mut config.users);
    config.save(&dir).unwrap();
    assert!(listing(&home, false).contains("No paired users"));
    config.users = everyone;
    config.save(&dir).unwrap();

    // With accounts only a binding pairs a person: the ids kept in the WeChat file do not count.
    let shown = listing(&home, true);
    assert!(shown.contains("No paired users") && !shown.contains("first@im.wechat"), "{shown}");
    let mut bindings = Bindings::default();
    bindings.bind("wechat", "bound@im.wechat", Binding { username: "ada".into(), key: "sk-secret".into(), chat: "wechat:bound@im.wechat".into() });
    bindings.bind("telegram", "4242", Binding { username: "bob".into(), key: "sk-other".into(), chat: "telegram:4242".into() });
    bindings.save(&dir).unwrap();
    let shown = listing(&home, true);
    assert!(shown.contains("bound@im.wechat\n"), "{shown}");
    assert!(!shown.contains("first@im.wechat") && !shown.contains("4242") && !shown.contains("sk-secret"), "{shown}");

    let _ = std::fs::remove_dir_all(&home);
}
