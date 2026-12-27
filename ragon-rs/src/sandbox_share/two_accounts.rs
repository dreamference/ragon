//! The sharing between two real accounts of this Windows: each has its own profile folder, listed by
//! Windows as every profile is, and the files are owned and opened as the real ones are. The tests make
//! the accounts and take them away again, so they need an administrator.

use std::fs::File;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::AtomicU32;
use std::sync::atomic::Ordering;

use windows_sys::Win32::Foundation::CloseHandle;
use windows_sys::Win32::Security::Authorization::SE_FILE_OBJECT;
use windows_sys::Win32::Security::Authorization::SetNamedSecurityInfoW;
use windows_sys::Win32::Security::DACL_SECURITY_INFORMATION;
use windows_sys::Win32::Security::ImpersonateLoggedOnUser;
use windows_sys::Win32::Security::LOGON32_LOGON_INTERACTIVE;
use windows_sys::Win32::Security::LOGON32_PROVIDER_DEFAULT;
use windows_sys::Win32::Security::LogonUserW;
use windows_sys::Win32::Security::RevertToSelf;

use super::MARKER_FILE;
use super::SECRETS_FILE;
use super::rights::only_for;
use super::share;
use super::tests::CLOSED;
use super::tests::FILE;
use super::tests::OLD;
use super::tests::OPEN;
use super::tests::marker;
use super::tests::secrets;
use super::tests::setup_ends;
use super::tests::texts;

const PROFILES: &str = r"HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion\ProfileList";
const ADMINISTRATORS: &str = "S-1-5-32-544";
const EVERYONE: &str = "S-1-1-0";

/// An error is its message alone: PowerShell's own report repeats the script, which may hold a password.
fn powershell(script: &str) -> String {
    let script = format!("$ErrorActionPreference = 'Stop'; try {{ {script} }} catch {{ [Console]::Error.WriteLine($_.Exception.Message); exit 1 }}");
    let done = Command::new(ragon_safegit::programs::powershell()).args(["-NoProfile", "-NonInteractive", "-Command"]).arg(script).output().unwrap();
    assert!(done.status.success(), "a step of the test's own preparation failed: {}", String::from_utf8_lossy(&done.stderr));
    String::from_utf8_lossy(&done.stdout).trim().to_string()
}

fn icacls(path: &Path, words: &[&str]) {
    let done = Command::new(ragon_safegit::programs::system("icacls.exe")).arg(path).args(words).output().unwrap();
    assert!(done.status.success(), "icacls {words:?}: {}", String::from_utf8_lossy(&done.stdout));
}

fn wide(text: &std::ffi::OsStr) -> Vec<u16> {
    text.encode_wide().chain(Some(0)).collect()
}

/// An account of this Windows, for as long as this lives.
struct Account {
    name: String,
    password: String,
    sid: String,
    profile: PathBuf,
}

impl Account {
    fn new(name: String, profile: PathBuf) -> Self {
        let password = powershell("'Aa1!' + [guid]::NewGuid().ToString('N')");
        let mut account = Self { name, password, sid: String::new(), profile };
        let (name, password) = (&account.name, &account.password);
        account.sid = powershell(&format!("(New-LocalUser -Name '{name}' -Password (ConvertTo-SecureString '{password}' -AsPlainText -Force)).SID.Value"));
        account.list_profile();
        account
    }

    /// Windows' own record of whose the folder is.
    fn list_profile(&self) {
        powershell(&format!(r"New-Item '{PROFILES}\{}' -Force | New-ItemProperty -Name ProfileImagePath -PropertyType ExpandString -Value '{}' | Out-Null", self.sid, self.profile.display()));
    }

    fn unlist_profile(&self) {
        powershell(&format!(r"Remove-Item '{PROFILES}\{}'", self.sid));
    }

    /// Whether this account, signed in, can read `file`.
    fn reads(&self, file: &Path) -> bool {
        let [name, here, password] = [self.name.as_str(), ".", &self.password].map(|text| wide(text.as_ref()));
        let mut token = 0;
        // SAFETY: the texts end with a zero, `token` is valid for the call and closed once, and this
        // thread is itself again before anything else runs.
        unsafe {
            assert_ne!(LogonUserW(name.as_ptr(), here.as_ptr(), password.as_ptr(), LOGON32_LOGON_INTERACTIVE, LOGON32_PROVIDER_DEFAULT, &mut token), 0, "{}", std::io::Error::last_os_error());
            assert_ne!(ImpersonateLoggedOnUser(token), 0);
            let read = std::fs::read(file).is_ok();
            assert_ne!(RevertToSelf(), 0);
            CloseHandle(token);
            read
        }
    }
}

impl Drop for Account {
    fn drop(&mut self) {
        let script = format!(r"Remove-Item '{PROFILES}\{}' -ErrorAction SilentlyContinue; Remove-LocalUser -Name '{}'", self.sid, self.name);
        // Not `powershell`: a panic here would hide the test's own.
        let _ = Command::new(ragon_safegit::programs::powershell()).args(["-NoProfile", "-NonInteractive", "-Command", &script]).output();
    }
}

/// `bob` was just set up, with a network setting that is not the default; `alice` was before.
struct Machine {
    root: PathBuf,
    alice: Account,
    bob: Account,
}

impl Machine {
    fn new(name: &str) -> Self {
        let root = std::env::temp_dir().join(format!("ragon-two-accounts-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("p")).unwrap();
        let root = PathBuf::from(root.canonicalize().unwrap().to_string_lossy().trim_start_matches(r"\\?\"));
        // The tests run side by side, and a name has at most 20 letters.
        static MADE: AtomicU32 = AtomicU32::new(0);
        let account = |who: &str| Account::new(format!("rg{who}{}-{}", std::process::id(), MADE.fetch_add(1, Ordering::Relaxed)), root.join("p").join(who));
        let machine = Self { alice: account("alice"), bob: account("bob"), root };
        machine.set_up();
        machine
    }

    /// Both homes as an administrator's setup leaves them.
    fn set_up(&self) {
        for (account, passwords, network) in [(&self.alice, OLD, CLOSED), (&self.bob, FILE, OPEN)] {
            let _ = std::fs::remove_dir_all(&account.profile);
            std::fs::create_dir_all(&account.profile).unwrap();
            only_for(&account.profile, &account.sid);
            for file in [secrets(&account.profile, passwords), marker(&account.profile, network)] {
                icacls(&file, &["/setowner", &format!("*{ADMINISTRATORS}")]);
            }
        }
    }

    fn home(&self, account: &Account) -> PathBuf {
        account.profile.join(".ragon")
    }

    fn share(&self) -> (usize, Vec<String>) {
        setup_ends(&self.home(&self.bob));
        share(&self.root.join("p"), &self.home(&self.bob))
    }
}

impl Drop for Machine {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn file(home: &Path, of: [&str; 2]) -> PathBuf {
    home.join(of[0]).join(of[1])
}

#[test]
#[ignore = "makes and removes two Windows accounts: needs an administrator"]
fn an_account_set_up_before_gets_the_passwords_and_the_open_network_setting() {
    let machine = Machine::new("good");
    let (alice, bob) = (machine.home(&machine.alice), machine.home(&machine.bob));
    // As a setup leaves the folder: one group is let in further up and kept out here.
    icacls(&alice, &["/grant", &format!("*{}:(OI)(CI)RX", machine.bob.sid)]);
    icacls(&alice.join(SECRETS_FILE[0]), &["/deny", &format!("*{}:(OI)(CI)(RX,W,D)", machine.bob.sid)]);
    // The marker's own list, which inherits nothing, as Codex makes it.
    let own = file(&alice, MARKER_FILE);
    let grant = |sid: &str| format!("*{sid}:F");
    icacls(&own, &["/inheritance:r", "/grant", &grant("S-1-5-18"), &grant(ADMINISTRATORS), &grant(&machine.alice.sid)]);
    assert_eq!(machine.share(), (1, vec![]));
    assert_eq!(texts(&alice)[0], FILE);
    let [known, wanted]: [serde_json::Value; 2] = [&alice, &bob].map(|home| serde_json::from_str(&texts(home)[1]).unwrap());
    assert_eq!(known, wanted);
    for of in [SECRETS_FILE, MARKER_FILE] {
        let written = file(&alice, of);
        let rights = powershell(&format!("(Get-Acl -LiteralPath '{}').GetSecurityDescriptorSddlForm('Owner, Access')", written.display()));
        // `AI` only says that Windows' own call wrote the list; `P` and the entries are the rights.
        assert_eq!(rights.replace("D:PAI(", "D:P("), format!("O:BAD:P(A;;FA;;;SY)(A;;FA;;;BA)(A;;FA;;;{})", machine.alice.sid), "{of:?}");
        assert!(machine.alice.reads(&written), "{of:?}");
        assert!(!machine.bob.reads(&written), "{of:?}");
    }
}

#[test]
#[ignore = "makes and removes two Windows accounts: needs an administrator"]
fn a_file_whose_owner_or_access_list_is_not_a_setups_keeps_the_passwords_back() {
    type Change = fn(&Path, &str, &str);
    let changes: [(&str, Change); 5] = [
        ("owned by the account itself", |file, own, _| icacls(file, &["/setowner", &format!("*{own}")])),
        ("owned by the other account", |file, _, other| icacls(file, &["/setowner", &format!("*{other}")])),
        ("open to the other account", |file, _, other| icacls(file, &["/grant", &format!("*{other}:R")])),
        ("open to everyone", |file, _, _| icacls(file, &["/grant", &format!("*{EVERYONE}:R")])),
        ("without an access list", |file, _, _| {
            let name = wide(file.as_os_str());
            // SAFETY: the name ends with a zero; a null list is what is asked for.
            let code = unsafe { SetNamedSecurityInfoW(name.as_ptr().cast_mut(), SE_FILE_OBJECT, DACL_SECURITY_INFORMATION, std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut()) };
            assert_eq!(code, 0);
        }),
    ];
    let machine = Machine::new("doubtful");
    let mut shared = Vec::new();
    for (whose, account, other) in [("the receiving", &machine.alice, &machine.bob), ("the giving", &machine.bob, &machine.alice)] {
        for of in [SECRETS_FILE, MARKER_FILE] {
            for (what, change) in changes {
                machine.set_up();
                change(&file(&machine.home(account), of), &account.sid, &other.sid);
                let before = texts(&machine.home(&machine.alice));
                let (written, failed) = machine.share();
                if (written, failed.len()) != (0, 1) || texts(&machine.home(&machine.alice)) != before {
                    shared.push(format!("{whose} account's {}, {what}", of[1]));
                }
            }
        }
    }
    assert!(shared.is_empty(), "{} of 20 were not refused: {shared:#?}", shared.len());
    // Without such a change they are shared: the refusals above are the change's.
    machine.set_up();
    assert_eq!(machine.share(), (1, vec![]));
}

#[test]
#[ignore = "makes and removes two Windows accounts: needs an administrator"]
fn a_folder_that_windows_lists_for_no_account_gets_nothing() {
    let machine = Machine::new("unlisted");
    machine.alice.unlist_profile();
    let before = texts(&machine.home(&machine.alice));
    let (written, failed) = machine.share();
    assert_eq!((written, failed.len()), (0, 1), "{failed:?}");
    assert_eq!(texts(&machine.home(&machine.alice)), before);
    machine.alice.list_profile();
    assert_eq!(machine.share(), (1, vec![]));
}

/// Who already has a file open keeps reading it, whatever its access list says from then on.
#[test]
#[ignore = "makes and removes two Windows accounts: needs an administrator"]
fn a_file_somebody_else_holds_open_is_not_written() {
    let machine = Machine::new("held");
    let alice = machine.home(&machine.alice);
    for of in [SECRETS_FILE, MARKER_FILE] {
        machine.set_up();
        let before = texts(&alice);
        let held = File::open(file(&alice, of)).unwrap();
        let (written, failed) = machine.share();
        drop(held);
        assert_eq!((written, failed.len()), (0, 1), "{of:?}: {failed:?}");
        assert_eq!(texts(&alice), before, "{of:?}");
    }
    assert_eq!(machine.share(), (1, vec![]));
}
