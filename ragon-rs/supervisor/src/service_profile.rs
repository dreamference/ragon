//! The profile of a service's virtual account. Windows makes `C:\Windows\ServiceProfiles\<service>`
//! the first time the service starts as `NT SERVICE\<service>` and never removes it, so a
//! `server uninstall` that leaves it leaves 78 files and a Win32_UserProfile record per name that
//! was ever installed (tracker #2365). The scripts are plain text, built and tested everywhere;
//! only [`remove`] runs PowerShell.

use crate::counters::ps;
use crate::model_inbox::service_sid;

/// Where the profile of the service's account lies below `system_root`, or None for a service
/// name that is not one folder name (no separator, no `..`, no drive, no trailing dot or space):
/// nothing else may be chosen from a name.
pub fn profile_path(system_root: &str, service: &str) -> Option<String> {
    let clean = !service.is_empty()
        && service != "."
        && service != ".."
        && !service.ends_with(['.', ' '])
        && !service.contains(['\\', '/', ':', '*', '?', '"', '<', '>', '|'])
        && !service.chars().any(char::is_control);
    clean.then(|| format!("{}\\ServiceProfiles\\{service}", system_root.trim_end_matches('\\')))
}

/// What became of the profile.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Removed,
    /// There was none.
    Absent,
    /// Something is there that is not surely this account's own profile; it was left alone.
    NotSurelyOurs,
}

/// The script that deletes the profile of the virtual account of `service`, record and folder, and
/// prints an [`Outcome`]. It deletes only the one record that has both that folder and the account's
/// own SID: another account's profile may lie at that path (#2846), and two records may share it.
/// Windows can hold the account's registry a moment after the service ended, so it tries for ten
/// seconds. None when the name is not a folder name.
pub fn remove_script(service: &str) -> Option<String> {
    profile_path("C:\\Windows", service)?;
    Some(format!(
        "$ErrorActionPreference = 'Stop'; try {{ \
         $path = [IO.Path]::Combine($env:SystemRoot, 'ServiceProfiles', {name}); $sid = {sid}; \
         $near = {{ Get-CimInstance -ClassName Win32_UserProfile | Where-Object {{ $_.LocalPath -ieq $path -or $_.SID -eq $sid }} }}; \
         $found = @(& $near); \
         $own = @($found | Where-Object {{ $_.LocalPath -ieq $path -and $_.SID -eq $sid -and -not $_.Special }}); \
         if ($found.Count -eq 0 -and -not (Test-Path -LiteralPath $path)) {{ 'absent'; exit 0 }}; \
         if ($found.Count -ne 1 -or $own.Count -ne 1) {{ 'not-surely-ours'; exit 0 }}; \
         $why = 'the folder is still there'; \
         for ($i = 0; $i -lt 10; $i++) {{ \
         if ($i) {{ Start-Sleep -Seconds 1 }}; \
         if (@(& $near).Count) {{ try {{ $own | Remove-CimInstance }} catch {{ $why = $_.Exception.Message }} }}; \
         if (-not @(& $near).Count -and -not (Test-Path -LiteralPath $path)) {{ 'removed'; exit 0 }} }}; \
         throw $why }} catch {{ [Console]::Error.WriteLine($_.Exception.Message); exit 1 }}",
        name = ps(service),
        sid = ps(&service_sid(service)),
    ))
}

/// The [`Outcome`] the script printed; None for anything else.
pub fn outcome(printed: &str) -> Option<Outcome> {
    match printed.trim() {
        "removed" => Some(Outcome::Removed),
        "absent" => Some(Outcome::Absent),
        "not-surely-ours" => Some(Outcome::NotSurelyOurs),
        _ => None,
    }
}

/// What `server uninstall` says of the profile of `service`; None when there was none.
pub fn message(system_root: &str, service: &str, done: &Result<Outcome, String>) -> Option<String> {
    let path = profile_path(system_root, service).unwrap_or_else(|| format!("(no folder: {service})"));
    match done {
        Ok(Outcome::Removed) => Some(format!("removed the profile of the service account: {path}")),
        Ok(Outcome::Absent) => None,
        Ok(Outcome::NotSurelyOurs) => {
            Some(format!("{path} stays: Windows does not list it as the profile of NT SERVICE\\{service} alone, so it may be another account's"))
        }
        Err(why) => Some(format!(
            "the profile of the service account stays: {path} ({why}); after a restart of the machine this removes it, in an elevated PowerShell: \
             Get-CimInstance Win32_UserProfile | Where-Object SID -eq '{}' | Remove-CimInstance",
            service_sid(service)
        )),
    }
}

/// `%SystemRoot%`.
#[cfg(windows)]
pub fn system_root() -> String {
    std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".into())
}

/// Removes the profile (administrator). Only for a service that was Ragon's, ran as its own virtual
/// account and is gone by now.
#[cfg(windows)]
pub fn remove(service: &str) -> Result<Outcome, String> {
    let script = remove_script(service).ok_or_else(|| format!("{service} is not a folder name"))?;
    let out = std::process::Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-Command", &script])
        .output()
        .map_err(|e| format!("powershell: {e}"))?;
    let said = String::from_utf8_lossy(&out.stderr).trim().to_string();
    match outcome(&String::from_utf8_lossy(&out.stdout)) {
        Some(outcome) if out.status.success() => Ok(outcome),
        _ if said.is_empty() => Err(format!("powershell {}", out.status)),
        _ => Err(said),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_profile_is_the_folder_of_the_service_name_below_service_profiles() {
        assert_eq!(profile_path("C:\\Windows", "ragon-t1968-node").as_deref(), Some("C:\\Windows\\ServiceProfiles\\ragon-t1968-node"));
        assert_eq!(profile_path("D:\\WINNT\\", "ragon-node").as_deref(), Some("D:\\WINNT\\ServiceProfiles\\ragon-node"));
    }

    #[test]
    fn a_name_that_is_not_one_folder_name_chooses_nothing() {
        for bad in ["", ".", "..", "a\\b", "a/b", "..\\Users", "C:", "x.", "x ", "a|b", "a\u{7}b"] {
            assert_eq!(profile_path("C:\\Windows", bad), None, "{bad:?}");
            assert_eq!(remove_script(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn the_script_takes_the_record_of_exactly_that_folder() {
        let script = remove_script("ragon-node").unwrap();
        assert!(script.contains("Win32_UserProfile") && script.contains("Remove-CimInstance"));
        assert!(script.contains("[IO.Path]::Combine($env:SystemRoot, 'ServiceProfiles', 'ragon-node')"));
        assert!(script.contains("$_.LocalPath -ieq $path") && script.contains("-not $_.Special") && !script.contains('"'));
        assert!(remove_script("a'b").unwrap().contains("'a''b'"), "a quote stays inside its string");
    }

    #[test]
    fn no_quote_character_in_a_name_ends_its_string() {
        // Windows PowerShell ends a single-quoted string at each of these five (#2845).
        for quote in ['\'', '\u{2018}', '\u{2019}', '\u{201A}', '\u{201B}'] {
            let script = remove_script(&format!("a{quote}; Remove-Item x; {quote}b")).unwrap();
            assert!(script.contains(&format!("'a{quote}{quote}; Remove-Item x; {quote}{quote}b'")), "{quote:?}: {script}");
        }
    }

    #[test]
    fn the_script_takes_no_profile_but_the_virtual_accounts() {
        // Another account's profile may lie at the same path (#2846).
        let script = remove_script("ragon-node").unwrap();
        assert!(script.contains(&format!("'{}'", crate::model_inbox::service_sid("ragon-node"))), "{script}");
        assert!(script.contains("$_.LocalPath -ieq $path -and $_.SID -eq $sid"), "{script}");
    }

    #[test]
    fn what_is_said_names_the_folder_and_only_what_happened() {
        let said = |done| message("D:\\WINNT", "ragon-node", &done);
        let stays = said(Err("in use".into())).unwrap();
        assert!(stays.contains("D:\\WINNT\\ServiceProfiles\\ragon-node") && stays.contains("in use"), "{stays}");
        assert!(stays.contains(&service_sid("ragon-node")) && stays.contains("Remove-CimInstance"), "{stays}");
        assert!(said(Ok(Outcome::Removed)).unwrap().starts_with("removed"));
        assert_eq!(said(Ok(Outcome::Absent)), None, "nothing was removed");
        // Not a word on how to delete what may be another account's.
        let other = said(Ok(Outcome::NotSurelyOurs)).unwrap();
        assert!(other.contains("stays") && !other.contains("Remove-CimInstance"), "{other}");
    }

    #[test]
    fn only_the_scripts_own_words_are_an_outcome() {
        assert_eq!(outcome("removed\r\n"), Some(Outcome::Removed));
        assert_eq!(outcome("absent\r\n"), Some(Outcome::Absent));
        assert_eq!(outcome("not-surely-ours\r\n"), Some(Outcome::NotSurelyOurs));
        for other in ["", "removed\r\nabsent", "an error"] {
            assert_eq!(outcome(other), None, "{other:?}");
        }
    }
}
