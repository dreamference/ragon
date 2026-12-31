//! Box proof W7-2b: the join's decisions against the real registry, service manager and files of
//! an elevated Windows machine with no node installed and no primary. Every test is ignored; the
//! proof row W7-2b runs them one at a time, in order, between its
//! PowerShell steps: `cargo test --release -p ragon-launcher --lib -- --ignored --exact
//! remote_join::box_proof::<name>`.
//!
//! The test harness runs each test in a child with a cleared environment (PATH, SystemRoot and
//! COMSPEC kept; ProgramData and the temp folders private), so NetBird's `service
//! install/start/stop/uninstall` run from the PowerShell steps with the exact argv
//! [`super::service_steps`] gives: the client takes its config and log folders from ProgramData.
//! The pinned client and wintun archives are staged in `C:\rfp\w7b\dl` by the row; the tests
//! check both against the pins.
use super::*;

const STAGE: &str = r"C:\rfp\w7b";

fn staged(name: &str) -> Vec<u8> {
    std::fs::read(Path::new(STAGE).join("dl").join(name)).unwrap_or_else(|e| panic!("{STAGE}\\dl\\{name}: {e}"))
}

/// The pinned client, out of the pinned archive, checked as a join checks it.
fn pinned_client() -> Vec<u8> {
    let data = staged(&format!("netbird_{NETBIRD_VERSION}_windows_amd64.tar.gz"));
    let (_, sha) = client_archive("windows", "amd64").unwrap();
    assert_eq!(hex(&Sha256::digest(&data)), sha, "the staged client archive is not the pinned one");
    let exe = file_from_tar_gz(&data, "netbird.exe").unwrap();
    assert_eq!(pe_arch(&exe), Some("amd64"));
    exe
}

/// The pinned wintun for amd64, out of the pinned zip, checked as `stage_wintun` checks it.
fn pinned_wintun() -> Vec<u8> {
    let data = staged("wintun-0.14.1.zip");
    assert_eq!(hex(&Sha256::digest(&data)), WINTUN_SHA256, "the staged wintun zip is not the pinned one");
    file_from_zip(&data, &wintun_member("amd64").unwrap()).filter(|dll| wintun_fits(dll, "amd64")).unwrap()
}

fn here() -> ClientFacts {
    let facts = ClientFacts::here("windows").unwrap();
    println!("facts: {facts:?}");
    facts
}

fn state(client: &Client, facts: &ClientFacts) -> Result<ServiceState, String> {
    let state = service_state("windows", client, facts);
    println!("service state: {state:?}");
    state
}

fn ours() -> String {
    windows_client_path().unwrap()
}

fn same_file(a: &str, b: &str) -> bool {
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

fn registered_program(facts: &ClientFacts) -> String {
    match &facts.registered {
        Registered::Program(program) => program.clone(),
        other => panic!("a registered program was expected: {other:?}"),
    }
}

fn two_bytes(path: &Path) -> bool {
    std::fs::read(path).is_ok_and(|bytes| bytes == b"MZ")
}

#[test]
#[ignore = "W7-2b box proof: elevated Windows, step 0"]
fn w7b_0_with_nothing_registered_a_join_installs_ragons_client() {
    assert_eq!(ours(), r"C:\Program Files\Ragon\NetBird\netbird.exe");
    let facts = here();
    assert_eq!(facts.fixed, None, "ragon's client is already placed: run the cleanup first");
    assert_eq!(facts.registered, Registered::Absent, "a NetBird service is already registered: run the cleanup first");
    assert_eq!(choose_client("windows", &facts), Ok(None), "nothing registered and nothing placed: a fresh install");
    assert_eq!(state(&Client::Ours(ours()), &facts), Ok(ServiceState::Missing), "1060 from the service manager");
}

/// The fresh install of a join: the real `install_commands` place the pinned client and the pinned
/// wintun beside it; the service steps are the two the PowerShell step then runs.
#[test]
#[ignore = "W7-2b box proof: elevated Windows, step 1"]
fn w7b_1_a_fresh_install_places_ragons_client_with_the_pinned_wintun() {
    let folder = tempfile::tempdir().unwrap();
    std::fs::write(folder.path().join("netbird.exe"), pinned_client()).unwrap();
    std::fs::write(folder.path().join("wintun.dll"), pinned_wintun()).unwrap();
    run_steps("W7-2b: the client is installed", &install_commands("windows", &folder.path().join("netbird.exe")).unwrap()).unwrap();
    let facts = here();
    assert_eq!(facts.fixed.as_deref(), Some(ours().as_str()));
    let client = choose_client("windows", &facts).unwrap().unwrap();
    assert_eq!(client, Client::Ours(ours()));
    assert_eq!(wintun_repair("windows", &client), Ok(None), "the pinned wintun is beside the client");
    let read = state(&client, &facts).unwrap();
    assert_eq!(service_pair(&facts, read, &here().registered), Ok(()), "no record and no service: one install");
    let steps = service_steps("windows", &client, read, false).unwrap();
    assert_eq!(steps, vec![vec![ours(), "service".into(), "install".into()], vec![ours(), "service".into(), "start".into()]]);
}

/// A retry while ragon's service runs, after its wintun.dll was broken (two bytes): the registered
/// daemon is ragon's (its ImagePath as the service manager stored it), no service step is needed,
/// and the real repair puts the pinned DLL back.
#[test]
#[ignore = "W7-2b box proof: elevated Windows, step 2"]
fn w7b_2_a_retry_repairs_ragons_wintun_and_leaves_its_running_service() {
    let facts = here();
    assert!(registered_program(&facts).eq_ignore_ascii_case(&ours()));
    let client = choose_client("windows", &facts).unwrap().unwrap();
    assert_eq!(client, Client::Ours(ours()));
    assert_eq!(state(&client, &facts), Ok(ServiceState::Running), "SERVICE_RUNNING (4) from the service manager");
    assert_eq!(service_steps("windows", &client, ServiceState::Running, false), Ok(Vec::new()));
    assert_eq!(wintun_repair("windows", &client), Ok(Some("amd64")), "the broken DLL must be seen");
    let folder = tempfile::tempdir().unwrap();
    let dll = folder.path().join("wintun.dll");
    std::fs::write(&dll, pinned_wintun()).unwrap();
    run_steps("W7-2b: wintun goes beside ragon's client", &[wintun_command(&dll, client.path())]).unwrap();
    assert_eq!(wintun_repair("windows", &client), Ok(None));
    assert_eq!(std::fs::read(Path::new(&ours()).with_file_name("wintun.dll")).unwrap(), pinned_wintun());
}

#[test]
#[ignore = "W7-2b box proof: elevated Windows, step 3"]
fn w7b_3_a_stopped_service_of_ragons_client_is_only_started() {
    let facts = here();
    let client = choose_client("windows", &facts).unwrap().unwrap();
    assert_eq!(client, Client::Ours(ours()));
    assert_eq!(state(&client, &facts), Ok(ServiceState::Stopped), "SERVICE_STOPPED (1) from the service manager");
    assert_eq!(service_pair(&facts, ServiceState::Stopped, &here().registered), Ok(()), "its record and its state agree");
    assert_eq!(service_steps("windows", &client, ServiceState::Stopped, false), Ok(vec![vec![ours(), "service".into(), "start".into()]]));
}

/// The PowerShell step denied SERVICE_QUERY_STATUS on the service to everyone: the service manager
/// refuses the query (error 5), and that is an error, never Missing (which would plan an install
/// over ragon's existing service).
#[test]
#[ignore = "W7-2b box proof: elevated Windows, step 3b"]
fn w7b_3b_a_state_the_service_manager_refuses_is_an_error_not_missing() {
    let facts = here();
    let client = choose_client("windows", &facts).unwrap().unwrap();
    assert_eq!(client, Client::Ours(ours()));
    let refused = state(&client, &facts).unwrap_err();
    assert!(refused.contains("error 5"), "{refused}");
}

/// Another install's client is the registered daemon (stopped, with a broken wintun beside it) and a
/// third is first on PATH: a join uses the registered one, repairs nothing and starts nothing.
#[test]
#[ignore = "W7-2b box proof: elevated Windows, step 4"]
fn w7b_4_another_registered_client_is_neither_repaired_nor_started() {
    let other = format!(r"{STAGE}\other\netbird.exe");
    let path_one = format!(r"{STAGE}\pathnb\netbird.exe");
    let facts = here();
    assert!(registered_program(&facts).eq_ignore_ascii_case(&other));
    assert!(facts.on_path.as_deref().is_some_and(|p| p.eq_ignore_ascii_case(&path_one)), "the PowerShell step puts {path_one} first on PATH: {:?}", facts.on_path);
    assert_eq!(facts.fixed.as_deref(), Some(ours().as_str()), "ragon's client is still placed");
    let client = choose_client("windows", &facts).unwrap().unwrap();
    assert!(matches!(&client, Client::Registered(p) if p.eq_ignore_ascii_case(&other)), "{client:?}");
    assert_eq!(wintun_repair("windows", &client), Ok(None), "another install's folder is never repaired");
    assert_eq!(state(&client, &facts), Ok(ServiceState::Stopped));
    let refused = service_steps("windows", &client, ServiceState::Stopped, false).unwrap_err();
    assert!(refused.contains("is not the client ragon installs"), "{refused}");
    for folder in ["other", "pathnb"] {
        assert!(two_bytes(&Path::new(STAGE).join(folder).join("wintun.dll")), "{folder}'s wintun.dll was touched");
    }
}

/// The PowerShell step set the other service's ImagePath through `sc.exe config` with a variable
/// (`%SystemRoot%\..\rfp\w7b\other\netbird.exe`, a REG_EXPAND_SZ): it expands to the same program.
#[test]
#[ignore = "W7-2b box proof: elevated Windows, step 5"]
fn w7b_5_an_expandable_image_path_resolves_to_its_program() {
    let other = format!(r"{STAGE}\other\netbird.exe");
    let facts = here();
    let program = registered_program(&facts);
    assert!(!program.contains('%') && same_file(&program, &other), "{program}");
    let client = choose_client("windows", &facts).unwrap().unwrap();
    assert!(matches!(&client, Client::Registered(_)), "{client:?}");
    assert_eq!(wintun_repair("windows", &client), Ok(None));
}

/// The other service's program was moved away and ragon's wintun broken again: the record cannot be
/// resolved, so the join refuses instead of taking ragon's placed client for the daemon, and ragon's
/// DLL is not repaired.
#[test]
#[ignore = "W7-2b box proof: elevated Windows, step 6"]
fn w7b_6_an_unresolved_service_record_repairs_nothing() {
    let facts = here();
    assert!(matches!(&facts.registered, Registered::Unresolved(why) if why.contains("is not there")), "{facts:?}");
    assert_eq!(facts.fixed.as_deref(), Some(ours().as_str()));
    let refused = choose_client("windows", &facts).unwrap_err();
    assert!(refused.contains("repairs and starts nothing"), "{refused}");
    assert!(two_bytes(&Path::new(&ours()).with_file_name("wintun.dll")), "ragon's DLL was touched");
}
