//! What a scheduler starts on a machine whose installed node is another account's, as on every paired Mac and
//! Windows node. The test sets this process's environment, as the scheduler reads it, so it has a program of
//! its own.

use std::path::Path;

use ragon_automations::{AutomationCreate, AutomationFile, AutomationKind, AutomationStatus, NightRole, Sidecar, SidecarKind};
use ragon_automations_sched::engine::Machine;
use ragon_automations_sched::host::HostMachine;
use ragon_supervisor::followed_primary::{FACT_FILE, Places, service_primary_in};

/// Names the state folder of the service that [`installed_service`] finds; without it none is installed.
const SERVICE_FOLDER: &str = "TEST_NODE_SERVICE";

/// The question of `ask_the_nodes_service`, to a service of the test's own.
fn installed_service() -> Option<Option<String>> {
    let places = std::env::var_os(SERVICE_FOLDER).map(|folder| Places::only(Path::new(&folder)));
    service_primary_in(Ok(places), &Places::only(Path::new("/nonexistent")))
}

/// Tracker #2003: nothing in this home says that the machine is a node, so the scheduler has to hear it from
/// the service before it starts an automation that is due.
#[test]
fn a_scheduler_of_another_account_starts_no_automation_on_a_paired_node() {
    let dir = tempfile::TempDir::new().unwrap();
    let (home, service) = (dir.path().join("second"), dir.path().join("service"));
    for folder in [home.join(".ragon"), service.clone()] {
        std::fs::create_dir_all(folder).unwrap();
    }
    ragon_node_locator::set_service_primary(installed_service);
    let file = AutomationFile::new(
        AutomationCreate {
            id: Some("watch".to_string()),
            kind: AutomationKind::Cron,
            name: "watch".to_string(),
            prompt: "Look.".to_string(),
            status: AutomationStatus::Active,
            rrule: "RRULE:FREQ=DAILY".to_string(),
            cwds: Vec::new(),
            model: None,
            reasoning_effort: None,
            target_thread_id: None,
            destination: None,
            extra: Default::default(),
        },
        1_796_000_000_000,
    )
    .unwrap();
    let blocked = |more: &[(&str, &str)], sidecar: &Sidecar| {
        // SAFETY: the only test of this program, and nothing else in it reads the environment now.
        unsafe {
            std::env::remove_var(SERVICE_FOLDER);
            for (name, value) in more {
                std::env::set_var(name, value);
            }
        }
        HostMachine::new(&home, &home.join(".ragon")).launch_blocker(&file, sidecar)
    };
    let installed = [(SERVICE_FOLDER, service.to_str().unwrap())];
    let says = |text: &str| std::fs::write(service.join(FACT_FILE), text).unwrap();
    let day = Sidecar::default();
    let night = |role| Sidecar { kind: Some(SidecarKind::Night), role: Some(role), ..Sidecar::default() };

    says(r#"{"primary": "primary-id"}"#);
    assert_eq!(blocked(&installed, &day), Some(ragon_automations_sched::host::node_refusal("primary-id")));
    assert!(blocked(&installed, &night(NightRole::Template)).is_some(), "it would queue new work");
    assert_eq!(blocked(&installed, &night(NightRole::Window)), None, "it works off the tasks the node holds");
    assert_eq!(blocked(&[], &day), None, "a machine without a service");
    says(r#"{"primary": null}"#);
    assert_eq!(blocked(&installed, &day), None, "a service that follows nobody");
    // It does not say it, or not yet: a node all the same, so nothing starts, and no empty name is told.
    std::fs::remove_file(service.join(FACT_FILE)).unwrap();
    let unsaid = blocked(&installed, &day).expect("not known whom it follows");
    assert!(unsaid.contains("run on the primary, or on your own computer"), "{unsaid}");
}
