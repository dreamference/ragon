//! Owns a clean Chromium process and serializes access to its persistent profile.

use crate::devtools::{CLEAN_TRANSLATION_PREF_URL, DevToolsPipe};
use crate::guard::{CapStatus, MemoryCap};
use rustix::fs::{
    AtFlags, Dir, Mode as FileMode, OFlags, mkdirat, open, openat, renameat, unlinkat,
};
use rustix::io::Errno;
use serde_json::{Value, json};
use std::ffi::CStr;
#[cfg(target_os = "linux")]
use std::fs;
use std::fs::{File, Metadata, TryLockError};
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::fs::{FileExt, MetadataExt};
use std::os::unix::process::CommandExt;
use std::path::{Component, Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

const STARTUP_TIMEOUT: Duration = Duration::from_secs(15);
const CLOSE_TIMEOUT: Duration = Duration::from_secs(5);

const BACKGROUND_OFF_SWITCHES: &[&str] = &[
    // Chromium also uses this switch to skip Safe Browsing list updates.
    "--disable-background-networking",
    "--disable-component-update",
    // Chromium 153 still installs a component on demand at its start. Port 1 is an address that
    // Chromium itself refuses to connect to; it stands for "nowhere" here and below.
    "--component-updater=url-source=http://127.0.0.1:1/",
    "--disable-features=AimEnabled,AutofillServerCommunication,NetworkTimeServiceQuerying,MediaRouter,Translate,OptimizationHints,DialMediaRouteProvider,InterestFeedContentSuggestions,CertificateTransparencyComponentUpdater,DnsOverHttps,AsyncDns,SafeBrowsingHashPrefixRealTimeLookups",
    "--blink-settings=dnsPrefetchingEnabled=false",
    // Even a later managed preference refresh cannot fetch a translation script.
    "--translate-script-url=about:blank",
    // Chromium's metrics service disables reporting on every consent update in this mode.
    "--metrics-recording-only",
    "--disable-field-trial-config",
    "--disable-variations-seed-fetch",
    "--disable-domain-reliability",
    "--disable-client-side-phishing-detection",
    "--safebrowsing-disable-auto-update",
    "--no-pings",
    "--disable-sync",
    // With `--disable-sync` and sign-in off Chromium still asks for the list of signed-in accounts
    // and registers for push messages. A page of Google's keeps its own address.
    "--gaia-url=http://127.0.0.1:1/",
    "--gcm-checkin-url=http://127.0.0.1:1/",
    "--disable-quic",
    // Both spellings: the browser reads the first, content_shell and Electron the second.
    "--webrtc-ip-handling-policy=disable_non_proxied_udp",
    "--force-webrtc-ip-handling-policy=disable_non_proxied_udp",
];

/// Added at `/airgapped on` (§9.2, layers 2 and 3). No name but `localhost` is looked up, and
/// every request that is not for this computer goes to a proxy that refuses. The loopback names
/// are listed one by one: a pattern such as `127.*` also matches `127.example.com`.
///
/// Chromium never sends link-local addresses (`169.254.0.0/16`, `fe80::/10`) to a proxy, so for
/// those the resolver rule is the only layer. It covers address literals too.
const CONTAINMENT_SWITCHES: &[&str] = &[
    "--host-resolver-rules=MAP * ^NOTFOUND , EXCLUDE localhost , EXCLUDE *.localhost , EXCLUDE 127.0.0.1 , EXCLUDE ::1",
    "--proxy-server=127.0.0.1:1",
    "--proxy-bypass-list=localhost;*.localhost;127.0.0.1;[::1]",
];

/// Whether this computer can run the browser without a network under `/airgapped on`: the
/// switch `features.browser_airgap_layers`, on Linux. A setting that cannot be read is a no.
pub(crate) fn can_contain(codex_home: &Path) -> bool {
    cfg!(target_os = "linux") && crate::config::browser_airgap_layers(codex_home).unwrap_or(false)
}

/// A client with a display uses a visible window. Nodes use headless Chromium.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Mode {
    Headed,
    Headless,
}

/// Runs one Chromium instance against the Ragon-owned profile. Dropping this handle attempts
/// to close the browser group. The profile remains reserved if the group outlives the server.
pub struct CleanBrowser {
    child: Option<Child>,
    pipe: Option<DevToolsPipe>,
    profile: Profile,
    mode: Mode,
    cap: CapStatus,
    contained: bool,
    kill: KillSwitch,
}

/// Which clean browser may run now (§9.2). A browser is contained or not from its launch to its
/// end: the switches that keep it off the network are read by Chromium only at its start.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Allowed {
    /// The normal browser.
    #[default]
    Any,
    /// Only one started with [`CONTAINMENT_SWITCHES`].
    Contained,
    None,
}

/// Ends a clean browser from another thread, without waiting for the call that holds it, and
/// keeps one that is not [`Allowed`] from starting.
#[derive(Clone, Default)]
pub struct KillSwitch(Arc<Mutex<KillState>>);

#[derive(Default)]
struct KillState {
    /// The browser's process group, until its leader is reaped.
    group: Option<libc::pid_t>,
    /// Whether the browser in `group` was started contained.
    contained: bool,
    allowed: Allowed,
    /// Counts the changes into and out of [`Allowed::Contained`].
    switches: u64,
}

impl KillSwitch {
    /// Kills the whole browser process group, and any that starts before [`Self::release`].
    pub fn engage(&self) {
        self.allow(Allowed::None);
    }

    /// Lets the next browser start.
    pub fn release(&self) {
        self.allow(Allowed::Any);
    }

    /// Sets what may run, and kills a browser that may not. Repeating it kills again.
    pub(crate) fn allow(&self, allowed: Allowed) {
        let mut state = self.lock();
        if state.allowed != allowed && [state.allowed, allowed].contains(&Allowed::Contained) {
            state.switches += 1;
        }
        state.allowed = allowed;
        state.kill_unless_allowed();
    }

    pub(crate) fn allowed(&self) -> Allowed {
        self.lock().allowed
    }

    /// Changes whenever the browser is moved into or out of containment.
    pub(crate) fn switches(&self) -> u64 {
        self.lock().switches
    }

    /// Whether the browser started with this switch is a contained one, not yet known to be gone.
    pub(crate) fn holds_contained(&self) -> bool {
        let state = self.lock();
        state.group.is_some() && state.contained
    }

    /// Whether a browser started with this switch is not yet known to be gone.
    pub fn holds_browser(&self) -> bool {
        self.lock().group.is_some()
    }

    fn started(&self, group: libc::pid_t, contained: bool) {
        let mut state = self.lock();
        state.group = Some(group);
        state.contained = contained;
        state.kill_unless_allowed();
    }

    fn ended(&self) {
        self.lock().group = None;
    }

    fn lock(&self) -> MutexGuard<'_, KillState> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Allowed {
    pub(crate) const fn permits(self, contained: bool) -> bool {
        match self {
            Self::Any => true,
            Self::Contained => contained,
            Self::None => false,
        }
    }
}

impl KillState {
    fn kill_unless_allowed(&self) {
        if let Some(group) = self.group
            && !self.allowed.permits(self.contained)
        {
            // SAFETY: the group is cleared, under this lock, before its leader is reaped, so
            // the ID still names this browser's private process group.
            unsafe { libc::killpg(group, libc::SIGKILL) };
        }
    }
}

/// What a launch adds to the switches every clean browser gets.
#[derive(Clone, Copy)]
struct Switches {
    suppress_background: bool,
    contained: bool,
}

impl CleanBrowser {
    /// Starts a trusted Chromium executable and waits for a DevTools response.
    pub fn launch(executable: &Path, codex_home: &Path, mode: Mode) -> io::Result<Self> {
        Self::launch_with(executable, codex_home, mode, &KillSwitch::default())
    }

    /// Starts a browser with a switch that can end it from its first moment.
    pub fn launch_with(
        executable: &Path,
        codex_home: &Path,
        mode: Mode,
        kill: &KillSwitch,
    ) -> io::Result<Self> {
        Self::launch_capped(executable, codex_home, mode, None, kill)
    }

    /// Starts inside a memory scope when possible. The switch can end the browser whether
    /// the cap succeeds or the browser falls back to running uncapped.
    pub fn launch_capped(
        executable: &Path,
        codex_home: &Path,
        mode: Mode,
        cap: Option<&MemoryCap>,
        kill: &KillSwitch,
    ) -> io::Result<Self> {
        if !executable.is_absolute() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "An absolute Chromium executable path is required",
            ));
        }
        let suppress_background = crate::config::browser_airgap_layers(codex_home)?;
        // Read once: if it changes before the browser runs, the kill switch ends that browser.
        let contained = kill.allowed() == Allowed::Contained;
        if contained && !(cfg!(target_os = "linux") && suppress_background) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "the browser cannot run without a network: that needs Linux and features.browser_airgap_layers on",
            ));
        }
        #[cfg(target_os = "macos")]
        crate::managed_mac::require_own_profile(executable)?;
        let profile = Profile::acquire(codex_home, true)?.expect("profile creation requested");
        let directory = profile.prepare(suppress_background)?;
        let switches = Switches { suppress_background, contained };
        Self::launch_prepared(executable, profile, &directory, mode, cap, kill, switches)
    }

    fn launch_prepared(
        executable: &Path,
        profile: Profile,
        directory: &File,
        mode: Mode,
        cap: Option<&MemoryCap>,
        kill: &KillSwitch,
        Switches { suppress_background, contained }: Switches,
    ) -> io::Result<Self> {
        // Chromium resolves "." to an absolute path for subsequent profile access.
        require_trusted_ancestry(directory)?;
        let (mut command, cap_status) = match cap {
            Some(cap) => cap.command(executable),
            None => (Command::new(executable), CapStatus::NotApplicable),
        };
        command
            .arg("--user-data-dir=.")
            .args([
                "--remote-debugging-pipe",
                "--enable-automation",
                "--profile-directory=Default",
                "--no-first-run",
                "--no-default-browser-check",
                // A page's request for a permission is denied without a prompt (§6.2, `BU18`).
                "--deny-permission-prompts",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        // Linux Chromium can start a Crashpad helper in a separate session.
        #[cfg(target_os = "linux")]
        command.arg("--disable-breakpad");
        if suppress_background {
            // Not `--disable-crashpad-for-testing`: with it Chromium's page processes crash at their
            // start ("FD ownership violation") and no page loads. Chromium's crash helper is given
            // no upload address; Google Chrome's asks for consent, which `Profile::prepare` removes.
            command.args(BACKGROUND_OFF_SWITCHES);
        }
        if contained {
            command.args(CONTAINMENT_SWITCHES);
        }
        if matches!(mode, Mode::Headless) {
            command.arg("--headless");
            // A Mac without a screen counts every window as covered, and Chromium then hides its
            // page: nothing is drawn and `autofocus` does nothing.
            #[cfg(target_os = "macos")]
            command.arg("--disable-backgrounding-occluded-windows");
        }
        command.arg("about:blank");

        let directory_fd = directory.as_raw_fd();
        let lock_fd = profile.lock.as_raw_fd();
        // SAFETY: Both descriptors stay open through spawn. These syscalls are
        // async-signal-safe, and the fresh child is not a process group leader.
        unsafe {
            command.pre_exec(move || {
                if libc::fchdir(directory_fd) == -1 {
                    return Err(io::Error::last_os_error());
                }
                let group = libc::setsid();
                if group == -1 {
                    return Err(io::Error::last_os_error());
                }
                // Publish ownership before exec, even if the server exits while spawning.
                // This child still shares the flock until exec closes its copy of the fd.
                let bytes = group.to_ne_bytes();
                let written = libc::pwrite(lock_fd, bytes.as_ptr().cast(), bytes.len(), 0);
                if written == -1 {
                    return Err(io::Error::last_os_error());
                }
                if written as usize != bytes.len() {
                    return Err(io::Error::from(io::ErrorKind::WriteZero));
                }
                Ok(())
            });
        }
        if !kill.allowed().permits(contained) {
            return Err(io::Error::other("the browser is switched off"));
        }
        let (child, pipe) = DevToolsPipe::spawn(command)?;
        kill.started(child.id() as libc::pid_t, contained);
        let mut browser = Self {
            child: Some(child),
            pipe: Some(pipe),
            profile,
            mode,
            cap: cap_status,
            contained,
            kill: kill.clone(),
        };
        let deadline = Instant::now() + STARTUP_TIMEOUT;
        browser.wait_for_devtools(deadline).map_err(|error| {
            io::Error::new(error.kind(), format!(
                "Clean Chromium failed to start its DevTools pipe ({error}). If the browser sandbox failed to start, run `ragon-admin host setup`."
            ))
        })?;
        #[cfg(target_os = "macos")]
        browser.verify_profile(directory)?;
        if suppress_background {
            browser.verify_translation_policy(deadline)?;
        }
        Ok(browser)
    }

    /// Whether the browser runs inside a memory scope, and if not, why (`BU29`).
    pub const fn cap_status(&self) -> &CapStatus {
        &self.cap
    }

    /// Whether the browser was started without a network, for `/airgapped on`.
    pub(crate) const fn contained(&self) -> bool {
        self.contained
    }

    /// Returns whether this clean browser was started headed or headless.
    pub const fn mode(&self) -> Mode {
        self.mode
    }

    /// Accesses the transport while this handle owns the process.
    pub fn devtools(&mut self) -> &mut DevToolsPipe {
        self.pipe
            .as_mut()
            .expect("pipe remains owned until shutdown")
    }

    /// Checks whether any process in the owned Chromium group is still running.
    pub fn is_running(&self) -> io::Result<bool> {
        match &self.child {
            Some(child) => group_has_live_processes(child.id() as libc::pid_t),
            None => Ok(false),
        }
    }

    /// The browser's own process, which leads its process group.
    pub(crate) fn pid(&self) -> libc::pid_t {
        self.child.as_ref().expect("a started browser").id() as libc::pid_t
    }

    /// Whether this browser is no use any more: its end of the pipe is closed, or no process of
    /// its group runs. A wrapper that only started the browser may have ended before it.
    pub(crate) fn is_dead(&self) -> bool {
        self.pipe.as_ref().is_none_or(DevToolsPipe::is_lost) || !self.is_running().unwrap_or(true)
    }

    /// How the browser's own process ended, or nothing while it runs. It stays unreaped, so its
    /// process group is still this browser's when the rest of it is ended.
    pub(crate) fn how_it_ended(&self) -> Option<String> {
        let child = self.child.as_ref()?;
        // SAFETY: `info` is a valid out-pointer, and the fields are read only when a state change
        // of this child was reported (`si_pid` is zero otherwise).
        unsafe {
            let mut info: libc::siginfo_t = std::mem::zeroed();
            let options = libc::WEXITED | libc::WNOHANG | libc::WNOWAIT;
            if libc::waitid(libc::P_PID, child.id() as libc::id_t, &mut info, options) != 0 || info.si_pid() == 0 {
                return None;
            }
            let kind = if info.si_code == libc::CLD_EXITED { "exit code" } else { "signal" };
            Some(format!("{kind} {}", info.si_status()))
        }
    }

    /// Ends what is left of a dead browser at once: it cannot answer a request to close.
    pub(crate) fn clear_away(mut self) -> io::Result<()> {
        self.shutdown(Duration::ZERO)
    }

    /// Ends the clean browser while keeping its profile for the next session.
    pub fn close(mut self) -> io::Result<()> {
        self.shutdown(CLOSE_TIMEOUT)
    }

    fn wait_for_devtools(&mut self, deadline: Instant) -> io::Result<()> {
        let pipe = self.devtools();
        let version = startup_request(pipe, "Browser.getVersion", json!({}), None, deadline)?;
        if version["protocolVersion"].as_str().is_none() {
            return Err(io::Error::other("DevTools rejected the startup command"));
        }

        Ok(())
    }

    /// Whether the browser runs in the prepared profile. A policy set after the check before the
    /// start could still have moved it. Chromium names its process in the profile it opened
    /// (`SingletonLock`, a link to `<host>-<pid>`) before it answers DevTools.
    #[cfg(target_os = "macos")]
    fn verify_profile(&self, directory: &File) -> io::Result<()> {
        let pid = self.child.as_ref().expect("child remains owned until shutdown").id();
        match rustix::fs::readlinkat(directory, "SingletonLock", Vec::new()) {
            Ok(owner) if owner.to_bytes().ends_with(format!("-{pid}").as_bytes()) => Ok(()),
            Ok(_) | Err(Errno::NOENT) => Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "The browser did not open the profile folder prepared for it: this Mac's administrator set another one (the policy UserDataDir), or RAGON_BROWSER_EXECUTABLE names a headless shell or a script that does not `exec` the browser",
            )),
            Err(error) => Err(error.into()),
        }
    }

    fn verify_translation_policy(&mut self, deadline: Instant) -> io::Result<()> {
        let pipe = self.devtools();
        // A mandatory TranslateEnabled policy wins over the verified on-disk preference.
        // Query only that effective preference, in a hidden local target, before exposing
        // the session. Any protocol error or unrecognized response drops the browser.
        let target = startup_request(
            pipe,
            "Target.createTarget",
            json!({"url": "about:blank", "hidden": true}),
            None,
            deadline,
        )?;
        let target_id = target["targetId"]
            .as_str()
            .ok_or_else(translation_policy_error)?;
        let session = startup_request(
            pipe,
            "Target.attachToTarget",
            json!({"targetId": target_id, "flatten": true}),
            None,
            deadline,
        )?;
        let session_id = session["sessionId"]
            .as_str()
            .ok_or_else(translation_policy_error)?;
        startup_request(pipe, "Page.enable", json!({}), Some(session_id), deadline)?;
        let navigation = startup_request(
            pipe,
            "Page.navigate",
            json!({"url": CLEAN_TRANSLATION_PREF_URL}),
            Some(session_id),
            deadline,
        )?;
        let frame = navigation["frameId"]
            .as_str()
            .ok_or_else(translation_policy_error)?;
        if navigation.get("errorText").is_some() {
            return Err(translation_policy_error());
        }
        let resource = pipe.read_clean_translation_pref(frame, session_id, deadline)?;
        if resource["base64Encoded"] != false
            || resource["content"].as_str().map(str::trim) != Some("false")
        {
            return Err(translation_policy_error());
        }
        let closed = startup_request(
            pipe,
            "Target.closeTarget",
            json!({"targetId": target_id}),
            None,
            deadline,
        )?;
        if closed["success"] != true {
            return Err(translation_policy_error());
        }
        Ok(())
    }

    fn shutdown(&mut self, timeout: Duration) -> io::Result<()> {
        let Some(child) = self.child.as_mut() else {
            return Ok(());
        };
        // Leave the leader unreaped until after the final signal. Even if a wrapper exits
        // early, its PID cannot be reused as the ID of an unrelated process group.
        let group = child.id() as libc::pid_t;
        if let Some(mut pipe) = self.pipe.take() {
            let deadline = Instant::now() + timeout;
            // EOF also asks Chromium to quit. Closing both descriptors unblocks its pipe threads.
            let _ = pipe.send("Browser.close", json!({}), None, deadline);
            drop(pipe);
            let _ = wait_for_group_exit(group, deadline);
        }
        // Confirm shutdown after signalling the whole group. In particular, a process could
        // have handed work to another group member while the graceful check enumerated PIDs.
        // SAFETY: The unreaped child reserves this positive, private process group ID.
        if unsafe { libc::killpg(group, libc::SIGKILL) } == -1 {
            let error = io::Error::last_os_error();
            // XNU answers EPERM, not ESRCH, when the unreaped leader is a zombie and every other
            // member is gone: nothing is left to signal. The group probe below decides.
            let gone = matches!(error.raw_os_error(), Some(libc::ESRCH))
                || (cfg!(target_os = "macos") && error.raw_os_error() == Some(libc::EPERM));
            if !gone {
                return Err(error);
            }
        }
        wait_for_group_exit(group, Instant::now() + CLOSE_TIMEOUT)?;
        self.kill.ended();
        child.wait()?;
        self.child = None;
        self.profile.lock.set_len(0)
    }
}

impl Drop for CleanBrowser {
    fn drop(&mut self) {
        let _ = self.shutdown(CLOSE_TIMEOUT);
    }
}

fn translation_policy_error() -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        "Cannot verify that clean Chromium translation is disabled",
    )
}

fn startup_request(
    pipe: &mut DevToolsPipe,
    method: &str,
    params: Value,
    session: Option<&str>,
    deadline: Instant,
) -> io::Result<Value> {
    let id = pipe.send(method, params, session, deadline)?;
    loop {
        let mut reply = pipe.receive(deadline)?;
        if reply["id"].as_u64() == Some(id) && reply["sessionId"].as_str() == session {
            if reply["result"].is_object() {
                return Ok(reply["result"].take());
            }
            return Err(io::Error::other(format!(
                "Clean Chromium rejected {method}"
            )));
        }
    }
}

fn wait_for_group_exit(group: libc::pid_t, deadline: Instant) -> io::Result<()> {
    while group_has_live_processes(group)? {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "The clean Chromium process group is still running",
            ));
        }
        thread::sleep(remaining.min(Duration::from_millis(20)));
    }
    Ok(())
}

#[cfg(target_os = "linux")]
pub(crate) fn group_has_live_processes(group: libc::pid_t) -> io::Result<bool> {
    for entry in fs::read_dir("/proc")? {
        let entry = entry?;
        if !entry
            .file_name()
            .as_encoded_bytes()
            .iter()
            .all(u8::is_ascii_digit)
        {
            continue;
        }
        let stat = match fs::read(entry.path().join("stat")) {
            Ok(stat) => stat,
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::PermissionDenied
                ) =>
            {
                continue;
            }
            Err(error) if error.raw_os_error() == Some(libc::ESRCH) => continue,
            Err(error) => return Err(error),
        };
        // comm can contain spaces and parentheses. The fields after its final ')' are
        // state, parent PID, and process group ID. The thread count is field 20.
        let Some(end_of_comm) = stat.iter().rposition(|&byte| byte == b')') else {
            continue;
        };
        let mut fields = stat[end_of_comm + 1..].split(|&byte| byte == b' ').skip(1);
        let state = fields.next();
        let process_group = fields
            .nth(1)
            .and_then(|field| std::str::from_utf8(field).ok())
            .and_then(|field| field.parse::<libc::pid_t>().ok());
        if process_group == Some(group) {
            // A Linux thread-group leader can be a zombie while its other threads still run.
            let has_other_threads = fields.nth(14).is_some_and(|count| count != b"1");
            if !matches!(state, Some(b"Z" | b"X")) || has_other_threads {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

#[cfg(target_os = "macos")]
pub(crate) fn group_has_live_processes(group: libc::pid_t) -> io::Result<bool> {
    const PROC_PGRP_ONLY: u32 = 2;
    let mut pids = vec![0 as libc::pid_t; 32];
    loop {
        let capacity = std::mem::size_of_val(pids.as_slice()) as libc::c_int;
        // SAFETY: The buffer is writable for exactly capacity bytes. libproc returns zero
        // both for an empty list and on error, so clear the calling thread's errno first.
        let count = unsafe {
            *libc::__error() = 0;
            libc::proc_listpids(
                PROC_PGRP_ONLY,
                group as u32,
                pids.as_mut_ptr().cast(),
                capacity,
            )
        };
        if count == 0 {
            let error = io::Error::last_os_error();
            return match error.raw_os_error() {
                Some(0) => Ok(false),
                _ => Err(error),
            };
        }
        if count < capacity {
            pids.truncate(count as usize / std::mem::size_of::<libc::pid_t>());
            break;
        }
        pids.resize(pids.len() * 2, 0);
    }
    for pid in pids {
        if pid <= 0 {
            continue;
        }
        let mut info = std::mem::MaybeUninit::<libc::proc_bsdinfo>::uninit();
        let size = std::mem::size_of::<libc::proc_bsdinfo>() as libc::c_int;
        // SAFETY: info is writable for size bytes and is read only after libproc fills it.
        let count = unsafe {
            libc::proc_pidinfo(
                pid,
                libc::PROC_PIDTBSDINFO,
                0,
                info.as_mut_ptr().cast(),
                size,
            )
        };
        if count == size {
            // SAFETY: libproc returned the full size of this structure.
            let info = unsafe { info.assume_init() };
            if info.pbi_pgid == group as u32 && info.pbi_status != libc::SZOMB {
                return Ok(true);
            }
        } else {
            let error = io::Error::last_os_error();
            if error.raw_os_error() != Some(libc::ESRCH) {
                return Err(error);
            }
        }
    }
    Ok(false)
}

/// Deletes the dedicated clean profiles once the clean browser group has stopped.
pub fn clear_profile(codex_home: &Path) -> io::Result<()> {
    if let Some(profile) = Profile::acquire(codex_home, false)? {
        profile.clear()?;
    }
    Ok(())
}

const DIRECTORY: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC);
const FILE_FLAGS: OFlags = OFlags::CLOEXEC
    .union(OFlags::NOFOLLOW)
    .union(OFlags::NONBLOCK);
const PRIVATE_DIR: FileMode = FileMode::from_bits_truncate(0o700);
const PRIVATE_FILE: FileMode = FileMode::from_bits_truncate(0o600);
const PROFILE: &str = "profile";
// Keep opt-in startup preferences apart from the default profile.
const BACKGROUND_OFF_PROFILE: &str = "profile-background-off";
const DISABLED_PREFERENCES: &[&[&str]] = &[
    &["credentials_enable_service"],
    &["credentials_enable_autosignin"],
    &["profile", "password_manager_enabled"],
    &["autofill", "profile_enabled"],
    &["autofill", "credit_card_enabled"],
];

struct Profile {
    root: File,
    lock: File,
}

impl Profile {
    fn acquire(codex_home: &Path, create: bool) -> io::Result<Option<Self>> {
        let Some(root) = open_browser_root(codex_home, create)? else {
            return Ok(None);
        };
        // Keep this file outside the deletable profile so clearing it cannot break the lock.
        let lock = File::from(openat(
            &root,
            "profile.lock",
            FILE_FLAGS | OFlags::RDWR | OFlags::CREATE,
            PRIVATE_FILE,
        )?);
        let metadata = lock.metadata()?;
        // SAFETY: geteuid has no arguments or preconditions.
        if !metadata.is_file()
            || metadata.uid() != unsafe { libc::geteuid() }
            || metadata.mode() & 0o022 != 0
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "The browser profile lock must be a regular file owned by the current account with restricted permissions",
            ));
        }
        lock.try_lock().map_err(|error| match error {
            TryLockError::WouldBlock => profile_in_use(),
            TryLockError::Error(error) => error,
        })?;
        let profile = Self { root, lock };
        profile.check_previous_browser()?;
        Ok(Some(profile))
    }

    fn check_previous_browser(&self) -> io::Result<()> {
        let length = self.lock.metadata()?.len();
        if length == 0 {
            return Ok(());
        }
        let mut bytes = [0; size_of::<libc::pid_t>()];
        if length != bytes.len() as u64 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Invalid clean Chromium process group record",
            ));
        }
        self.lock.read_exact_at(&mut bytes, 0)?;
        let group = libc::pid_t::from_ne_bytes(bytes);
        if group <= 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Invalid clean Chromium process group record",
            ));
        }
        // A kernel group probe still finds descendants after the leader and server exit.
        // Treat an occupied, recycled group ID as busy too. Never signal that group.
        // SAFETY: group is positive and signal zero only checks whether it exists.
        if unsafe { libc::killpg(group, 0) } == 0 {
            return Err(profile_in_use());
        }
        let error = io::Error::last_os_error();
        match error.raw_os_error() {
            Some(libc::ESRCH) => self.lock.set_len(0),
            // XNU answers EPERM for a group whose only members are zombies; the process listing
            // tells that apart from a live group the probe may not signal.
            #[cfg(target_os = "macos")]
            Some(libc::EPERM) if !group_has_live_processes(group)? => self.lock.set_len(0),
            Some(libc::EPERM) => Err(profile_in_use()),
            _ => Err(error),
        }
    }

    fn prepare(&self, suppress_background: bool) -> io::Result<File> {
        let name = if suppress_background {
            BACKGROUND_OFF_PROFILE
        } else {
            PROFILE
        };
        let profile =
            owned_dir(&self.root, name, true, 0o077)?.expect("profile creation requested");
        let default = owned_dir(&profile, "Default", true, 0o022)?
            .expect("Chromium Default creation requested");
        let mut settings: Vec<(&[&str], Value)> = DISABLED_PREFERENCES
            .iter()
            .map(|&keys| (keys, Value::Bool(false)))
            .collect();
        if suppress_background {
            settings.extend([
                (&["translate", "enabled"][..], false.into()),
                (&["signin", "allowed"][..], false.into()),
                (&["signin", "allowed_on_next_startup"][..], false.into()),
                // Chromium uses 5 for a new tab; pinned tabs otherwise reopen at startup.
                (&["session", "restore_on_startup"][..], 5.into()),
                (&["pinned_tabs"][..], json!([])),
                (&["net", "network_prediction_options"][..], 2.into()),
                (&["webrtc", "ip_handling_policy"][..], "disable_non_proxied_udp".into()),
            ]);
            match unlinkat(&profile, "Consent To Send Stats", AtFlags::empty()) {
                Ok(()) | Err(Errno::NOENT) => (),
                Err(error) => return Err(error.into()),
            }
            apply_preferences(
                &profile,
                "Local State",
                &[
                    (&["dns_over_https", "mode"], "off".into()),
                    // RestrictionPolicy::ALL excludes even critical studies from existing seeds.
                    (&["variations_restrictions_by_policy"], 2.into()),
                    (&["variations_compressed_seed"], "".into()),
                    (&["variations_safe_compressed_seed"], "".into()),
                    (&["was", "restarted"], false.into()),
                    (
                        &["user_experience_metrics", "reporting_enabled"],
                        false.into(),
                    ),
                ],
            )?;
        }
        apply_preferences(&default, "Preferences", &settings)?;
        Ok(profile)
    }

    fn clear(&self) -> io::Result<()> {
        for name in [PROFILE, BACKGROUND_OFF_PROFILE] {
            if let Some(profile) = owned_dir(&self.root, name, false, 0o077)? {
                remove_contents(&profile)?;
                unlinkat(&self.root, name, AtFlags::REMOVEDIR)?;
            }
        }
        Ok(())
    }
}

impl Drop for Profile {
    fn drop(&mut self) {
        // A concurrent fork can still hold a copy of this descriptor until exec closes it.
        // Release the lock explicitly so that copy cannot hold up the next session.
        let _ = self.lock.unlock();
    }
}

fn profile_in_use() -> io::Error {
    io::Error::new(
        io::ErrorKind::WouldBlock,
        "The clean browser profile is in use by another session",
    )
}

/// The folder the clean browser keeps its data in, with every folder on the way to it checked.
fn open_browser_root(codex_home: &Path, create: bool) -> io::Result<Option<File>> {
    match open_browser_home(codex_home, create)? {
        Some(home) => owned_dir(&home, "browser", create, 0o022),
        None => Ok(None),
    }
}

/// Why a launch would refuse the browser folder as it is now, for `ragon browser status`. Makes no folder.
pub(crate) fn folder_refusal(codex_home: &Path) -> Option<String> {
    open_browser_root(codex_home, false).err().map(|error| error.to_string())
}

pub(crate) fn open_browser_home(path: &Path, create: bool) -> io::Result<Option<File>> {
    let path = std::path::absolute(path)?;
    let mut directory = File::from(open("/", DIRECTORY, FileMode::empty())?);
    require_trusted_directory(&directory.metadata()?)?;
    // Validate each parent before using it, and keep the verified home open for acquisition.
    // Resolving symlinks up front could hide a writable component of the configured path.
    let mut walked = PathBuf::from("/");
    for component in path.components() {
        let name = match component {
            Component::RootDir | Component::CurDir => continue,
            Component::Normal(name) => name,
            Component::ParentDir | Component::Prefix(_) => return Err(untrusted_directory()),
        };
        walked.push(name);
        directory = match openat(&directory, name, DIRECTORY, FileMode::empty()) {
            Ok(child) => File::from(child),
            Err(Errno::NOENT) if !create => return Ok(None),
            Err(Errno::NOENT) => {
                match mkdirat(&directory, name, PRIVATE_DIR) {
                    Ok(()) | Err(Errno::EXIST) => (),
                    Err(error) => return Err(error.into()),
                }
                File::from(openat(&directory, name, DIRECTORY, FileMode::empty())?)
            }
            Err(Errno::LOOP | Errno::NOTDIR) => {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    format!("{}: {} is a link or not a folder", untrusted_directory(), walked.display()),
                ));
            }
            Err(error) => return Err(error.into()),
        };
        let metadata = directory.metadata()?;
        require_trusted_directory(&metadata).map_err(|_| {
            // SAFETY: geteuid has no arguments or preconditions.
            untrusted_directory_at(&walked, metadata.uid() == unsafe { libc::geteuid() })
        })?;
    }
    Ok(Some(directory))
}

fn require_trusted_directory(metadata: &Metadata) -> io::Result<()> {
    // SAFETY: geteuid has no arguments or preconditions.
    let uid = unsafe { libc::geteuid() };
    // Sticky directories owned by root or this user protect trusted children from replacement.
    if (metadata.uid() != 0 && metadata.uid() != uid)
        || (metadata.mode() & 0o022 != 0 && metadata.mode() & 0o1000 == 0)
    {
        return Err(untrusted_directory());
    }
    Ok(())
}

fn require_trusted_ancestry(directory: &File) -> io::Result<()> {
    let mut directory = directory.try_clone()?;
    loop {
        let metadata = directory.metadata()?;
        require_trusted_directory(&metadata)?;
        let parent = File::from(openat(&directory, "..", DIRECTORY, FileMode::empty())?);
        let parent_metadata = parent.metadata()?;
        if metadata.ino() == parent_metadata.ino() && metadata.dev() == parent_metadata.dev() {
            return Ok(());
        }
        directory = parent;
    }
}

fn preference_object(value: &mut Value) -> io::Result<&mut serde_json::Map<String, Value>> {
    value.as_object_mut().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "Expected an object in clean Chromium preferences",
        )
    })
}

fn apply_preferences(dir: &File, name: &str, settings: &[(&[&str], Value)]) -> io::Result<()> {
    let mut preferences = read_preferences(dir, name)?.unwrap_or_else(|| json!({}));
    for (keys, setting) in settings {
        let (last, parents) = keys.split_last().expect("nonempty preference path");
        let mut section = &mut preferences;
        for key in parents {
            section = preference_object(section)?
                .entry(*key)
                .or_insert_with(|| json!({}));
        }
        preference_object(section)?.insert((*last).to_owned(), setting.clone());
    }

    write_preferences(dir, name, &preferences)?;
    let verified = read_preferences(dir, name)?.unwrap_or(Value::Null);
    if settings
        .iter()
        .any(|(keys, setting)| keys.iter().fold(&verified, |value, key| &value[*key]) != setting)
    {
        return Err(io::Error::other(format!(
            "Could not verify clean Chromium {name}"
        )));
    }
    Ok(())
}

fn read_preferences(dir: &File, name: &str) -> io::Result<Option<Value>> {
    let file = match openat(dir, name, FILE_FLAGS | OFlags::RDONLY, FileMode::empty()) {
        Ok(file) => File::from(file),
        Err(Errno::NOENT) => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    if !file.metadata()?.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("Chromium {name} must be a regular file"),
        ));
    }
    Ok(Some(serde_json::from_reader(io::BufReader::new(file))?))
}

fn write_preferences(dir: &File, name: &str, preferences: &Value) -> io::Result<()> {
    let temporary = format!("{name}.ragon-tmp");
    // Only the profile lock owner writes this file. Remove a stale temporary file from an
    // interrupted launch without following it or modifying the existing file.
    match unlinkat(dir, temporary.as_str(), AtFlags::empty()) {
        Ok(()) | Err(Errno::NOENT) => (),
        Err(error) => return Err(error.into()),
    }
    let file = File::from(openat(
        dir,
        temporary.as_str(),
        FILE_FLAGS | OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL,
        PRIVATE_FILE,
    )?);
    serde_json::to_writer(&file, preferences)?;
    file.sync_all()?;
    renameat(dir, temporary.as_str(), dir, name)?;
    Ok(())
}

pub(crate) fn owned_dir(
    parent: &File,
    name: &str,
    create: bool,
    forbidden_permissions: u32,
) -> io::Result<Option<File>> {
    if create {
        match mkdirat(parent, name, PRIVATE_DIR) {
            Ok(()) | Err(Errno::EXIST) => (),
            Err(error) => return Err(error.into()),
        }
    }
    let dir = match openat(parent, name, DIRECTORY, FileMode::empty()) {
        Ok(dir) => File::from(dir),
        Err(Errno::NOENT) if !create => return Ok(None),
        Err(Errno::LOOP | Errno::NOTDIR) => {
            return Err(untrusted_child(name, "is a link or not a folder"));
        }
        Err(error) => return Err(error.into()),
    };
    let metadata = dir.metadata()?;
    // SAFETY: geteuid has no arguments or preconditions.
    let uid = unsafe { libc::geteuid() };
    if metadata.uid() != uid {
        return Err(untrusted_child(name, "belongs to another account"));
    }
    if metadata.mode() & forbidden_permissions != 0 {
        return Err(untrusted_child(name, "is open to other accounts"));
    }
    Ok(Some(dir))
}

fn untrusted_directory() -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        "The browser data path must be a directory owned by the current account with restricted permissions",
    )
}

/// The refusal for one folder on the way to the browser data path: which one it is, and the
/// command that is enough when the folder is this account's own.
fn untrusted_directory_at(folder: &Path, owned: bool) -> io::Error {
    let folder = folder.display();
    let why = if owned {
        let quoted = folder.to_string().replace('\'', r"'\''");
        format!("other accounts can write to {folder}; run: chmod go-w '{quoted}'")
    } else {
        format!("{folder} belongs to another account")
    };
    io::Error::new(io::ErrorKind::PermissionDenied, format!("{}: {why}", untrusted_directory()))
}

/// The refusal for one folder inside the browser data path, whose own path is not known here.
fn untrusted_child(name: &str, why: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        format!("{}: the folder {name} in it {why}", untrusted_directory()),
    )
}

fn remove_contents(parent: &File) -> io::Result<()> {
    for entry in Dir::read_from(parent)? {
        let entry = entry?;
        let name = entry.file_name();
        if name == c"." || name == c".." {
            continue;
        }
        remove_entry(parent, name)?;
    }
    Ok(())
}

fn remove_entry(parent: &File, name: &CStr) -> io::Result<()> {
    match openat(parent, name, DIRECTORY, FileMode::empty()) {
        Ok(dir) => {
            remove_contents(&File::from(dir))?;
            unlinkat(parent, name, AtFlags::REMOVEDIR)?;
        }
        Err(Errno::LOOP | Errno::NOTDIR) => unlinkat(parent, name, AtFlags::empty())?,
        Err(error) => return Err(error.into()),
    }
    Ok(())
}

/// A stand-in browser that writes its arguments as one line of `$0-launches`, answers every
/// command a launch sends and ends on `Browser.close`.
#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
pub(crate) const ANSWERING_BROWSER: &str = r#"#!/bin/bash
printf '%s\t' "$@" >> "$0-launches"; echo >> "$0-launches"
ln -sfn "host-$$" SingletonLock
while IFS= read -r -d '' request <&3; do
    id=${request#*\"id\":}; id=${id%%,*}; session=
    case "$request" in
        *'"Browser.close"'*) exit 0 ;;
        *'"Target.createTarget"'*) result='{"targetId":"target"}' ;;
        *'"Target.attachToTarget"'*) result='{"sessionId":"session"}' ;;
        *'"Page.navigate"'*) result='{"frameId":"frame"}' ;;
        *'"Page.getResourceContent"'*) result='{"content":"false","base64Encoded":false}' ;;
        *) result='{"protocolVersion":"1.3","success":true}' ;;
    esac
    if [[ "$request" = *'"sessionId":"session"'* ]]; then session='"sessionId":"session",'; fi
    printf '{"id":%s,%s"result":%s}\0' "$id" "$session" "$result" >&4
done
"#;

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(target_os = "linux")]
    use crate::guard::CLEAN_MEMORY_CAP_MIB;
    use std::fs::{self, DirBuilder};
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt, symlink};
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct Scratch(PathBuf);

    impl Scratch {
        fn new() -> Self {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let dir = std::env::temp_dir().canonicalize().unwrap().join(format!(
                "ragon-browser-test-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            DirBuilder::new().mode(0o700).create(&dir).unwrap();
            Self(dir)
        }

        fn executable(&self, script: &str) -> PathBuf {
            let path = self.0.join("chromium");
            fs::write(&path, format!("#!/bin/bash\nset -eu\n{OPENED_PROFILE}{script}")).unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
            path
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    /// As Chromium does before it answers, in the profile it opened.
    const OPENED_PROFILE: &str = r#"
if [[ ! -f "$0-other-profile" ]]; then ln -sfn "host-$$" SingletonLock; fi
"#;

    const BROWSER: &str = r#"
profile=""
for arg in "$@"; do
    case "$arg" in
        --user-data-dir=*) profile=${arg#--user-data-dir=} ;;
        --remote-debugging-pipe) debugging_pipe=true ;;
        --headless) headless=true ;;
        --profile-directory=Default) default_profile=true ;;
        --enable-automation|--disable-breakpad|--no-first-run|--no-default-browser-check|--deny-permission-prompts|--disable-backgrounding-occluded-windows|about:blank) ;;
        *) exit 20 ;;
    esac
done
"#;

    #[test]
    fn background_suppression_is_opt_in_for_both_clean_modes() {
        let scratch = Scratch::new();
        let executable = scratch.executable(
            r#"
printf '%s\n' "$@" > "$0-args"
cp Default/Preferences "$0-preferences"

reply() {
    local id=$1 method=$2 result=$3 session=${4:-} request
    IFS= read -r -d '' request <&3
    [[ "$request" = *"\"id\":$id,"* && "$request" = *"\"method\":\"$method\""* ]]
    if [[ -n "$session" ]]; then
        [[ "$request" = *"$session"* ]]
        printf '{"id":%s,"sessionId":"%s","result":%s}\0' "$id" "$session" "$result" >&4
    else
        printf '{"id":%s,"result":%s}\0' "$id" "$result" >&4
    fi
}

reply 1 Browser.getVersion '{"protocolVersion":"1.3"}'
if [[ " $* " = *" --disable-background-networking "* ]]; then
    cp 'Local State' "$0-local-state"
    [[ ! -e 'Consent To Send Stats' ]]
    effective=false
    if [[ -f "$0-managed-translation" ]]; then effective=true; fi
    reply 2 Target.createTarget '{"targetId":"target"}'
    reply 3 Target.attachToTarget '{"sessionId":"session"}'
    reply 4 Page.enable '{}' session
    reply 5 Page.navigate '{"frameId":"frame"}' session
    reply 6 Page.getResourceContent "{\"content\":\"$effective\",\"base64Encoded\":false}" session
    if [[ "$effective" = false ]]; then
        reply 7 Target.closeTarget '{"success":true}'
    fi
fi
IFS= read -r -d '' request <&3
[[ "$request" = *'"method":"Browser.close"'* ]]
"#,
        );
        let config = scratch.0.join("config.toml");
        let captured_args = scratch.0.join("chromium-args");
        let captured_preferences = || -> Value {
            serde_json::from_slice(&fs::read(scratch.0.join("chromium-preferences")).unwrap())
                .unwrap()
        };
        let default_profile = scratch.0.join("browser/profile/Default");
        let suppressed_profile = scratch.0.join("browser/profile-background-off");
        let launch = |mode| {
            CleanBrowser::launch(&executable, &scratch.0, mode)
                .unwrap()
                .close()
                .unwrap()
        };

        launch(Mode::Headed);
        let default_args = fs::read_to_string(&captured_args).unwrap();
        assert!(!default_args.contains("--disable-background-networking"));
        assert!(!suppressed_profile.exists());
        fs::write(
            default_profile.join("Preferences"),
            r#"{"translate":{"enabled":true}}"#,
        )
        .unwrap();

        fs::write(&config, "[features]\nbrowser_airgap_layers = true\n").unwrap();
        for (mode, reused) in [
            (Mode::Headless, false),
            (Mode::Headed, true),
            (Mode::Headless, true),
        ] {
            launch(mode);
            let args = fs::read_to_string(&captured_args).unwrap();
            // Spelled out here, not read from the launcher's list, so that a dropped or
            // changed switch fails.
            let mut expected = vec![
                "--disable-background-networking",
                "--disable-component-update",
                "--component-updater=url-source=http://127.0.0.1:1/",
                "--disable-features=AimEnabled,AutofillServerCommunication,NetworkTimeServiceQuerying,MediaRouter,Translate,OptimizationHints,DialMediaRouteProvider,InterestFeedContentSuggestions,CertificateTransparencyComponentUpdater,DnsOverHttps,AsyncDns,SafeBrowsingHashPrefixRealTimeLookups",
                "--blink-settings=dnsPrefetchingEnabled=false",
                "--translate-script-url=about:blank",
                "--metrics-recording-only",
                "--disable-field-trial-config",
                "--disable-variations-seed-fetch",
                "--disable-domain-reliability",
                "--disable-client-side-phishing-detection",
                "--safebrowsing-disable-auto-update",
                "--no-pings",
                "--disable-sync",
                "--gaia-url=http://127.0.0.1:1/",
                "--gcm-checkin-url=http://127.0.0.1:1/",
                "--disable-quic",
                "--webrtc-ip-handling-policy=disable_non_proxied_udp",
                "--force-webrtc-ip-handling-policy=disable_non_proxied_udp",
            ];
            if mode == Mode::Headless {
                expected.push("--headless");
                if cfg!(target_os = "macos") {
                    expected.push("--disable-backgrounding-occluded-windows");
                }
            }
            let added: Vec<_> = args
                .lines()
                .filter(|arg| !default_args.lines().any(|default| default == *arg))
                .collect();
            assert_eq!(added, expected);
            assert!(default_args.lines().all(|arg| args.lines().any(|a| a == arg)));

            let mut preferences = json!({
                "credentials_enable_service": false,
                "credentials_enable_autosignin": false,
                "profile": {"password_manager_enabled": false},
                "autofill": {"profile_enabled": false, "credit_card_enabled": false},
                "translate": {"enabled": false},
                "signin": {"allowed": false, "allowed_on_next_startup": false},
                "session": {"restore_on_startup": 5},
                "pinned_tabs": [],
                "net": {"network_prediction_options": 2},
                "webrtc": {"ip_handling_policy": "disable_non_proxied_udp"},
            });
            let mut local_state = json!({
                "dns_over_https": {"mode": "off"},
                "variations_restrictions_by_policy": 2,
                "variations_compressed_seed": "",
                "variations_safe_compressed_seed": "",
                "was": {"restarted": false},
                "user_experience_metrics": {"reporting_enabled": false},
            });
            if reused {
                // Settings the launcher does not own survive.
                preferences["profile"]["name"] = "Agent".into();
                preferences["session"]["startup_urls"] = json!(["https://example.test/"]);
                local_state["was"]["kept"] = true.into();
            }
            assert_eq!(captured_preferences(), preferences);

            let captured: Value =
                serde_json::from_slice(&fs::read(scratch.0.join("chromium-local-state")).unwrap())
                    .unwrap();
            assert_eq!(captured, local_state);

            // The next launch reuses a profile with every setting turned on, as Chromium or a
            // person could leave it: session restore, pinned tabs, metrics and stored seeds.
            fs::write(
                suppressed_profile.join("Default/Preferences"),
                json!({
                    "credentials_enable_service": true,
                    "credentials_enable_autosignin": true,
                    "profile": {"password_manager_enabled": true, "name": "Agent"},
                    "autofill": {"profile_enabled": true, "credit_card_enabled": true},
                    "translate": {"enabled": true},
                    "signin": {"allowed": true, "allowed_on_next_startup": true},
                    "session": {
                        "restore_on_startup": 1,
                        "startup_urls": ["https://example.test/"],
                    },
                    "pinned_tabs": [{"url": "https://example.test/"}],
                    "net": {"network_prediction_options": 0},
                    "webrtc": {"ip_handling_policy": "default"},
                })
                .to_string(),
            )
            .unwrap();
            fs::write(
                suppressed_profile.join("Local State"),
                json!({
                    "dns_over_https": {"mode": "secure"},
                    "variations_restrictions_by_policy": 0,
                    "variations_compressed_seed": "regular",
                    "variations_safe_compressed_seed": "safe",
                    "was": {"restarted": true, "kept": true},
                    "user_experience_metrics": {"reporting_enabled": true},
                })
                .to_string(),
            )
            .unwrap();
            fs::write(suppressed_profile.join("Consent To Send Stats"), "").unwrap();
        }

        fs::write(scratch.0.join("chromium-managed-translation"), "").unwrap();
        let Err(error) = CleanBrowser::launch(&executable, &scratch.0, Mode::Headed) else {
            panic!("launch accepted effective translation policy");
        };
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
        fs::remove_file(scratch.0.join("chromium-managed-translation")).unwrap();

        // A browser that opened another profile leaves the earlier one's owner behind, or none.
        #[cfg(target_os = "macos")]
        {
            let other_profile = scratch.0.join("chromium-other-profile");
            fs::write(&other_profile, "").unwrap();
            for owner in [Some("host-1"), None] {
                let _ = fs::remove_file(suppressed_profile.join("SingletonLock"));
                if let Some(owner) = owner {
                    symlink(owner, suppressed_profile.join("SingletonLock")).unwrap();
                }
                let Err(error) = CleanBrowser::launch(&executable, &scratch.0, Mode::Headed) else {
                    panic!("launch accepted a browser in another profile");
                };
                assert!(error.to_string().contains("UserDataDir"), "{error}");
            }
            fs::remove_file(other_profile).unwrap();
        }

        fs::write(&config, "[features]\nbrowser_airgap_layers = false\n").unwrap();
        launch(Mode::Headed);
        assert_eq!(fs::read_to_string(&captured_args).unwrap(), default_args);
        assert_eq!(captured_preferences()["translate"]["enabled"], true);
        clear_profile(&scratch.0).unwrap();
        assert!(!default_profile.exists());
        assert!(!suppressed_profile.exists());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_browser_in_another_profile_is_refused_with_the_airgap_layers_off() {
        let scratch = Scratch::new();
        let executable = scratch.executable(
            r#"
IFS= read -r -d '' request <&3
printf '%s\0' '{"id":1,"result":{"protocolVersion":"1.3"}}' >&4
IFS= read -r -d '' request <&3
"#,
        );
        let launch = || CleanBrowser::launch(&executable, &scratch.0, Mode::Headless);
        launch().unwrap().close().unwrap();

        // A browser that opened another profile leaves the earlier one's owner behind, or none.
        fs::write(scratch.0.join("chromium-other-profile"), "").unwrap();
        let owner = scratch.0.join("browser/profile/SingletonLock");
        for left in ["host-1", ""] {
            let _ = fs::remove_file(&owner);
            if !left.is_empty() {
                symlink(left, &owner).unwrap();
            }
            let Err(error) = launch() else {
                panic!("launch accepted a browser in another profile");
            };
            assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
            assert!(error.to_string().contains("UserDataDir"), "{error}");
        }

        let preflight = Scratch::new();
        let executable = preflight.executable(r#"touch "$0-started"
"#);
        let contents = preflight.0.join("fixture.app/Contents");
        fs::create_dir_all(contents.join("MacOS")).unwrap();
        fs::write(
            contents.join("Info.plist"),
            concat!(
                r#"<?xml version="1.0" encoding="UTF-8"?>"#,
                r#"<plist version="1.0"><dict><key>CFBundleIdentifier</key>"#,
                "<string>ai.dreamference.profile-test</string></dict></plist>",
            ),
        )
        .unwrap();
        let bundled = contents.join("MacOS/browser");
        fs::rename(executable, &bundled).unwrap();
        let result = crate::managed_mac::TEST_FORCED_DOMAIN.with(|forced| {
            let previous = forced.replace(Some("ai.dreamference.profile-test"));
            let result = CleanBrowser::launch(&bundled, &preflight.0, Mode::Headless);
            forced.set(previous);
            result
        });
        assert!(!contents.join("MacOS/browser-started").exists());
        assert!(!preflight.0.join("browser").exists());
        let Err(error) = result else {
            panic!("launch accepted a forced profile");
        };
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
        assert!(error.to_string().contains("UserDataDir"), "{error}");
    }

    /// The half of the switch that keeps a browser under the air gap is Linux only.
    #[cfg(target_os = "macos")]
    #[test]
    fn the_air_gap_leaves_no_browser_on_a_mac_with_the_airgap_layers_on() {
        let scratch = Scratch::new();
        let executable = scratch.executable("");
        fs::write(&executable, ANSWERING_BROWSER).unwrap();
        fs::write(scratch.0.join("config.toml"), "[features]\nbrowser_airgap_layers = true\n").unwrap();
        assert!(!can_contain(&scratch.0));
        for allowed in [Allowed::Contained, Allowed::None] {
            let kill = KillSwitch::default();
            kill.allow(allowed);
            assert!(
                CleanBrowser::launch_with(&executable, &scratch.0, Mode::Headless, &kill).is_err()
            );
        }
        assert!(!scratch.0.join("chromium-launches").exists());
    }

    #[test]
    fn closes_and_reopens_a_persistent_profile() {
        let scratch = Scratch::new();
        let executable = scratch.executable(&format!(
            "{BROWSER}{}",
            r#"
[[ "$profile" = . && "$debugging_pipe" = true && "$default_profile" = true ]]
# Capture the file before the first DevTools request, as Chromium would read it on startup.
cp "$profile/Default/Preferences" "$profile/launch-preferences"
printf '%s\n' "${headless:-false}" > "$profile/headless"
IFS= read -r -d '' request <&3
[[ "$request" = *'"method":"Browser.getVersion"'* ]]
printf '%s\0' '{"method":"Target.targetCreated","params":{}}' >&4
printf '%s\0' '{"id":1,"result":{"protocolVersion":"1.3"}}' >&4
IFS= read -r -d '' request <&3
[[ "$request" = *'"method":"Browser.close"'* ]]
printf 'closed\n' >> "$profile/session"
"#
        ));
        let root = scratch.0.join("browser");
        fs::create_dir(&root).unwrap();
        fs::set_permissions(&root, fs::Permissions::from_mode(0o755)).unwrap();
        let profile = root.join("profile");
        let browser = CleanBrowser::launch(&executable, &scratch.0, Mode::Headless).unwrap();
        assert!(browser.is_running().unwrap());
        assert_eq!(
            launch_preferences(&profile),
            json!({
                "credentials_enable_service": false,
                "credentials_enable_autosignin": false,
                "profile": {"password_manager_enabled": false},
                "autofill": {"profile_enabled": false, "credit_card_enabled": false},
            })
        );
        assert_eq!(
            fs::read_to_string(profile.join("headless")).unwrap(),
            "true\n"
        );
        assert!(matches!(
            CleanBrowser::launch(&executable, &scratch.0, Mode::Headless),
            Err(error) if error.kind() == io::ErrorKind::WouldBlock
        ));
        assert_eq!(
            clear_profile(&scratch.0).unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );

        browser.close().unwrap();
        assert_eq!(
            fs::read_to_string(profile.join("session")).unwrap(),
            "closed\n"
        );

        fs::write(
            profile.join("Default/Preferences"),
            json!({
                "credentials_enable_service": true,
                "credentials_enable_autosignin": true,
                "profile": {"password_manager_enabled": true, "name": "Agent"},
                "autofill": {"profile_enabled": true, "credit_card_enabled": true},
                "session": {"restore_on_startup": 1},
            })
            .to_string(),
        )
        .unwrap();
        let browser = CleanBrowser::launch(&executable, &scratch.0, Mode::Headed).unwrap();
        assert_eq!(
            launch_preferences(&profile),
            json!({
                "credentials_enable_service": false,
                "credentials_enable_autosignin": false,
                "profile": {"password_manager_enabled": false, "name": "Agent"},
                "autofill": {"profile_enabled": false, "credit_card_enabled": false},
                "session": {"restore_on_startup": 1},
            })
        );
        assert_eq!(
            fs::read_to_string(profile.join("headless")).unwrap(),
            "false\n"
        );
        drop(browser);
        assert_eq!(
            fs::read_to_string(profile.join("session")).unwrap(),
            "closed\nclosed\n"
        );

        fs::write(scratch.0.join("browser/other-data"), "keep").unwrap();
        clear_profile(&scratch.0).unwrap();
        clear_profile(&scratch.0).unwrap();
        assert!(!profile.exists());
        assert!(scratch.0.join("browser/other-data").exists());
    }

    #[test]
    fn launch_denies_permission_prompts_and_reports_its_mode() {
        let scratch = Scratch::new();
        let executable = scratch.executable(&format!(
            "{BROWSER}{}",
            r#"
args=" $* "
[[ "$args" = *" --deny-permission-prompts "* ]]
printf '%s\n' "${headless:-false}" > "$profile/headless"
IFS= read -r -d '' request <&3
printf '%s\0' '{"id":1,"result":{"protocolVersion":"1.3"}}' >&4
IFS= read -r -d '' request <&3
"#
        ));
        for mode in [Mode::Headed, Mode::Headless] {
            let browser = CleanBrowser::launch(&executable, &scratch.0, mode).unwrap();
            assert_eq!(browser.mode(), mode);
            let expected = if mode == Mode::Headless {
                "true\n"
            } else {
                "false\n"
            };
            assert_eq!(
                fs::read_to_string(scratch.0.join("browser/profile/headless")).unwrap(),
                expected
            );
            browser.close().unwrap();
        }
    }

    #[test]
    fn an_engaged_kill_switch_ends_a_browser_that_is_starting_and_lets_no_other_start() {
        let scratch = Scratch::new();
        // Never answers the startup command.
        let executable = scratch.executable(r#"touch "$0-launched"; exec sleep 60"#);
        let launched = scratch.0.join("chromium-launched");
        let kill = KillSwitch::default();
        let started = Instant::now();
        thread::scope(|scope| {
            let launch = scope.spawn(|| {
                CleanBrowser::launch_with(&executable, &scratch.0, Mode::Headless, &kill).is_err()
            });
            while !launched.exists() {
                assert!(started.elapsed() < STARTUP_TIMEOUT / 2, "no launch");
                thread::sleep(Duration::from_millis(10));
            }
            kill.engage();
            assert!(launch.join().unwrap());
        });
        assert!(started.elapsed() < STARTUP_TIMEOUT, "{:?}", started.elapsed());
        assert!(!kill.holds_browser());

        fs::remove_file(&launched).unwrap();
        assert!(CleanBrowser::launch_with(&executable, &scratch.0, Mode::Headless, &kill).is_err());
        assert!(!launched.exists());
    }

    #[cfg(target_os = "linux")]
    fn answering_browser(scratch: &Scratch, layers: bool) -> PathBuf {
        fs::write(
            scratch.0.join("config.toml"),
            format!("[features]\nbrowser_airgap_layers = {layers}\n"),
        )
        .unwrap();
        let path = scratch.executable("");
        fs::write(&path, ANSWERING_BROWSER).unwrap();
        path
    }

    #[cfg(target_os = "linux")]
    fn wait_until_ended(browser: &CleanBrowser) {
        let started = Instant::now();
        while browser.is_running().unwrap() {
            assert!(started.elapsed() < CLOSE_TIMEOUT, "still running");
            thread::sleep(Duration::from_millis(10));
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_contained_launch_adds_the_network_off_switches_and_nothing_else() {
        let scratch = Scratch::new();
        let executable = answering_browser(&scratch, true);
        let kill = KillSwitch::default();
        let launch = || CleanBrowser::launch_with(&executable, &scratch.0, Mode::Headless, &kill);
        let normal = launch().unwrap();
        assert!(!normal.contained() && !kill.holds_contained());
        normal.close().unwrap();
        kill.allow(Allowed::Contained);
        let contained = launch().unwrap();
        assert!(contained.contained() && kill.holds_contained());
        contained.close().unwrap();
        assert!(!kill.holds_contained());

        let launches = scratch.0.join("chromium-launches");
        let recorded = fs::read_to_string(&launches).unwrap();
        let lines: Vec<Vec<&str>> =
            recorded.lines().map(|line| line.trim_end().split('\t').collect()).collect();
        assert_eq!(lines.len(), 2);
        let added: Vec<_> = lines[1].iter().filter(|arg| !lines[0].contains(arg)).collect();
        // Spelled out here, so that a dropped or loosened rule fails.
        assert_eq!(
            added,
            [
                &"--host-resolver-rules=MAP * ^NOTFOUND , EXCLUDE localhost , EXCLUDE *.localhost , EXCLUDE 127.0.0.1 , EXCLUDE ::1",
                &"--proxy-server=127.0.0.1:1",
                &"--proxy-bypass-list=localhost;*.localhost;127.0.0.1;[::1]",
            ]
        );
        assert!(lines[0].iter().all(|arg| lines[1].contains(arg)));

        // Without the switch there is no contained browser, and never a normal one instead.
        answering_browser(&scratch, false);
        assert_eq!(launch().err().unwrap().kind(), io::ErrorKind::PermissionDenied);
        fs::write(scratch.0.join("config.toml"), "[features\n").unwrap();
        assert!(launch().is_err());
        assert_eq!(fs::read_to_string(&launches).unwrap(), recorded);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn containment_ends_a_normal_browser_and_leaves_a_contained_one_running() {
        let scratch = Scratch::new();
        let executable = answering_browser(&scratch, true);
        let kill = KillSwitch::default();
        let launch = || CleanBrowser::launch_with(&executable, &scratch.0, Mode::Headless, &kill);
        let normal = launch().unwrap();
        kill.allow(Allowed::Contained);
        assert_eq!(kill.switches(), 1);
        wait_until_ended(&normal);
        drop(normal);

        let contained = launch().unwrap();
        kill.allow(Allowed::Contained);
        kill.release();
        kill.allow(Allowed::Contained);
        assert_eq!(kill.switches(), 3);
        thread::sleep(Duration::from_millis(100));
        assert!(contained.is_running().unwrap());
        kill.engage();
        wait_until_ended(&contained);
        drop(contained);
        assert!(launch().is_err());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn containment_ends_a_normal_browser_that_is_still_starting() {
        let scratch = Scratch::new();
        // Never answers the startup command.
        let executable = scratch.executable(r#"touch "$0-launched"; exec sleep 60"#);
        let launched = scratch.0.join("chromium-launched");
        let kill = KillSwitch::default();
        let started = Instant::now();
        thread::scope(|scope| {
            let launch = scope.spawn(|| {
                CleanBrowser::launch_with(&executable, &scratch.0, Mode::Headless, &kill).is_err()
            });
            while !launched.exists() {
                assert!(started.elapsed() < STARTUP_TIMEOUT / 2, "no launch");
                thread::sleep(Duration::from_millis(10));
            }
            kill.allow(Allowed::Contained);
            assert!(launch.join().unwrap());
        });
        assert!(started.elapsed() < STARTUP_TIMEOUT, "{:?}", started.elapsed());
        assert!(!kill.holds_browser());
    }

    fn launch_preferences(profile: &Path) -> Value {
        serde_json::from_slice(&fs::read(profile.join("launch-preferences")).unwrap()).unwrap()
    }

    #[test]
    fn malformed_preferences_prevent_launch() {
        let scratch = Scratch::new();
        let profile = scratch.0.join("browser/profile/Default");
        DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&profile)
            .unwrap();
        let preferences = profile.join("Preferences");
        fs::write(&preferences, b"{").unwrap();
        let executable = scratch.executable(r#"touch "$0-launched""#);
        assert!(CleanBrowser::launch(&executable, &scratch.0, Mode::Headless).is_err());
        assert!(!scratch.0.join("chromium-launched").exists());
        assert_eq!(fs::read(&preferences).unwrap(), b"{");
    }

    #[test]
    fn releasing_the_profile_unlocks_even_with_an_inherited_descriptor() {
        let scratch = Scratch::new();
        let profile = Profile::acquire(&scratch.0, true).unwrap().unwrap();
        let inherited_descriptor = profile.lock.try_clone().unwrap();
        drop(profile);
        assert!(Profile::acquire(&scratch.0, false).unwrap().is_some());
        drop(inherited_descriptor);
    }

    #[test]
    fn failed_start_releases_profile_and_reports_sandbox_setup() {
        let scratch = Scratch::new();
        let executable = scratch.executable("exit 83");
        let Err(error) = CleanBrowser::launch(&executable, &scratch.0, Mode::Headless) else {
            panic!("a child which exits during startup must fail");
        };
        assert!(error.to_string().contains("ragon-admin host setup"));
        clear_profile(&scratch.0).unwrap();
    }

    #[test]
    fn shutdown_kills_the_descendant_left_by_an_exiting_wrapper() {
        let scratch = Scratch::new();
        let executable = scratch.executable(
            r#"
IFS= read -r -d '' request <&3
sleep 30 3<&- 4>&- &
printf '%s\0' '{"id":1,"result":{"protocolVersion":"1.3"}}' >&4
IFS= read -r -d '' request <&3
[[ "$request" = *'"method":"Browser.close"'* ]]
exit 0
"#,
        );
        let mut browser = CleanBrowser::launch(&executable, &scratch.0, Mode::Headless).unwrap();
        let group = browser.child.as_ref().unwrap().id() as libc::pid_t;
        assert!(browser.is_running().unwrap());
        assert_eq!(
            clear_profile(&scratch.0).unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
        browser.shutdown(Duration::from_millis(100)).unwrap();
        assert!(!group_has_live_processes(group).unwrap());
        drop(browser);
        clear_profile(&scratch.0).unwrap();
    }

    #[test]
    fn profile_cannot_be_cleared_after_server_exit_with_a_live_descendant() {
        const SERVER_HOME: &str = "RAGON_TEST_ORPHANED_BROWSER_HOME";
        if let Some(home) = std::env::var_os(SERVER_HOME) {
            let home = Path::new(&home);
            let mut browser =
                CleanBrowser::launch(&home.join("chromium"), home, Mode::Headless).unwrap();
            // The browser wrapper has exited and been reaped. Only its descendant remains.
            assert!(browser.child.as_mut().unwrap().wait().unwrap().success());
            assert!(browser.is_running().unwrap());
            // Model a server exit without any browser shutdown or Rust destructor.
            std::process::exit(0);
        }

        let scratch = Scratch::new();
        let executable = scratch.executable(
            r#"
IFS= read -r -d '' request <&3
sleep 30 3<&- 4>&- &
printf '%s\n' "$$" > "$0-group"
printf '%s\0' '{"id":1,"result":{"protocolVersion":"1.3"}}' >&4
"#,
        );
        let server = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "clean::tests::profile_cannot_be_cleared_after_server_exit_with_a_live_descendant",
            ])
            .env(SERVER_HOME, &scratch.0)
            .status()
            .unwrap();
        let group: libc::pid_t = fs::read_to_string(executable.with_file_name("chromium-group"))
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        let live = group_has_live_processes(group).unwrap();
        let clear = clear_profile(&scratch.0);
        // SAFETY: The fixture owns this private group and its sleeping descendant is still live.
        if live {
            assert_eq!(unsafe { libc::killpg(group, libc::SIGKILL) }, 0);
        }
        assert!(server.success());
        assert!(live);
        assert_eq!(clear.unwrap_err().kind(), io::ErrorKind::WouldBlock);
        assert!(
            scratch
                .0
                .join("browser/profile/Default/Preferences")
                .is_file()
        );
    }

    #[test]
    fn launch_and_clear_after_an_ancestor_swap_stay_in_the_locked_directory() {
        let scratch = Scratch::new();
        let ancestor = scratch.0.join("ancestor");
        let home = ancestor.join("home");
        let replacement = scratch.0.join("replacement");
        let replacement_home = replacement.join("home");
        let original = Profile::acquire(&home, true).unwrap().unwrap();
        let directory = original.prepare(false).unwrap();
        let other = Profile::acquire(&replacement_home, true).unwrap().unwrap();
        other.prepare(false).unwrap();
        let sentinel = replacement_home.join("browser/profile/keep");
        fs::write(&sentinel, "keep").unwrap();
        let outside = scratch.0.join("outside");
        fs::create_dir(&outside).unwrap();
        fs::write(outside.join("keep"), "outside").unwrap();
        symlink(&outside, home.join("browser/profile/link")).unwrap();

        let moved = scratch.0.join("moved");
        fs::rename(&ancestor, &moved).unwrap();
        fs::rename(&replacement, &ancestor).unwrap();

        let executable = scratch.executable(&format!(
            "{BROWSER}{}",
            r#"
profile=$(cd "$profile" && pwd -P)
[[ -f "$profile/Default/Preferences" && ! -e "$profile/keep" ]]
printf 'launched\n' > "$profile/launch-marker"
IFS= read -r -d '' request <&3
printf '%s\0' '{"id":1,"result":{"protocolVersion":"1.3"}}' >&4
IFS= read -r -d '' request <&3
"#,
        ));
        let mut browser = CleanBrowser::launch_prepared(
            &executable,
            original,
            &directory,
            Mode::Headless,
            None,
            &KillSwitch::default(),
            Switches { suppress_background: false, contained: false },
        )
        .unwrap();
        assert!(moved.join("home/browser/profile/launch-marker").is_file());
        assert!(!home.join("browser/profile/launch-marker").exists());
        browser.shutdown(CLOSE_TIMEOUT).unwrap();
        browser.profile.clear().unwrap();
        assert!(!moved.join("home/browser/profile").exists());
        assert_eq!(fs::read_to_string(outside.join("keep")).unwrap(), "outside");
        assert_eq!(
            fs::read_to_string(home.join("browser/profile/keep")).unwrap(),
            "keep"
        );
        assert_eq!(
            clear_profile(&home).unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
    }

    #[test]
    fn launch_refuses_a_writable_ancestor() {
        let scratch = Scratch::new();
        let ancestor = scratch.0.join("ancestor");
        fs::create_dir(&ancestor).unwrap();
        fs::set_permissions(&ancestor, fs::Permissions::from_mode(0o777)).unwrap();
        let home = ancestor.join("home");
        let executable = scratch.executable(r#"touch "$0-launched""#);
        assert!(matches!(
            CleanBrowser::launch(&executable, &home, Mode::Headless),
            Err(error) if error.kind() == io::ErrorKind::PermissionDenied
        ));
        assert!(!home.exists());
        assert!(!scratch.0.join("chromium-launched").exists());
    }

    #[test]
    fn a_refused_browser_folder_is_named_with_the_way_to_fix_it() {
        let scratch = Scratch::new();
        let ancestor = scratch.0.join("ancestor");
        fs::create_dir(&ancestor).unwrap();
        fs::set_permissions(&ancestor, fs::Permissions::from_mode(0o777)).unwrap();
        let refused = open_browser_home(&ancestor.join("home"), true).unwrap_err();
        assert_eq!(refused.kind(), io::ErrorKind::PermissionDenied);
        let text = refused.to_string();
        assert!(text.contains(&format!("chmod go-w '{}'", ancestor.display())), "{text}");
        assert!(!ancestor.join("home").exists());
        // The suggested command is enough.
        fs::set_permissions(&ancestor, fs::Permissions::from_mode(0o755)).unwrap();
        open_browser_home(&ancestor.join("home"), true).unwrap().unwrap();

        // Somebody else's folder is named, but a command that cannot work is not suggested.
        let foreign = untrusted_directory_at(Path::new("/srv/theirs"), false).to_string();
        assert!(foreign.contains("/srv/theirs belongs to another account"), "{foreign}");
        assert!(!foreign.contains("chmod"), "{foreign}");
    }

    #[test]
    fn fresh_clear_refuses_an_unlocked_replacement() {
        const CLEAR_CHILD: &str = "RAGON_TEST_BROWSER_CLEAR_CHILD";
        if std::env::var_os(CLEAR_CHILD).is_some() {
            std::process::exit(crate::mcp::run_cli(&["clear".to_owned()]));
        }

        let scratch = Scratch::new();
        let replacement = scratch.0.join("replacement");
        let profile = Profile::acquire(&replacement, true).unwrap().unwrap();
        profile.prepare(false).unwrap();
        drop(profile);
        let sentinel = replacement.join("browser/profile/keep");
        fs::write(&sentinel, "keep").unwrap();
        let lock = replacement.join("browser/profile.lock");
        fs::remove_file(&lock).unwrap();

        let ancestor = scratch.0.join("ancestor");
        fs::create_dir(&ancestor).unwrap();
        fs::set_permissions(&ancestor, fs::Permissions::from_mode(0o777)).unwrap();
        let home = ancestor.join("home");
        symlink(&replacement, &home).unwrap();

        let clear = Command::new(std::env::current_exe().unwrap())
            .args([
                "--nocapture",
                "--exact",
                "clean::tests::fresh_clear_refuses_an_unlocked_replacement",
            ])
            .env(CLEAR_CHILD, "1")
            .env("CODEX_HOME", &home)
            .output()
            .unwrap();
        assert_eq!(clear.status.code(), Some(1));
        assert!(String::from_utf8_lossy(&clear.stderr).contains("restricted permissions"));
        assert_eq!(fs::read_to_string(&sentinel).unwrap(), "keep");
        assert!(!lock.exists());

        // A directory replacement under the writable ancestor must be refused too.
        fs::remove_file(&home).unwrap();
        fs::rename(&replacement, &home).unwrap();
        assert_eq!(
            clear_profile(&home).unwrap_err().kind(),
            io::ErrorKind::PermissionDenied
        );
        assert_eq!(
            fs::read_to_string(home.join("browser/profile/keep")).unwrap(),
            "keep"
        );
        assert!(!home.join("browser/profile.lock").exists());
    }

    #[test]
    fn a_symlink_cannot_substitute_another_profile() {
        let scratch = Scratch::new();
        let other_profile = scratch.0.join("other");
        DirBuilder::new()
            .mode(0o700)
            .create(&other_profile)
            .unwrap();
        fs::write(other_profile.join("keep"), "keep").unwrap();
        let profile = Profile::acquire(&scratch.0, true).unwrap().unwrap();
        drop(profile);
        symlink(&other_profile, scratch.0.join("browser/profile")).unwrap();

        let executable = scratch.executable("exit 83");
        assert!(matches!(
            CleanBrowser::launch(&executable, &scratch.0, Mode::Headless),
            Err(error) if error.kind() == io::ErrorKind::PermissionDenied
        ));
        assert_eq!(
            clear_profile(&scratch.0).unwrap_err().kind(),
            io::ErrorKind::PermissionDenied
        );
        assert!(other_profile.join("keep").exists());
    }

    /// A browser that answers the start-up handshake and then waits for `Browser.close`.
    const HANDSHAKE_BROWSER: &str = r#"
IFS= read -r -d '' request <&3
[[ "$request" = *'"method":"Browser.getVersion"'* ]]
printf '%s\0' '{"id":1,"result":{"protocolVersion":"1.3"}}' >&4
IFS= read -r -d '' request <&3
"#;

    fn prepare_browser_root(scratch: &Scratch) {
        let root = scratch.0.join("browser");
        fs::create_dir(&root).unwrap();
        fs::set_permissions(&root, fs::Permissions::from_mode(0o755)).unwrap();
    }

    /// A stand-in for `systemd-run` that logs what it was given and, like the real one in scope
    /// mode, replaces itself with the command after `--`.
    /// These tests wait for their stand-in's answer, not for a clock: only a hang ends the wait.
    const STAND_IN_ANSWERS: Duration = Duration::from_secs(120);

    fn fake_systemd_run(scratch: &Scratch) -> PathBuf {
        let path = scratch.0.join("systemd-run");
        let log = scratch.0.join("systemd-run.log");
        fs::write(
            &path,
            format!(
                "#!/bin/bash\nprintf '%s\\n' \"$*\" >> '{}'\nwhile [ \"$1\" != -- ]; do shift; done\nshift\nexec \"$@\"\n",
                log.display()
            ),
        )
        .unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
        path
    }

    #[test]
    fn a_capped_launch_runs_the_browser_inside_the_scope_wrapper() {
        let scratch = Scratch::new();
        prepare_browser_root(&scratch);
        let executable = scratch.executable(&format!("{BROWSER}{HANDSHAKE_BROWSER}"));
        let cap = MemoryCap {
            systemd_run: fake_systemd_run(&scratch),
            memory_max_mib: 2560,
            probe_timeout: STAND_IN_ANSWERS,
        };
        let browser =
            CleanBrowser::launch_capped(
            &executable,
            &scratch.0,
            Mode::Headless,
            Some(&cap),
            &KillSwitch::default(),
        )
        .unwrap();
        assert_eq!(browser.cap_status(), &CapStatus::Capped(2560));
        // The wrapper's process is the browser's own: the group the server kills is the browser's.
        assert!(browser.is_running().unwrap());
        browser.close().unwrap();
        let log = fs::read_to_string(scratch.0.join("systemd-run.log")).unwrap();
        let lines: Vec<&str> = log.lines().collect();
        assert_eq!(lines.len(), 2, "{log}");
        assert_eq!(
            lines[0],
            "--user --scope --quiet -p MemoryMax=2560M -p MemorySwapMax=0 -- true"
        );
        assert!(
            lines[1]
                .starts_with("--user --scope --quiet -p MemoryMax=2560M -p MemorySwapMax=0 -- ")
                && lines[1].contains("chromium --user-data-dir=. --remote-debugging-pipe"),
            "{log}"
        );
    }

    #[test]
    fn the_kill_switch_ends_a_capped_browser() {
        let scratch = Scratch::new();
        prepare_browser_root(&scratch);
        let executable = scratch.executable(&format!("{BROWSER}{HANDSHAKE_BROWSER}"));
        let systemd_run = fake_systemd_run(&scratch);
        // The trial scope answers later than a person's browser start would wait, as it did once
        // on a loaded machine.
        let slow = fs::read_to_string(&systemd_run).unwrap().replacen(
            "#!/bin/bash\n",
            "#!/bin/bash\n[ \"${*: -1}\" = true ] && sleep 6\n",
            1,
        );
        fs::write(&systemd_run, slow).unwrap();
        let cap = MemoryCap {
            systemd_run,
            memory_max_mib: 2560,
            probe_timeout: STAND_IN_ANSWERS,
        };
        let kill = KillSwitch::default();
        let browser =
            CleanBrowser::launch_capped(&executable, &scratch.0, Mode::Headless, Some(&cap), &kill)
                .unwrap();
        assert_eq!(browser.cap_status(), &CapStatus::Capped(2560));
        assert!(browser.is_running().unwrap());

        kill.engage();
        let group = browser.child.as_ref().unwrap().id() as libc::pid_t;
        wait_for_group_exit(group, Instant::now() + CLOSE_TIMEOUT).unwrap();
        browser.close().unwrap();
        assert!(!kill.holds_browser());
    }

    #[test]
    fn a_launch_without_systemd_runs_uncapped_and_says_why() {
        let scratch = Scratch::new();
        prepare_browser_root(&scratch);
        let executable = scratch.executable(&format!("{BROWSER}{HANDSHAKE_BROWSER}"));
        let cap = MemoryCap {
            systemd_run: scratch.0.join("no-such-systemd-run"),
            memory_max_mib: 2560,
            probe_timeout: STAND_IN_ANSWERS,
        };
        let browser =
            CleanBrowser::launch_capped(
            &executable,
            &scratch.0,
            Mode::Headless,
            Some(&cap),
            &KillSwitch::default(),
        )
        .unwrap();
        assert_eq!(
            browser.cap_status(),
            &CapStatus::Failed("systemd-run is not installed".into())
        );
        assert!(browser.cap_status().notice().is_some());
        assert!(browser.is_running().unwrap());
        browser.close().unwrap();
    }

    /// The real thing, where the user's systemd can make a scope: the browser lands in its own
    /// `.scope` unit whose `memory.max` is the cap and whose swap is off. Skipped elsewhere.
    #[cfg(target_os = "linux")]
    #[test]
    fn the_real_scope_caps_the_browsers_memory_and_swap() {
        let Some(cap) = MemoryCap::system_default() else {
            return;
        };
        if Command::new(&cap.systemd_run)
            .args(["--user", "--scope", "--quiet", "--", "true"])
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map(|status| !status.success())
            .unwrap_or(true)
        {
            eprintln!("skipped: this host has no user systemd scope");
            return;
        }
        let scratch = Scratch::new();
        prepare_browser_root(&scratch);
        let executable = scratch.executable(&format!(
            "{BROWSER}{}{HANDSHAKE_BROWSER}",
            r#"
path=$(cut -d: -f3 /proc/self/cgroup)
cat "/sys/fs/cgroup$path/memory.max" > ./memory-max
cat "/sys/fs/cgroup$path/memory.swap.max" > ./swap-max
echo "$path" > ./cgroup-path
"#
        ));
        let browser =
            CleanBrowser::launch_capped(
            &executable,
            &scratch.0,
            Mode::Headless,
            Some(&cap),
            &KillSwitch::default(),
        )
        .unwrap();
        assert_eq!(
            browser.cap_status(),
            &CapStatus::Capped(CLEAN_MEMORY_CAP_MIB)
        );
        let profile = scratch.0.join("browser/profile");
        assert_eq!(
            fs::read_to_string(profile.join("memory-max"))
                .unwrap()
                .trim(),
            (CLEAN_MEMORY_CAP_MIB * 1024 * 1024).to_string()
        );
        assert_eq!(
            fs::read_to_string(profile.join("swap-max")).unwrap().trim(),
            "0"
        );
        assert!(
            fs::read_to_string(profile.join("cgroup-path"))
                .unwrap()
                .trim()
                .ends_with(".scope")
        );
        browser.close().unwrap();
    }

    #[test]
    fn an_uncapped_launch_is_not_a_failed_cap() {
        let scratch = Scratch::new();
        prepare_browser_root(&scratch);
        let executable = scratch.executable(&format!("{BROWSER}{HANDSHAKE_BROWSER}"));
        let browser = CleanBrowser::launch(&executable, &scratch.0, Mode::Headless).unwrap();
        assert_eq!(browser.cap_status(), &CapStatus::NotApplicable);
        browser.close().unwrap();
    }
}
