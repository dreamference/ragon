//! This machine's name, as the node reports it (the advertisement, `ragon node id`, a job's first
//! line). On Windows that is the DNS host name, not `COMPUTERNAME`: the latter is the NetBIOS name,
//! which Windows cuts to 15 characters, so a node named `build-box-west-2` advertised itself as
//! `build-box-west` (the hyphen cut too) and two such boxes could share a name.

/// The host name, or None when the system does not say.
pub fn host_name() -> Option<String> {
    #[cfg(windows)]
    let name = dns_host_name().or_else(|| std::env::var("COMPUTERNAME").ok());
    // A Mac has no such files and a login command no HOSTNAME.
    #[cfg(target_os = "macos")]
    let name = gethostname();
    #[cfg(not(any(windows, target_os = "macos")))]
    let name = std::fs::read_to_string("/proc/sys/kernel/hostname")
        .or_else(|_| std::fs::read_to_string("/etc/hostname"))
        .ok()
        .or_else(|| std::env::var("HOSTNAME").ok());
    name.map(|n| n.trim().to_string()).filter(|n| !n.is_empty())
}

/// The name `hostname` prints.
#[cfg(target_os = "macos")]
fn gethostname() -> Option<String> {
    unsafe extern "C" {
        fn gethostname(name: *mut std::ffi::c_char, len: usize) -> i32;
    }
    let mut buf = [0u8; 256];
    // SAFETY: the buffer is valid for its length.
    if unsafe { gethostname(buf.as_mut_ptr().cast(), buf.len()) } != 0 {
        return None;
    }
    let end = buf.iter().position(|b| *b == 0).unwrap_or(buf.len());
    Some(String::from_utf8_lossy(&buf[..end]).into_owned())
}

/// `GetComputerNameExW(ComputerNameDnsHostname)`: up to 63 characters, the case as set.
#[cfg(windows)]
fn dns_host_name() -> Option<String> {
    use windows_sys::Win32::System::SystemInformation::{ComputerNameDnsHostname, GetComputerNameExW};
    let mut size: u32 = 0;
    // SAFETY: a null buffer with size 0 asks for the size (ERROR_MORE_DATA), writing only `size`.
    unsafe { GetComputerNameExW(ComputerNameDnsHostname, std::ptr::null_mut(), &mut size) };
    if size == 0 {
        return None;
    }
    let mut buffer = vec![0u16; size as usize];
    // SAFETY: `buffer` holds `size` UTF-16 units, the size the first call asked for.
    if unsafe { GetComputerNameExW(ComputerNameDnsHostname, buffer.as_mut_ptr(), &mut size) } == 0 {
        return None;
    }
    buffer.truncate(size as usize);
    Some(String::from_utf16_lossy(&buffer))
}

#[cfg(test)]
mod tests {
    #[cfg(any(windows, target_os = "linux"))]
    #[test]
    fn the_host_has_a_name() {
        let name = super::host_name().expect("a host name");
        assert!(!name.is_empty() && name.trim() == name);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn on_a_mac_it_is_what_hostname_prints() {
        let out = std::process::Command::new("/bin/hostname").output().unwrap();
        let printed = String::from_utf8(out.stdout).unwrap().trim().to_string();
        assert_eq!(super::host_name(), Some(printed));
    }

    #[cfg(windows)]
    #[test]
    fn on_windows_it_is_the_dns_name_which_starts_with_the_netbios_one() {
        let name = super::host_name().unwrap().to_ascii_uppercase();
        let netbios = std::env::var("COMPUTERNAME").unwrap().to_ascii_uppercase();
        assert!(name.len() >= netbios.len() && name.starts_with(netbios.trim_end_matches('-')), "{name} / {netbios}");
    }
}
