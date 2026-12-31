//! The telemetry store as the supervisor starts it: this program under its hidden subcommand, on every system.

#[path = "../../telemetry-store/tests/support/writer.rs"]
mod telemetry_store;

use ragon_log::telemetry::{Operation, Producer, Record, Severity};
use ragon_telemetry_store::Keeper;
use std::cell::RefCell;
use std::time::{Duration, Instant};

#[test]
fn the_store_runs_while_the_switch_is_on_and_has_kept_everything_when_it_is_off() {
    let home = std::env::temp_dir().join(format!("rts-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    let dir = home.join("telemetry");
    let mut store = Keeper::new(env!("CARGO_BIN_EXE_ragon-supervisor").into(), dir.clone());
    let said = RefCell::new(Vec::new());
    let mut tick_until = |on: bool, last: &str| {
        let end = Instant::now() + Duration::from_secs(20);
        while said.borrow().last().map(String::as_str) != Some(last) {
            assert!(Instant::now() < end, "{:?}", said.borrow());
            store.tick(on, Instant::now(), &|line| said.borrow_mut().push(line.to_owned()));
            std::thread::sleep(Duration::from_millis(20));
        }
    };
    tick_until(true, "telemetry: on, stored on this machine");
    let producer = Producer::start(true, "web", &dir).unwrap();
    let turn = Operation::registered("web", "web.turn").unwrap();
    assert!(producer.emit(&Record::event(turn, Severity::Info, 7)));
    assert!(producer.flush(Duration::from_secs(20)));
    tick_until(false, "telemetry: off");

    let stored = telemetry_store::records(&dir);
    assert_eq!(stored.len(), 1, "{stored:?}");
    assert_eq!(stored[0]["ts"], 7);
    std::fs::remove_dir_all(&home).unwrap();
}
