//! What `server install` and `server sidecar prepare` do to the folders of a Windows node, with the
//! real program, services, access lists and accounts: a first and a repeated install, kept data, an
//! update by another administrator, folders of the user's choice, and refused installs. Ignored, as
//! they make services and accounts: run on a machine that is thrown away. They print rights by role,
//! never a name.
//!
//! The drills of an update tell each claim about the node by itself and go on, so that one run on an older
//! version shows which of them it breaks. A drill that ends without its line `drill NAME: ended` did not
//! get to its claims: that is a failed set-up, and says nothing about the node.
//!
//! They run the programs of this build. `RAGON_DRILL_PROGRAMS` names a folder with others, for drills
//! that run on another machine than the one that built them; each run prints the SHA-256 of what it ran.
//!
//! Whatever a drill makes has an owner (`owned/mod.rs`): a name that is there already stops the drill, and
//! what it made is taken away again and looked for, also when it stops half-way. `LEFT` names what stayed,
//! `AFTER A RESTART` what Windows holds until one. `RAGON_DRILL_RUN` is the part of every name that tells
//! one run from another.
#![cfg(windows)]

mod owned;

use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::rc::Rc;
use std::time::{Duration, Instant};

use owned::{Away, Owned, may};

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
fn asked(script: &str, with: &[(&str, &str)]) -> Result<String, String> {
    let out = Command::new("powershell.exe")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            &format!("$ErrorActionPreference = 'Stop'; {script}"),
        ])
        .envs(with.iter().copied())
        .output()
        .map_err(|e| format!("powershell: {e}"))?;
    if !out.status.success() {
        return Err(format!("{script}: {}", said(&out)));
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

fn powershell(script: &str, with: &[(&str, &str)]) -> String {
    asked(script, with).unwrap_or_else(|why| panic!("{why}"))
}

/// Whether `script`, which prints a number, finds any.
fn some(script: &str, with: &[(&str, &str)]) -> Result<bool, String> {
    let found = asked(script, with)?;
    let found: u32 = found
        .parse()
        .map_err(|_| format!("{script}: no number: {found}"))?;
    Ok(found > 0)
}

fn is_there(place: &Path) -> Result<bool, String> {
    match place.symlink_metadata() {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e.to_string()),
    }
}

/// `sc.exe` by its exit code: 1060 is ERROR_SERVICE_DOES_NOT_EXIST.
fn is_service(name: &str) -> Result<bool, String> {
    let out = Command::new("sc.exe").args(["query", name]).output();
    let out = out.map_err(|e| format!("sc.exe: {e}"))?;
    match out.status.code() {
        Some(0) => Ok(true),
        Some(1060) => Ok(false),
        _ => Err(said(&out)),
    }
}

/// Waits up to `seconds` for `there` to say that it is gone.
fn goes(there: impl Fn() -> Result<bool, String>, seconds: u64) -> Result<bool, String> {
    let since = Instant::now();
    while there()? {
        if since.elapsed() > Duration::from_secs(seconds) {
            return Ok(false);
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    Ok(true)
}

/// Stops and deletes a service, whatever its own program made of that.
fn delete_service(name: &str) -> Result<Away, String> {
    if is_service(name)? {
        let mut told = String::new();
        for verb in ["stop", "delete"] {
            let out = Command::new("sc.exe").args([verb, name]).output();
            told += &said(&out.map_err(|e| format!("sc.exe: {e}"))?);
        }
        if !goes(|| is_service(name), 30)? {
            return Err(told);
        }
    }
    Ok(Away::Gone)
}

/// Deletes a folder that the drill made, whatever the lists in it say by now.
fn delete_folder(folder: &Path) -> Result<Away, String> {
    if std::fs::remove_dir_all(folder).is_err() {
        for (program, words) in [
            ("takeown", &["/a", "/r", "/d", "y", "/f"][..]),
            ("icacls", &["/reset", "/t", "/c", "/q"][..]),
        ] {
            let mut run = Command::new(program);
            if program == "icacls" {
                run.arg(folder).args(words);
            } else {
                run.args(words).arg(folder);
            }
            let _ = run.output();
        }
        std::fs::remove_dir_all(folder).map_err(|e| e.to_string())?;
    }
    Ok(Away::Gone)
}

const PROFILES: &str =
    "@(Get-CimInstance Win32_UserProfile | Where-Object { $_.SID -eq $env:DRILL_SID }).Count";

/// Deletes the profile that Windows made for the account `sid`. The one of a service's account stays loaded
/// until a restart once the service ran, and is not deleted before.
fn delete_profile(sid: &str) -> Result<Away, String> {
    let with = [("DRILL_SID", sid)];
    let delete = "Get-CimInstance Win32_UserProfile | Where-Object { $_.SID -eq $env:DRILL_SID } | Remove-CimInstance";
    let mut tried = asked(delete, &with);
    for _ in 0..5 {
        if tried.is_ok() {
            return Ok(Away::Gone);
        }
        std::thread::sleep(Duration::from_secs(2));
        tried = asked(delete, &with);
    }
    let loaded = "@(Get-CimInstance Win32_UserProfile | Where-Object { $_.SID -eq $env:DRILL_SID -and $_.Loaded }).Count";
    match tried {
        Err(_) if sid.starts_with("S-1-5-80-") && some(loaded, &with)? => {
            Ok(Away::AfterRestart(format!("profile {sid}")))
        }
        tried => tried.map(|_| Away::Gone),
    }
}

/// What tells the names of this run from any other's: eight hexadecimal digits.
fn run_name() -> String {
    use std::hash::{BuildHasher, Hasher};
    let new = || {
        std::collections::hash_map::RandomState::new()
            .build_hasher()
            .finish() as u32
    };
    std::env::var("RAGON_DRILL_RUN").unwrap_or_else(|_| format!("{:08x}", new()))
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

/// One of the node's programs: from `RAGON_DRILL_PROGRAMS`, or the one built with these drills.
fn program(name: &str, built: &str) -> PathBuf {
    match std::env::var_os("RAGON_DRILL_PROGRAMS") {
        Some(folder) => PathBuf::from(folder).join(name),
        None => built.into(),
    }
}

/// What a drill claims about the node, each by itself: a broken one is told, and fails the drill at its
/// end.
struct Claims {
    drill: &'static str,
    broken: std::cell::RefCell<Vec<String>>,
}

impl Claims {
    fn of(drill: &'static str) -> Self {
        Self {
            drill,
            broken: Default::default(),
        }
    }

    /// `seen` tells what there was instead.
    fn that(&self, claim: &str, holds: bool, seen: &str) -> bool {
        let seen = seen.split_whitespace().collect::<Vec<_>>().join(" ");
        if holds {
            println!("claim {}: {claim}: ok", self.drill);
        } else {
            println!("claim {}: {claim}: BROKEN: {seen}", self.drill);
            self.broken.borrow_mut().push(claim.into());
        }
        holds
    }

    /// Says how the drill ended once everything of it is taken away: the line is its last word, and what is
    /// left fails it as a broken claim does.
    fn end(self, node: Node) {
        let left = node.things.end();
        let broken = self.broken.into_inner();
        println!(
            "\ndrill {}: ended, {} broken, {} left",
            self.drill,
            broken.len(),
            left.len()
        );
        assert!(broken.is_empty(), "{broken:#?}");
        assert!(left.is_empty(), "left: {left:#?}");
    }
}

/// An account made for one drill.
struct Person {
    name: String,
    password: String,
    sid: String,
}

impl Person {
    /// Made, then put in its group: an account that did not get that far is taken away as well.
    fn new(things: &Owned, run: &str, kind: &str, administrator: bool) -> Self {
        let name = format!("rg-{kind}-{run}");
        let password = powershell("'aA1!' + [guid]::NewGuid().ToString('N')", &[]);
        let sid = Rc::new(std::cell::OnceCell::<String>::new());
        let (named, made, ours) = (name.clone(), sid.clone(), sid.clone());
        let known = things.make(
            format!("the account {name}"),
            move || {
                some(
                    "@(Get-LocalUser | Where-Object { $_.Name -eq $env:DRILL_USER }).Count",
                    &[("DRILL_USER", &named)],
                )
            },
            || {
                // Windows refuses a name that is there.
                let sid = asked(
                    "$p = ConvertTo-SecureString $env:DRILL_WORD -AsPlainText -Force; \
                     (New-LocalUser -Name $env:DRILL_USER -Password $p).SID.Value",
                    &[("DRILL_WORD", &password), ("DRILL_USER", &name)],
                )?;
                made.set(sid.clone()).map_err(|_| "made twice")?;
                Ok(sid)
            },
            move || {
                let sid = ours.get().ok_or("its SID is not known")?;
                asked(
                    "Remove-LocalUser -SID $env:DRILL_SID",
                    &[("DRILL_SID", sid)],
                )?;
                Ok(Away::Gone)
            },
        );
        let sid = known.unwrap_or_else(|why| panic!("{why}"));
        let (asked_for, ours) = (sid.clone(), sid.clone());
        things
            .expect(
                format!("the profile of the account {name}"),
                move || some(PROFILES, &[("DRILL_SID", &asked_for)]),
                move || delete_profile(&ours),
            )
            .unwrap();
        powershell(
            "Add-LocalGroupMember -SID $env:DRILL_GROUP -Member (Get-LocalUser -SID $env:DRILL_SID)",
            &[
                ("DRILL_SID", &sid),
                (
                    "DRILL_GROUP",
                    if administrator { ADMINISTRATORS } else { USERS },
                ),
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

    /// Whether this account may do what it `tried` with `place`; what fails for another reason than its
    /// rights ends the drill, as it says nothing about the node.
    fn may<T>(&self, place: &Path, tried: std::io::Result<T>) -> bool {
        may(tried).unwrap_or_else(|why| panic!("cannot tell: {}: {why}", place.display()))
    }

    fn reads(&self, place: &Path) -> bool {
        let folder = place.is_dir();
        let tried = self.does(|| {
            if folder {
                std::fs::read_dir(place).map(drop)
            } else {
                std::fs::read(place).map(drop)
            }
        });
        self.may(place, tried)
    }

    fn changes(&self, place: &Path) -> bool {
        if !place.is_dir() {
            let open = || std::fs::OpenOptions::new().append(true).open(place);
            return self.may(place, self.does(open));
        }
        let probe = place.join("probe");
        let tried = self.does(|| std::fs::create_dir(&probe));
        let changes = self.may(place, tried);
        if changes {
            // Not by the account: it may be let make one and not take it away.
            std::fs::remove_dir(&probe).unwrap();
        }
        changes
    }

    /// Opens `place` with the rights `wanted` and shares all, as a program that is in nobody's way does.
    fn opens(&self, place: &Path, wanted: u32) -> std::fs::File {
        use std::os::windows::fs::OpenOptionsExt;
        const FOLDERS_TOO: u32 = 0x0200_0000; // FILE_FLAG_BACKUP_SEMANTICS
        let open = || {
            std::fs::OpenOptions::new()
                .access_mode(wanted)
                .share_mode(7)
                .custom_flags(FOLDERS_TOO)
                .open(place)
        };
        self.does(open)
            .unwrap_or_else(|e| panic!("not opened: {}: {e}", place.display()))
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

const GROUP_ENTRIES: &str = "@(Get-LocalGroupMember -SID 'S-1-5-32-558' | Where-Object { $_.SID.Value -eq $env:DRILL_SID }).Count";
/// All are read, so that a failure is an error: by their name, none found would be one too.
const RULES: &str = "@(Get-NetFirewallRule | Where-Object { $_.Name -like \"Ragon-Node-$env:DRILL_NAME-*\" }).Count";

/// A node of its own below `ProgramData`, with its program, its sidecars' descriptors and its folders.
struct Node {
    base: PathBuf,
    name: String,
    state: PathBuf,
    jobs: Option<PathBuf>,
    run: String,
    things: Owned,
}

impl Node {
    /// `ProgramData` is a folder of the drill's own, so that the node's folder in it is the usual one.
    fn new(kind: &str) -> Self {
        let (run, things) = (run_name(), Owned::default());
        let name = format!("ragon-folders-{kind}-{run}");
        let base = PathBuf::from(std::env::var_os("ProgramData").unwrap()).join(&name);
        let (there, away) = (base.clone(), base.clone());
        things
            .make(
                format!("the folder {name}"),
                move || is_there(&there),
                || std::fs::create_dir(&base).map_err(|e| e.to_string()),
                move || delete_folder(&away),
            )
            .unwrap_or_else(|why| panic!("{why}"));
        for folder in ["bin", "sidecars", "data"] {
            std::fs::create_dir(base.join(folder)).unwrap();
        }
        for (name, built) in [
            (
                "ragon-supervisor.exe",
                env!("CARGO_BIN_EXE_ragon-supervisor"),
            ),
            (
                "ragon-standin-engine.exe",
                env!("CARGO_BIN_EXE_ragon-standin-engine"),
            ),
        ] {
            use sha2::Digest;
            let copy = base.join("bin").join(name);
            let from = program(name, built);
            std::fs::copy(&from, &copy).unwrap_or_else(|e| panic!("{}: {e}", from.display()));
            let sum = sha2::Sha256::digest(std::fs::read(&copy).unwrap());
            println!("program {name}: sha256 {sum:x}");
        }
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
        let node = Self {
            name,
            base,
            state,
            jobs: None,
            run,
            things,
        };
        node.expect_a_service();
        node
    }

    /// Owns what an install makes under the node's name, each by itself: an install that is refused or stops
    /// half-way may have made some of it.
    fn expect_a_service(&self) {
        let service_sid = ragon_supervisor::model_inbox::service_sid;
        let own = |what: String,
                   there: Box<dyn Fn() -> Result<bool, String>>,
                   away: Box<dyn Fn() -> Result<Away, String>>| {
            let done = self.things.expect(what, there, away);
            done.unwrap_or_else(|why| panic!("{why}"));
        };
        let jobs = format!("{}-jobs", self.name);
        for service in [&self.name, &jobs] {
            let (there, away) = (service_sid(service), service_sid(service));
            own(
                format!("the profile of the service {service}"),
                Box::new(move || some(PROFILES, &[("DRILL_SID", &there)])),
                Box::new(move || delete_profile(&away)),
            );
        }
        let (there, away) = (self.service(), self.service());
        own(
            format!("the counters' group entry of {}", self.name),
            Box::new(move || some(GROUP_ENTRIES, &[("DRILL_SID", &there)])),
            Box::new(move || {
                let remove = "Remove-LocalGroupMember -SID 'S-1-5-32-558' -Member $env:DRILL_SID";
                asked(remove, &[("DRILL_SID", &away)]).map(|_| Away::Gone)
            }),
        );
        let (there, away) = (self.name.clone(), self.name.clone());
        own(
            format!("the firewall rules of {}", self.name),
            Box::new(move || some(RULES, &[("DRILL_NAME", &there)])),
            Box::new(move || {
                let remove = "Get-NetFirewallRule | Where-Object { $_.Name -like \"Ragon-Node-$env:DRILL_NAME-*\" } | Remove-NetFirewallRule";
                asked(remove, &[("DRILL_NAME", &away)]).map(|_| Away::Gone)
            }),
        );
        let (there, away) = (jobs.clone(), jobs.clone());
        own(
            format!("the service {jobs}"),
            Box::new(move || is_service(&there)),
            Box::new(move || delete_service(&away)),
        );
        // Its own uninstall comes first: it takes the others away too.
        let there = self.name.clone();
        let (name, program) = (
            self.name.clone(),
            self.base.join(r"bin\ragon-supervisor.exe"),
        );
        let (words, data) = (self.words(&["uninstall"]), self.base.join("data"));
        own(
            format!("the service {name}"),
            Box::new(move || is_service(&there)),
            Box::new(move || {
                let mut run = Command::new(&program);
                let _ = run.args(&words).env("ProgramData", &data).output();
                delete_service(&name)
            }),
        );
    }

    fn person(&self, kind: &str, administrator: bool) -> Person {
        Person::new(&self.things, &self.run, kind, administrator)
    }

    /// The last word of a drill without claims of its own.
    fn end(self) {
        let left = self.things.end();
        assert!(left.is_empty(), "left: {left:#?}");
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
        let task = format!("the task {}", self.name);
        let (there, away) = (self.name.clone(), self.name.clone());
        let made = self.things.make(
            &task,
            move || {
                some(
                    "@(Get-ScheduledTask | Where-Object { $_.TaskName -eq $env:DRILL_TASK }).Count",
                    &[("DRILL_TASK", &there)],
                )
            },
            || {
                // Without -Force it refuses a name that is there.
                asked(
                    "$a = New-ScheduledTaskAction -Execute 'cmd.exe' -Argument ('/d /c \"' + $env:DRILL_FILE + '\"'); \
                     Register-ScheduledTask -TaskName $env:DRILL_TASK -Action $a -User ($env:COMPUTERNAME + '\\' + $env:DRILL_USER) -Password $env:DRILL_WORD -RunLevel Highest | Out-Null",
                    &[
                        ("DRILL_FILE", &script.display().to_string()),
                        ("DRILL_TASK", &self.name),
                        ("DRILL_USER", &person.name),
                        ("DRILL_WORD", &person.password),
                    ],
                )
            },
            move || {
                let remove = "Stop-ScheduledTask -TaskName $env:DRILL_TASK; Unregister-ScheduledTask -TaskName $env:DRILL_TASK -Confirm:$false";
                asked(remove, &[("DRILL_TASK", &away)]).map(|_| Away::Gone)
            },
        );
        made.unwrap_or_else(|why| panic!("{why}"));
        powershell(
            "Start-ScheduledTask -TaskName $env:DRILL_TASK",
            &[("DRILL_TASK", &self.name)],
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
        self.things.give_up(&task);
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
            assert_eq!(
                is_service(&service),
                Ok(false),
                "a service is left of a refused install"
            );
        }
        let (sid, name) = (self.service(), &self.name);
        assert_eq!(some(GROUP_ENTRIES, &[("DRILL_SID", &sid)]), Ok(false));
        assert_eq!(some(RULES, &[("DRILL_NAME", name)]), Ok(false));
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

#[test]
#[ignore = "makes services and accounts: for a machine that is thrown away"]
fn a_first_and_a_repeated_install_close_the_nodes_folders_and_the_node_runs() {
    let node = Node::new("first");
    let user = node.person("reads", false);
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
    node.end();
}

#[test]
#[ignore = "makes services and accounts: for a machine that is thrown away"]
fn an_install_over_kept_data_lets_nobody_read_or_change_more_than_before() {
    let mut node = Node::new("kept");
    let user = node.person("reads", false);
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
    node.end();
}

/// Leaves what others may read in the private folder `home`: a file that is cut off from it, one with an
/// entry of its own, and a folder with a file in it. Each opens by its full path, although nobody else may
/// look into `home`.
fn leave_open(home: &Path, user: &Person) -> Vec<PathBuf> {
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
    let places = vec![cut_off, own, folder, inside];
    for place in &places {
        assert!(user.reads(place), "not open: {}", place.display());
    }
    places
}

/// What the claims call a place of the node.
fn named(node: &Node, place: &Path) -> String {
    let place = place.strip_prefix(node.root()).unwrap().display();
    place.to_string().replace('\\', "/")
}

#[test]
#[ignore = "makes services and accounts: for a machine that is thrown away"]
fn what_the_private_folders_kept_is_shut_to_other_readers_by_an_install_and_an_update() {
    let claims = Claims::of("kept-readers");
    let node = Node::new("inner");
    let user = node.person("reads", false);
    let service = node.service();
    node.ok(&["install"]);
    let homes = [node.root().join("web"), node.root().join("standin")];
    let shut = |when: &str, places: &[PathBuf]| {
        for place in places {
            let listed = node.show(when, place);
            let name = named(&node, place);
            claims.that(
                &format!("{when} an ordinary account does not read {name}"),
                !user.reads(place),
                "it does",
            );
            claims.that(
                &format!("{when} an ordinary account does not change {name}"),
                !user.changes(place),
                "it does",
            );
            let others = listed.entries.iter().filter(|(who, _, allowed)| {
                *allowed && ![SYSTEM, ADMINISTRATORS, &service].contains(&who.as_str())
            });
            claims.that(
                &format!("{when} the list of {name} lets nobody else in"),
                others.count() == 0,
                "it does",
            );
        }
    };
    // An update: the service is stopped, and only the sidecars' folders are prepared.
    let places = leave_open(&homes[1], &user);
    // Folders that only SYSTEM opens, with something in them: they stay so, and the old ones go.
    let sealed = homes.each_ref().map(|home| home.join("sealed"));
    for folder in &sealed {
        std::fs::create_dir_all(folder.join("deeper")).unwrap();
        std::fs::write(folder.join("deeper").join("inside"), "kept").unwrap();
        set_list(folder, "D:P(A;OICI;FA;;;SY)");
    }
    let of_the_sealed = || sealed.each_ref().map(|place| Listed::of(place).entries);
    let before_both = of_the_sealed();
    let first = node.run(&["sidecar", "prepare"]);
    claims.that(
        "an update takes it over",
        first.status.success(),
        &said(&first),
    );
    shut("after an update", &places);
    let now = of_the_sealed();
    claims.that(
        "an update leaves a folder that only SYSTEM opens as it is",
        now == before_both,
        &format!("{now:?}"),
    );
    let again = node.run(&["sidecar", "prepare"]);
    // What it says comes after what it does: an older version has other words.
    let says = "other accounts were let in here";
    claims.that(
        "the update says what it shut, once",
        said(&first).contains(says) && !said(&again).contains(says),
        &said(&first),
    );
    node.ok(&["uninstall"]);

    // An install over both.
    let places = homes
        .each_ref()
        .map(|home| leave_open(home, &user))
        .concat();
    // One that is tight already stays as it is: the service is not let in either.
    let tight = homes[0].join("tight");
    std::fs::write(&tight, "kept").unwrap();
    set_list(&tight, "D:P(A;;FA;;;SY)");
    let before = Listed::of(&tight).entries;
    let out = node.run(&["install"]);
    claims.that(
        "an install takes it over",
        out.status.success(),
        &said(&out),
    );
    shut("after an install", &places);
    let now = Listed::of(&tight).entries;
    claims.that(
        "nobody is let in to what was tight",
        now == before,
        &format!("{now:?}"),
    );
    let now = of_the_sealed();
    claims.that(
        "an install leaves a folder that only SYSTEM opens as it is",
        now == before_both,
        &format!("{now:?}"),
    );
    for place in places.iter().filter(|place| place.is_file()) {
        claims.that(
            &format!("{} is kept", named(&node, place)),
            std::fs::read_to_string(place).unwrap() == "kept",
            "something else is in it",
        );
    }
    for verb in ["start", "status", "stop"] {
        let out = node.run(&[verb]);
        claims.that(
            &format!("the node does {verb} afterwards"),
            out.status.success(),
            &said(&out),
        );
    }
    claims.end(node);
}

#[test]
#[ignore = "makes services and accounts: for a machine that is thrown away"]
fn an_update_beside_a_running_service_is_refused_and_changes_nothing() {
    const PREPARE: [&str; 2] = ["sidecar", "prepare"];
    let claims = Claims::of("running");
    let node = Node::new("runs");
    let user = node.person("reads", false);
    let sidecar = node.root().join("standin");
    node.ok(&["install"]);
    node.ok(&["start"]);
    let places = leave_open(&sidecar, &user);
    let kept = || {
        let all = places.iter().chain([&sidecar]).map(|place| {
            let listed = Listed::of(place);
            (listed.owner, listed.entries)
        });
        all.collect::<Vec<_>>()
    };
    let before = kept();
    node.ok(&["status"]);
    let out = node.run(&PREPARE);
    claims.that(
        "an update beside a running service is refused",
        !out.status.success(),
        "it was accepted",
    );
    claims.that(
        "the refusal says to stop the service",
        said(&out).contains("ragon server stop"),
        &said(&out),
    );
    let now = kept();
    claims.that(
        "nothing is changed beside a running service",
        now == before,
        &format!("{now:?}"),
    );
    let out = node.run(&["status"]);
    claims.that("the node still runs", out.status.success(), &said(&out));
    node.ok(&["stop"]);
    let out = node.run(&PREPARE);
    claims.that(
        "an update is accepted once the service is stopped",
        out.status.success(),
        &said(&out),
    );
    claims.end(node);
}

/// Uses a handle that may change the access list of what it was opened on. Whether that still goes says
/// nothing: what counts is what somebody reaches afterwards under the name.
fn sets_by_handle(open: &std::fs::File, sddl: &str) {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Authorization::{
        ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
    };
    use windows_sys::Win32::Security::{DACL_SECURITY_INFORMATION, SetKernelObjectSecurity};
    let mut sd = std::ptr::null_mut();
    // SAFETY: a NUL-terminated string and an open handle; the descriptor is freed after its one use.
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
        let set = SetKernelObjectSecurity(open.as_raw_handle() as _, DACL_SECURITY_INFORMATION, sd);
        println!("the kept handle changed a list: {}", set != 0);
        LocalFree(sd as _);
    }
}

/// An account was let in, opened something so that it may only change who is let in, and was shut out
/// again: no list and no question to Windows tells of it. Either what it opened is not in use afterwards,
/// or nothing is said to be closed and the refusal asks for a restart.
#[test]
#[ignore = "makes services and accounts: for a machine that is thrown away"]
fn a_right_kept_from_before_opens_nothing_that_an_update_or_an_install_closed() {
    const CHANGES_THE_LIST: u32 = 0x0004_0000;
    let claims = Claims::of("retained");
    let node = Node::new("late");
    let user = node.person("reads", false);
    node.ok(&["install"]);
    let (web, sidecar) = (node.root().join("web"), node.root().join("standin"));
    let settings = node.root().join("sidecars.json");
    std::fs::write(&settings, "{}").unwrap();
    for home in [&web, &sidecar] {
        std::fs::create_dir(home.join("folder")).unwrap();
        std::fs::write(home.join("folder").join("inside"), "kept").unwrap();
    }
    let run = |what: &[&str]| {
        // An install is refused over a service that is there.
        if what == ["install"] && is_service(&node.name).unwrap() {
            node.ok(&["uninstall"]);
        }
        node.run(what)
    };
    let round = |how: &str, what: &[&str], place: &Path, readers: &str| {
        let name = match named(&node, place) {
            name if name.is_empty() => "the node's folder".to_string(),
            name => name,
        };
        let pass = if place.is_dir() { "OICI" } else { "" };
        let list = |more: &str| format!("D:P(A;{pass};FA;;;SY)(A;{pass};FA;;;BA){more}");
        let theirs = list(&format!("(A;{pass};FA;;;{})", user.sid));
        let shut = list(readers);
        set_list(place, &theirs);
        let open = user.opens(place, CHANGES_THE_LIST);
        set_list(place, &shut);
        assert!(!user.changes(place), "it is not shut: {name}");
        let out = run(what);
        let (done, text) = (out.status.success(), said(&out));
        println!(
            "outcome {how}, {name}: {}",
            if done { "accepted" } else { "refused" }
        );
        claims.that(
            &format!("{how} beside a right kept on {name} is accepted or asks for a restart"),
            done || text.to_lowercase().contains("restart the computer"),
            &text,
        );
        if done {
            sets_by_handle(&open, &theirs);
        }
        claims.that(
            &format!("{how} does not say {name} is closed while a kept right opens it"),
            !done || !user.changes(place) && (!readers.is_empty() || !user.reads(place)),
            "the account that was shut out is in again",
        );
        drop(open);
        set_list(place, &shut);
        let again = run(what);
        claims.that(
            &format!("{how} is accepted once nobody holds {name}"),
            again.status.success(),
            &said(&again),
        );
        for (file, holds) in [
            (&settings, "{}"),
            (&web.join("folder").join("inside"), "kept"),
            (&sidecar.join("folder").join("inside"), "kept"),
        ] {
            claims.that(
                &format!("{} is kept", named(&node, file)),
                std::fs::read_to_string(file).is_ok_and(|now| now == holds),
                "it is not",
            );
        }
        let folders = [node.root(), node.root().parent().unwrap()];
        let names = folders.iter().flat_map(|at| std::fs::read_dir(at).unwrap());
        let names = names.map(|entry| entry.unwrap().file_name().into_string().unwrap());
        let left: Vec<String> = names
            .filter(|name| name.contains(".new-") || name.contains(".old-"))
            .collect();
        claims.that(
            &format!("{how} leaves nothing beside {name}"),
            left.is_empty(),
            &left.join(", "),
        );
    };
    let within = |home: &Path| {
        let folder = home.join("folder");
        [home.to_path_buf(), folder.join("inside"), folder]
    };
    for place in within(&sidecar) {
        round("an update", &["sidecar", "prepare"], &place, "");
    }
    for place in [&web, &sidecar].into_iter().flat_map(|home| within(home)) {
        round("an install", &["install"], &place, "");
    }
    // Everybody may read these two.
    let readers = format!("(A;OICI;0x1200a9;;;{USERS})");
    round("an install", &["install"], node.root(), &readers);
    let readers = format!("(A;;0x1200a9;;;{USERS})");
    round("an install", &["install"], &settings, &readers);
    for verb in ["start", "status", "stop"] {
        let out = node.run(&[verb]);
        claims.that(
            &format!("the node does {verb} afterwards"),
            out.status.success(),
            &said(&out),
        );
    }
    claims.end(node);
}

#[test]
#[ignore = "makes services and accounts: for a machine that is thrown away"]
fn another_administrator_updates_the_node_and_any_other_owner_is_refused() {
    const PREPARE: [&str; 2] = ["sidecar", "prepare"];
    let claims = Claims::of("owners");
    let node = Node::new("other");
    let (former, user) = (node.person("admin", true), node.person("reads", false));
    let sidecar = node.root().join("standin");
    let give = |place: &Path, to: &Person| {
        icacls(place, &["/setowner", &format!("*{}", to.sid)]);
        assert_eq!(Listed::of(place).owner, to.sid, "not theirs");
    };
    let theirs = |when: &str, place: &Path| {
        let owner = node.show(when, place).owner;
        claims.that(
            &format!(
                "{when} {} belongs to the Administrators",
                named(&node, place)
            ),
            owner == ADMINISTRATORS,
            &owner,
        );
    };
    node.ok(&["install"]);
    // What is in the folder lets nobody else in: only whose it is differs.
    let folder = sidecar.join("folder");
    let inside = folder.join("inside");
    std::fs::create_dir(&folder).unwrap();
    std::fs::write(&inside, "kept").unwrap();
    let all = [&sidecar, &folder, &inside];

    all.iter().for_each(|place| give(place, &former));
    let first = node.run(&PREPARE);
    claims.that(
        "an update takes over what another administrator owns",
        first.status.success(),
        &said(&first),
    );
    all.iter()
        .for_each(|place| theirs("after an update", place));
    // The other way round: the other administrator updates what this one installed, and what is theirs.
    all.iter().for_each(|place| give(place, &former));
    let (done, text) = node.run_as(&former, &PREPARE);
    claims.that("the other administrator updates it", done, &text);
    all.iter()
        .for_each(|place| theirs("after the other administrator's update", place));

    // An ordinary account, and somebody who is no administrator any more: refused, and nothing changed.
    let refused = |who: &str, person: &Person| {
        let mut last = String::new();
        for place in all {
            all.iter()
                .for_each(|place| icacls(place, &["/setowner", &format!("*{ADMINISTRATORS}")]));
            give(place, person);
            let before = all.map(|place| Listed::of(place).entries);
            let name = named(&node, place);
            let out = node.run(&PREPARE);
            claims.that(
                &format!("an update refuses {name} of {who}"),
                !out.status.success(),
                "it was accepted",
            );
            claims.that(
                &format!("{name} of {who} stays as it was"),
                Listed::of(place).owner == person.sid
                    && all.map(|place| Listed::of(place).entries) == before,
                "it was changed",
            );
            last = said(&out);
            claims.that(
                &format!("the refusal of {name} names {who}"),
                last.contains(&person.sid),
                &last,
            );
        }
        last
    };
    refused("an ordinary account", &user);
    powershell(
        "Remove-LocalGroupMember -SID 'S-1-5-32-544' -Member $env:DRILL_USER",
        &[("DRILL_USER", &former.name)],
    );
    let text = refused("a former administrator", &former);
    // The way that the message names works, for the last of them.
    let way = text.split('`').nth(1).unwrap_or_default().to_string();
    if claims.that(
        "the refusal names the way on",
        way.starts_with("icacls "),
        &text,
    ) {
        std::fs::write(node.base.join("way.cmd"), format!("@{way}\r\n")).unwrap();
        let went = Command::new("cmd")
            .arg("/d")
            .arg("/c")
            .arg(node.base.join("way.cmd"))
            .output()
            .unwrap();
        claims.that("that way can be gone", went.status.success(), &said(&went));
        let out = node.run(&PREPARE);
        claims.that(
            "and an update is accepted then",
            out.status.success(),
            &said(&out),
        );
    }
    all.iter()
        .for_each(|place| icacls(place, &["/setowner", &format!("*{ADMINISTRATORS}")]));
    claims.that(
        "the first update said whom it took it from",
        said(&first).contains(&former.sid)
            && said(&first).contains("an administrator of this computer"),
        &said(&first),
    );
    node.ok(&["uninstall"]);

    // A whole install by the other administrator, over kept data with a file of theirs in it.
    powershell(
        "Add-LocalGroupMember -SID 'S-1-5-32-544' -Member $env:DRILL_USER",
        &[("DRILL_USER", &former.name)],
    );
    let web = node.root().join("web");
    std::fs::create_dir_all(&web).unwrap();
    let file = web.join("kept.toml");
    std::fs::write(&file, "kept").unwrap();
    give(&file, &former);
    let (done, text) = node.run_as(&former, &["install"]);
    claims.that("the other administrator installs over it", done, &text);
    theirs("after the other administrator's install", &file);
    claims.end(node);
}

#[test]
#[ignore = "makes services and accounts: for a machine that is thrown away"]
fn a_refused_install_leaves_no_service_and_a_closed_folder_of_ones_own_works() {
    let mut node = Node::new("own");
    let user = node.person("reads", false);
    node.jobs = Some(node.root().join("jobs"));
    node.ok(&["install"]);
    node.ok(&["uninstall"]);
    // A configured plan must be available before renewal can touch retained data.
    let policy = node.base.join(r"sidecars\policy.json");
    let policy_bytes = std::fs::read(&policy).unwrap();
    let identity = |path: &Path| {
        let out = Command::new("fsutil")
            .args(["file", "queryfileid"])
            .arg(path)
            .output()
            .unwrap();
        assert!(out.status.success(), "{}", said(&out));
        out.stdout
    };
    let retained = node.root().join("standin");
    let before = [identity(node.root()), identity(&retained)];
    std::fs::remove_file(&policy).unwrap();
    std::fs::create_dir(&policy).unwrap();
    node.refused(&["policy.json"]);
    assert_eq!([identity(node.root()), identity(&retained)], before);
    std::fs::remove_dir(&policy).unwrap();
    std::fs::write(&policy, policy_bytes).unwrap();

    // A renewal may preserve all streams or refuse with the retained object intact.
    let file = retained.join("record");
    let stream = retained.join("record:metadata");
    std::fs::write(&file, b"main content").unwrap();
    std::fs::write(&stream, b"retained stream").unwrap();
    let original = identity(&file);
    let result = node.run(&["install"]);
    assert_eq!(std::fs::read(&file).unwrap(), b"main content");
    assert_eq!(std::fs::read(&stream).unwrap(), b"retained stream");
    if result.status.success() {
        node.ok(&["uninstall"]);
    } else {
        assert_eq!(identity(&file), original, "{}", said(&result));
        assert!(said(&result).contains("stream"), "{}", said(&result));
    }
    std::fs::remove_file(&file).unwrap();
    // Beside the folders, in the web home, and in a sidecar's folder, which is looked at last.
    let settings = node.root().join("sidecars.json");
    for place in [
        settings.clone(),
        node.root().join(r"web\config.toml"),
        node.root().join(r"standin\state"),
    ] {
        std::fs::write(&place, "{}").unwrap();
        icacls(&place, &["/setowner", &format!("*{}", user.sid)]);
        node.refused(&[&user.sid, &place.display().to_string()]);
        assert_eq!(Listed::of(&place).owner, user.sid);
        std::fs::remove_file(&place).unwrap();
    }
    // Settings of the node's own that users may write: they could have been changed already.
    std::fs::write(&settings, "{}").unwrap();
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
    node.end();
}

#[test]
#[ignore = "makes services and accounts: for a machine that is thrown away"]
fn what_a_program_has_open_in_a_private_folder_stops_an_update_until_it_is_closed() {
    const PREPARE: [&str; 2] = ["sidecar", "prepare"];
    const READ_DATA: u32 = 0x0001;
    const WRITE_DATA: u32 = 0x0002;
    const DELETE: u32 = 0x0001_0000;
    let claims = Claims::of("open");
    let node = Node::new("held");
    let user = node.person("reads", false);
    node.ok(&["install"]);
    let sidecar = node.root().join("standin");
    let (file, folder) = (sidecar.join("open"), sidecar.join("folder"));
    std::fs::write(&file, "kept").unwrap();
    std::fs::create_dir(&folder).unwrap();
    let closed = "D:P(A;;FA;;;SY)(A;;FA;;;BA)";
    let lets = |rights: &str| {
        set_list(&file, &format!("{closed}(A;;{rights};;;{})", user.sid));
        set_list(&folder, &format!("{closed}(A;;{rights};;;{})", user.sid));
    };
    let lists = || {
        [&sidecar, &file, &folder].map(|place| {
            let listed = Listed::of(place);
            (listed.owner, listed.entries)
        })
    };

    // Why it matters: Windows asks the list when something is opened, and never again.
    lets("0x1301bf");
    let mut open = user.opens(&file, WRITE_DATA);
    set_list(&file, closed);
    assert!(
        !user.changes(&file),
        "closed, and still open to a new handle"
    );
    std::io::Write::write_all(&mut open, b"late").expect("the old handle writes no more");
    drop(open);

    for (place, rights, to) in [
        (&file, WRITE_DATA, "to change it"),
        (&file, DELETE, "to delete it"),
        (&file, READ_DATA, "to read it"),
        (&folder, WRITE_DATA, "to change it"),
        (&folder, DELETE, "to delete it"),
        (&folder, READ_DATA, "to read it"),
    ] {
        lets("0x1301bf");
        let name = named(&node, place);
        let open = user.opens(place, rights);
        let before = lists();
        let out = node.run(&PREPARE);
        let text = said(&out);
        claims.that(
            &format!("an update refuses {name} while a program has it open {to}"),
            !out.status.success(),
            "it was accepted",
        );
        claims.that(
            &format!("nothing is changed while a program has {name} open {to}"),
            lists() == before,
            "it was changed",
        );
        claims.that(
            &format!("the refusal names {name}, open {to}, and the way on"),
            [
                "has it open",
                "Close that program",
                &place.display().to_string(),
            ]
            .iter()
            .all(|word| text.contains(word)),
            &text,
        );
        drop(open);
    }
    let out = node.run(&PREPARE);
    claims.that(
        "an update is accepted once nothing is open",
        out.status.success(),
        &said(&out),
    );
    for place in [&file, &folder] {
        claims.that(
            &format!(
                "an ordinary account does not change {} then",
                named(&node, place)
            ),
            !user.changes(place),
            "it does",
        );
    }

    // A handle that may only change the list shows nowhere: who may have one is refused.
    lets("FA");
    let before = lists();
    let out = node.run(&PREPARE);
    claims.that(
        "an update refuses what an ordinary account may open to others",
        !out.status.success(),
        "it was accepted",
    );
    claims.that(
        "nothing is changed where an ordinary account may let others in",
        lists() == before,
        "it was changed",
    );
    claims.that(
        "the refusal names that account",
        said(&out).contains(&user.sid) && said(&out).contains("restart the computer"),
        &said(&out),
    );

    // Without its service nothing says whether it is at work.
    lets("0x1200a9");
    node.ok(&["uninstall"]);
    let before = lists();
    let out = node.run(&PREPARE);
    claims.that(
        "an update without the service is refused",
        !out.status.success(),
        "it was accepted",
    );
    claims.that(
        "an update without the service changes no folder",
        lists() == before,
        "it was changed",
    );
    claims.that(
        "an update without the service makes no firewall rule",
        !some(RULES, &[("DRILL_NAME", &node.name)]).unwrap(),
        "it did",
    );
    claims.end(node);
}
