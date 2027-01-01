use std::path::Path;
use std::process::Command;

use ragon_node_monitor::fleet_alerts::{Class, Clock, Config, GROUP_SECS, Obs, Recipient, Timing};
use ragon_node_monitor::store::Store;
use serde_json::Value;

struct TestClock(u64);

impl Clock for TestClock {
    fn now(&self) -> u64 {
        self.0
    }

    fn utc_offset_secs(&self) -> i64 {
        0
    }
}

fn poll(db: &Path, after: i64) -> (Vec<i64>, i64) {
    let output = Command::new(env!("CARGO_BIN_EXE_ragon-node-monitor"))
        .arg("notices")
        .args(["--after", &after.to_string(), "--db"])
        .arg(db)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let batch: Value = serde_json::from_slice(&output.stdout).unwrap();
    let ids = batch["notices"]
        .as_array()
        .unwrap()
        .iter()
        .map(|notice| notice["id"].as_i64().unwrap())
        .collect();
    (ids, batch["latest"].as_i64().unwrap())
}

#[test]
fn notices_cli_preserves_ids_and_exclusive_cursor_across_restart() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("monitor.sqlite");
    let config = Config {
        enabled: true,
        ..Config::default()
    };
    let red = [Obs {
        node: "node-b".into(),
        component: "backup".into(),
        red: true,
        class: Class::Critical,
        urgent: false,
        parent: None,
        reason: "backup overdue".into(),
    }];
    let admins = [Recipient {
        id: "operator",
        timing: Timing::AtOnce,
    }];
    let noon = 12 * 3600;
    let page = TestClock(noon + GROUP_SECS);
    {
        let mut store = Store::open(&db).unwrap();
        let mut alerts = store.load_fleet_alerts(config.clone()).unwrap();
        assert!(alerts.tick(&TestClock(noon), &red, &admins).is_empty());
        let notices = alerts.tick(&page, &[], &admins);
        store
            .save_fleet_alerts_with_notices(&alerts, page.0 as i64, &notices)
            .unwrap();
    }
    let (ids, cursor) = poll(&db, 0);
    assert_eq!(ids, [cursor]);
    assert!(cursor > 0);

    {
        let mut reopened = Store::open(&db).unwrap();
        let mut alerts = reopened.load_fleet_alerts(config).unwrap();
        assert!(alerts.tick(&page, &red, &admins).is_empty());
        let morning = TestClock(86_400 + 8 * 3600);
        let digest = alerts.tick(&morning, &red, &admins);
        reopened
            .save_fleet_alerts_with_notices(&alerts, morning.0 as i64, &digest)
            .unwrap();
    }
    let (ids, latest) = poll(&db, cursor);
    assert_eq!(ids, [latest]);
    assert!(latest > cursor);
    assert_eq!(poll(&db, 0), (vec![cursor, latest], latest));
    assert_eq!(poll(&db, latest), (vec![], latest));
}

#[test]
#[ignore = "bug #7216: notice-add cannot open a store in a missing directory"]
fn notice_add_creates_the_store_on_first_use() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("monitor").join("store.sqlite");
    let text = "The certificate needs renewal";
    assert!(!db.parent().unwrap().exists());

    let output = Command::new(env!("CARGO_BIN_EXE_ragon-node-monitor"))
        .args(["notice-add", "--text", text, "--db"])
        .arg(&db)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );

    let batch = Store::read_notices(&db, 0).unwrap();
    assert_eq!(batch.notices.len(), 1);
    assert_eq!(batch.notices[0].events.len(), 1);
    assert_eq!(batch.notices[0].events[0].reason, text);
}
