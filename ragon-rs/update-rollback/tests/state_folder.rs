//! The folders of the set-up in the real folders of Windows, where every user may make them first (tracker
//! #3867).
#![cfg(windows)]

#[expect(dead_code, reason = "the other tests of Windows use the rest")]
mod windows;

use ragon_update_rollback::machine::{Machine, Place};
use ragon_update_rollback::{Folders, Host, Installed};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use windows::{powershell, system};

/// An ordinary account, for as long as the test runs, and the folders of the test.
struct User<'a> {
    name: String,
    password: String,
    folders: &'a Folders,
}

impl<'a> User<'a> {
    fn new(folders: &'a Folders) -> Self {
        let now = std::time::UNIX_EPOCH.elapsed().unwrap().as_nanos();
        let user = Self {
            name: format!("ragon-{}", std::process::id()),
            // `net user` asks a question about a password of more than 14 characters.
            password: format!("Aa1!{:010x}", now & 0xff_ffff_ffff),
            folders,
        };
        user.net(&[&user.password, "/add"]);
        user
    }

    /// Without the arguments in a failure: one is the password.
    fn net(&self, args: &[&str]) {
        let mut command = Command::new(system("net.exe"));
        let done = command.args(["user", &self.name]).args(args).output();
        let done = done.unwrap();
        let said = String::from_utf8_lossy(&done.stderr).replace(&self.password, "...");
        assert!(done.status.success(), "net user: {said}");
    }

    /// Run `line` of the command prompt in this account.
    fn runs(&self, line: &str) {
        let script = format!(
            "$word = ConvertTo-SecureString '{}' -AsPlainText -Force
            $who = New-Object System.Management.Automation.PSCredential('{}', $word)
            $run = @{{ FilePath = '{}'; ArgumentList = '/c {line}'; WorkingDirectory = 'C:\\' }}
            Start-Process @run -Credential $who -WindowStyle Hidden -Wait",
            self.password,
            self.name,
            system("cmd.exe").display()
        );
        let program = system(r"WindowsPowerShell\v1.0\powershell.exe");
        let args = ["-NoProfile", "-NonInteractive", "-Command", &script];
        let done = Command::new(program).args(args).output().unwrap();
        let said = String::from_utf8_lossy(&done.stderr).replace(&self.password, "...");
        assert!(done.status.success(), "{said}");
        println!("the user: {said}"); // what the command was refused, too
    }
}

impl Drop for User<'_> {
    fn drop(&mut self) {
        for folder in [&self.folders.state, &self.folders.generations] {
            let _ = fs::remove_dir_all(folder);
        }
        let _ = Command::new(system("net.exe"))
            .args(["user", &self.name, "/delete"])
            .output();
    }
}

fn owner(path: &Path) -> String {
    powershell(&format!(
        "(Get-Acl -LiteralPath '{}').Owner",
        path.display()
    ))
}

/// Only administrators may write into the folder itself; what lies in it stays as it is.
fn close(folder: &Path) {
    let closed = "O:BAG:BAD:PAI(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;0x1200a9;;;BU)";
    powershell(&format!(
        "$acl = New-Object System.Security.AccessControl.DirectorySecurity
        $acl.SetSecurityDescriptorSddlForm('{closed}')
        Set-Acl -LiteralPath '{}' -AclObject $acl",
        folder.display()
    ));
}

#[test]
#[ignore = "makes an account and folders for the machine: needs an administrator on a machine kept for tests"]
fn a_folder_that_an_ordinary_user_made_first_is_refused() {
    let folder = |name: &str| PathBuf::from(std::env::var_os(name).unwrap());
    let own = format!("ragon-folders-drill-{}", std::process::id());
    let folders = Folders {
        generations: folder("ProgramFiles").join(&own),
        state: folder("ProgramData").join(&own),
    };
    let root = tempfile::tempdir().unwrap();
    fs::write(root.path().join("ragon-rescue.exe"), "rescue").unwrap();
    let installed = Installed {
        client: Some(root.path().into()),
        node: Some(root.path().join("node")),
        ..Installed::default()
    };
    let place = Place::new(installed, None);
    let layout = place.layout(&folders);
    let prepare = || Machine::new(&folders, &place).prepare_rescue(&layout);
    let user = User::new(&folders);
    let state = &layout.state;
    let index = state.join(r"saved\0.9.12\index.json");
    let make = format!(
        "mkdir \"{0}\\saved\\0.9.12\" \"{0}\\services\" & echo [] > \"{1}\" & echo x > \"{0}\\services\\x.service\"",
        state.display(),
        index.display()
    );

    // Everything is the user's, but for the folder that no user can make.
    fs::create_dir(&folders.generations).unwrap();
    close(&folders.generations);
    user.runs(&make);
    for path in [state, &index] {
        assert!(owner(path).ends_with(&user.name), "{}", owner(path));
    }
    let why = prepare().unwrap_err();
    println!("{why}");
    assert!(
        why.contains("was there before") && why.contains("Nothing was changed"),
        "{why}"
    );
    assert!(owner(state).ends_with(&user.name), "it was taken over");
    assert!(!folders.rescue().exists() && !state.join("place.json").exists());

    // The folder is closed, and what lies in it is still the user's.
    close(state);
    assert!(owner(&state.join("saved")).ends_with(&user.name));
    let why = prepare().unwrap_err();
    println!("{why}");
    assert!(
        why.contains(r"\saved") || why.contains(r"\services"),
        "{why}"
    );
    assert!(!folders.rescue().exists() && !state.join("place.json").exists());

    // Without them the set-up makes its own, and the user gets nothing into it.
    fs::remove_dir_all(state).unwrap();
    fs::remove_dir(&folders.generations).unwrap();
    prepare().unwrap();
    user.runs(&make);
    assert!(!state.join("saved").exists() && !state.join("services").exists());
    prepare().unwrap();
    assert!(folders.rescue().is_file() && state.join("place.json").is_file());
}
