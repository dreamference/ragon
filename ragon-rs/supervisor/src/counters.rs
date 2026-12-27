//! Read access to the performance counters for the node's service account. The engine's memory
//! check before a load (host safety) reads the PDH counter `\GPU Adapter Memory(*)\Dedicated
//! Usage`. A virtual service account (`NT SERVICE\<service>`) may not read performance counters,
//! so on a unified-memory machine the engine judged by host memory alone and refused to start
//! (it said "the adapter's dedicated usage is unreadable"). `server install` therefore adds the
//! service's SID to the built-in Performance Monitor Users group (S-1-5-32-558): the one group
//! that grants reading performance counters and nothing else. `server uninstall` takes it out
//! again. The engine's check itself is unchanged: when the counter stays unreadable it still
//! judges by host memory and refuses a load that does not fit, so host safety is never off.
//!
//! The group is named by its SID and the member by the service SID (S-1-5-80- and the SHA-1 of the
//! upper-cased service name), computed by the script, so the scripts work in every display
//! language and also after the service is gone (a hand-deleted service leaves an orphaned SID in
//! the group, which `remove_script` still finds). The scripts are plain text, built and tested
//! everywhere; only [`grant`] and [`revoke`] run PowerShell.

/// The built-in group Performance Monitor Users.
pub const PERFORMANCE_MONITOR_USERS: &str = "S-1-5-32-558";

/// ADSI's HRESULTs for "already a member" (ERROR_MEMBER_IN_ALIAS) and "not a member"
/// (ERROR_MEMBER_NOT_IN_ALIAS), both a success here: the scripts are idempotent.
const MEMBER_IN_ALIAS: i32 = -2147023518;
const MEMBER_NOT_IN_ALIAS: i32 = -2147023519;

pub(crate) fn ps(text: &str) -> String {
    // PowerShell ends a single-quoted string at any of its four single-quote characters, the
    // typographic ones included (a path under a user named O’Brien), and a doubled one is the
    // escape for itself.
    let mut out = String::from("'");
    for c in text.chars() {
        out.push(c);
        if matches!(c, '\'' | '\u{2018}' | '\u{2019}' | '\u{201A}' | '\u{201B}') {
            out.push(c);
        }
    }
    out.push('\'');
    out
}

/// The lines every script starts with: `$m` is the service SID's ADSI path, `$g` the group.
fn prelude(service: &str) -> String {
    format!(
        "$ErrorActionPreference = 'Stop'; \
         $h = [Security.Cryptography.SHA1]::Create().ComputeHash([Text.Encoding]::Unicode.GetBytes({name}.ToUpperInvariant())); \
         $m = 'WinNT://S-1-5-80-' + ((0..4 | ForEach-Object {{ [BitConverter]::ToUInt32($h, 4 * $_) }}) -join '-'); \
         $n = (New-Object Security.Principal.SecurityIdentifier '{group}').Translate([Security.Principal.NTAccount]).Value.Split('\\')[1]; \
         $g = [ADSI]('WinNT://./' + $n + ',group')",
        name = ps(service),
        group = PERFORMANCE_MONITOR_USERS,
    )
}

/// The script that makes the service's account a member (no error when it already is).
pub fn grant_script(service: &str) -> String {
    format!(
        "{}; try {{ $g.Add($m) }} catch {{ if ($_.Exception.InnerException.HResult -ne {MEMBER_IN_ALIAS}) {{ throw }} }}; exit 0",
        prelude(service)
    )
}

/// The script that takes it out (no error when it is not a member, or the service is gone).
pub fn revoke_script(service: &str) -> String {
    format!(
        "{}; try {{ $g.Remove($m) }} catch {{ if ($_.Exception.InnerException.HResult -ne {MEMBER_NOT_IN_ALIAS}) {{ throw }} }}; exit 0",
        prelude(service)
    )
}

#[cfg(windows)]
fn powershell(script: &str) -> Result<(), String> {
    let out = std::process::Command::new(ragon_safegit::programs::powershell())
        .args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-Command", script])
        .output()
        .map_err(|e| format!("powershell: {e}"))?;
    if out.status.success() {
        Ok(())
    } else {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        Err(format!("Performance Monitor Users: powershell {}: {stderr}", out.status))
    }
}

/// Adds `NT SERVICE\<service>` to Performance Monitor Users (administrator).
#[cfg(windows)]
pub fn grant(service: &str) -> Result<(), String> {
    powershell(&grant_script(service))
}

/// Removes it (administrator).
#[cfg(windows)]
pub fn revoke(service: &str) -> Result<(), String> {
    powershell(&revoke_script(service))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_typographic_quote_in_a_path_cannot_end_the_string() {
        for quote in ['\'', '\u{2018}', '\u{2019}', '\u{201A}', '\u{201B}'] {
            let path = format!("C:\\Users\\O{quote}Brien\\x.exe");
            assert_eq!(ps(&path), format!("'C:\\Users\\O{quote}{quote}Brien\\x.exe'"), "{quote:?}");
        }
        assert_eq!(ps(""), "''");
    }

    #[test]
    fn the_group_and_the_member_are_named_by_sid() {
        for script in [grant_script("ragon-node"), revoke_script("ragon-node")] {
            assert!(script.contains("SecurityIdentifier 'S-1-5-32-558'"), "the group by its SID, in any language");
            assert!(script.contains("'WinNT://S-1-5-80-'"), "the member by the service SID");
            assert!(script.contains("GetBytes('ragon-node'.ToUpperInvariant())"));
            assert!(!script.contains("Performance Monitor Users"), "no localized name");
            assert!(script.ends_with("exit 0"));
        }
        assert!(grant_script("ragon-node").contains("$g.Add($m)") && grant_script("ragon-node").contains("-2147023518"));
        assert!(revoke_script("ragon-node").contains("$g.Remove($m)") && revoke_script("ragon-node").contains("-2147023519"));
    }

    #[test]
    fn a_quote_in_the_name_stays_inside_its_string() {
        assert!(grant_script("a'b").contains("GetBytes('a''b'.ToUpperInvariant())"));
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "changes a local group: run as administrator on a test box with --ignored"]
    fn grant_and_revoke_are_idempotent_and_find_an_orphaned_sid() {
        let name = "ragon-counters-drill";
        let sc = |args: &[&str]| std::process::Command::new("sc.exe").args(args).output().unwrap();
        let _ = sc(&["delete", name]);
        let binary = r"C:\Windows\System32\cmd.exe /c exit 0";
        let account = format!(r"NT SERVICE\{name}");
        assert!(sc(&["create", name, "binPath=", binary, "obj=", &account]).status.success());
        grant(name).unwrap();
        grant(name).unwrap();
        revoke(name).unwrap();
        revoke(name).unwrap();
        grant(name).unwrap();
        assert!(sc(&["delete", name]).status.success());
        revoke(name).unwrap();
        revoke(name).unwrap();
    }
}
