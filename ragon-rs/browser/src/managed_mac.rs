//! The administrator's `UserDataDir` policy on macOS. Chromium applies it over `--user-data-dir`
//! while it starts, so it would open another profile than the one the launcher prepared and locked.

use std::ffi::{CStr, c_char, c_void};
use std::fs::File;
use std::io::{self, Read};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

type Ref = *const c_void;

const UTF8: u32 = 0x0800_0100;

/// Where the browsers a script may start look for their policies: those `status.rs` knows, and
/// the one `ragon-admin browser install` installs.
const KNOWN_DOMAINS: [&str; 8] = [
    "com.google.Chrome",
    "com.google.chrome.for.testing",
    "org.chromium.Chromium",
    "com.brave.Browser",
    "com.brave.Browser.beta",
    "com.brave.Browser.nightly",
    "com.microsoft.Edge",
    "com.vivaldi.Vivaldi",
];

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFStringCreateWithBytes(
        allocator: Ref,
        bytes: *const u8,
        length: isize,
        encoding: u32,
        external: u8,
    ) -> Ref;
    fn CFStringGetCString(string: Ref, buffer: *mut c_char, size: isize, encoding: u32) -> u8;
    fn CFURLCreateFromFileSystemRepresentation(
        allocator: Ref,
        path: *const u8,
        length: isize,
        directory: u8,
    ) -> Ref;
    fn CFBundleCreate(allocator: Ref, url: Ref) -> Ref;
    fn CFBundleGetIdentifier(bundle: Ref) -> Ref;
    fn CFPreferencesAppValueIsForced(key: Ref, application: Ref) -> u8;
    fn CFRelease(object: Ref);
}

/// An object this module created, released at the end.
struct Owned(Ref);

impl Owned {
    fn new(object: Ref) -> Option<Self> {
        (!object.is_null()).then_some(Self(object))
    }

    fn string(text: &str) -> Option<Self> {
        // SAFETY: the bytes outlive the call, which copies them.
        Self::new(unsafe {
            CFStringCreateWithBytes(
                std::ptr::null(),
                text.as_ptr(),
                text.len() as isize,
                UTF8,
                0,
            )
        })
    }
}

impl Drop for Owned {
    fn drop(&mut self) {
        // SAFETY: a non-null object that a Create function gave to this value alone.
        unsafe { CFRelease(self.0) };
    }
}

/// Where Chromium looks for its policies: its bundle's identifier, and one name for every channel
/// of Google Chrome. `None` for a program outside a bundle.
fn policy_domain(executable: &Path) -> Option<String> {
    // The installed browser is a link from outside its bundle.
    let resolved = executable.canonicalize().unwrap_or_default();
    let bundle = resolved
        .ancestors()
        .chain(executable.ancestors())
        .find(|path| path.extension().is_some_and(|extension| extension == "app"))?;
    let path = bundle.as_os_str().as_bytes();
    let mut name = [0 as c_char; 256];
    // SAFETY: every object is checked before its use; the identifier belongs to the bundle, which
    // lives until the end of this function, and a copied string ends with a NUL inside `name`.
    let identifier = unsafe {
        let url = Owned::new(CFURLCreateFromFileSystemRepresentation(
            std::ptr::null(),
            path.as_ptr(),
            path.len() as isize,
            1,
        ))?;
        let bundle = Owned::new(CFBundleCreate(std::ptr::null(), url.0))?;
        let identifier = CFBundleGetIdentifier(bundle.0);
        if identifier.is_null()
            || CFStringGetCString(identifier, name.as_mut_ptr(), name.len() as isize, UTF8) == 0
        {
            return None;
        }
        CStr::from_ptr(name.as_ptr()).to_str().ok()?.to_string()
    };
    Some(if identifier.starts_with("com.google.Chrome") {
        "com.google.Chrome".into()
    } else {
        identifier
    })
}

#[cfg(test)]
std::thread_local! {
    pub(crate) static TEST_FORCED_DOMAIN: std::cell::Cell<Option<&'static str>> =
        const { std::cell::Cell::new(None) };
}

fn is_script(executable: &Path) -> bool {
    let mut start = [0; 2];
    File::open(executable).and_then(|mut file| file.read_exact(&mut start)).is_ok()
        && start == *b"#!"
}

fn is_forced(domain: &str) -> bool {
    #[cfg(test)]
    if TEST_FORCED_DOMAIN.with(|forced| forced.get() == Some(domain)) {
        return true;
    }
    let (Some(key), Some(domain)) = (Owned::string("UserDataDir"), Owned::string(domain)) else {
        return false;
    };
    // SAFETY: both are live strings.
    unsafe { CFPreferencesAppValueIsForced(key.0, domain.0) != 0 }
}

/// Refuses a browser whose profile directory the administrator chose.
pub(crate) fn require_own_profile(executable: &Path) -> io::Result<()> {
    require_unforced(executable, is_forced)
}

fn require_unforced(executable: &Path, is_forced: impl Fn(&str) -> bool) -> io::Result<()> {
    let own = policy_domain(executable);
    if own.as_deref().is_some_and(&is_forced) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "This Mac's administrator set the browser's profile folder (the policy UserDataDir), so the clean browser cannot use its own",
        ));
    }
    // A script, or a program outside a bundle, does not show which browser it starts.
    if (own.is_none() || is_script(executable))
        && let Some(domain) = KNOWN_DOMAINS.into_iter().find(|domain| is_forced(domain))
    {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!(
                "This Mac's administrator set a browser's profile folder (the policy UserDataDir of {domain}), and the clean browser's program is a script or lies outside an app, so it may start that browser. Set RAGON_BROWSER_EXECUTABLE to the program inside the app of a browser without that policy, for example /Applications/Chromium.app/Contents/MacOS/Chromium"
            ),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::fs;

    #[test]
    fn a_forced_profile_folder_is_looked_up_where_the_browser_looks() {
        let root = tempfile::tempdir().unwrap();
        for (identifier, domain) in [
            ("com.google.Chrome", "com.google.Chrome"),
            ("com.google.Chrome.beta", "com.google.Chrome"),
            (
                "com.google.chrome.for.testing",
                "com.google.chrome.for.testing",
            ),
            ("org.chromium.Chromium", "org.chromium.Chromium"),
        ] {
            let contents = root.path().join(format!("{identifier}.app/Contents"));
            fs::create_dir_all(contents.join("MacOS")).unwrap();
            fs::write(
                contents.join("Info.plist"),
                format!("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<plist version=\"1.0\"><dict><key>CFBundleIdentifier</key><string>{identifier}</string></dict></plist>\n"),
            )
            .unwrap();
            let executable = contents.join("MacOS/browser");
            let asked = RefCell::new(Vec::new());
            let forced = require_unforced(&executable, |domain| {
                asked.borrow_mut().push(domain.to_string());
                true
            });
            assert_eq!(forced.unwrap_err().kind(), io::ErrorKind::PermissionDenied);
            assert_eq!(*asked.borrow(), [domain]);
            require_unforced(&executable, |_| false).unwrap();
        }
        // A program outside a bundle has no policies of its own, but may start a browser with some.
        require_unforced(&root.path().join("chromium"), |domain| {
            !KNOWN_DOMAINS.contains(&domain)
        })
        .unwrap();
        assert!(require_unforced(&root.path().join("chromium"), |_| true).is_err());
        assert!(!is_forced("ai.dreamference.no-such-application"));
    }

    #[test]
    fn a_forced_profile_folder_is_found_through_a_link_to_the_browser() {
        let root = tempfile::tempdir().unwrap();
        let contents = root.path().join("browser.app/Contents");
        fs::create_dir_all(contents.join("MacOS")).unwrap();
        fs::write(
            contents.join("Info.plist"),
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<plist version=\"1.0\"><dict><key>CFBundleIdentifier</key><string>com.google.chrome.for.testing</string></dict></plist>\n",
        )
        .unwrap();
        fs::write(contents.join("MacOS/browser"), "").unwrap();
        // As `ragon-admin browser install` leaves it: a link outside the bundle.
        let link = root.path().join("chromium");
        std::os::unix::fs::symlink("browser.app/Contents/MacOS/browser", &link).unwrap();
        assert_eq!(
            policy_domain(&link).as_deref(),
            Some("com.google.chrome.for.testing")
        );
        let forced = require_unforced(&link, |domain| domain == "com.google.chrome.for.testing");
        assert_eq!(forced.unwrap_err().kind(), io::ErrorKind::PermissionDenied);
        require_unforced(&link, |_| false).unwrap();
    }

    #[test]
    fn a_script_is_refused_when_any_known_browser_has_a_forced_profile_folder() {
        let root = tempfile::tempdir().unwrap();
        let contents = root.path().join("wrapper.app/Contents");
        fs::create_dir_all(contents.join("MacOS")).unwrap();
        fs::write(
            contents.join("Info.plist"),
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<plist version=\"1.0\"><dict><key>CFBundleIdentifier</key><string>org.example.wrapper</string></dict></plist>\n",
        )
        .unwrap();
        let bundled = contents.join("MacOS/wrapper");
        let bare = root.path().join("wrapper.sh");
        for script in [&bundled, &bare] {
            fs::write(script, "#!/bin/sh\nexec /the/browser \"$@\"\n").unwrap();
            if script == &bundled {
                assert_eq!(policy_domain(script).as_deref(), Some("org.example.wrapper"));
            }
            for forced in [
                "com.google.Chrome",
                "com.google.chrome.for.testing",
                "org.chromium.Chromium",
                "com.brave.Browser",
                "com.brave.Browser.beta",
                "com.brave.Browser.nightly",
                "com.microsoft.Edge",
                "com.vivaldi.Vivaldi",
            ] {
                let error = require_unforced(script, |domain| domain == forced).unwrap_err();
                assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
                for part in ["UserDataDir", forced, "RAGON_BROWSER_EXECUTABLE"] {
                    assert!(error.to_string().contains(part), "{error}");
                }
            }
            require_unforced(script, |_| false).unwrap();
        }
    }
}
