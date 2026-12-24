//! The rules of a kept version in the real firewall of Windows (tracker #217). The rules here are for
//! programs that do not exist, so they open and close nothing.
#![cfg(windows)]

#[expect(dead_code, reason = "the other tests of Windows use the rest")]
mod windows;

use ragon_update_rollback::machine::{Machine, Place};
use ragon_update_rollback::{Folders, Host, Installed};
use std::fs;
use windows::{plain, powershell};

/// What the firewall says about each rule of this test, but for its own name.
fn rules(mark: &str) -> Vec<String> {
    let script = format!(
        "Get-NetFirewallRule -PolicyStore PersistentStore -DisplayName '{mark}*' | ForEach-Object {{
            $port = $_ | Get-NetFirewallPortFilter; $from = $_ | Get-NetFirewallAddressFilter
            ($_ | Get-NetFirewallApplicationFilter).Program, $_.DisplayName, $_.Direction, $_.Action, $_.Enabled,
                $_.Profile, $port.Protocol, $port.LocalPort, $from.RemoteAddress, $_.Name -join '|' }}"
    );
    let mut found: Vec<String> = powershell(&script).lines().map(str::to_owned).collect();
    found.sort();
    found
}

/// The rules of the program `program`, without its path and without their own names.
fn of(rules: &[String], program: &str) -> Vec<String> {
    let start = format!("{program}|").to_lowercase();
    let own = rules
        .iter()
        .filter(|rule| rule.to_lowercase().starts_with(&start));
    own.map(|rule| rule[start.len()..].rsplit_once('|').unwrap().0.to_owned())
        .collect()
}

/// The rules are gone again, however the test ends.
struct Clean(String);

impl Drop for Clean {
    fn drop(&mut self) {
        powershell(&format!(
            "Get-NetFirewallRule -PolicyStore PersistentStore -DisplayName '{}*' -ErrorAction SilentlyContinue | Remove-NetFirewallRule",
            self.0
        ));
    }
}

#[test]
#[ignore = "changes the firewall: needs an administrator on a machine kept for tests"]
fn the_real_firewall_takes_the_rules_of_a_kept_version_and_gives_them_back() {
    let root = tempfile::tempdir().unwrap();
    // A name that a pattern or a code page would change.
    let base = plain(root.path()).join("n\u{f6}de [1] it's");
    let current = base.join(r"Ragon\current");
    fs::create_dir_all(&current).unwrap();
    let folders = Folders {
        generations: base.join("generations"),
        state: base.join("state"),
    };
    let installed = Installed {
        node: Some(base.join("Ragon")),
        ..Installed::default()
    };
    let place = Place::new(installed, None);
    let layout = place.layout(&folders);
    let mark = format!("Ragon-Test-217-{}", std::process::id());
    let _clean = Clean(mark.clone());
    let program = |folder: &std::path::Path, name: &str| {
        let path = folder.join("bin").join(name);
        path.to_str().unwrap().to_owned()
    };
    let old = |name: &str| program(&current, name);
    let kept = |id: &str, name: &str| program(&layout.generation(id).join("node"), name);
    // The console may not carry the letter, so the script names it by its number.
    let quoted = |path: String| path.replace('\'', "''").replace('\u{f6}', "'+[char]0xf6+'");
    powershell(&format!(
        "$ErrorActionPreference = 'Stop'
        New-NetFirewallRule -Name '{mark} [web]' -DisplayName '{mark} web' -Direction Inbound -Action Allow -Profile Private,Domain -Protocol TCP -LocalPort 18999 -RemoteAddress LocalSubnet -Program ('{}') | Out-Null
        New-NetFirewallRule -Name 'Ragon-Node-{mark}-SC-other-block-outbound.0a1b' -DisplayName '{mark} block' -Direction Outbound -Action Block -Program ('{}') | Out-Null",
        quoted(old("ragon.exe")),
        quoted(old("other.exe")),
    ));
    let before = rules(&mark);
    assert_eq!(before.len(), 2, "{before:?}");

    let mut machine = Machine::new(&folders, &place);
    machine
        .open_firewall(None, &layout.generation("1"))
        .unwrap();
    machine
        .open_firewall(Some(&layout.generation("1")), &layout.generation("2"))
        .unwrap();
    let now = rules(&mark);
    assert_eq!(now.len(), 6, "{now:?}");
    // The console prints `?` for the letter, or the letter itself: compare what follows the path.
    let tail = |path: &str| path.rsplit_once("it's").unwrap().1.to_owned();
    let short: Vec<String> = now.iter().map(|rule| tail(rule)).collect();
    for name in ["ragon.exe", "other.exe"] {
        let wanted = of(&short, &tail(&old(name)));
        assert_eq!(wanted.len(), 1, "{now:?}");
        for id in ["1", "2"] {
            assert_eq!(of(&short, &tail(&kept(id, name))), wanted, "{now:?}");
        }
    }

    // The names by which the supervisor finds the rules that confine a sidecar (its src/confine.rs).
    let confining = powershell(&format!(
        "@(Get-NetFirewallRule -PolicyStore ActiveStore | Where-Object {{ $_.Name -like 'Ragon-Node-*-SC-*-block-*' -and $_.DisplayName -like '{mark}*' }}).Count"
    ));
    assert_eq!(confining, "3");

    let gone = layout.generation("1");
    machine
        .close_firewall(&[gone], Some(&layout.generation("2")))
        .unwrap();
    assert_eq!(rules(&mark).len(), 4);
    machine
        .close_firewall(&[layout.generation("2")], None)
        .unwrap();
    assert_eq!(rules(&mark), before);
}
