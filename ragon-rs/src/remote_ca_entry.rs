//! The remote-access CA's one entry per node id in the system trust store (spec §4.1, row R17
//! M3 and M1 (c)).
//!
//! The entry is named `ragon-node-<id8>`: the file on Debian, Ubuntu and Fedora, the certificate
//! friendly name on Windows. macOS keeps the label its certificate carries (every node's CA has
//! the same subject), so there the entry is the certificate itself and is found by the SHA-1
//! thumbprint of the CA this client installed for that id (the staged copy under `remote/`).
//! A join or a pin-only rejoin replaces what the id holds; a pin reset removes it. Every function
//! here only builds commands or text; the caller shows and runs them.

use std::path::Path;
use std::path::PathBuf;

use base64::Engine;
use sha1::Digest;

use super::SystemStore;
use super::ca_permitted_names;
use super::one_certificate;

const KEYCHAIN: &str = "/Library/Keychains/System.keychain";

/// The entry's name for node `id`: `ragon-node-<first 8 characters>`.
pub fn entry_name(id: &str) -> String {
    format!("ragon-node-{}", id.chars().take(8).collect::<String>())
}

/// The staged copy of the CA this client installed for `id`, under the join folder.
pub fn staged_file(folder: &Path, id: &str) -> PathBuf {
    folder.join(format!("node-ca-{}.crt", id.chars().take(8).collect::<String>()))
}

/// The SHA-1 thumbprint, upper-case hex, of a single PEM certificate (what `certutil -delstore`
/// and `security delete-certificate -Z` take); None when the text is not exactly one.
pub fn thumbprint(pem: &str) -> Option<String> {
    let text = one_certificate(pem.as_bytes()).ok()?;
    let body: String = text.lines().map(str::trim).filter(|line| !line.starts_with("-----")).collect();
    let der = base64::engine::general_purpose::STANDARD.decode(body).ok()?;
    Some(sha1::Sha1::digest(&der).iter().map(|b| format!("{b:02X}")).collect())
}

fn argv(words: &[&str]) -> Vec<String> {
    words.iter().map(|word| word.to_string()).collect()
}

fn linux_target(store: &SystemStore, id: &str) -> String {
    format!("{}/{}.crt", store.dir.display().to_string().trim_end_matches(['/', '\\']).replace('\\', "/"), entry_name(id))
}

/// The step that takes a certificate held by thumbprint out of macOS's System keychain; nothing
/// happens when it is not there, a refused sudo fails.
fn mac_delete(print: &str) -> Vec<String> {
    argv(&[
        "sudo",
        "sh",
        "-c",
        &format!("if security find-certificate -a -Z {KEYCHAIN} | grep -qi {print}; then security delete-certificate -Z {print} {KEYCHAIN}; fi"),
    ])
}

/// The same for Windows' machine Root store: absent is fine, a refusal (not an administrator) fails.
fn windows_delete(print: &str) -> Vec<String> {
    argv(&[
        &ragon_safegit::programs::powershell().display().to_string(),
        "-NoProfile",
        "-Command",
        &format!("$ErrorActionPreference='Stop'; Get-ChildItem Cert:\\LocalMachine\\Root | Where-Object Thumbprint -eq '{print}' | Remove-Item"),
    ])
}

/// The commands that leave exactly one entry for `id`, holding `new_pem` (the CA at `ca`): the
/// held one with another thumbprint goes first (macOS, Windows; on Linux the file is overwritten).
/// `old_pem` is the CA this client installed for `id` before, if any.
///
/// # Errors
/// An unknown system, a Linux with no store tool, or a CA that is not exactly one certificate.
pub fn install_steps(os: &str, ca: &Path, id: &str, linux_tool: Option<&str>, old_pem: Option<&str>, new_pem: &str) -> Result<Vec<Vec<String>>, String> {
    let ca_text = ca.display().to_string();
    let new_print = thumbprint(new_pem).ok_or("the node's CA is not exactly one PEM certificate")?;
    let old_print = old_pem.and_then(thumbprint).filter(|print| *print != new_print);
    match os {
        "linux" => {
            let store = linux_tool
                .and_then(|tool| SystemStore::for_tool(Path::new("/"), tool))
                .ok_or("this Linux has neither update-ca-certificates nor update-ca-trust")?;
            let update: Vec<&str> = store.update.iter().map(String::as_str).collect();
            Ok(vec![argv(&["sudo", "install", "-m", "0644", &ca_text, &linux_target(&store, id)]), argv(&[&["sudo"][..], &update[..]].concat())])
        }
        "darwin" => {
            let mut steps: Vec<Vec<String>> = old_print.iter().map(|print| mac_delete(print)).collect();
            steps.push(argv(&["sudo", "security", "add-trusted-cert", "-d", "-r", "trustRoot", "-k", KEYCHAIN, &ca_text]));
            Ok(steps)
        }
        "windows" => {
            let mut steps: Vec<Vec<String>> = old_print.iter().map(|print| windows_delete(print)).collect();
            steps.push(argv(&[&ragon_safegit::programs::system("certutil.exe").display().to_string(), "-addstore", "-f", "Root", &ca_text]));
            steps.push(argv(&[
                &ragon_safegit::programs::powershell().display().to_string(),
                "-NoProfile",
                "-Command",
                &format!("$ErrorActionPreference='Stop'; (Get-Item Cert:\\LocalMachine\\Root\\{new_print}).FriendlyName = '{}'", entry_name(id)),
            ]));
            Ok(steps)
        }
        other => Err(format!("remote access is not supported on {other}")),
    }
}

/// The commands that take `id`'s entry out of the system store (the pin reset, F3). Empty when this
/// client installed nothing for the id on macOS or Windows (`old_pem` None).
///
/// # Errors
/// An unknown system or a Linux with no store tool.
pub fn remove_steps(os: &str, id: &str, linux_tool: Option<&str>, old_pem: Option<&str>) -> Result<Vec<Vec<String>>, String> {
    match os {
        "linux" => {
            let store = linux_tool
                .and_then(|tool| SystemStore::for_tool(Path::new("/"), tool))
                .ok_or("this Linux has neither update-ca-certificates nor update-ca-trust")?;
            let mut update: Vec<&str> = store.update.iter().map(String::as_str).collect();
            if update == ["update-ca-certificates"] {
                update.push("--fresh");
            }
            Ok(vec![argv(&["sudo", "rm", "-f", &linux_target(&store, id)]), argv(&[&["sudo"][..], &update[..]].concat())])
        }
        "darwin" => Ok(old_pem.and_then(thumbprint).iter().map(|print| mac_delete(print)).collect()),
        "windows" => Ok(old_pem.and_then(thumbprint).iter().map(|print| windows_delete(print)).collect()),
        other => Err(format!("remote access is not supported on {other}")),
    }
}

/// The administrator commands to print when a root step failed or could not run.
pub fn printable(steps: &[Vec<String>]) -> String {
    steps.iter().map(|step| format!("   {}", step.join(" "))).collect::<Vec<_>>().join("\n")
}

/// Whether `pem`'s CA permits the overlay: an older, wide remote-access CA (`netbird.selfhosted`
/// or the node's own overlay domain). A CA that cannot be read counts as wide.
pub fn is_wide(pem: &str, overlay_domain: &str) -> bool {
    let domain = overlay_domain.to_ascii_lowercase();
    match ca_permitted_names(pem) {
        Ok(names) => names.iter().any(|name| name == "netbird.selfhosted" || (!domain.is_empty() && (*name == domain || domain.ends_with(&format!(".{name}"))))),
        Err(_) => true,
    }
}

/// M1 (c): the one line the launcher prints for a client that still holds an older wide CA for
/// `id`, with the exact administrator commands that replace it; None when the held CA is narrow
/// or none was installed by this client.
pub fn wide_ca_notice(os: &str, id: &str, linux_tool: Option<&str>, held_pem: &str, overlay_domain: &str) -> Option<String> {
    if !is_wide(held_pem, overlay_domain) {
        return None;
    }
    let steps = remove_steps(os, id, linux_tool, Some(held_pem)).ok().filter(|steps| !steps.is_empty())?;
    let admin = if os == "windows" { "in an administrator terminal" } else { "with administrator rights" };
    Some(format!(
        "{}: this computer still holds an older remote-access CA that permits more than the node's control plane, so `ragon web` is not offered over the overlay for it. \
         Join again on the node's network (`ragon node remote join --code <pairing code>`) to replace it, or remove it {admin}:\n{}",
        entry_name(id),
        printable(&steps)
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "7c1e0c7a-58a4-4b0c-9a7e-0d7a54f6b001";

    fn ca_for(hosts: &[&str]) -> String {
        let mut params = rcgen::CertificateParams::default();
        params.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Constrained(0));
        let names = hosts.iter().map(|host| rcgen::GeneralSubtree::DnsName(host.to_string())).collect();
        params.name_constraints = Some(rcgen::NameConstraints { permitted_subtrees: names, excluded_subtrees: vec![] });
        params.self_signed(&rcgen::KeyPair::generate().unwrap()).unwrap().pem()
    }

    fn a() -> String {
        ca_for(&["relay.example.org"])
    }

    fn b() -> String {
        ca_for(&["relay.example.org"])
    }

    #[test]
    fn the_entry_is_named_after_the_first_eight_characters() {
        assert_eq!(entry_name(ID), "ragon-node-7c1e0c7a");
        assert_eq!(staged_file(Path::new("/h/remote"), ID), Path::new("/h/remote/node-ca-7c1e0c7a.crt"));
    }

    #[test]
    fn linux_replaces_one_file_and_removal_deletes_it() {
        let ca = Path::new("/h/remote/node-ca-7c1e0c7a.crt");
        let install = install_steps("linux", ca, ID, Some("update-ca-certificates"), None, &a()).unwrap();
        assert_eq!(install[0], ["sudo", "install", "-m", "0644", "/h/remote/node-ca-7c1e0c7a.crt", "/usr/local/share/ca-certificates/ragon-node-7c1e0c7a.crt"]);
        let remove = remove_steps("linux", ID, Some("update-ca-trust"), None).unwrap();
        assert_eq!(remove[0], ["sudo", "rm", "-f", "/etc/pki/ca-trust/source/anchors/ragon-node-7c1e0c7a.crt"]);
        assert_eq!(remove[1], ["sudo", "update-ca-trust", "extract"]);
        assert_eq!(remove_steps("linux", ID, Some("update-ca-certificates"), None).unwrap()[1], ["sudo", "update-ca-certificates", "--fresh"]);
        assert!(remove_steps("linux", ID, None, None).is_err());
    }

    #[test]
    fn a_different_held_ca_is_deleted_before_the_new_one_is_added() {
        let ca = Path::new("/h/node-ca.crt");
        let (old, new) = (a(), b());
        let (old_print, new_print) = (thumbprint(&old).unwrap(), thumbprint(&new).unwrap());
        assert_ne!(old_print, new_print);
        let mac = install_steps("darwin", ca, ID, None, Some(&old), &new).unwrap();
        assert_eq!(mac.len(), 2);
        assert!(mac[0].last().unwrap().contains(&format!("security delete-certificate -Z {old_print} {KEYCHAIN}")));
        assert_eq!(mac[1][..4], ["sudo", "security", "add-trusted-cert", "-d"]);
        let windows = install_steps("windows", ca, ID, None, Some(&old), &new).unwrap();
        assert_eq!(windows.len(), 3);
        assert!(windows[0].last().unwrap().contains(&old_print));
        assert_eq!(windows[1], [ragon_safegit::programs::system("certutil.exe").display().to_string().as_str(), "-addstore", "-f", "Root", "/h/node-ca.crt"]);
        assert!(windows[2].last().unwrap().contains(&format!("{new_print}).FriendlyName = 'ragon-node-7c1e0c7a'")));
        // The same CA again, or none held: nothing to delete, still one entry afterwards.
        assert_eq!(install_steps("darwin", ca, ID, None, Some(&new), &new).unwrap().len(), 1);
        assert_eq!(install_steps("windows", ca, ID, None, None, &new).unwrap().len(), 2);
    }

    #[test]
    fn an_older_wide_ca_gets_the_exact_removal_commands() {
        let wide = ca_for(&["relay.example.org", "netbird.selfhosted"]);
        let narrow = a();
        assert!(is_wide(&wide, "netbird.selfhosted") && !is_wide(&narrow, "netbird.selfhosted"));
        let linux = wide_ca_notice("linux", ID, Some("update-ca-certificates"), &wide, "netbird.selfhosted").unwrap();
        assert!(linux.contains("ragon-node-7c1e0c7a") && linux.contains("`ragon web` is not offered"), "{linux}");
        assert!(linux.contains("sudo rm -f /usr/local/share/ca-certificates/ragon-node-7c1e0c7a.crt") && linux.contains("sudo update-ca-certificates --fresh"), "{linux}");
        let mac = wide_ca_notice("darwin", ID, None, &wide, "netbird.selfhosted").unwrap();
        assert!(mac.contains(&thumbprint(&wide).unwrap()), "{mac}");
        assert!(wide_ca_notice("linux", ID, Some("update-ca-certificates"), &narrow, "netbird.selfhosted").is_none());
    }

    #[test]
    fn a_reset_removes_what_was_installed_and_nothing_else() {
        let held = a();
        let print = thumbprint(&held).unwrap();
        assert!(remove_steps("darwin", ID, None, Some(&held)).unwrap()[0].last().unwrap().contains(&print));
        assert!(remove_steps("windows", ID, None, Some(&held)).unwrap()[0].last().unwrap().contains(&print));
        assert!(remove_steps("darwin", ID, None, None).unwrap().is_empty());
        assert!(remove_steps("freebsd", ID, None, None).is_err());
    }

    #[test]
    fn an_install_refuses_what_it_cannot_do_before_any_step_is_built() {
        let ca = Path::new("/h/node-ca.crt");
        assert!(thumbprint("not a certificate").is_none());
        assert!(thumbprint(&format!("{}{}", a(), b())).is_none(), "two certificates are not one pin");
        let bad = install_steps("darwin", ca, ID, None, None, "garbage").unwrap_err();
        assert!(bad.contains("not exactly one PEM certificate"), "{bad}");
        let none = install_steps("linux", ca, ID, None, None, &a()).unwrap_err();
        assert!(none.contains("update-ca-certificates"), "{none}");
        let unknown = install_steps("freebsd", ca, ID, None, None, &a()).unwrap_err();
        assert!(unknown.contains("not supported on freebsd"), "{unknown}");
        assert!(install_steps("linux", ca, ID, Some("no-such-tool"), None, &a()).is_err());
    }

    #[test]
    fn an_unreadable_held_ca_is_wide_and_the_overlay_domain_counts_by_suffix() {
        assert!(is_wide("garbage", "overlay.example.net"));
        let by_suffix = ca_for(&["example.net"]);
        assert!(is_wide(&by_suffix, "Node.Overlay.Example.NET"), "a permitted parent of the overlay domain is wide");
        assert!(!is_wide(&by_suffix, ""), "an empty overlay domain matches nothing");
        assert!(!is_wide(&by_suffix, "example.org"));
        assert!(!is_wide(&ca_for(&["other.net"]), "notother.net"), "a suffix needs a dot boundary");
    }

    #[test]
    fn the_wide_notice_names_the_right_terminal_and_stays_silent_when_it_cannot_remove() {
        let wide = ca_for(&["netbird.selfhosted"]);
        let windows = wide_ca_notice("windows", ID, None, &wide, "").unwrap();
        assert!(windows.contains("in an administrator terminal") && windows.contains(&thumbprint(&wide).unwrap()), "{windows}");
        let mac = wide_ca_notice("darwin", ID, None, &wide, "").unwrap();
        assert!(mac.contains("with administrator rights"), "{mac}");
        assert!(wide_ca_notice("linux", ID, None, &wide, "").is_none(), "no store tool: no commands to print");
        assert!(wide_ca_notice("freebsd", ID, None, &wide, "").is_none());
        assert_eq!(printable(&[argv(&["a", "b"]), argv(&["c"])]), "   a b\n   c");
    }
}
