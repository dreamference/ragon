//! The guarded services of Windows (cases B4, C3 and C4, tracker #1253), with real files, locks and
//! programs on a test install. The service manager is a stand-in; the last test, which changes the machine,
//! has the real one.
#![cfg(windows)]

use ragon_update_rollback::machine::{Machine, Place, Service, Services};
use ragon_update_rollback::*;
use std::collections::BTreeMap;
use std::fs;
use std::io::{BufRead, BufReader};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

const NODE: &str = "ragon-node";
const WEB: &str = "RagonPublicWeb";
const OTHER: &str = "OtherService";

/// The service manager: names and command lines.
#[derive(Default)]
struct StandIn(Mutex<BTreeMap<String, Service>>);

impl StandIn {
    fn define(&self, name: &str, command: &str) {
        let service = Service {
            name: name.into(),
            command: command.into(),
            account: whoami(),
            alone: true,
        };
        self.0.lock().unwrap().insert(name.into(), service);
    }

    fn command(&self, name: &str) -> String {
        self.0.lock().unwrap()[name].command.clone()
    }

    fn commands(&self) -> BTreeMap<String, String> {
        let services = self.0.lock().unwrap();
        let commands = services.values();
        commands
            .map(|service| (service.name.clone(), service.command.clone()))
            .collect()
    }
}

impl Services for StandIn {
    fn all(&self) -> Result<Vec<Service>> {
        Ok(self.0.lock().unwrap().values().cloned().collect())
    }
    fn set(&self, name: &str, command: &str) -> Result<()> {
        self.0.lock().unwrap().get_mut(name).unwrap().command = command.into();
        Ok(())
    }
}

/// The account of these tests stands for the one of every service.
fn whoami() -> String {
    let done = Command::new(system("whoami.exe")).output().unwrap();
    String::from_utf8(done.stdout).unwrap().trim().into()
}

fn system(program: &str) -> PathBuf {
    let root = std::env::var_os("SystemRoot").unwrap();
    Path::new(&root).join("System32").join(program)
}

struct Node {
    root: tempfile::TempDir,
    folders: Folders,
    place: Place,
    manager: StandIn,
}

impl Node {
    /// A Windows node with two services of its own, and one of somebody else.
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let base = plain(root.path());
        for folder in ["state", "generations"] {
            fs::create_dir_all(base.join(folder)).unwrap();
        }
        let node = base.join("Program Files/Ragon");
        install(&node.join("current/bin"), "old");
        let client = base.join("client");
        fs::create_dir_all(&client).unwrap();
        fs::write(client.join("ragon-rescue.exe"), "rescue").unwrap();
        let installed = Installed {
            client: Some(client),
            node: Some(node),
            ..Installed::default()
        };
        let node = Self {
            folders: Folders {
                generations: base.join("generations"),
                state: base.join("state"),
            },
            place: Place::new(installed, None),
            manager: StandIn::default(),
            root,
        };
        let ragon = node.old("bin\\ragon.exe");
        let sidecars = node.old("bin\\sidecars");
        node.manager.define(
            NODE,
            &format!(r#""{ragon}" server run --service --state-dir "C:\a & b\\" --sidecars-dir "{sidecars}" "" -- c\"d"#),
        );
        node.manager
            .define(WEB, &format!(r#""{ragon}" web public"#));
        let near = node.old("bin").replace("current", "current-2");
        node.manager
            .define(OTHER, &format!(r#"C:\other.exe "{near}""#));
        // `prepare_rescue` closes the folders to all but administrators, which these tests are not.
        fs::write(node.folders.rescue(), "rescue").unwrap();
        fs::write(
            node.layout().state.join("place.json"),
            serde_json::to_vec(&node.place).unwrap(),
        )
        .unwrap();
        node
    }

    fn base(&self) -> PathBuf {
        plain(self.root.path())
    }

    fn old(&self, file: &str) -> String {
        let current = self.base().join("Program Files\\Ragon\\current");
        current.join(file).to_str().unwrap().replace('/', "\\")
    }

    fn new_path(&self, file: &str) -> String {
        let node = self.layout().generation("0.9.13").join("node");
        node.join(file).to_str().unwrap().into()
    }

    fn layout(&self) -> Layout {
        Layout {
            reserve_bytes: 0,
            ..Layout::windows(&self.folders, &self.place.installed)
        }
    }

    fn machine(&self) -> Machine<'_> {
        Machine {
            trusted: |_| Ok(()),
            services: &self.manager,
            tool: schtasks,
            ..Machine::new(&self.folders, &self.place)
        }
    }

    fn record(&self, state: State) {
        let layout = self.layout();
        install(&layout.generation("0.9.13").join("node/bin"), "new");
        write_record(&layout, state);
    }

    /// What the service manager runs now, with the fixture in the place of `ragon-rescue`.
    fn command(&self, name: &str) -> Command {
        started_by(
            &self.manager.command(name),
            &self.folders.rescue(),
            &self.base(),
        )
    }

    fn start(&self, name: &str) -> (Option<i32>, String) {
        printed(&self.command(name).output().unwrap())
    }
}

/// As these tests write a path: without the prefix that Windows puts before a resolved one.
fn plain(path: &Path) -> PathBuf {
    let path = path.canonicalize().unwrap();
    let text = path.to_str().unwrap();
    text.strip_prefix(r"\\?\").unwrap_or(text).into()
}

fn install(folder: &Path, version: &str) {
    fs::create_dir_all(folder).unwrap();
    fs::copy(example("service_fixture"), folder.join("ragon.exe")).unwrap();
    fs::write(folder.join("version"), version).unwrap();
}

fn write_record(layout: &Layout, state: State) {
    let record = Record {
        format: FORMAT,
        state,
        installed: Generation {
            id: "0.9.13".into(),
            version: "0.9.13".into(),
            manifest: String::new(),
        },
        previous: None,
        activated: 0,
        since: None,
        operation: None,
        target: None,
        operation_id: String::new(),
        asked_by: "test".into(),
        was_healthy: true,
        returning: false,
        retries: 0,
        result: String::new(),
        leftovers: Vec::new(),
        boot: None,
        tried: None,
        prepared: false,
        watchdog: None,
    };
    atomic_write(&layout.record(), &serde_json::to_vec(&record).unwrap()).unwrap();
}

/// The line goes to the program as it is, as the service manager does it.
fn started_by(line: &str, rescue: &Path, base: &Path) -> Command {
    let guard = format!("\"{}\" ", rescue.display());
    let (program, rest) = match line.strip_prefix(&guard) {
        Some(rest) => (
            example("start_fixture"),
            format!("\"{}\" {rest}", base.display()),
        ),
        None => {
            let (program, rest) = line[1..].split_once('"').unwrap();
            (program.into(), rest.trim_start().into())
        }
    };
    let mut command = Command::new(program);
    command.raw_arg(rest).stdin(Stdio::null());
    command
}

/// What Windows answers for a boot job that is as it was made.
fn schtasks(args: &[&str]) -> Result<String> {
    static MADE: Mutex<Option<String>> = Mutex::new(None);
    let mut made = MADE.lock().unwrap();
    match args {
        ["/Create", "/F", "/TN", "Ragon-Rescue", "/XML", file] => {
            // Every test makes the same job but for its folder.
            let bytes = fs::read(file).unwrap();
            let units = bytes
                .chunks_exact(2)
                .map(|pair| u16::from_le_bytes([pair[0], pair[1]]));
            *made = Some(String::from_utf16(&units.collect::<Vec<_>>()).unwrap());
            Ok(String::new())
        }
        ["/Query", "/XML", "/TN", "Ragon-Rescue"] => made.clone().ok_or("no such task".into()),
        ["/Query", "/FO", "CSV", "/NH"] => Ok("\"\\Other\",\"N/A\",\"Ready\"\r\n".into()),
        _ => Err(format!("schtasks {args:?}")),
    }
}

fn example(name: &str) -> PathBuf {
    let tests = std::env::current_exe().unwrap();
    tests
        .ancestors()
        .map(|folder| folder.join("examples").join(name).with_extension("exe"))
        .find(|program| program.is_file())
        .expect("build the example first: cargo test runs it, cargo test --test does not")
}

fn printed(output: &Output) -> (Option<i32>, String) {
    let text = String::from_utf8_lossy(&output.stdout).trim().into();
    (output.status.code(), text)
}

/// The program that the service manager started, and the first line of the service.
fn running(mut command: Command) -> (Running, String) {
    let command = command.env("HOLD", "1").stdout(Stdio::piped());
    let mut service = Running(command.spawn().unwrap());
    let mut line = String::new();
    let out = service.0.stdout.as_mut().unwrap();
    BufReader::new(out).read_line(&mut line).unwrap();
    (service, line)
}

struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// The boot job is one for all tests of this file, so those that ask for it take turns.
fn alone() -> std::sync::MutexGuard<'static, ()> {
    static TURN: Mutex<()> = Mutex::new(());
    TURN.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[test]
fn every_service_starts_the_version_that_the_record_names() {
    let _turn = alone();
    let node = Node::new();
    let others = node.manager.command(OTHER);
    node.record(State::Adopting);
    node.machine().guard_starts(true).unwrap();
    node.machine().guards().unwrap();
    assert_eq!(node.manager.command(OTHER), others);
    // The set-up is not finished: the old paths, with their own arguments.
    let line = |version: &str, sidecars: &str| {
        format!(
            r#"{version} server|run|--service|--state-dir|C:\a & b\|--sidecars-dir|{sidecars}||--|c"d"#
        )
    };
    let old = line("old", &node.old("bin\\sidecars"));
    // `--service` comes first only for the real service manager.
    assert_eq!(node.start(NODE), (Some(0), old.clone()));

    node.record(State::Stable);
    node.machine().guards().unwrap();
    let new = line("new", &node.new_path("bin\\sidecars"));
    assert_eq!(node.start(NODE), (Some(0), new));
    assert_eq!(node.start(WEB), (Some(0), "new web|public".into()));

    // Repair, and no record at all: nothing starts, and one line says so.
    node.record(State::Repair);
    let (code, why) = node.start(NODE);
    assert!(
        code == Some(1) && why.contains("needs repair") && why.lines().count() == 1,
        "{why}"
    );
    fs::remove_file(node.layout().record()).unwrap();
    let (code, why) = node.start(NODE);
    assert!(
        code == Some(1) && why.contains("record is missing"),
        "{why}"
    );

    // The undo. A start that is under way still has the guard, and that starts the old program again.
    let mut under_way = node.command(NODE);
    node.record(State::Leaving);
    node.machine().guard_starts(false).unwrap();
    fs::remove_file(node.layout().record()).unwrap();
    assert_eq!(
        printed(&under_way.output().unwrap()),
        (Some(0), old.clone())
    );
    assert_eq!(node.start(NODE), (Some(0), old));
}

/// `C:\Ragon\bin` is a link to the programs of the node, and it is on the `PATH` of the machine.
#[test]
fn the_folder_on_the_path_and_every_spelling_of_an_old_path_move_too() {
    let _turn = alone();
    let node = Node::new();
    let link = node.base().join("link");
    let made = Command::new(system("cmd.exe"))
        .args(["/c", "mklink", "/J"])
        .args([&link, Path::new(&node.old("bin"))])
        .output()
        .unwrap();
    assert!(made.status.success(), "{made:?}");
    let through = link.join("ragon.exe");
    let shouted = node.old("bin\\ragon.exe").to_uppercase();
    node.manager
        .define(NODE, &format!("\"{}\" one", through.display()));
    node.manager.define(WEB, &format!("\"{shouted}\" two"));
    node.record(State::Stable);
    node.machine().guard_starts(true).unwrap();
    node.machine().guards().unwrap();
    assert_eq!(node.start(NODE), (Some(0), "new one".into()));
    assert_eq!(node.start(WEB), (Some(0), "new two".into()));

    let mut command = node.command(NODE);
    let search = format!("C:\\other;{};C:\\last", link.display());
    let out = command.env("SHOW_PATH", "1").env("PATH", search).output();
    let moved = format!("new one\nC:\\other;{};C:\\last", node.new_path("bin"));
    assert_eq!(
        printed(&out.unwrap()).1.to_lowercase(),
        moved.to_lowercase()
    );
}

#[test]
fn the_undo_puts_back_exactly_what_was_there() {
    let _turn = alone();
    let node = Node::new();
    let before = node.manager.commands();
    node.record(State::Adopting);
    for _ in 0..2 {
        node.machine().guard_starts(true).unwrap();
        node.machine().guards().unwrap();
        assert_ne!(node.manager.commands(), before);
    }
    for _ in 0..2 {
        node.machine().guard_starts(false).unwrap();
        assert_eq!(node.manager.commands(), before);
    }
    // One that was uninstalled meanwhile does not come back, and another program's stays as it is.
    node.machine().guard_starts(true).unwrap();
    node.manager.0.lock().unwrap().remove(WEB);
    node.manager.define(NODE, r"C:\other.exe");
    let now = node.manager.commands();
    node.machine().guard_starts(false).unwrap();
    assert_eq!(node.manager.commands(), now);
}

#[test]
fn a_service_holds_its_lock_while_it_runs() {
    let _turn = alone();
    let node = Node::new();
    node.record(State::Stable);
    node.machine().guard_starts(true).unwrap();
    let (service, line) = running(node.command(NODE));
    assert!(line.starts_with("new server"), "{line}");
    let (code, why) = node.start(NODE);
    assert!(code == Some(1) && why.contains("runs already"), "{why}");
    assert_eq!(
        node.start(WEB).0,
        Some(0),
        "another service has another lock"
    );
    // The next start may come a moment before the old service has ended.
    std::thread::scope(|scope| {
        let next = scope.spawn(|| node.start(NODE));
        std::thread::sleep(Duration::from_secs(1));
        drop(service);
        assert_eq!(next.join().unwrap().0, Some(0));
    });
}

/// `ragon-rescue` stays as the parent of the service. When it is killed, the service ends too, and nobody
/// gets the lock before that.
#[test]
fn a_service_never_outlives_the_program_that_holds_its_lock() {
    let _turn = alone();
    let node = Node::new();
    node.record(State::Stable);
    node.machine().guard_starts(true).unwrap();
    for _ in 0..5 {
        let (mut parent, _) = running(node.command(NODE));
        let service = child_of(parent.0.id());
        parent.0.kill().unwrap();
        // Returns when it has the lock.
        assert_eq!(node.start(NODE).0, Some(0));
        assert!(!runs(service), "the service {service} still runs");
    }
}

fn powershell(script: &str) -> String {
    let program = system(r"WindowsPowerShell\v1.0\powershell.exe");
    let args = ["-NoProfile", "-NonInteractive", "-Command", script];
    let done = Command::new(program).args(args).output().unwrap();
    assert!(done.status.success(), "{script}: {done:?}");
    String::from_utf8_lossy(&done.stdout).trim().into()
}

fn child_of(parent: u32) -> u32 {
    let script = format!(
        "(Get-CimInstance Win32_Process -Filter \"ParentProcessId={parent} AND Name='ragon.exe'\").ProcessId"
    );
    powershell(&script).parse().unwrap()
}

fn runs(process: u32) -> bool {
    use windows_sys::Win32::Foundation::{CloseHandle, WAIT_TIMEOUT};
    use windows_sys::Win32::System::Threading::{
        OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject,
    };
    // SAFETY: the handle is closed once.
    unsafe {
        let handle = OpenProcess(PROCESS_SYNCHRONIZE, 0, process);
        if handle == 0 {
            return false;
        }
        let runs = WaitForSingleObject(handle, 0) == WAIT_TIMEOUT;
        CloseHandle(handle);
        runs
    }
}

/// Whoever can open the lock can keep the service from starting.
#[test]
fn only_the_account_of_the_service_can_open_its_lock() {
    let _turn = alone();
    let node = Node::new();
    node.record(State::Adopting);
    node.machine().guard_starts(true).unwrap();
    let lock = node
        .layout()
        .state
        .join("services")
        .join(format!("{NODE}.lock"));
    let who = powershell(&format!(
        "((Get-Acl -LiteralPath '{}').Access | ForEach-Object {{ $_.IdentityReference.Translate([Security.Principal.SecurityIdentifier]).Value }}) -join ' '",
        lock.display()
    ));
    let own = powershell("[Security.Principal.WindowsIdentity]::GetCurrent().User.Value");
    assert_eq!(who, format!("S-1-5-18 S-1-5-32-544 {own}"));
}

#[test]
fn a_missing_changed_or_broken_entry_is_found() {
    let _turn = alone();
    let node = Node::new();
    node.record(State::Stable);
    let open = node.machine().guards().unwrap_err();
    assert!(open.contains("without asking the update record"), "{open}");
    node.machine().guard_starts(true).unwrap();
    node.machine().guards().unwrap();
    let guarded = node.manager.command(NODE);
    let broken = |change: &dyn Fn()| {
        change();
        let why = node.machine().guards().unwrap_err();
        node.manager.define(NODE, &guarded);
        node.machine().guards().unwrap();
        why
    };
    let why = broken(&|| drop(node.manager.0.lock().unwrap().remove(NODE)));
    assert!(why.contains("changed or removed"), "{why}");
    let changed = guarded.replace(" server ", " other ");
    let why = broken(&|| node.manager.define(NODE, &changed));
    assert!(why.contains("changed or removed"), "{why}");
    let own = format!("\"{}\" server", node.old("bin\\ragon.exe"));
    let why = broken(&|| node.manager.define(NODE, &own));
    assert!(why.contains("without asking the update record"), "{why}");
    fs::remove_file(node.new_path("bin\\ragon.exe")).unwrap();
    let why = node.machine().guards().unwrap_err();
    assert!(why.contains("cannot start"), "{why}");
}

#[test]
fn a_service_that_no_guard_can_move_stops_the_set_up_before_it_changes_one() {
    let _turn = alone();
    let node = Node::new();
    node.record(State::Adopting);
    let ragon = node.old("bin\\ragon.exe");
    let own = node.manager.command(WEB);
    for line in [
        format!("cmd.exe /c \"{ragon}\" server"),
        format!("\"{ragon}\" --bin={ragon}"),
        // Without quotes Windows guesses where the name of the program ends.
        format!("{ragon} server"),
        format!("\"{ragon}"),
    ] {
        node.manager.define(WEB, &line);
        let before = node.manager.commands();
        let why = node.machine().guard_starts(true).unwrap_err();
        assert!(
            why.contains(WEB) && why.contains("cannot be guarded"),
            "{line}: {why}"
        );
        assert_eq!(node.manager.commands(), before);
    }
    // A program that several services share would hold the lock of one for all.
    node.manager.define(WEB, &own);
    node.manager.0.lock().unwrap().get_mut(WEB).unwrap().alone = false;
    let why = node.machine().guard_starts(true).unwrap_err();
    assert!(why.contains("shares its program"), "{why}");
}

/// The real service manager, registry, event log, boot job and folders. It needs an administrator and a
/// machine without Ragon, so it runs only on request: windows.yml has it in its job `supervisor-drills`.
#[test]
#[ignore = "makes a service and a boot job: needs an administrator on a machine kept for tests"]
fn the_real_service_manager_runs_the_version_that_the_record_names() {
    let folders = Folders::here().unwrap();
    assert!(!folders.state.exists(), "update rollback is set up here");
    let base = std::env::var_os("ProgramData").map(PathBuf::from).unwrap();
    let base = base.join(format!("ragon-guard-drill-{}", std::process::id()));
    let name = format!("ragon-guard-drill-{}", std::process::id());
    let _gone = Gone(&folders, &base, &name);
    let node = base.join("Ragon node");
    let current = node.join("current").join("bin");
    install(&current, "old");
    let client = base.join("client");
    fs::create_dir_all(&client).unwrap();
    fs::copy(
        env!("CARGO_BIN_EXE_ragon-rescue"),
        client.join("ragon-rescue.exe"),
    )
    .unwrap();
    let out = base.join("out put");
    fs::create_dir_all(&out).unwrap();
    let account = format!("NT SERVICE\\{name}");
    let line = format!(
        "\"{}\" --service \"{}\"",
        current.join("ragon.exe").display(),
        out.display()
    );
    // The arguments of `sc.exe` hold quotes, so PowerShell makes the service.
    powershell(&format!(
        "New-Service -Name '{name}' -BinaryPathName '{line}' -StartupType Manual | Out-Null"
    ));
    sc(&["config", &name, "obj=", &account]);
    sc(&[
        "failure",
        &name,
        "reset=",
        "86400",
        "actions=",
        "restart/1000/restart/1000/restart/1000",
    ]);
    let icacls = Command::new(system("icacls.exe"))
        .arg(&base)
        .args(["/grant", &format!("{account}:(OI)(CI)M")])
        .output();
    assert!(icacls.unwrap().status.success());

    let key = format!(r"HKLM\SYSTEM\CurrentControlSet\Services\{name}");
    let stored = || {
        let args = ["query", &key];
        let done = Command::new(system("reg.exe")).args(args).output().unwrap();
        printed(&done).1
    };
    let before = stored();
    assert!(before.contains(&line), "{before}");
    let installed = Installed {
        client: Some(client),
        node: Some(node),
        ..Installed::default()
    };
    let place = Place::new(installed, None);
    let layout = Layout {
        reserve_bytes: 0,
        ..place.layout(&folders)
    };
    let machine = || Machine::new(&folders, &place);
    let started = out.join("started");
    let start = |version: &str| {
        let _ = fs::remove_file(&started);
        sc(&["start", &name]);
        wait_for(|| fs::read_to_string(&started).is_ok_and(|line| line.starts_with(version)));
        wait_for(|| state(&name).0 == 4);
    };
    let stop = || {
        sc(&["stop", &name]);
        wait_for(|| state(&name).0 == 1);
    };

    for folder in [&folders.state, &folders.generations] {
        fs::create_dir_all(folder).unwrap();
    }
    machine().prepare_rescue(&layout).unwrap();
    write_record(&layout, State::Adopting);
    machine().guard_starts(true).unwrap();
    machine().guards().unwrap();
    assert_ne!(stored(), before);
    start("old ");
    stop();

    // The stop is answered a moment before the service has ended: the next start waits for that.
    install(&layout.generation("0.9.13").join("node/bin"), "new");
    write_record(&layout, State::Stable);
    machine().guards().unwrap();
    for _ in 0..3 {
        start("new ");
        stop();
    }

    // The service manager watches the service itself and starts it again, whichever of the two dies.
    start("new ");
    for parent in [false, true] {
        let service = state(&name).1;
        let of = format!(
            "(Get-CimInstance Win32_Process -Filter 'ProcessId={service}').ParentProcessId"
        );
        let killed = if parent {
            powershell(&of)
        } else {
            service.to_string()
        };
        let _ = fs::remove_file(&started);
        powershell(&format!("Stop-Process -Force -Id {killed}"));
        wait_for(|| state(&name).0 == 4 && state(&name).1 != service && started.exists());
        assert!(!runs(service));
    }
    stop();

    // Nothing starts, the service manager is told at once, and one line in the event log says why.
    write_record(&layout, State::Repair);
    let _ = fs::remove_file(&started);
    let asked = Instant::now();
    let refused = Command::new(system("sc.exe"))
        .args(["start", &name])
        .output()
        .unwrap();
    println!(
        "a refused start answers after {:?}: {}",
        asked.elapsed(),
        printed(&refused).1
    );
    wait_for(|| state(&name).0 == 1);
    assert!(!started.exists());
    let why = powershell(&format!(
        "(Get-EventLog -LogName Application -Source Ragon -Newest 5).ReplacementStrings | Where-Object {{ $_ -match '{name}' }}"
    ));
    assert!(
        why.contains("was not started") && why.contains("needs repair"),
        "{why}"
    );

    // The undo: exactly what was there, by the registry's own tool.
    write_record(&layout, State::Leaving);
    machine().guard_starts(false).unwrap();
    assert_eq!(stored(), before);
    fs::remove_file(layout.record()).unwrap();
    start("old ");
    stop();
}

struct Gone<'a>(&'a Folders, &'a Path, &'a str);

impl Drop for Gone<'_> {
    fn drop(&mut self) {
        if std::thread::panicking() {
            let log = "Get-EventLog -LogName Application -Source Ragon -Newest 5 -ErrorAction SilentlyContinue";
            println!(
                "{}",
                powershell(&format!("({log}).ReplacementStrings; exit 0"))
            );
        }
        for args in [["stop", self.2], ["delete", self.2]] {
            let _ = Command::new(system("sc.exe")).args(args).output();
        }
        let _ = Command::new(system("schtasks.exe"))
            .args(["/Delete", "/F", "/TN", "Ragon-Rescue"])
            .output();
        std::thread::sleep(Duration::from_secs(2));
        for folder in [self.1, &self.0.state, &self.0.generations] {
            let _ = fs::remove_dir_all(folder);
        }
    }
}

fn sc(args: &[&str]) -> String {
    let done = Command::new(system("sc.exe")).args(args).output().unwrap();
    assert!(done.status.success(), "sc {args:?}: {}", printed(&done).1);
    printed(&done).1
}

/// The state of a service, 1 stopped and 4 running, and its process.
fn state(name: &str) -> (u32, u32) {
    let text = sc(&["queryex", name]);
    let value = |field: &str| {
        let line = text
            .lines()
            .find(|line| line.trim().starts_with(field))
            .unwrap();
        let value = line.split_once(':').unwrap().1.split_whitespace().next();
        value.unwrap().parse().unwrap()
    };
    (value("STATE"), value("PID"))
}

fn wait_for(done: impl Fn() -> bool) {
    let until = Instant::now() + Duration::from_secs(40);
    while !done() {
        assert!(
            Instant::now() < until,
            "it did not happen within 40 seconds"
        );
        std::thread::sleep(Duration::from_millis(200));
    }
}
