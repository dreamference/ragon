//! What a setup may do to the network that every sandboxed command shares (tracker #2824).

use std::cell::RefCell;
use std::io;

use ragon_sandbox_network::Machine;
use ragon_sandbox_network::Network;
use ragon_sandbox_network::Running;
use ragon_sandbox_network::begins;
use ragon_sandbox_network::done;
use ragon_sandbox_network::ensure_closed;

/// A machine with its record and its processes. `None` for something it cannot tell.
struct Pc {
    record: RefCell<Option<String>>,
    starting: Option<bool>,
    running: Option<Vec<Running>>,
}

impl Machine for Pc {
    fn read(&self) -> io::Result<Option<String>> {
        Ok(self.record.borrow().clone())
    }
    fn write(&self, record: &str) -> io::Result<()> {
        *self.record.borrow_mut() = Some(record.to_string());
        Ok(())
    }
    fn starting(&self) -> io::Result<bool> {
        assert_ne!(network(self), Some(closed()), "a starting command must not read a closed network now");
        self.starting.ok_or_else(|| io::Error::other("no answer"))
    }
    fn running(&self) -> io::Result<Vec<Running>> {
        self.running.clone().ok_or_else(|| io::Error::other("no answer"))
    }
}

fn closed() -> Network {
    Network::default()
}

fn proxy() -> Network {
    Network { proxy_ports: vec![3128], allow_local_binding: false }
}

fn local() -> Network {
    Network { proxy_ports: vec![], allow_local_binding: true }
}

fn ping() -> Running {
    Running { name: "ping.exe".into(), pid: 4242 }
}

fn pc(record: Option<&Network>, running: &[Running]) -> Pc {
    let record = record.map(|network| serde_json::to_string(network).unwrap());
    Pc { record: RefCell::new(record), starting: Some(false), running: Some(running.to_vec()) }
}

fn network(pc: &Pc) -> Option<Network> {
    serde_json::from_str(pc.record.borrow().as_deref()?).ok()
}

/// Whether a command that starts now would have the setup run again.
fn setup_runs_again(pc: &Pc) -> bool {
    let home = tempfile::tempdir().unwrap();
    let marker = home.path().join("setup_marker.json");
    std::fs::write(&marker, "{}").unwrap();
    ensure_closed(pc.read(), &marker).unwrap();
    !marker.exists()
}

#[test]
fn the_network_is_not_opened_for_a_command_that_still_runs() {
    for wanted in [proxy(), local()] {
        let pc = pc(Some(&closed()), &[ping(), ping()]);
        let refused = begins(&pc, &wanted).expect_err("the network was opened").to_string();
        assert!(refused.contains("ping.exe (process 4242) and 1 more"), "{refused}");
        assert!(refused.contains("Let it finish or end it, then try again"), "{refused}");
        // Nothing changed, and the record says so again.
        assert_eq!(network(&pc), Some(closed()));
    }
}

#[test]
fn the_network_is_not_opened_when_the_machine_cannot_tell() {
    let starting = Pc { starting: Some(true), ..pc(Some(&closed()), &[]) };
    let no_event = Pc { starting: None, ..pc(Some(&closed()), &[]) };
    let no_list = Pc { running: None, ..pc(Some(&closed()), &[]) };
    // Without a record, or with one of a setup that never finished, a command may run air-gapped.
    let no_record = pc(None, &[ping()]);
    let unfinished = Pc { record: RefCell::new(Some("changing".into())), ..pc(None, &[ping()]) };
    let odd = Pc { record: RefCell::new(Some("{\"proxy_ports\":[1]}".into())), ..pc(None, &[ping()]) };
    for pc in [starting, no_event, no_list, no_record, unfinished, odd] {
        begins(&pc, &proxy()).expect_err("the network was opened");
    }
}

#[test]
fn a_setup_opens_the_network_when_nothing_runs_and_writes_it_down() {
    let pc = pc(Some(&closed()), &[]);
    begins(&pc, &proxy()).unwrap();
    assert!(setup_runs_again(&pc), "a command that starts meanwhile must not trust the filters");
    done(&pc, &proxy()).unwrap();
    assert_eq!(network(&pc), Some(proxy()));
    assert!(setup_runs_again(&pc));
}

#[test]
fn a_command_on_an_open_network_does_not_stop_another_change() {
    let pc = pc(Some(&proxy()), &[ping()]);
    begins(&pc, &local()).unwrap();
}

#[test]
fn closing_the_network_is_never_refused() {
    for record in [None, Some(closed()), Some(proxy())] {
        let pc = Pc { starting: Some(true), ..pc(record.as_ref(), &[ping()]) };
        begins(&pc, &closed()).unwrap();
        // Filters that were closed stay so; others are not trusted until the setup has ended.
        assert_eq!(setup_runs_again(&pc), record != Some(closed()));
        done(&pc, &closed()).unwrap();
        assert!(!setup_runs_again(&pc));
    }
}

#[test]
fn an_airgapped_command_has_the_setup_run_again_unless_the_network_is_closed() {
    assert!(!setup_runs_again(&pc(Some(&closed()), &[])));
    assert!(setup_runs_again(&pc(None, &[])));
    let home = tempfile::tempdir().unwrap();
    let marker = home.path().join("setup_marker.json");
    std::fs::write(&marker, "{}").unwrap();
    ensure_closed(Err(io::Error::other("no answer")), &marker).unwrap();
    assert!(!marker.exists());
    // No marker: the setup runs anyway.
    ensure_closed(Ok(None), &marker).unwrap();
}

#[test]
fn an_airgapped_command_does_not_start_when_the_marker_stays() {
    let home = tempfile::tempdir().unwrap();
    let marker = home.path().join("setup_marker.json");
    std::fs::create_dir(&marker).unwrap();
    let refused = ensure_closed(Ok(None), &marker).expect_err("it started").to_string();
    assert!(refused.contains("the air-gapped command was not started"), "{refused}");
}
