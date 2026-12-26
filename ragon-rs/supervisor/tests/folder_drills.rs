//! What `server install` and `server sidecar prepare` do to the folders of a Windows node, with the
//! real program, services, access lists and accounts: a first and a repeated install, kept data, an
//! update by another administrator, folders of the user's choice, and refused installs. Ignored, as
//! they make services and accounts: run on a machine that is thrown away. They print rights by role,
//! never a name.
#![cfg(windows)]

use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{Duration, Instant};

const SYSTEM: &str = "S-1-5-18";
const ADMINISTRATORS: &str = "S-1-5-32-544";
const USERS: &str = "S-1-5-32-545";
const READ: u32 = 0x0012_00A9;
const MODIFY: u32 = 0x0013_01BF;

fn said(out: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

/// PowerShell, with what it needs in the environment, so that nothing is quoted twice or printed.
fn powershell(script: &str, with: &[(&str, &str)]) -> String {
    let out = Command::new("powershell.exe")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            &format!("$ErrorActionPreference = 'Stop'; {script}"),
        ])
        .envs(with.iter().copied())
        .output()
        .unwrap();
    assert!(out.status.success(), "{script}: {}", said(&out));
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn icacls(place: &Path, args: &[&str]) {
    let out = Command::new("icacls")
        .arg(place)
        .args(args)
        .output()
        .unwrap();
    assert!(out.status.success(), "icacls {args:?}: {}", said(&out));
}

fn wide(text: impl AsRef<std::ffi::OsStr>) -> Vec<u16> {
    text.as_ref().encode_wide().chain(Some(0)).collect()
}

/// Sets the access list of one file or folder and of nothing below it, exactly as spelled.
fn set_list(place: &Path, sddl: &str) {
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Authorization::{
        ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
    };
    use windows_sys::Win32::Security::{DACL_SECURITY_INFORMATION, SetFileSecurityW};
    let mut sd = std::ptr::null_mut();
    // SAFETY: NUL-terminated strings; the descriptor is freed after its one use.
    unsafe {
        assert_ne!(
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                wide(sddl).as_ptr(),
                SDDL_REVISION_1,
                &mut sd,
                std::ptr::null_mut()
            ),
            0
        );
        let set = SetFileSecurityW(wide(place).as_ptr(), DACL_SECURITY_INFORMATION, sd);
        LocalFree(sd as _);
        assert_ne!(set, 0, "{sddl}: {}", std::io::Error::last_os_error());
    }
}

/// An account made for one drill.
struct Person {
    name: String,
    password: String,
    sid: String,
}

impl Person {
    fn new(kind: &str, administrator: bool) -> Self {
        let name = format!("rg-{kind}-{}", std::process::id());
        let password = powershell("'aA1!' + [guid]::NewGuid().ToString('N')", &[]);
        let group = if administrator { ADMINISTRATORS } else { USERS };
        let sid = powershell(
            "$p = ConvertTo-SecureString $env:DRILL_WORD -AsPlainText -Force; \
             $u = New-LocalUser -Name $env:DRILL_USER -Password $p; \
             Add-LocalGroupMember -SID $env:DRILL_GROUP -Member $u; $u.SID.Value",
            &[
                ("DRILL_WORD", &password),
                ("DRILL_USER", &name),
                ("DRILL_GROUP", group),
            ],
        );
        Self {
            name,
            password,
            sid,
        }
    }

    /// Does `what` with this account's rights.
    fn does<T>(&self, what: impl FnOnce() -> T) -> T {
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::Security::{
            ImpersonateLoggedOnUser, LOGON32_LOGON_NETWORK, LOGON32_PROVIDER_DEFAULT, LogonUserW,
            RevertToSelf,
        };
        let mut token = 0;
        // SAFETY: NUL-terminated strings; the token is closed, and the thread is itself again.
        unsafe {
            let known = LogonUserW(
                wide(&self.name).as_ptr(),
                wide(".").as_ptr(),
                wide(&self.password).as_ptr(),
                LOGON32_LOGON_NETWORK,
                LOGON32_PROVIDER_DEFAULT,
                &mut token,
            );
            assert_ne!(known, 0, "logon: {}", std::io::Error::last_os_error());
            assert_ne!(ImpersonateLoggedOnUser(token), 0);
            let done = what();
            assert_ne!(RevertToSelf(), 0);
            CloseHandle(token);
            done
        }
    }

    fn reads(&self, place: &Path) -> bool {
        let folder = place.is_dir();
        self.does(|| {
            if folder {
                std::fs::read_dir(place).is_ok()
            } else {
                std::fs::read(place).is_ok()
            }
        })
    }

    fn changes(&self, place: &Path) -> bool {
        let folder = place.is_dir();
        self.does(|| {
            if !folder {
                return std::fs::OpenOptions::new().append(true).open(place).is_ok();
            }
            let probe = place.join("probe");
            std::fs::create_dir(&probe)
                .map(|()| std::fs::remove_dir(&probe))
                .is_ok()
        })
    }
}

impl Drop for Person {
    fn drop(&mut self) {
        let _ = Command::new("net")
            .args(["user", &self.name, "/delete"])
            .output();
    }
}

struct Listed {
    owner: String,
    /// The account, its rights, and whether it is let in.
    entries: Vec<(String, u32, bool)>,
}

impl Listed {
    fn of(place: &Path) -> Self {
        let text = powershell(
            "$a = Get-Acl -LiteralPath $env:DRILL_PLACE; $s = [Security.Principal.SecurityIdentifier]; $a.GetOwner($s).Value; \
             foreach ($r in $a.GetAccessRules($true, $true, $s)) { \"$($r.IdentityReference.Value) $([int]$r.FileSystemRights) $($r.AccessControlType)\" }",
            &[("DRILL_PLACE", &place.display().to_string())],
        );
        let mut lines = text.lines().map(str::trim);
        let owner = lines.next().unwrap().to_string();
        let entries = lines
            .map(|line| {
                let words: Vec<&str> = line.split(' ').collect();
                (
                    words[0].to_string(),
                    words[1].parse::<i32>().unwrap() as u32,
                    words[2] == "Allow",
                )
            })
            .collect();
        Self { owner, entries }
    }

    fn of_account(&self, sid: &str) -> u32 {
        self.entries
            .iter()
            .filter(|(who, _, allowed)| who == sid && *allowed)
            .fold(0, |all, (_, mask, _)| all | mask)
    }
}

/// A node of its own below `ProgramData`, with its program, its sidecars' descriptors and its folders.
struct Node {
    base: PathBuf,
    name: String,
    state: PathBuf,
    jobs: Option<PathBuf>,
}

impl Node {
    /// `ProgramData` is a folder of the drill's own, so that the node's folder in it is the usual one.
    fn new(kind: &str) -> Self {
        let base = PathBuf::from(std::env::var_os("ProgramData").unwrap())
            .join(format!("ragon-folders-{kind}-{}", std::process::id()));
        for folder in ["bin", "sidecars", "data"] {
            std::fs::create_dir_all(base.join(folder)).unwrap();
        }
        std::fs::copy(
            env!("CARGO_BIN_EXE_ragon-supervisor"),
            base.join(r"bin\ragon-supervisor.exe"),
        )
        .unwrap();
        std::fs::copy(
            env!("CARGO_BIN_EXE_ragon-standin-engine"),
            base.join(r"bin\ragon-standin-engine.exe"),
        )
        .unwrap();
        std::fs::write(
            base.join(r"sidecars\policy.json"),
            include_str!("../sidecars/policy.json"),
        )
        .unwrap();
        std::fs::write(
            base.join(r"sidecars\standin.json"),
            r#"{"schema": 1, "id": "standin", "program": "standin.exe"}"#,
        )
        .unwrap();
        let state = base.join(r"data\Ragon\node");
        Self {
            name: format!("ragon-folders-{kind}-{}", std::process::id()),
            base,
            state,
            jobs: None,
        }
    }

    fn root(&self) -> &Path {
        self.state.parent().unwrap()
    }

    fn service(&self) -> String {
        ragon_supervisor::model_inbox::service_sid(&self.name)
    }

    fn words(&self, what: &[&str]) -> Vec<String> {
        let mut words: Vec<String> = ["server"]
            .iter()
            .chain(what)
            .map(|w| w.to_string())
            .collect();
        words.extend([
            "--name".into(),
            self.name.clone(),
            "--state-dir".into(),
            self.state.display().to_string(),
        ]);
        if what != ["uninstall"] {
            if what[0] != "sidecar" {
                words.extend(["--port".into(), "18473".into()]);
            }
            if ["sidecar", "install"].contains(&what[0]) {
                words.extend([
                    "--sidecars-dir".into(),
                    self.base.join("sidecars").display().to_string(),
                ]);
            }
        }
        if what == ["install"] {
            if let Some(jobs) = &self.jobs {
                words.extend(["--jobs-dir".into(), jobs.display().to_string()]);
            }
            let engine = self
                .base
                .join(r"bin\ragon-standin-engine.exe")
                .display()
                .to_string();
            words.extend(["--".into(), engine, "--port".into(), "18473".into()]);
        }
        words
    }

    fn run(&self, what: &[&str]) -> Output {
        Command::new(self.base.join(r"bin\ragon-supervisor.exe"))
            .args(self.words(what))
            .env("ProgramData", self.base.join("data"))
            .output()
            .unwrap()
    }

    fn ok(&self, what: &[&str]) -> String {
        let out = self.run(what);
        assert!(out.status.success(), "{what:?}: {}", said(&out));
        said(&out)
    }

    /// The same by another administrator, elevated: a scheduled task with that account's full rights.
    fn run_as(&self, person: &Person, what: &[&str]) -> (bool, String) {
        let (script, out, end) = (
            self.base.join("as.cmd"),
            self.base.join("as.out"),
            self.base.join("as.end"),
        );
        for old in [&out, &end] {
            let _ = std::fs::remove_file(old);
        }
        let words: Vec<String> = self
            .words(what)
            .iter()
            .map(|w| ragon_supervisor::cli::quote_windows_arg(w))
            .collect();
        let text = format!(
            "@echo off\r\nset \"ProgramData={}\"\r\n\"{}\" {} > \"{}\" 2>&1\r\n(echo %errorlevel%)> \"{}\"\r\n",
            self.base.join("data").display(),
            self.base.join(r"bin\ragon-supervisor.exe").display(),
            words.join(" "),
            out.display(),
            end.display()
        );
        std::fs::write(&script, text).unwrap();
        powershell(
            "$a = New-ScheduledTaskAction -Execute 'cmd.exe' -Argument ('/d /c \"' + $env:DRILL_FILE + '\"'); \
             Register-ScheduledTask -TaskName $env:DRILL_TASK -Action $a -User ($env:COMPUTERNAME + '\\' + $env:DRILL_USER) -Password $env:DRILL_WORD -RunLevel Highest | Out-Null; \
             Start-ScheduledTask -TaskName $env:DRILL_TASK",
            &[
                ("DRILL_FILE", &script.display().to_string()),
                ("DRILL_TASK", &self.name),
                ("DRILL_USER", &person.name),
                ("DRILL_WORD", &person.password),
            ],
        );
        let since = Instant::now();
        let code = loop {
            match std::fs::read_to_string(&end) {
                Ok(code) if !code.trim().is_empty() => break code.trim().to_string(),
                _ => assert!(
                    since.elapsed() < Duration::from_secs(120),
                    "the other administrator's run did not end: {}",
                    std::fs::read_to_string(&out).unwrap_or_default()
                ),
            }
            std::thread::sleep(Duration::from_millis(200));
        };
        powershell(
            "Unregister-ScheduledTask -TaskName $env:DRILL_TASK -Confirm:$false",
            &[("DRILL_TASK", &self.name)],
        );
        (code == "0", std::fs::read_to_string(&out).unwrap())
    }

    /// Prints whose `place` is and who may do what there, by role.
    fn show(&self, when: &str, place: &Path) -> Listed {
        let listed = Listed::of(place);
        let service = self.service();
        let jobs = ragon_supervisor::model_inbox::service_sid(&format!("{}-jobs", self.name));
        let role = |sid: &str| match sid {
            SYSTEM => "SYSTEM",
            ADMINISTRATORS => "Administrators",
            USERS => "Users",
            "S-1-3-0" => "whoever makes it",
            _ if sid == service => "the service",
            _ if sid == jobs => "the job service",
            _ => "another account",
        };
        let rights: Vec<String> = listed
            .entries
            .iter()
            .map(|(who, mask, allowed)| {
                format!(
                    "{} {}{mask:#x}",
                    role(who),
                    if *allowed { "" } else { "not " }
                )
            })
            .collect();
        let place = place.strip_prefix(&self.base).unwrap().display();
        println!(
            "rights {when}: {place}: of {}; {}",
            role(&listed.owner),
            rights.join(", ")
        );
        listed
    }

    /// Nothing that runs is left: neither service, nor the counters' group entry, nor a firewall rule.
    fn nothing_is_left(&self) {
        for service in [self.name.clone(), format!("{}-jobs", self.name)] {
            let query = Command::new("sc.exe")
                .args(["query", &service])
                .output()
                .unwrap();
            assert_eq!(
                query.status.code(),
                Some(1060),
                "a service is left of a refused install"
            );
        }
        let left = powershell(
            "$n = @(Get-LocalGroupMember -SID 'S-1-5-32-558' | Where-Object { $_.SID.Value -eq $env:DRILL_SID }).Count; \
             $r = @(Get-NetFirewallRule -Name \"Ragon-Node-$env:DRILL_NAME-*\" -ErrorAction SilentlyContinue).Count; \"$n $r\"",
            &[("DRILL_SID", &self.service()), ("DRILL_NAME", &self.name)],
        );
        assert_eq!(
            left, "0 0",
            "group entries and firewall rules of a refused install"
        );
    }

    fn refused(&self, by: &[&str]) {
        let out = self.run(&["install"]);
        let text = said(&out);
        assert!(
            !out.status.success() && by.iter().all(|word| text.contains(word)),
            "{text}"
        );
        self.nothing_is_left();
    }
}

impl Drop for Node {
    fn drop(&mut self) {
        let _ = self.run(&["uninstall"]);
        let _ = Command::new("schtasks")
            .args(["/delete", "/f", "/tn", &self.name])
            .output();
        let _ = std::fs::remove_dir_all(&self.base);
    }
}

#[test]
#[ignore = "makes services and accounts: for a machine that is thrown away"]
fn a_first_and_a_repeated_install_close_the_nodes_folders_and_the_node_runs() {
    let node = Node::new("first");
    let user = Person::new("reads", false);
    let (web, sidecar) = (node.root().join("web"), node.root().join("standin"));
    let mut before = Vec::new();
    for when in ["after the first install", "after a repeated install"] {
        node.ok(&["install"]);
        let root = node.show(when, node.root());
        assert_eq!(
            (
                root.owner.as_str(),
                root.of_account(USERS),
                root.of_account(&node.service())
            ),
            (ADMINISTRATORS, READ, MODIFY)
        );
        assert!(user.reads(node.root()) && !user.changes(node.root()));
        for place in [&node.state, &web, &sidecar] {
            let listed = node.show(when, place);
            assert_eq!(listed.owner, ADMINISTRATORS);
            assert_eq!(listed.of_account(USERS), 0);
            assert_eq!(listed.of_account(&node.service()), MODIFY);
            assert!(
                !user.reads(place) && !user.changes(place),
                "{}",
                place.display()
            );
        }
        // What is new in them takes its entries from them, and has none of its own.
        for place in [node.root(), &node.state] {
            let new = place.join("new");
            std::fs::create_dir(&new).unwrap();
            let own = powershell(
                "@((Get-Acl -LiteralPath $env:DRILL_PLACE).Access | Where-Object { -not $_.IsInherited }).Count",
                &[("DRILL_PLACE", &new.display().to_string())],
            );
            assert_eq!(own, "0", "{when}: {}", new.display());
            std::fs::remove_dir(&new).unwrap();
        }
        let now = [node.root(), &web, &sidecar].map(|place| {
            let mut entries = Listed::of(place).entries;
            entries.sort();
            entries
        });
        before.push(now);
        node.ok(&["start"]);
        node.ok(&["status"]);
        node.ok(&["stop"]);
        node.ok(&["uninstall"]);
        std::fs::write(web.join("kept.toml"), "kept").unwrap();
    }
    assert_eq!(
        before[0], before[1],
        "the second install changed the rights"
    );
    node.ok(&["install"]);
    assert_eq!(
        std::fs::read_to_string(web.join("kept.toml")).unwrap(),
        "kept"
    );
    assert!(!user.reads(&web.join("kept.toml")));
}

#[test]
#[ignore = "makes services and accounts: for a machine that is thrown away"]
fn an_install_over_kept_data_lets_nobody_read_or_change_more_than_before() {
    let mut node = Node::new("kept");
    let user = Person::new("reads", false);
    // As an older version left it: a folder that took over what `ProgramData` passes on.
    let models = node.root().join("models");
    let jobs = node.base.join("store");
    for folder in [&models, &jobs] {
        std::fs::create_dir_all(folder).unwrap();
    }
    node.jobs = Some(jobs.clone());
    let mut places = vec![
        node.root().to_path_buf(),
        models.clone(),
        jobs.clone(),
        node.root().join("node-id"),
    ];
    std::fs::write(&places[3], "node-1a2b3c4d").unwrap();
    for folder in [&models, &jobs] {
        for (name, list) in [
            ("open", ""),
            ("shut", "D:(A;;FA;;;SY)(A;;FA;;;BA)"),
            ("cut-off", "D:P(A;;FA;;;SY)(A;;FA;;;BA)"),
        ] {
            let place = folder.join(name);
            std::fs::write(&place, name).unwrap();
            if !list.is_empty() {
                set_list(&place, list);
            }
            places.push(place);
        }
    }
    let can = |user: &Person| -> Vec<(bool, bool)> {
        places
            .iter()
            .map(|p| (user.reads(p), user.changes(p)))
            .collect()
    };
    let before = can(&user);
    assert_eq!(before[0], (true, true), "users add folders before");
    assert_eq!([before[5], before[6]], [(false, false); 2]);
    // A file of somebody who is no administrator stays theirs, and the install says so.
    icacls(&places[4], &["/setowner", &format!("*{}", user.sid)]);
    let text = node.ok(&["install"]);
    assert!(
        text.contains(&format!(
            "{}: it belongs to {}",
            places[4].display(),
            user.sid
        )),
        "{text}"
    );
    assert_eq!(text.matches(": it belongs to ").count(), 1, "{text}");
    let after = can(&user);
    for ((place, before), after) in places.iter().zip(&before).zip(&after) {
        node.show("over kept data", place);
        assert!(
            (before.0 || !after.0) && (before.1 || !after.1),
            "{}: {before:?} -> {after:?}",
            place.display()
        );
    }
    assert_eq!(
        [after[0], after[1], after[3], after[4]],
        [(true, false); 4],
        "what users read they still read, and change nothing"
    );
    node.ok(&["uninstall"]);

    // Users could add to the folder and not read it: afterwards they can do neither.
    std::fs::remove_dir_all(node.root()).unwrap();
    std::fs::create_dir(node.root()).unwrap();
    set_list(
        node.root(),
        "D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;CI;0x116;;;BU)",
    );
    assert!(!user.reads(node.root()) && user.changes(node.root()));
    node.ok(&["install"]);
    assert_eq!(
        node.show("over a private folder", node.root())
            .of_account(USERS),
        0
    );
    assert!(!user.reads(node.root()) && !user.changes(node.root()));
}

#[test]
#[ignore = "makes services and accounts: for a machine that is thrown away"]
fn what_the_private_folders_kept_is_shut_to_other_readers_by_an_install_and_an_update() {
    let node = Node::new("inner");
    let user = Person::new("reads", false);
    let service = node.service();
    node.ok(&["install"]);
    let homes = [node.root().join("web"), node.root().join("standin")];
    // Each opens by its full path, although nobody else may look into the folder it lies in.
    let open = |home: &Path| -> Vec<PathBuf> {
        let (cut_off, own, folder) = (home.join("cut-off"), home.join("own"), home.join("folder"));
        std::fs::create_dir_all(&folder).unwrap();
        let inside = folder.join("inside");
        for file in [&cut_off, &own, &inside] {
            std::fs::write(file, "kept").unwrap();
        }
        set_list(
            &cut_off,
            &format!("D:P(A;;FA;;;SY)(A;;FA;;;BA)(A;;0x1200a9;;;{})", user.sid),
        );
        icacls(&own, &["/grant", &format!("*{}:R", user.sid)]);
        set_list(
            &folder,
            "D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;0x1200a9;;;BU)",
        );
        icacls(&inside, &["/grant", &format!("*{USERS}:R")]);
        vec![cut_off, own, folder, inside]
    };
    let shut = |when: &str, places: &[PathBuf]| {
        for place in places {
            let listed = node.show(when, place);
            assert!(
                !user.reads(place) && !user.changes(place),
                "{}",
                place.display()
            );
            for (who, _, allowed) in &listed.entries {
                assert!(
                    !allowed || [SYSTEM, ADMINISTRATORS, &service].contains(&who.as_str()),
                    "{when}: {} lets {who} in",
                    place.display()
                );
            }
        }
    };
    // An update: the service is stopped, and only the sidecars' folders are prepared.
    let places = open(&homes[1]);
    assert!(places.iter().all(|place| user.reads(place)), "open before");
    let text = node.ok(&["sidecar", "prepare"]);
    assert!(text.contains("other accounts were let in here"), "{text}");
    shut("kept, after an update", &places);
    let text = node.ok(&["sidecar", "prepare"]);
    assert!(!text.contains("other accounts were let in here"), "{text}");
    node.ok(&["uninstall"]);

    // An install over both.
    let places = homes.each_ref().map(|home| open(home)).concat();
    assert!(places.iter().all(|place| user.reads(place)), "open before");
    // One that is tight already stays as it is: the service is not let in either.
    let tight = homes[0].join("tight");
    std::fs::write(&tight, "kept").unwrap();
    set_list(&tight, "D:P(A;;FA;;;SY)");
    let before = Listed::of(&tight).entries;
    node.ok(&["install"]);
    shut("kept, after an install", &places);
    assert_eq!(Listed::of(&tight).entries, before);
    for place in places.iter().filter(|place| place.is_file()) {
        assert_eq!(std::fs::read_to_string(place).unwrap(), "kept");
    }
    node.ok(&["start"]);
    node.ok(&["status"]);
    node.ok(&["stop"]);
    node.ok(&["uninstall"]);
}

#[test]
#[ignore = "makes services and accounts: for a machine that is thrown away"]
fn another_administrator_updates_the_node_and_any_other_owner_is_refused() {
    const PREPARE: [&str; 2] = ["sidecar", "prepare"];
    let node = Node::new("other");
    let (former, user) = (Person::new("admin", true), Person::new("reads", false));
    let sidecar = node.root().join("standin");
    let give = |place: &Path, to: &Person| icacls(place, &["/setowner", &format!("*{}", to.sid)]);
    node.ok(&["install"]);

    give(&sidecar, &former);
    assert_eq!(Listed::of(&sidecar).owner, former.sid);
    let text = node.ok(&PREPARE);
    assert!(
        text.contains(&former.sid) && text.contains("an administrator of this computer"),
        "{text}"
    );
    assert_eq!(node.show("after an update", &sidecar).owner, ADMINISTRATORS);
    // The other way round: the other administrator updates what this one installed, and what is theirs.
    give(&sidecar, &former);
    let (done, text) = node.run_as(&former, &PREPARE);
    assert!(done, "{text}");
    assert_eq!(
        node.show("after the other administrator's update", &sidecar)
            .owner,
        ADMINISTRATORS
    );

    give(&sidecar, &user);
    let out = node.run(&PREPARE);
    assert!(
        !out.status.success() && said(&out).contains(&user.sid),
        "{}",
        said(&out)
    );
    assert_eq!(
        Listed::of(&sidecar).owner,
        user.sid,
        "a refusal changes nothing"
    );
    // Somebody who is no administrator any more: refused, and the way that the message names works.
    powershell(
        "Remove-LocalGroupMember -SID 'S-1-5-32-544' -Member $env:DRILL_USER",
        &[("DRILL_USER", &former.name)],
    );
    give(&sidecar, &former);
    let out = node.run(&PREPARE);
    let text = said(&out);
    assert!(
        !out.status.success() && text.contains(&former.sid),
        "{text}"
    );
    let way = text
        .split('`')
        .nth(1)
        .expect("a command in the message")
        .to_string();
    assert!(way.starts_with("icacls "), "{way}");
    std::fs::write(node.base.join("way.cmd"), format!("@{way}\r\n")).unwrap();
    let went = Command::new("cmd")
        .arg("/d")
        .arg("/c")
        .arg(node.base.join("way.cmd"))
        .output()
        .unwrap();
    assert!(went.status.success(), "{}", said(&went));
    node.ok(&PREPARE);
    node.ok(&["uninstall"]);

    // A whole install by the other administrator, over kept data with a file of theirs in it.
    powershell(
        "Add-LocalGroupMember -SID 'S-1-5-32-544' -Member $env:DRILL_USER",
        &[("DRILL_USER", &former.name)],
    );
    let file = node.root().join(r"web\kept.toml");
    std::fs::write(&file, "kept").unwrap();
    give(&file, &former);
    let (done, text) = node.run_as(&former, &["install"]);
    assert!(done, "{text}");
    assert_eq!(
        node.show("after the other administrator's install", &file)
            .owner,
        ADMINISTRATORS
    );
    node.ok(&["uninstall"]);
}

#[test]
#[ignore = "makes services and accounts: for a machine that is thrown away"]
fn a_refused_install_leaves_no_service_and_a_closed_folder_of_ones_own_works() {
    let mut node = Node::new("own");
    let user = Person::new("reads", false);
    node.jobs = Some(node.root().join("jobs"));
    node.ok(&["install"]);
    node.ok(&["uninstall"]);
    // Beside the folders, in the web home, and in a sidecar's folder, which is looked at last.
    let settings = node.root().join("sidecars.json");
    for place in [
        settings.clone(),
        node.root().join(r"web\config.toml"),
        node.root().join(r"standin\state"),
    ] {
        std::fs::write(&place, "").unwrap();
        icacls(&place, &["/setowner", &format!("*{}", user.sid)]);
        node.refused(&[&user.sid, &place.display().to_string()]);
        assert_eq!(Listed::of(&place).owner, user.sid);
        std::fs::remove_file(&place).unwrap();
    }
    // Settings of the node's own that users may write: they could have been changed already.
    std::fs::write(&settings, "").unwrap();
    icacls(&settings, &["/grant", &format!("*{USERS}:M")]);
    node.refused(&[USERS, &settings.display().to_string()]);
    std::fs::remove_file(&settings).unwrap();
    let link = node.root().join("web");
    std::fs::remove_dir_all(&link).unwrap();
    let made = Command::new("cmd")
        .args(["/d", "/c", "mklink", "/J"])
        .arg(&link)
        .arg(node.base.join("bin"))
        .output()
        .unwrap();
    assert!(made.status.success(), "{}", said(&made));
    node.refused(&["it is a link"]);
    std::fs::remove_dir(&link).unwrap();

    // A folder that others may add to, chosen by hand: refused with the reason, and left alone.
    let open = node.base.join("open");
    std::fs::create_dir(&open).unwrap();
    (node.state, node.jobs) = (open.join("node"), Some(open.join("jobs")));
    let before = Listed::of(&open).entries;
    node.refused(&["--state-dir", USERS]);
    assert_eq!(Listed::of(&open).entries, before);
    assert_eq!(
        std::fs::read_dir(&open).unwrap().count(),
        0,
        "nothing was made in it"
    );

    // One that only administrators change, with what Windows adds for whoever makes something.
    let own = node.base.join("own");
    std::fs::create_dir(&own).unwrap();
    set_list(
        &own,
        "D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICIIO;FA;;;CO)(A;OICI;0x1200a9;;;BU)",
    );
    (node.state, node.jobs) = (own.join("node"), Some(own.join("jobs")));
    let before = Listed::of(&own).entries;
    node.ok(&["install"]);
    assert_eq!(
        node.show("in a folder of one's own", &own).entries,
        before,
        "it is not the node's to change"
    );
    for place in [&node.state, &own.join("web")] {
        node.show("in a folder of one's own", place);
        assert!(!user.reads(place) && !user.changes(place));
    }
    node.ok(&["start"]);
    node.ok(&["status"]);
    node.ok(&["stop"]);
    node.ok(&["uninstall"]);
}
