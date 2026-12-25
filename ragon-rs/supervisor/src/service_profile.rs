//! The profile of a service's virtual account. Windows makes `C:\Windows\ServiceProfiles\<service>`
//! the first time the service starts as `NT SERVICE\<service>` and never removes it, so a
//! `server uninstall` that leaves it leaves 78 files and a Win32_UserProfile record per name that
//! was ever installed (tracker #2365). The scripts are plain text, built and tested everywhere;
//! only [`remove`] runs PowerShell.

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

fn ps(text: &str) -> String {
    format!("'{}'", text.replace('\'', "''"))
}

/// The script that deletes the profile record of the account of `service` (and the folder with it):
/// the record whose LocalPath is exactly that folder, found in the list Windows keeps, never a path
/// built by hand. No error when there is none. None when the name is not a folder name.
pub fn remove_script(service: &str) -> Option<String> {
    profile_path("C:\\Windows", service)?;
    Some(format!(
        "$ErrorActionPreference = 'Stop'; \
         $path = [IO.Path]::Combine($env:SystemRoot, 'ServiceProfiles', {name}); \
         Get-CimInstance -ClassName Win32_UserProfile | Where-Object {{ $_.LocalPath -ieq $path -and -not $_.Special }} | Remove-CimInstance; exit 0",
        name = ps(service)
    ))
}

/// What `server uninstall` says when the profile could not be taken away.
pub fn stays_message(service: &str, why: &str) -> String {
    format!(
        "the profile of the service account stays: C:\\Windows\\ServiceProfiles\\{service} ({why}); \
         it goes with Remove-CimInstance on its Win32_UserProfile after a restart of the machine"
    )
}

/// Removes the profile (administrator; the service is already gone, so nothing of it is running).
#[cfg(windows)]
pub fn remove(service: &str) -> Result<(), String> {
    let script = remove_script(service).ok_or_else(|| format!("{service} is not a folder name"))?;
    let out = std::process::Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-Command", &script])
        .output()
        .map_err(|e| format!("powershell: {e}"))?;
    if out.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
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
        assert!(script.contains("$_.LocalPath -ieq $path") && script.contains("-not $_.Special"));
        assert!(script.ends_with("exit 0"));
        assert!(remove_script("a'b").unwrap().contains("'a''b'"), "a quote stays inside its string");
    }

    #[test]
    fn the_message_says_where_it_stays_and_what_removes_it() {
        let said = stays_message("ragon-node", "in use");
        assert!(said.contains("ServiceProfiles\\ragon-node") && said.contains("Remove-CimInstance") && said.contains("in use"));
    }
}
