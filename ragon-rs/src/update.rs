//! `ragon update`: replace this installation with the latest Ragon release's prebuilt binaries.
//!
//! Codex's own `update` picks an installer (npm, brew, OpenAI's install script) from how Codex was
//! installed, which would put upstream Codex in Ragon's place. Patch 0008 sends the subcommand
//! here instead. The release workflow attaches, per target, a gzipped `ragon`, a gzipped
//! `codex-code-mode-host`, the gzipped web commands `ragon-search` and `ragon-fetch`, the gzipped
//! code index router `ragon-code`, the gzipped local file index `ragon-docs` (Linux), and a
//! `sha256sums` file covering all of them; this downloads
//! the latest published release's assets, checks the release's signature (the release-wide
//! `SHA256SUMS` signed by Ragon's release key, which lists the per-target checksum file;
//! src/release_signature.rs), verifies every archive against the checksum file, and
//! swaps the binaries in next to the running executable. The web commands and `ragon-code` are
//! optional: a release without them keeps the installed ones.
//!
//! On a Mac and on Windows the one-line installers also install the desktop app, and leave a
//! record of it ([`APP_RECORD`], beside the install folder's `bin`). When that record is there and
//! the app is still where it says, `ragon update` updates the app too, from the same release and
//! under the same checks: the dmg or the NSIS installer must match its line in the signed
//! `SHA256SUMS`, and it is downloaded here rather than by a browser, so it carries no quarantine
//! mark or Mark of the Web (the owner's decision, specs/DREAMFERENCE_SETUP.md §3.2).
//! An app the user installed by hand, with no record, is left alone, and so is one that is running.
//!
//! The repository is public, so no token is needed. `GH_TOKEN` or `GITHUB_TOKEN` is sent when set,
//! which raises GitHub's rate limit; a logged-in `gh`'s token is used only for a fork named by
//! `RAGON_RELEASE_REPO`. A token only ever goes to `api.github.com`, never to a download URL
//! the release names (security review).

use std::collections::HashMap;
use std::ffi::OsStr;
use std::io::Read;
use std::io::Write;
use std::path::Path;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use anyhow::Context;
use anyhow::bail;
use sha2::Digest;
use sha2::Sha256;

use crate::release_signature;
use ragon_update_rollback::{Installed, Release};

/// Where releases are published. `RAGON_RELEASE_REPO` overrides it, e.g. for a fork.
pub const RELEASE_REPO: &str = "dreamference/ragon";

/// The Ragon release this binary was built as. The release workflow sets `RAGON_VERSION` when it
/// builds. An unset or empty stamp counts as a source build.
pub const RAGON_VERSION: Option<&str> = match option_env!("RAGON_VERSION") {
    Some(version) if version.is_empty() => None,
    version => version,
};

/// The version a user is shown for a crate whose `CARGO_PKG_VERSION` is `cargo`: the release this
/// binary was built as. Cargo takes semantic versions only, so a patch release of a release
/// (`0.9.8.1`) is stamped `0.9.8+1`; `--version`, the session header, the status card and
/// `exec`'s banner print `0.9.8.1`, the number the release, the updater and the QA checks use.
/// A source build's text is allocated once for each version asked about; that is one, or two in a
/// snapshot test that puts its own text in the version's place.
pub fn shown_version(cargo: &str) -> &'static str {
    static SHOWN: std::sync::Mutex<std::collections::BTreeSet<&'static str>> =
        std::sync::Mutex::new(std::collections::BTreeSet::new());
    if let Some(release) = RAGON_VERSION {
        if let Some(display) = option_env!("RAGON_DISPLAY_VERSION") {
            if display.strip_prefix(release).is_some_and(|suffix| suffix.starts_with("+g")) {
                return display;
            }
        }
        return release;
    }
    let form = release_form(cargo).unwrap_or_else(|| cargo.to_owned());
    let mut shown = SHOWN.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(known) = shown.get(form.as_str()) {
        return known;
    }
    let kept: &'static str = Box::leak(form.into_boxed_str());
    shown.insert(kept);
    kept
}

/// The release form of Cargo's stamp for a patch release (`0.9.8+1` -> `0.9.8.1`); `None` for
/// any other version, which is shown as it is.
pub(crate) fn release_form(cargo: &str) -> Option<String> {
    let (release, fourth) = cargo.split_once('+')?;
    let release = semver::Version::parse(release).ok().filter(|v| v.pre.is_empty())?;
    let fourth: u64 = fourth.parse().ok()?;
    Some(format!("{release}.{fourth}"))
}

/// Code Mode's host process, which Codex looks for next to its own executable under this name.
pub const CODE_MODE_HOST: &str = "codex-code-mode-host";

/// The agent's web commands (`ragon-web-rs/`), installed beside `ragon` and linked into
/// `~/.local/bin`, because the prompt names them and the model's shell must find them.
pub const WEB_COMMANDS: [&str; 2] = ["ragon-search", "ragon-fetch"];

/// The code index router (`ragon-code-rs/`). The launcher looks for it beside `ragon`
/// (`code_index::binary`), and the prompt names it, so it is linked into `~/.local/bin` as well.
/// The release carries the router only: the indexers it runs are fetched by
/// `ragon-admin code setup`.
pub const CODE_COMMAND: &str = "ragon-code";

/// The local file index (`ragon-docs-rs/`, Linux only). The launcher looks for it beside `ragon`
/// (`docs_index::binary`). The release carries the binary only: PDFium, ONNX Runtime and the
/// embedding model it loads are fetched, pinned, by `ragon-admin docs setup`.
pub const DOCS_COMMAND: &str = "ragon-docs";

/// Ragon over Signal's bridge (`ragon-rs/signal/`, Linux only). `ragon signal setup` copies it
/// for the bridge's system account (`signal::bridge_beside`), and `ragon signal setup --refresh`
/// copies it again after an update. The release carries the binary only: signal-cli and its Java
/// runtime are fetched, pinned, by setup. It is never linked onto PATH: the commands are
/// `ragon signal …`.
pub const SIGNAL_COMMAND: &str = "ragon-signal";

/// The delegation plugin's server (`ragon-rs/delegate/`, Linux only). The plugin runs it by its name, so
/// it is linked onto PATH.
pub const DELEGATE_COMMAND: &str = "ragon-delegate";

/// The node monitor (`ragon-rs/node-monitor/`, Linux only). `ragon-node-monitor.service` runs the
/// installed copy, and `ragon-admin monitor`, `ragon web` and the public-web notices run it from
/// `~/.local/bin`, so it is linked onto PATH.
pub const MONITOR_COMMAND: &str = "ragon-node-monitor";

/// Scheduled automations' standalone runner (`ragon-rs/automations-runner/`, on every system). The scheduler in `ragon web` and `ragon automations serve` starts it beside `ragon`
/// (`automations_sched::host::HostMachine::new`). Never linked onto PATH: the user commands are
/// `ragon automations …`.
pub const AUTOMATIONS_RUNNER_COMMAND: &str = "ragon-automation-run-one";

/// Scheduled automations' CLI (`ragon-rs/automations-cli/`, Linux only until phase 12). The
/// launcher dispatches `ragon automations <command>` to it beside `ragon` (`automations.rs`),
/// never looking it up on PATH.
pub const AUTOMATIONS_CLI_COMMAND: &str = "ragon-automations";

/// The program of the update rollback (`ragon-rs/update-rollback/`); `ragon update --set-up-rollback`
/// copies it to its fixed path.
pub const RESCUE_COMMAND: &str = "ragon-rescue";

/// The primary's watchdog (`ragon-rs/watchdog/`, every system). Its own `install`, run as root or administrator, copies it
/// for its service; run again after an update, it copies the new one. Never linked onto PATH.
pub const WATCHDOG_COMMAND: &str = "ragon-primary-watchdog";

/// The exporter of telemetry to the admin's own collector (`ragon-rs/telemetry-export/`), started by
/// the node's supervisor. In the Mac and Windows releases only.
pub const EXPORT_COMMAND: &str = "ragon-telemetry-export";

/// The node's name-service client (`ragon-rs/names/`, every system). `ragon-admin web public name`
/// invokes it beside `ragon`; never linked onto PATH.
pub const NAME_COMMAND: &str = "ragon-name";

/// The DGX Spark advisor's engine program, for a DGX Spark node only ([`is_spark_node`]) and so not one of
/// [`optional_commands`]. `ragon-admin advisor setup` takes it from beside `ragon`, never from PATH. It must be
/// of the same release as `ragon`: a release without it takes the installed one away.
pub const ADVISOR_COMMAND: &str = "ragon-glm53-pair";

/// The profiler that ragon-admin invokes beside ragon.
pub const PROFILE_COMMAND: &str = "ragon-profile";

/// The commands a release may carry beside `ragon`, each installed if its asset is present and
/// kept as installed if not.
pub fn optional_commands() -> [&'static str; 14] {
    [
        WEB_COMMANDS[0],
        WEB_COMMANDS[1],
        CODE_COMMAND,
        DOCS_COMMAND,
        SIGNAL_COMMAND,
        DELEGATE_COMMAND,
        MONITOR_COMMAND,
        AUTOMATIONS_RUNNER_COMMAND,
        AUTOMATIONS_CLI_COMMAND,
        RESCUE_COMMAND,
        WATCHDOG_COMMAND,
        EXPORT_COMMAND,
        NAME_COMMAND,
        PROFILE_COMMAND,
    ]
}

/// Those of them that a release has for the system `os`, and the programs of the sandbox on Windows. What
/// the installers put there: a program missing here stays old in every update.
fn optional_on(os: &str) -> Vec<&'static str> {
    let mut names = optional_commands().to_vec();
    names.retain(|&name| match name {
        DOCS_COMMAND
        | SIGNAL_COMMAND
        | DELEGATE_COMMAND
        | MONITOR_COMMAND
        | AUTOMATIONS_CLI_COMMAND => os == "linux",
        // Linux releases do not carry it.
        EXPORT_COMMAND => os != "linux",
        _ => true,
    });
    if os == "windows" {
        names.extend(WINDOWS_SANDBOX_HELPERS);
    }
    names
}

/// Whether an optional command is linked into `~/.local/bin` beside `ragon`.
pub fn linked_onto_path(name: &str) -> bool {
    !matches!(
        name,
        SIGNAL_COMMAND
            | AUTOMATIONS_RUNNER_COMMAND
            | AUTOMATIONS_CLI_COMMAND
            | RESCUE_COMMAND
            | WATCHDOG_COMMAND
            | EXPORT_COMMAND
            | NAME_COMMAND
            | PROFILE_COMMAND
    )
}

/// Lock file inside the shared binary installation directory serializing explicit updates and
/// startup runner repairs across processes and `CODEX_HOME` stores.
pub const DESTINATION_LOCK_FILE: &str = ".install.lock";

/// Outcome of checking and (when stamped and online) repairing the sibling runner
/// `ragon-automation-run-one` before starting the automations scheduler.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunnerRepairStatus {
    /// This system's releases carry no such sibling.
    NotRequired,
    /// `ragon-automation-run-one` was already executable beside the launcher.
    Ready,
    /// `ragon-automation-run-one` was missing, fetched from the matching signed release, verified,
    /// and atomically installed beside the launcher executable.
    Repaired,
    /// `ragon-automation-run-one` is required and remains unavailable beside the launcher.
    Missing { reason: String },
}

impl RunnerRepairStatus {
    /// Whether the scheduler may enter its run-admission loop.
    pub fn can_admit_runs(&self) -> bool {
        matches!(self, Self::NotRequired | Self::Ready | Self::Repaired)
    }
}

/// Advisory lock held on [`DESTINATION_LOCK_FILE`] inside an installation directory.
pub struct DestinationLock {
    _file: std::fs::File,
}

/// Whether the automations runner is absent or not executable beside `ragon`.
///
/// Updaters before automations (`v0.9.9.2` and older) enumerated a fixed asset list without
/// `ragon-automation-run-one`, so upgrading from one of those builds leaves the new `ragon` at
/// `latest` without its sibling runner.
pub fn runner_missing_beside(install_dir: &Path) -> bool {
    sibling_missing_beside(install_dir, AUTOMATIONS_RUNNER_COMMAND)
}

/// Whether the Linux automations CLI sibling `ragon-automations` is absent or not executable beside `ragon`.
pub fn automations_cli_missing_beside(install_dir: &Path) -> bool {
    sibling_missing_beside(install_dir, AUTOMATIONS_CLI_COMMAND)
}

/// Whether the Linux node monitor `ragon-node-monitor` is absent or not executable beside `ragon`.
/// An updater from before the monitor leaves a node on the current version without it.
pub fn monitor_missing_beside(install_dir: &Path) -> bool {
    sibling_missing_beside(install_dir, MONITOR_COMMAND)
}

/// Whether `ragon-delegate` is absent or not executable beside `ragon`, or not of its release: an updater
/// that did not know it left the one that was there (tracker #1905). Both are asked, so no file's age counts.
/// One from before it could say its release is of another. A `ragon` that does not say its own decides nothing.
pub fn delegate_due_beside(install_dir: &Path) -> bool {
    sibling_missing_beside(install_dir, DELEGATE_COMMAND)
        || sibling_built_here(DELEGATE_COMMAND)
            && installed_launcher_version(install_dir, &installed_name("ragon"))
                .is_ok_and(|release| !delegate_is_of(install_dir, &release))
}

/// Whether `ragon-delegate --version` names `release`.
fn delegate_is_of(install_dir: &Path, release: &str) -> bool {
    let delegate = install_dir.join(installed_name(DELEGATE_COMMAND));
    let output = output_within(std::process::Command::new(delegate).arg("--version"), VERSION_ANSWER);
    let Ok(Some(output)) = output else { return false };
    let said = String::from_utf8_lossy(&output.stdout);
    let mut fields = said.split_whitespace();
    output.status.success()
        && fields.next() == Some(DELEGATE_COMMAND)
        && fields.next().is_some_and(|its| its.trim_start_matches('v') == release)
}

/// Whether any sibling the release carries beside `ragon` (the automations runner and CLI, the node
/// monitor, the delegate) is absent or left behind: a node on the current version is then not "latest".
pub fn any_binary_sibling_missing_beside(install_dir: &Path) -> bool {
    runner_missing_beside(install_dir)
        || automations_cli_missing_beside(install_dir)
        || monitor_missing_beside(install_dir)
        || delegate_due_beside(install_dir)
}

/// Whether this machine is a node on a DGX Spark, as install.sh decides it: `ragon-admin` is installed, and
/// the GB10's GPU, the same in every maker's machine, is on the PCI bus.
fn is_spark_node() -> bool {
    cfg!(all(target_os = "linux", target_arch = "aarch64"))
        && crate::node_command::admin_path().is_some()
        && has_gb10(Path::new("/sys/bus/pci/devices"))
}

fn has_gb10(devices: &Path) -> bool {
    let reads = |device: &Path, file: &str, id: &str| {
        std::fs::read_to_string(device.join(file)).is_ok_and(|text| text.trim() == id)
    };
    std::fs::read_dir(devices).into_iter().flatten().flatten().any(|device| {
        reads(&device.path(), "vendor", "0x10de") && reads(&device.path(), "device", "0x2e12")
    })
}

/// Whether releases for this system carry `command`, one of [`optional_commands`].
fn sibling_built_here(command: &str) -> bool {
    optional_on(std::env::consts::OS).contains(&command)
}

fn sibling_missing_beside(install_dir: &Path, command: &str) -> bool {
    sibling_built_here(command)
        && !ragon_automations_sched::host::runner_is_executable(&install_dir.join(installed_name(command)))
}

/// Whether the installed Mac node needs the release manifests for an update or swap recovery.
fn mac_node_due(mac: &crate::mac_node_update::MacNode, tag: &str) -> bool {
    mac_node_older(mac, tag)
        || same_release(&mac.version, tag)
            && (!mac.exporter().is_file()
                || mac.prefix.join(crate::mac_node_update::PENDING_UPDATE).try_exists().unwrap_or(true))
}

fn mac_node_lacks_exporter(mac: &crate::mac_node_update::MacNode, tag: &str) -> bool {
    same_release(&mac.version, tag) && !mac.exporter().is_file()
}

/// Whether release `tag` has the telemetry exporter for `target`, for a node that lacks it. The signed
/// manifest says so (`sums`, the target's own, which the signed SHA256SUMS covers). The release's `assets` are
/// an unsigned list: one that says otherwise ends the update.
fn carries_exporter(
    sums: &HashMap<String, String>,
    assets: &HashMap<&str, &str>,
    target: &str,
    tag: &str,
) -> anyhow::Result<bool> {
    let asset = format!("{EXPORT_COMMAND}-{target}.gz");
    match (
        sums.contains_key(&asset),
        assets.contains_key(asset.as_str()),
    ) {
        (true, false) => bail!(
            "release {tag} is missing {asset}, which its signed checksums list; nothing was installed"
        ),
        (false, true) => bail!(
            "release {tag} has {asset}, but the signed {} has no checksum for {asset}; nothing was installed",
            release_signature::SUMS_ASSET
        ),
        (listed, _) => Ok(listed),
    }
}

fn same_release(installed: &str, tag: &str) -> bool {
    installed.trim_start_matches('v') == tag.trim_start_matches('v')
}

/// The same for a Windows node.
fn node_lacks_exporter(node: &crate::node_update::NodeInstall, tag: &str) -> bool {
    same_release(&node.tag, tag) && !node.ragon().with_file_name(format!("{EXPORT_COMMAND}.exe")).is_file()
}

fn mac_node_older(mac: &crate::mac_node_update::MacNode, tag: &str) -> bool {
    matches!(decide(Some(mac.version.trim_start_matches('v')), tag.trim_start_matches('v')), Decision::Install)
}

/// Updates whichever node this machine has, the Windows one or the Mac one.
async fn update_nodes<F, Fut>(
    node: &Option<crate::node_update::NodeInstall>,
    mac: &Option<crate::mac_node_update::MacNode>,
    tag: &str,
    assets: &HashMap<&str, &str>,
    download: &F,
    all_sums: &[u8],
    binaries: &[(String, Vec<u8>)],
) -> anyhow::Result<()>
where
    F: Fn(String) -> Fut,
    Fut: std::future::Future<Output = anyhow::Result<Vec<u8>>>,
{
    if let Some(node) = node {
        crate::node_update::update(node, tag, assets, download, all_sums, binaries).await?;
    }
    if let Some(mac) = mac {
        crate::mac_node_update::update(mac, tag, assets, download, all_sums, binaries).await?;
    }
    Ok(())
}

fn node_older(node: &crate::node_update::NodeInstall, tag: &str) -> bool {
    matches!(decide(Some(node.tag.trim_start_matches('v')), tag.trim_start_matches('v')), Decision::Install)
}

fn node_needs_release_or_recovery(node: &crate::node_update::NodeInstall, tag: &str) -> bool {
    // Let update preflight report an unreadable journal. A pending swap on a newer node
    // must not make an older release eligible.
    node_older(node, tag)
        || same_release(&node.tag, tag) && crate::node_update::swap_pending(node).unwrap_or(true)
}

/// Whether `ragon update` reads release `tag`'s signed sums for the installed node, before it may
/// return early. A same-release node may need swap recovery, sidecars or the telemetry exporter.
/// The signed sums determine which missing programs the release carries ([`node_still_due`]).
fn node_due(node: &crate::node_update::NodeInstall, tag: &str) -> bool {
    node_needs_release_or_recovery(node, tag)
        || crate::node_update::lacks_release_sidecars(node, tag, true)
        || node_lacks_exporter(node, tag)
}

/// After the signed sums (`all_sums`, the verified SHA256SUMS): a node on the release without
/// sidecars is updated to its own tag only when the release has a sidecar archive, among its
/// `assets` or listed in the signed sums (listed and not carried, the node update refuses and says
/// so); one without the exporter only when the release has it (`exporter`, [`carries_exporter`]).
/// An older node or a same-release node with a pending swap remains due.
fn node_still_due(
    node: &crate::node_update::NodeInstall,
    tag: &str,
    assets: &HashMap<&str, &str>,
    all_sums: &[u8],
    exporter: bool,
) -> bool {
    let archive = crate::node_update::sidecar_asset(tag);
    let has = || assets.contains_key(archive.as_str()) || parse_sums(&String::from_utf8_lossy(all_sums)).contains_key(&archive);
    node_needs_release_or_recovery(node, tag)
        || crate::node_update::lacks_release_sidecars(node, tag, has())
        || node_lacks_exporter(node, tag) && exporter
}

/// What the node in a copy of the installed version lacks of its own release: the telemetry exporter, and,
/// for a Windows node (its programs in `bin`), the sidecars. With a copy kept (`ragon update
/// --set-up-rollback`) the node's old folder is not the install, so this is the only node to look at.
/// Sidecars that cannot be read are an error, never missing ones.
fn copy_lacks(node: &Path) -> anyhow::Result<(bool, bool)> {
    let bin = node.join("bin");
    if !bin.is_dir() {
        return Ok((!node.join(EXPORT_COMMAND).is_file(), false));
    }
    let whole = crate::node_update::sidecars_whole(&bin).context("could not tell what this node lacks; nothing was installed")?;
    Ok((!bin.join(format!("{EXPORT_COMMAND}.exe")).is_file(), !whole))
}

fn say_current(decision: &Decision, latest: &str) {
    match decision {
        Decision::UpToDate => println!("✅ Ragon {latest} is the latest release."),
        Decision::NewerThanRelease => println!(
            "✅ This Ragon ({}) is newer than the latest release ({latest}); nothing to do.",
            RAGON_VERSION.unwrap_or_default()
        ),
        Decision::Install => unreachable!(),
    }
}

/// Whether `ragon update` may exit before fetching the release's checksum manifests.
pub fn should_short_circuit_before_manifest(
    decision: &Decision,
    runner_missing: bool,
    has_app: bool,
    has_node: bool,
) -> bool {
    match decision {
        Decision::UpToDate => !runner_missing && !has_app && !has_node,
        Decision::NewerThanRelease => !has_app && !has_node,
        Decision::Install => false,
    }
}

/// What `ragon update` should do, given this build's version and the latest release's.
#[derive(Debug, PartialEq, Eq)]
pub enum Decision {
    UpToDate,
    NewerThanRelease,
    Install,
}

/// Compares versions as semver where both parse, and installs in every other case: a source
/// build has no version, and a tag that is not semver is still the release the user asked for.
/// A patch release of a release (`0.9.8.1`) sorts after its release and before the next one.
pub fn decide(current: Option<&str>, latest: &str) -> Decision {
    let Some(current) = current else {
        return Decision::Install;
    };
    if current == latest {
        return Decision::UpToDate;
    }
    match (release_order(current), release_order(latest)) {
        // The numbering was reset to 0.x when the project moved to its own release repository,
        // so a 1.x or later build against a 0.x release comes from the old numbering, not from
        // the future: the release is authoritative and installs (a rollback works the same way).
        (Some(current), Some(latest)) if latest.major == 0 && current.major >= 1 => {
            Decision::Install
        }
        (Some(current), Some(latest)) if current > latest => Decision::NewerThanRelease,
        (Some(current), Some(latest)) if current == latest => Decision::UpToDate,
        _ => Decision::Install,
    }
}

/// Whether the release GitHub names as the latest may be offered by `ragon update`: never a
/// draft or a pre-release (the weekly `0.9.11-beta.N` builds of the next branch, an `-rc.N`).
/// GitHub's `/releases/latest` already skips both; this holds if it ever did not, so a stable
/// node is only ever moved by a full release. A pre-release is installed by hand
/// (`install.sh --version <version>`).
fn offered_as_update(release: &serde_json::Value) -> bool {
    let flagged = |key: &str| release[key].as_bool().unwrap_or(false);
    !flagged("prerelease") && !flagged("draft")
}

/// A version in the order releases come in; compared field by field. See [`release_order`].
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct ReleaseOrder {
    major: u64,
    minor: u64,
    patch: u64,
    /// A patch release's own number: the `1` of `0.9.8.1`, 0 for `0.9.8`.
    fourth: u64,
    /// A candidate (`rc.1`) sorts before the release it is for, whose `pre` is empty.
    pre: semver::Prerelease,
    build: semver::BuildMetadata,
}

/// A version in the order releases come in: a semantic version, or a release's own patch release
/// written with a fourth number (`0.9.8.1`, or its candidate `0.9.8.1-rc.1`, which semver does not
/// read), as that release plus the fourth number. `None` for anything else.
fn release_order(version: &str) -> Option<ReleaseOrder> {
    let order = |v: semver::Version, fourth| ReleaseOrder {
        major: v.major, minor: v.minor, patch: v.patch, fourth, pre: v.pre, build: v.build,
    };
    if let Ok(version) = semver::Version::parse(version) {
        return Some(order(version, 0));
    }
    let numbers = version.split(['-', '+']).next()?;
    let (release, fourth) = numbers.rsplit_once('.')?;
    let rest = &version[numbers.len()..];
    let release = semver::Version::parse(&format!("{release}{rest}")).ok()?;
    Some(order(release, fourth.parse().ok()?))
}

/// The stable release running on the desktop's selected node, when it is newer than the app. The
/// gate says it on its version route, and so does the engine of a macOS or Windows node, which its
/// supervisor tells the release (`NodeHooks::release`). A node that does not say (an older one) is
/// asked for through `advertised` ([`crate::node::advertised_version`]), which may block.
pub async fn newer_desktop_version(
    host: &str,
    installed: &str,
    advertised: impl FnOnce(&str) -> Option<String> + Send + 'static,
) -> Option<String> {
    let installed = release_order(installed)?;
    let version = match gate_version(host).await {
        Some(version) => version,
        None => {
            let host = host.to_owned();
            tokio::task::spawn_blocking(move || advertised(&host)).await.ok()??
        }
    };
    let latest = release_order(&version)?;
    (latest.pre.is_empty() && latest > installed).then_some(version)
}

/// What `/ragon/v1/version` says; `None` from a node without that route or that does not know.
async fn gate_version(host: &str) -> Option<String> {
    let client = crate::proxy::direct_client_builder(std::time::Duration::from_secs(2))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .ok()?;
    let response = client
        .get(format!("{}/ragon/v1/version", host.trim_end_matches('/')))
        .send()
        .await
        .ok()?
        .error_for_status()
        .ok()?;
    if response.content_length()? > 256 {
        return None;
    }
    let body: serde_json::Value = response.json().await.ok()?;
    body["version"].as_str().map(str::to_owned)
}

/// The Rust target triple the release assets are named after: this machine's architecture on
/// Linux (glibc), macOS or Windows. `None` where no release build exists.
pub fn target() -> Option<String> {
    target_for(std::env::consts::ARCH, std::env::consts::OS)
}

/// [`target`] for a given architecture and operating system, as `std::env::consts` names them.
pub fn target_for(arch: &str, os: &str) -> Option<String> {
    let system = match os {
        "linux" => "unknown-linux-gnu",
        "macos" => "apple-darwin",
        "windows" => "pc-windows-msvc",
        _ => return None,
    };
    matches!(arch, "aarch64" | "x86_64").then(|| format!("{arch}-{system}"))
}

/// The system a release target is for, as `std::env::consts::OS` names it: this one's for a name that says none.
fn system_of(target: &str) -> &'static str {
    ["linux", "macos", "windows"]
        .into_iter()
        .find(|os| {
            target_for("aarch64", os)
                .is_some_and(|known| target.ends_with(known.trim_start_matches("aarch64")))
        })
        .unwrap_or(std::env::consts::OS)
}

/// The Windows sandbox's helpers, which Codex looks for beside its own executable. Windows
/// releases carry them; they are optional like the web commands.
pub const WINDOWS_SANDBOX_HELPERS: [&str; 2] = ["codex-windows-sandbox-setup", "codex-command-runner"];

/// The file name a command is installed under: `ragon-search.exe` on Windows. The release's
/// `.gz` assets keep the bare name and hold the `.exe`.
pub fn installed_name(name: &str) -> String {
    format!("{name}{}", std::env::consts::EXE_SUFFIX)
}

/// Asset names for a target: the two gzipped binaries and the checksum file.
pub fn asset_names(target: &str) -> [String; 3] {
    [
        format!("ragon-{target}.gz"),
        format!("{CODE_MODE_HOST}-{target}.gz"),
        format!("ragon-{target}.sha256sums"),
    ]
}

/// Asset names of the optional commands for a target, in `optional_commands` order.
pub fn optional_asset_names(target: &str) -> [String; 14] {
    optional_commands().map(|name| format!("{name}-{target}.gz"))
}

/// Parses `sha256sum` output: `<hex>  <name>` per line, with an optional `*` before binary names.
pub fn parse_sums(text: &str) -> HashMap<String, String> {
    text.lines()
        .filter_map(|line| {
            let mut parts = line.split_whitespace();
            let digest = parts.next()?.to_lowercase();
            let name = parts.next()?.trim_start_matches('*').to_string();
            Some((name, digest))
        })
        .collect()
}

pub(crate) fn hex_sha256(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// The only host a token is ever sent to. The release JSON names each asset's download URL, and
/// a token must not follow such a URL anywhere else: a release that was tampered with, or an old
/// repository name taken over by someone else, would otherwise collect the user's GitHub token.
const GITHUB_API: &str = "https://api.github.com/";

/// Env var naming a loopback stand-in for GitHub's release API; read only in a `standin-release`
/// test build (the Admin "Update this node" drill, tests/test_admin_update_real_binary.py).
#[cfg(feature = "standin-release")]
pub const STANDIN_API_ENV: &str = "RAGON_STANDIN_RELEASE_API";

/// Whether a request to `url` may carry the token.
pub(crate) fn sends_token(url: &str) -> bool {
    url.starts_with(GITHUB_API)
}

#[cfg(test)]
thread_local! {
    pub(crate) static TEST_RELEASE_API: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
thread_local! {
    /// Run once where another update of the same folder can get in before `VERSION` is written.
    static TEST_BEFORE_VERSION: std::cell::RefCell<Option<Box<dyn FnOnce()>>> = const { std::cell::RefCell::new(None) };
    static TEST_AFTER_MIRROR_STAGE: std::cell::RefCell<Option<Box<dyn FnOnce()>>> = const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
fn test_before_version() {
    if let Some(run) = TEST_BEFORE_VERSION.with(|run| run.borrow_mut().take()) {
        run();
    }
}

/// Release metadata for the updater, sibling repair and `ragon ide install`. The installer has its own API setting.
/// Always `GITHUB_API` in a release build; in a `standin-release` build, a loopback
/// `http://127.0.0.1:<port>/` named by `STANDIN_API_ENV`. The token is still sent to `GITHUB_API`
/// only (`sends_token`), never to the stand-in.
pub(crate) fn api_base() -> String {
    #[cfg(test)]
    if let Some(base) = TEST_RELEASE_API.with(|base| base.borrow().clone()) {
        return base;
    }
    #[cfg(feature = "standin-release")]
    if let Some(base) = std::env::var(STANDIN_API_ENV).ok().and_then(|value| loopback_origin(&value)) {
        return base;
    }
    GITHUB_API.to_string()
}

/// `value` as `http://127.0.0.1:<port>/`, when it is exactly a loopback origin: the parsed URL is
/// checked, since `http://127.0.0.1:80@elsewhere/` starts like one and names another host.
#[cfg(any(test, feature = "standin-release"))]
fn loopback_origin(value: &str) -> Option<String> {
    let url = reqwest::Url::parse(value).ok()?;
    let origin_only = url.scheme() == "http"
        && url.host_str() == Some("127.0.0.1")
        && url.username().is_empty()
        && url.password().is_none()
        && url.path() == "/"
        && url.query().is_none()
        && url.fragment().is_none();
    if !origin_only {
        return None;
    }
    Some(format!("http://127.0.0.1:{}/", url.port()?))
}

/// The token to send, if any. `GH_TOKEN` and `GITHUB_TOKEN` are used when set; the token of a
/// logged-in `gh` is asked for only when `RAGON_RELEASE_REPO` names another repository (a
/// private fork). The public repository needs none, and a `gh` login usually carries far more
/// access than reading a release.
pub(crate) fn github_token(repo: &str) -> Option<String> {
    for name in ["GH_TOKEN", "GITHUB_TOKEN"] {
        if let Ok(token) = std::env::var(name)
            && !token.trim().is_empty()
        {
            return Some(token.trim().to_string());
        }
    }
    if repo == RELEASE_REPO {
        return None;
    }
    let output = ragon_safegit::programs::start("gh")
        .args(["auth", "token"])
        .output()
        .ok()?;
    let token = String::from_utf8(output.stdout).ok()?.trim().to_string();
    (output.status.success() && !token.is_empty()).then_some(token)
}

/// The file the one-line installers write beside the install folder's `bin` when they installed the
/// desktop app: `path=<the app>` and `version=<the release tag>`, one per line.
pub const APP_RECORD: &str = "desktop-app";

/// What [`APP_RECORD`] says: where the installer put the app, and which release it was.
#[derive(Debug, PartialEq, Eq)]
pub struct AppRecord {
    pub path: PathBuf,
    pub version: String,
}

/// Reads an [`APP_RECORD`]'s text; `None` without a path. Windows line endings and the byte-order
/// mark Windows PowerShell's UTF-8 writes are allowed.
pub fn parse_app_record(text: &str) -> Option<AppRecord> {
    let (mut path, mut version) = (String::new(), String::new());
    for line in text.trim_start_matches('\u{feff}').lines() {
        match line.trim().split_once('=') {
            Some(("path", value)) => path = value.trim().to_string(),
            Some(("version", value)) => version = value.trim().to_string(),
            _ => {}
        }
    }
    (!path.is_empty()).then(|| AppRecord { path: PathBuf::from(path), version })
}

/// The text of an [`APP_RECORD`], as the installers write it.
pub fn format_app_record(record: &AppRecord) -> String {
    format!("path={}\nversion={}\n", record.path.display(), record.version)
}

/// Whether an app of `installed` (a tag, `v` or not) is older than the release `latest`.
pub fn app_is_behind(installed: &str, latest: &str) -> bool {
    decide(Some(installed.trim_start_matches('v')), latest.trim_start_matches('v')) == Decision::Install
}

/// The release's desktop app for an operating system and architecture, as `std::env::consts` names
/// them: the dmg mac-preview.yml builds (`Ragon-<version>-<arm64|x64>[-preview].dmg`), the
/// installer windows.yml builds (`Ragon-Setup-<version>-<arm64|x64>.exe`) or the Linux package
/// (`ragon_<version>_<arm64|amd64>.deb`).
pub fn desktop_app_asset<'a>(names: impl IntoIterator<Item = &'a str>, os: &str, arch: &str) -> Option<String> {
    let arch = match arch {
        "aarch64" => "arm64",
        "x86_64" => "x64",
        _ => return None,
    };
    names
        .into_iter()
        .find(|name| match os {
            "macos" => {
                !name.starts_with("Ragon-Setup-")
                    && name.starts_with("Ragon-")
                    && (name.ends_with(&format!("-{arch}.dmg")) || name.ends_with(&format!("-{arch}-preview.dmg")))
            }
            "windows" => name.starts_with("Ragon-Setup-") && name.ends_with(&format!("-{arch}.exe")),
            // release-build.yml's desktop job: ragon_<version>_<arm64|amd64>.deb.
            "linux" => {
                let deb_arch = if arch == "x64" { "amd64" } else { arch };
                name.starts_with("ragon_") && name.ends_with(&format!("_{deb_arch}.deb"))
            }
            _ => false,
        })
        .map(str::to_string)
}

/// The version in the name of a desktop installer that [`desktop_app_asset`] takes for macOS or
/// Windows: `0.9.10.1` for `Ragon-0.9.10.1-arm64-preview.dmg`.
pub fn desktop_app_version(name: &str) -> Option<&str> {
    let name = match name.strip_prefix("Ragon-Setup-") {
        Some(rest) => rest.strip_suffix(".exe")?,
        None => {
            let rest = name.strip_prefix("Ragon-")?.strip_suffix(".dmg")?;
            rest.strip_suffix("-preview").unwrap_or(rest)
        }
    };
    let version = name.strip_suffix("-arm64").or_else(|| name.strip_suffix("-x64"))?;
    (!version.is_empty()).then_some(version)
}

/// Runs a tool and fails with its last line of output when it fails.
pub(crate) fn run_tool(program: &str, args: &[&OsStr]) -> anyhow::Result<()> {
    let output = ragon_safegit::programs::given(program)
        .and_then(|mut command| command.args(args).output())
        .with_context(|| format!("could not run {program}"))?;
    if !output.status.success() {
        let text = String::from_utf8_lossy(&output.stderr);
        bail!("{program} failed: {}", text.lines().last().unwrap_or("no output"));
    }
    Ok(())
}

/// What a look for the running desktop app found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AppProbe {
    NotRunning,
    Running,
    /// The look itself failed, so the app may be running.
    Failed,
}

impl AppProbe {
    /// Why the app stays as it is and what to do; `None` when it may be replaced.
    fn kept(self) -> Option<&'static str> {
        match self {
            Self::NotRunning => None,
            Self::Running => Some("⚠️  The desktop app is running, so it was not updated: quit Ragon, then run `ragon update` again"),
            Self::Failed if cfg!(windows) => Some(
                "⚠️  The desktop app could not be looked for, so it was not updated: quit Ragon, then run `ragon update` in a terminal on the machine itself",
            ),
            Self::Failed => Some(
                "⚠️  The desktop app could not be looked for, so it was not updated: quit Ragon, see that `pgrep -x Ragon` works here, then run `ragon update` again",
            ),
        }
    }
}

/// Whether the desktop app is running: it is then not replaced under itself (and on Windows the
/// installer would close it, with any `ragon update` running in one of its terminals).
fn app_is_running() -> AppProbe {
    if cfg!(windows) {
        look_for_app(true, &ragon_safegit::programs::system("tasklist.exe"))
    } else {
        look_for_app(false, Path::new("pgrep"))
    }
}

/// The look of [`app_is_running`] with `program`: Windows' `tasklist`, or else a `pgrep`.
fn look_for_app(windows: bool, program: &Path) -> AppProbe {
    let output = if windows {
        std::process::Command::new(program).args(["/FI", "IMAGENAME eq Ragon.exe", "/NH"]).output()
    } else {
        ragon_safegit::programs::start(&program.to_string_lossy()).args(["-x", "Ragon"]).output()
    };
    let answer = output.ok().map(|output| (output.status.code(), String::from_utf8_lossy(&output.stdout).into_owned()));
    said_running(windows, answer)
}

/// What the look of [`look_for_app`] said: its exit code (none when a signal ended it) and its output;
/// `None` when it did not start. Windows refuses `tasklist` to an ordinary account over ssh: the app may be running then.
fn said_running(windows: bool, answer: Option<(Option<i32>, String)>) -> AppProbe {
    match answer {
        Some((Some(0), text)) if windows && !text.contains("Ragon.exe") => AppProbe::NotRunning,
        Some((Some(0), _)) => AppProbe::Running,
        // `pgrep` ends with 1 when it finds nothing; with 2 or more it did not look.
        Some((Some(1), _)) if !windows => AppProbe::NotRunning,
        _ => AppProbe::Failed,
    }
}

/// Puts the app from a checked dmg at `app`, as install.sh does: the dmg mounted read-only at a
/// folder of `work` and never shown in the Finder, `Ragon.app` copied out with `ditto` under a
/// hidden name and renamed over the old one (moved aside first, so a failure leaves it in place),
/// the dmg detached whatever happened, and any quarantine mark cleared. `run` runs a tool; the
/// tests pass a stand-in.
pub fn install_app_from_dmg(
    dmg: &Path,
    work: &Path,
    app: &Path,
    run: &dyn Fn(&str, &[&OsStr]) -> anyhow::Result<()>,
) -> anyhow::Result<()> {
    let dir = app.parent().context("the app's path has no folder")?;
    let name = app.file_name().context("the app's path has no name")?.to_string_lossy().into_owned();
    let staging = dir.join(format!(".{name}.new"));
    let aside = dir.join(format!(".{name}.old"));
    let mount = work.join("dmg");
    std::fs::create_dir_all(&mount)?;
    let _ = run("xattr", &[OsStr::new("-d"), OsStr::new("com.apple.quarantine"), dmg.as_os_str()]);
    run(
        "hdiutil",
        &[
            OsStr::new("attach"),
            dmg.as_os_str(),
            OsStr::new("-nobrowse"),
            OsStr::new("-readonly"),
            OsStr::new("-noverify"),
            OsStr::new("-noautoopen"),
            OsStr::new("-quiet"),
            OsStr::new("-mountpoint"),
            mount.as_os_str(),
        ],
    )?;
    let _ = std::fs::remove_dir_all(&staging);
    let copied = run("ditto", &[mount.join("Ragon.app").as_os_str(), staging.as_os_str()]);
    if run("hdiutil", &[OsStr::new("detach"), mount.as_os_str(), OsStr::new("-quiet")]).is_err() {
        let _ = run("hdiutil", &[OsStr::new("detach"), mount.as_os_str(), OsStr::new("-force"), OsStr::new("-quiet")]);
    }
    if let Err(error) = copied {
        let _ = std::fs::remove_dir_all(&staging);
        return Err(error);
    }
    publish_desktop_app(app, &staging, &aside)?;
    let _ = run("xattr", &[OsStr::new("-dr"), OsStr::new("com.apple.quarantine"), app.as_os_str()]);
    Ok(())
}

/// Puts the app from a checked `.deb` at `app` (install.sh's Linux step): `dpkg-deb -x` unpacks it
/// beside the app, `usr/lib/ragon` is renamed to a hidden name and then over the old app (moved
/// aside first, so a failure leaves it in place). Nothing is installed system-wide and nothing needs
/// root: the app's launcher link and entry point at `app`, so they keep working.
pub fn install_app_from_deb(
    deb: &Path,
    app: &Path,
    run: &dyn Fn(&str, &[&OsStr]) -> anyhow::Result<()>,
) -> anyhow::Result<()> {
    let dir = app.parent().context("the app's path has no folder")?;
    let name = app.file_name().context("the app's path has no name")?.to_string_lossy().into_owned();
    let staging = dir.join(format!(".{name}.new"));
    let aside = dir.join(format!(".{name}.old"));
    let extract = dir.join(format!(".{name}.extract"));
    let _ = std::fs::remove_dir_all(&extract);
    let _ = std::fs::remove_dir_all(&staging);
    std::fs::create_dir_all(&extract)?;
    let unpacked = run("dpkg-deb", &[OsStr::new("-x"), deb.as_os_str(), extract.as_os_str()]).and_then(|()| {
        let inner = extract.join("usr/lib/ragon");
        if !inner.join("Ragon").is_file() {
            bail!("{} holds no usr/lib/ragon/Ragon", deb.display());
        }
        std::fs::rename(&inner, &staging).with_context(|| format!("could not move the unpacked app to {}", staging.display()))
    });
    let _ = std::fs::remove_dir_all(&extract);
    if let Err(error) = unpacked {
        let _ = std::fs::remove_dir_all(&staging);
        return Err(error);
    }
    publish_desktop_app(app, &staging, &aside)?;
    Ok(())
}

/// Publish the staged directory and restore the installed copy if publication fails.
fn publish_desktop_app(app: &Path, staging: &Path, aside: &Path) -> anyhow::Result<()> {
    let had_app = app.try_exists()?;
    if had_app {
        let _ = std::fs::remove_dir_all(aside);
        std::fs::rename(app, aside).with_context(|| format!("could not move {} aside", app.display()))?;
    }
    if let Err(error) = std::fs::rename(staging, app) {
        if had_app {
            std::fs::rename(aside, app).with_context(|| {
                format!("could not publish {} ({error}) or restore it from {}", app.display(), aside.display())
            })?;
        }
        return Err(error.into());
    }
    if had_app {
        let _ = std::fs::remove_dir_all(aside);
    }
    Ok(())
}

/// Runs a checked NSIS installer silently (`/S`: for this user, no administrator, no window, the
/// app not started), as install.ps1 does.
pub(crate) fn install_app_from_setup(setup: &Path) -> anyhow::Result<()> {
    run_app_setup(setup, ragon_update_rollback::is_administrator(), ragon_update_rollback::only_administrators_write)
}

/// How a folder or a file is judged that others may be able to change.
type Judge = fn(&Path) -> ragon_update_rollback::Result<()>;

/// Whether this process may start a setup from `place`. With an administrator's rights only where no ordinary
/// user can put another file in its place after it was compared (tracker #4195).
fn may_start_setup(place: &Path, administrator: bool, trusted: Judge) -> anyhow::Result<()> {
    if !administrator {
        return Ok(());
    }
    trusted(place).map_err(|why| {
        anyhow::anyhow!(
            "{why}, and its setup is not started with administrator rights from there. Run the same command from an \
             ordinary terminal, without administrator rights, to install the app"
        )
    })
}

fn run_app_setup(setup: &Path, administrator: bool, trusted: Judge) -> anyhow::Result<()> {
    may_start_setup(setup, administrator, trusted)?;
    let status = std::process::Command::new(setup)
        .arg("/S")
        .status()
        .with_context(|| format!("could not run {}", setup.display()))?;
    if !status.success() {
        bail!("the installer exited with {status}");
    }
    Ok(())
}

/// The app that the record beside `install_dir` names, also when it was removed since; `None` without a
/// record. Only "not found" says that something is not there. Whatever else keeps the answer from being
/// known is an error (tracker #1858).
pub(crate) fn recorded_app(install_dir: &Path) -> anyhow::Result<Option<PathBuf>> {
    /// Also a link to nothing is an error.
    fn is_there(path: &Path) -> std::io::Result<bool> {
        match path.symlink_metadata() {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(error),
            Ok(_) => path.metadata().map(|_| true),
        }
    }
    let Some(file) = install_dir.parent().map(|parent| parent.join(APP_RECORD)) else { return Ok(None) };
    let of_file = || file.display().to_string();
    if !is_there(&file).with_context(of_file)? {
        return Ok(None);
    }
    let text = std::fs::read_to_string(&file).with_context(of_file)?;
    let lines = text.trim_start_matches('\u{feff}').lines();
    let paths = lines.filter(|line| line.trim().starts_with("path=")).count();
    let app = parse_app_record(&text).map(|record| record.path).filter(|app| paths == 1 && app.is_absolute());
    let app = app.with_context(|| format!("{} does not name one app", file.display()))?;
    is_there(&app).with_context(|| app.display().to_string())?;
    Ok(Some(app))
}

/// The installers' record of the desktop app, when the app is where it says, or (Mac and Linux) can
/// be put back there from the copy an interrupted swap left beside it. A record whose app is gone
/// (removed by the user) is deleted, so the app is not brought back. A record that is kept although
/// nothing could be restored gets one line that says what to do.
///
/// With root's rights the record counts only if root alone can have written it: the update would remove
/// and replace what it names. In a user's folder it is a hint, so it stays, and so does the app.
pub(crate) fn installed_app(install_dir: &Path) -> Option<(PathBuf, AppRecord)> {
    installed_app_with(install_dir, root())
}

/// Root's user id, when this process has root's rights.
#[cfg(unix)]
fn root() -> Option<u32> {
    // SAFETY: geteuid only reads this process's own user id.
    (unsafe { libc::geteuid() } == 0).then_some(0)
}

/// Windows has no such user; an elevated update there is the user's own.
#[cfg(not(unix))]
fn root() -> Option<u32> {
    None
}

/// The app's record for an update with root's rights: only one that nobody but `root` can write, replace or
/// have put there, itself or a folder above it. `write` opens it for the update's own line as well.
#[cfg(unix)]
fn roots_record(file: &Path, root: u32, write: bool) -> anyhow::Result<std::fs::File> {
    ragon_update_rollback::open_owned_file(file, root, write).map_err(anyhow::Error::msg)
}

#[cfg(not(unix))]
fn roots_record(file: &Path, _root: u32, _write: bool) -> anyhow::Result<std::fs::File> {
    bail!("{} is not opened with root's rights on this system", file.display())
}

/// Says why the recorded app was not restored and what to do; the record stays.
fn app_left<T>(why: String) -> Option<T> {
    println!("ℹ️  The desktop app was not restored: {why}.");
    None
}

/// [`installed_app`] with root's user id when the update has root's rights.
fn installed_app_with(install_dir: &Path, root: Option<u32>) -> Option<(PathBuf, AppRecord)> {
    if !(cfg!(target_os = "macos") || cfg!(windows) || cfg!(target_os = "linux")) {
        return None;
    }
    let file = install_dir.parent()?.join(APP_RECORD);
    let record_is_absent = || file.symlink_metadata().is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound);
    let text = match root {
        None => match std::fs::read_to_string(&file) {
            Ok(text) => text,
            // A dangling link is a record entry the user needs to fix.
            Err(error) if error.kind() == std::io::ErrorKind::NotFound && record_is_absent() => return None,
            Err(error) => {
                return app_left(format!("{} cannot be read ({error}). Make it readable and run `ragon update` again", file.display()));
            }
        },
        Some(_) if record_is_absent() => return None,
        Some(root) => match roots_record(&file, root, false).and_then(|opened| Ok(std::io::read_to_string(opened)?)) {
            Ok(text) => text,
            Err(_) => {
                println!(
                    "ℹ️  The desktop app was left as it is: {} is not root's alone to change, so this update does not \
                     take the app's place from it. Run `ragon update` again without sudo to update the app",
                    file.display()
                );
                return None;
            }
        },
    };
    // A path from nowhere says as little as no path: it is not "the app is gone" (tracker #4388).
    let Some(record) = parse_app_record(&text).filter(|record| record.path.is_absolute()) else {
        return app_left(format!("{} is not a record of it. Install the app again, then run `ragon update`", file.display()));
    };
    let app = record.path.display();
    let unreadable = |place: std::path::Display<'_>, error: std::io::Error| {
        app_left(format!("{place} cannot be looked up ({error}). Make it reachable and run `ragon update` again"))
    };
    match record.path.try_exists() {
        Ok(true) => return Some((file, record)),
        Ok(false) => {}
        Err(error) => return unreadable(app, error),
    }
    if cfg!(any(target_os = "linux", target_os = "macos")) {
        // A dangling link is still the user's directory entry. Never replace it with a backup.
        match record.path.symlink_metadata() {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Ok(_) => return app_left(format!("{app} is a link to something that is gone. Remove the link, then run `ragon update`")),
            Err(error) => return unreadable(app, error),
        }
        let Some(name) = record.path.file_name() else {
            return app_left(format!("{} names no app. Install the app again, then run `ragon update`", file.display()));
        };
        let aside = record.path.with_file_name(format!(".{}.old", name.to_string_lossy()));
        let back = aside.display();
        match aside.symlink_metadata() {
            Ok(meta) if !meta.is_dir() => {
                return app_left(format!("{back} is not the app's folder. Move it away, install the app again, then run `ragon update`"));
            }
            // With root's rights nothing is moved: what is beside the app is not the record's to vouch for.
            Ok(_) if root.is_some() => {
                return app_left(format!("an interrupted update left it at {back}. Move that folder to {app}, then run `ragon update`"));
            }
            Ok(_) => match std::fs::rename(&aside, &record.path) {
                Ok(()) => return Some((file, record)),
                Err(error) => {
                    return app_left(format!("{back} could not be moved back ({error}). Move it to {app}, then run `ragon update`"));
                }
            },
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return unreadable(back, error),
        }
    }
    println!(
        "ℹ️  The desktop app is no longer at {}; `ragon update` stops updating it",
        record.path.display()
    );
    let _ = std::fs::remove_file(&file);
    None
}

/// The Homebrew formula writes this file beside the programs (scripts/publish_homebrew.sh).
pub(crate) const HOMEBREW_MARKER: &str = ".ragon-homebrew-managed";

/// Scoop writes both records beside the programs it installs.
pub(crate) fn scoop_managed(install_dir: &Path) -> bool {
    ["install.json", "manifest.json"].iter().all(|name| install_dir.join(name).is_file())
}

fn ensure_self_update_allowed(install_dir: &Path) -> anyhow::Result<()> {
    if install_dir.join(HOMEBREW_MARKER).is_file() {
        bail!("Update this installation with brew upgrade dreamference/tap/ragon.");
    }
    if scoop_managed(install_dir) {
        bail!("Update this installation with scoop update ragon.");
    }
    Ok(())
}

/// Runs `ragon update` after the CLI has parsed the subcommand.
pub async fn run() -> anyhow::Result<()> {
    // The marker is beside the real executable, even when it was launched through a symlink.
    let (install_dir, _) = resolve_launcher_exe()?;
    ensure_self_update_allowed(&install_dir)?;
    #[cfg(target_os = "linux")]
    let through_the_record = match crate::update_rollback::here_for_update()? {
        Some(here) => here.updates_through_the_record()?,
        None => false,
    };
    update_release().await?;
    // Also on a release that was current already: an updater without this step left them on.
    #[cfg(target_os = "linux")]
    if let Some(home) = ragon_node_locator::home_dir()
        && let Err(error) = run_blocking("the phone bridges were not looked at", move || {
            crate::update_bridges::stop_on_secondary(
                &home,
                crate::node_command::admin_path().as_deref(),
                &crate::chat::browse_primary_name,
            );
            Ok(())
        })
        .await
    {
        eprintln!("⚠️  {error:#}");
    }
    // Last, when every program is the new one. Also on a release that was current already, for
    // the web servers that an updater without this step left behind.
    for line in web_update_messages(
        std::env::consts::OS,
        ragon_web_server::old_servers::restart_replaced,
    )
    .await
    {
        println!("{line}");
    }
    // An already-current release must also retry a deferred or failed migration.
    #[cfg(target_os = "linux")]
    if let Some(admin) = crate::node_command::admin_path()
        && let Err(error) = run_blocking("Night Shift migration task failed", move || {
            run_night_migration(&admin)
        })
        .await
    {
        eprintln!("⚠️  Night Shift migration did not complete: {error:#}.");
    }
    #[cfg(target_os = "linux")]
    if let Some(admin) = crate::node_command::admin_path()
        && let Err(error) = run_blocking("the node's upgrade notice failed", move || tell_node_upgrade(&admin)).await
    {
        eprintln!("⚠️  {error:#}");
    }
    // Last, so that the command for one that does not come back is the last line. Where whole versions are
    // kept, their engine has stopped every service for the swap and started it in the new version.
    #[cfg(target_os = "linux")]
    if !through_the_record
        && let Some(home) = ragon_node_locator::home_dir()
    {
        run_blocking("the running services were not looked at", move || {
            crate::update_services::restart_replaced(&home, &install_dir);
            Ok(())
        })
        .await?;
    }
    Ok(())
}

async fn web_update_messages(
    platform: &str,
    restart: impl FnOnce() -> Vec<String> + Send + 'static,
) -> Vec<String> {
    if platform == "windows" {
        return vec![
            "If a Ragon web server is still running, run `ragon web stop`, then `ragon web start` with its original options.".into(),
        ];
    }
    if platform != "macos" {
        return Vec::new();
    }
    run_blocking("the web servers were not looked at", || Ok(restart()))
        .await
        .unwrap_or_else(|error| vec![format!("⚠️  {error:#}")])
}

/// Has a node's own `ragon-admin` say what the release changed for it and what is left to do
/// (specs/DREAMFERENCE_FRONTDOOR.md §2.11). This command does not replace that package, and an
/// older one does not know the word: then the installer is the missing step.
#[cfg(target_os = "linux")]
fn tell_node_upgrade(admin: &Path) -> anyhow::Result<()> {
    let output = ragon_safegit::programs::given(admin)
        .and_then(|mut admin| {
            admin
                .args(["node", "upgrade", "--notice"])
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::inherit())
                .output()
        })
        .context("could not start ragon-admin node upgrade")?;
    let status = output.status;
    match status.code() {
        Some(0) => Ok(()),
        Some(2) => bail!(
            "This machine is a node, and its node package (ragon-admin) is older than this ragon. \
             Run the release installer here to update it; until then the node works as before."
        ),
        _ => {
            let stderr = String::from_utf8_lossy(&output.stderr);
            let reason = stderr.trim();
            if reason.is_empty() {
                bail!("ragon-admin node upgrade exited with {status}");
            }
            bail!("ragon-admin node upgrade exited with {status}: {reason}");
        }
    }
}

#[cfg(target_os = "linux")]
fn run_night_migration(admin: &Path) -> anyhow::Result<()> {
    let status = ragon_safegit::programs::given(admin)
        .and_then(|mut admin| admin.args(["night", "migrate", "--from-update"]).stdin(std::process::Stdio::null()).status())
        .context("could not start ragon-admin night migrate")?;
    if status.code() == Some(2) {
        bail!("the installed ragon-admin rejected the migration command; update the Linux node package with the release installer");
    }
    if !status.success() {
        bail!("ragon-admin night migrate exited with {status}; run `ragon update` again to retry");
    }
    Ok(())
}

/// Where `update_release` looks for the release and what it trusts. Production is always
/// [`ReleaseSource::github`]; the end-to-end tests in this file hand it a loopback server, a
/// temporary install folder and their own signing key, so the real download, signature check
/// and swap run without GitHub.
struct ReleaseSource {
    api: String,
    install_dir: Option<PathBuf>,
    extra_keys: Vec<[u8; 32]>,
    offer_prerelease: bool,
    /// The release this process counts as running; production passes its own build's.
    running: Option<&'static str>,
    /// The installation and its record of update rollback (update_rollback.rs).
    here: Option<crate::update_rollback::Here>,
    /// Where the kept versions are, also when `here` is `None`.
    generations: Option<PathBuf>,
    /// Whether the installed desktop app is running; production asks the machine ([`app_is_running`]).
    app_running: fn() -> AppProbe,
    /// Whether this machine is a DGX Spark node; production asks the machine ([`is_spark_node`]).
    spark_node: fn() -> bool,
    /// A test's release target and nodes; production finds them itself.
    target: Option<String>,
    mac_node: Option<crate::mac_node_update::MacNode>,
    windows_node: Option<crate::node_update::NodeInstall>,
}

impl ReleaseSource {
    fn github() -> anyhow::Result<Self> {
        Ok(Self {
            api: api_base(),
            install_dir: None,
            extra_keys: Vec::new(),
            offer_prerelease: false,
            running: RAGON_VERSION,
            here: crate::update_rollback::here_for_update()?,
            generations: ragon_update_rollback::Folders::here()
                .ok()
                .map(|folders| folders.generations),
            app_running: app_is_running,
            spark_node: is_spark_node,
            target: None,
            mac_node: None,
            windows_node: None,
        })
    }
}

/// What [`update_release`] finds out about this machine first, for the tests of update_rollback.rs.
#[cfg(test)]
pub(crate) fn look_up_for_update() -> anyhow::Result<()> {
    ReleaseSource::github().map(|_| ())
}

async fn update_release() -> anyhow::Result<()> {
    update_release_from(ReleaseSource::github()?).await
}

async fn update_release_from(mut source: ReleaseSource) -> anyhow::Result<()> {
    let Some(mut here) = source.here.take() else {
        return install_release(&source, None).await.map(|_| ());
    };
    if here.updates_through_the_record()? {
        let (stage, programs) = here.stage()?;
        let updated = install_release(&source, Some(&programs)).await;
        return here.install(stage, updated);
    }
    let _update_lock = here.before_update()?;
    install_release(&source, None).await.map(|_| ())
}

/// Picks the asset URL to download from: `browser_download_url` on github.com when no token is
/// sent (so anonymous updates use only one `api.github.com` call, `/releases/latest`), and the
/// REST asset `url` when authenticated (private repositories require Bearer auth on the API host,
/// and `sends_token` never sends a token elsewhere) or when a stand-in omits
/// `browser_download_url`.
pub(crate) fn asset_download_url(asset: &serde_json::Value, authenticated: bool) -> Option<&str> {
    let non_empty = |key: &str| asset[key].as_str().filter(|url| !url.is_empty());
    if authenticated {
        non_empty("url")
    } else {
        non_empty("browser_download_url").or_else(|| non_empty("url"))
    }
}

/// What the installed release puts on this machine, for the set-up of update rollback
/// (update_rollback.rs). It is downloaded and checked again, because nothing on the machine says of every
/// program which version it is.
pub(crate) fn installed_release(installed: &Installed, version: &str) -> anyhow::Result<Release> {
    let source = ReleaseSource {
        api: api_base(),
        install_dir: None,
        extra_keys: Vec::new(),
        offer_prerelease: true,
        running: RAGON_VERSION,
        here: None,
        generations: None,
        app_running: app_is_running,
        spark_node: is_spark_node,
        target: None,
        mac_node: None,
        windows_node: None,
    };
    installed_release_from(source, crate::airgapped::resolve(None).level, installed, version)
}

fn installed_release_from(
    source: ReleaseSource,
    level: ragon_airgapped::Level,
    installed: &Installed,
    version: &str,
) -> anyhow::Result<Release> {
    if level == ragon_airgapped::Level::On {
        bail!(
            "this machine is air-gapped, and only the release itself shows whether every installed program is of \
             version {version}"
        );
    }
    // The caller answers a command and is no async function, but it runs inside the runtime of one.
    std::thread::scope(|scope| {
        let fetched = scope.spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
            runtime.block_on(fetch_installed_release(&source, installed, version))
        });
        fetched.join().unwrap_or_else(|_| bail!("the download stopped"))
    })
    .with_context(|| format!("the release {version} could not be compared with what is installed"))
}

pub(crate) const RELEASE_METADATA_TIMEOUT: Duration = Duration::from_secs(60);

/// Bound time without incoming data, while allowing large release assets to keep transferring.
pub(crate) fn release_client(version: &str) -> reqwest::ClientBuilder {
    reqwest::Client::builder()
        .user_agent(format!("ragon/{version}"))
        .connect_timeout(Duration::from_secs(15))
        .read_timeout(Duration::from_secs(15))
}

async fn fetch_installed_release(
    source: &ReleaseSource,
    installed: &Installed,
    version: &str,
) -> anyhow::Result<Release> {
    let target = target().context("there are no release builds for this system")?;
    let repo = std::env::var("RAGON_RELEASE_REPO")
        .ok()
        .filter(|repo| !repo.is_empty())
        .unwrap_or_else(|| RELEASE_REPO.to_string());
    let token = if source.install_dir.is_none() { github_token(&repo) } else { None };
    let mut client = release_client(version);
    if source.install_dir.is_some() {
        client = client.no_proxy().timeout(Duration::from_secs(15));
    }
    let client = client.build()?;
    let get = |url: &str, accept: &str| {
        let request = client.get(url).header("Accept", accept);
        match &token {
            Some(token) if sends_token(url) => request.bearer_auth(token),
            _ => request,
        }
    };
    // By its tag: a release candidate is never the latest, and may be installed all the same.
    let url = format!("{}repos/{repo}/releases/tags/v{version}", source.api);
    let response = get(&url, "application/vnd.github+json")
        .timeout(RELEASE_METADATA_TIMEOUT)
        .send()
        .await
        .context("could not reach GitHub; check the connection and retry")?;
    if response.status() == reqwest::StatusCode::NOT_FOUND {
        bail!("no published release v{version} found in {repo}");
    }
    let release: serde_json::Value = response.error_for_status()?.json().await?;
    let tag = release["tag_name"].as_str().unwrap_or_default();
    if tag.trim_start_matches('v') != version {
        bail!("GitHub answered with the release {tag:?}");
    }
    let assets: HashMap<&str, &str> = release["assets"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|asset| Some((asset["name"].as_str()?, asset_download_url(asset, token.is_some())?)))
        .collect();
    let download = |name: String| {
        let request = assets.get(name.as_str()).map(|&url| get(url, "application/octet-stream"));
        async move {
            let request = request.with_context(|| format!("release {tag} has no {name}"))?;
            println!("📥 {name}");
            let response = request.send().await?.error_for_status()?;
            anyhow::Ok(response.bytes().await?.to_vec())
        }
    };
    let mut trusted = release_signature::trusted_keys()?;
    trusted.extend(source.extra_keys.iter().copied());
    let [ragon_asset, host_asset, sums_asset] = asset_names(&target);
    let (all_sums, target_sums, _) =
        verify_target_manifests(&assets, &download, tag, &sums_asset, &target, &trusted, true).await?;
    let signed = sums_named_once(release_signature::SUMS_ASSET, &all_sums)?;
    let sums = sums_named_once(&sums_asset, &target_sums)?;
    let ragon = (ragon_asset, installed_name("ragon"));
    let advisor = (source.spark_node)();
    let binaries = fetch_binaries(&assets, &download, &sums, &sums_asset, &target, tag, ragon, host_asset, advisor).await?;

    let mut found = Release::new(version);
    for (name, bytes) in &binaries {
        found.add_bytes(&format!("client/{name}"), bytes);
    }
    // A mirror is the asset itself, so its digest is in the signed list.
    if let Some(sum) = signed.get(PLUGIN_MIRROR_ASSET) {
        found.add(PLUGIN_MIRROR_ASSET, sum);
        found.add(&format!("node-{PLUGIN_MIRROR_ASSET}"), sum);
    }
    // No installer signs the app again or changes a file of it.
    if installed.app.as_ref().is_some_and(|app| !matches!(app.try_exists(), Ok(false))) {
        if cfg!(windows) {
            add_app_files(&mut found, version, std::env::consts::ARCH, &download, &signed).await?;
        } else if cfg!(target_os = "macos") {
            add_mac_app(&mut found, version, std::env::consts::ARCH, &download, &signed, &run_tool).await?;
        }
    }
    if installed.node.is_some() {
        // As an update puts the release into a copy of the installed node.
        let work = tempfile::Builder::new().prefix("ragon-release-").tempdir()?;
        let copy = work.path();
        std::fs::create_dir(copy.join("node"))?;
        if cfg!(windows) {
            let live = crate::node_update::installed().context("the record of this node is missing")?;
            crate::node_update::put_into_copy(copy, &live, tag, &assets, &download, &all_sums, &binaries).await?;
        } else {
            let engine = crate::mac_node_update::fetch_engine(tag, &assets, &download, &all_sums).await?;
            crate::mac_node_update::put_into_copy(copy, &binaries[0].1, &binaries, &engine)?;
            // Whoever installs writes this list of the other files, each in its own order; no release has it.
            std::fs::remove_file(copy.join("engine").join(crate::install_record::ENGINE_NAME))?;
        }
        for part in ["node", "engine", ragon_update_rollback::SIDECAR_MODELS] {
            let folder = copy.join(part);
            if folder.is_dir() {
                found.add_folder(part, &folder).map_err(anyhow::Error::msg)?;
            }
        }
    }
    Ok(found)
}

/// The checksums of `list`, called `asset`. A list that says two things of one file says nothing of it, and a
/// map would keep the later one without a word.
fn sums_named_once(asset: &str, list: &[u8]) -> anyhow::Result<HashMap<String, String>> {
    let text = String::from_utf8_lossy(list);
    let mut seen = std::collections::HashSet::new();
    for name in text.lines().filter_map(|line| line.split_whitespace().nth(1)) {
        if !seen.insert(name.trim_start_matches('*')) {
            bail!("{asset} names {name} twice");
        }
    }
    Ok(parse_sums(&text))
}

/// The asset `name` of the release, if it is the one that the signed sums name.
async fn signed_asset<F, Fut>(name: &str, download: &F, signed: &HashMap<String, String>) -> anyhow::Result<Vec<u8>>
where
    F: Fn(String) -> Fut,
    Fut: std::future::Future<Output = anyhow::Result<Vec<u8>>>,
{
    let expected = signed.get(name).with_context(|| format!("SHA256SUMS has no checksum for {name}"))?;
    let bytes = download(name.to_string()).await?;
    if hex_sha256(&bytes) != *expected {
        bail!("{name} does not match its checksum in SHA256SUMS");
    }
    Ok(bytes)
}

/// The release's list of the files in its Windows app (release/windows-app-files.ps1), for an
/// architecture as `std::env::consts` names it.
fn app_files_asset(version: &str, arch: &str) -> String {
    let arch = if arch == "aarch64" { "arm64" } else { "x64" };
    format!("ragon-desktop-{version}-windows-{arch}.files")
}

/// Adds the files of the Windows app to `found`, from the list that the signed sums cover. Whether the list
/// has what every app has is for `Release` to say.
async fn add_app_files<F, Fut>(
    found: &mut Release,
    version: &str,
    arch: &str,
    download: &F,
    signed: &HashMap<String, String>,
) -> anyhow::Result<()>
where
    F: Fn(String) -> Fut,
    Fut: std::future::Future<Output = anyhow::Result<Vec<u8>>>,
{
    let asset = app_files_asset(version, arch);
    let list = String::from_utf8(signed_asset(&asset, download, signed).await?)?;
    let mut seen = std::collections::HashSet::new();
    for line in list.lines() {
        // Not `parse_sums`: the name of a file may have a space.
        let (digest, name) = line
            .split_once("  ")
            .filter(|(digest, name)| {
                let is_inside = |part: &str| !matches!(part, "" | "." | "..") && !part.contains(['\\', ':']);
                digest.len() == 64
                    && digest.bytes().all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
                    && name.split('/').all(is_inside)
            })
            .with_context(|| format!("{asset} has the line {line:?}"))?;
        // Windows takes `Ragon.exe` and `ragon.exe` for one file.
        if !seen.insert(name.to_lowercase()) {
            bail!("{asset} names {name} twice");
        }
        found.add(&format!("app/{name}"), digest);
    }
    Ok(())
}

/// Adds the files of the Mac app to `found`, from the disk image that the signed sums cover: the updater
/// and a person copy the app out of it as it is. The app's own seal shows only that it is whole, and
/// anybody can seal another one (tracker #1858).
async fn add_mac_app<F, Fut>(
    found: &mut Release,
    version: &str,
    arch: &str,
    download: &F,
    signed: &HashMap<String, String>,
    run: &dyn Fn(&str, &[&OsStr]) -> anyhow::Result<()>,
) -> anyhow::Result<()>
where
    F: Fn(String) -> Fut,
    Fut: std::future::Future<Output = anyhow::Result<Vec<u8>>>,
{
    let of_this_mac = |name: &&str| {
        desktop_app_asset([*name], "macos", arch).is_some() && desktop_app_version(name) == Some(version)
    };
    let images: Vec<&str> = signed.keys().map(String::as_str).filter(of_this_mac).collect();
    let [image] = images[..] else {
        bail!("SHA256SUMS names {} disk images with the desktop app of {version} for this Mac", images.len());
    };
    let work = tempfile::Builder::new().prefix("ragon-release-app-").tempdir()?;
    let dmg = work.path().join("Ragon.dmg");
    std::fs::write(&dmg, signed_asset(image, download, signed).await?)?;
    let app = work.path().join("Ragon.app");
    install_app_from_dmg(&dmg, work.path(), &app, run)?;
    found.add_folder("app", &app).map_err(anyhow::Error::msg)
}

/// Brings the installation to the latest release and returns that version, or `None` if nothing was due.
/// `stage` is the folder of the programs in a copy of the installed version: then only that copy changes,
/// and no link on `PATH`.
type VerifiedManifests = (Vec<u8>, Vec<u8>, HashMap<String, String>);

struct PublicRelease {
    tag: String,
    assets: HashMap<String, String>,
    manifests: VerifiedManifests,
}

/// Only the product's public release uses the website. Test releases use the same path under
/// a loopback origin, and the explicit test API alone still drives the API path.
fn public_release_origin(source: &ReleaseSource, repo: &str, authenticated: bool) -> Option<String> {
    if authenticated || source.offer_prerelease || repo != RELEASE_REPO
        || std::env::var_os("RAGON_RELEASE_API").is_some()
    {
        return None;
    }
    #[cfg(feature = "standin-release")]
    if let Some(base) = std::env::var("RAGON_STANDIN_RELEASE_WEB").ok().and_then(|value| loopback_origin(&value)) {
        return Some(base);
    }
    (source.api == GITHUB_API).then(|| "https://github.com/".into())
}

async fn read_public_release(
    origin: &str,
    client: &reqwest::Client,
    repo: &str,
    target: &str,
    trusted: &[[u8; 32]],
) -> anyhow::Result<PublicRelease> {
    let root = format!("{origin}{repo}/releases");
    let response = release_client(RAGON_VERSION.unwrap_or("source"))
        .redirect(reqwest::redirect::Policy::none())
        .build()?
        .get(format!("{root}/latest"))
        .timeout(RELEASE_METADATA_TIMEOUT)
        .send()
        .await?;
    anyhow::ensure!(
        matches!(response.status().as_u16(), 301 | 302 | 303 | 307 | 308),
        "the public release page did not redirect"
    );
    let locations = response.headers().get_all(reqwest::header::LOCATION);
    let mut locations = locations.iter();
    let prefix = format!("{root}/tag/");
    let stable = regex_lite::Regex::new(r"\Av(0|[1-9][0-9]*)(\.(0|[1-9][0-9]*)){2,3}\z")?;
    let tag = locations.next().and_then(|header| header.to_str().ok())
        .filter(|_| locations.next().is_none())
        .and_then(|location| location.strip_prefix(&prefix))
        .filter(|tag| stable.is_match(tag))
        .context("the public release page returned an unexpected redirect")?;
    let base = format!("{root}/download/{tag}/");
    let get = |name: String| {
        let request = client.get(format!("{base}{name}")).timeout(RELEASE_METADATA_TIMEOUT);
        async move {
            let response = request.send().await?.error_for_status()?;
            anyhow::Ok(response.bytes().await?.to_vec())
        }
    };
    let (all_sums, signature) = tokio::try_join!(
        get(release_signature::SUMS_ASSET.into()),
        get(release_signature::SIGNATURE_ASSET.into())
    )?;
    let signed = parse_sums(std::str::from_utf8(&all_sums)?);
    let key_name = release_signature::TRANSITION_KEY_ASSET;
    let key_sig_name = release_signature::TRANSITION_SIGNATURE_ASSET;
    let transition = if signed.contains_key(key_name) || signed.contains_key(key_sig_name) {
        let (key, sig) = tokio::try_join!(get(key_name.into()), get(key_sig_name.into()))?;
        Some((String::from_utf8(key)?, String::from_utf8(sig)?))
    } else {
        None
    };
    let signer = release_signature::verify_release(
        &all_sums,
        std::str::from_utf8(&signature)?,
        transition.as_ref().map(|(key, sig)| (key.as_str(), sig.as_str())),
        trusted,
    )?;
    let wheel_prefix = format!("dreamference-{}-", &tag[1..]);
    let mut wheels = signed.keys().filter(|name| name.starts_with("dreamference-") && name.ends_with(".whl"));
    anyhow::ensure!(
        wheels.next().is_some_and(|wheel| wheel.starts_with(&wheel_prefix)) && wheels.next().is_none(),
        "the signed sums do not name release {tag}"
    );
    let [_, _, sums_asset] = asset_names(target);
    let target_sums = signed_asset(&sums_asset, &get, &signed).await?;
    let sums = parse_sums(std::str::from_utf8(&target_sums)?);
    check_manifest_runner_consistency(&sums, &signed, &sums_asset, target)?;
    let safe_name = regex_lite::Regex::new(r"\A[A-Za-z0-9][A-Za-z0-9._+-]*\z")?;
    let assets = signed.keys().chain(sums.keys())
        .filter(|name| safe_name.is_match(name))
        .map(|name| (name.clone(), format!("{base}{name}")))
        .collect();
    println!("🔏 {} is signed by {signer}", release_signature::SUMS_ASSET);
    Ok(PublicRelease { tag: tag.into(), assets, manifests: (all_sums, target_sums, signed) })
}

async fn install_release(source: &ReleaseSource, stage: Option<&Path>) -> anyhow::Result<Option<String>> {
    let Some(target) = source.target.clone().or_else(target) else {
        bail!(
            "`ragon update` has no release builds for {} on {}; releases carry Linux, macOS and Windows builds",
            std::env::consts::ARCH,
            std::env::consts::OS
        );
    };
    if stage.is_none()
        && let Some(generations) = &source.generations
    {
        let exe = match &source.install_dir {
            Some(dir) => dir.canonicalize()?.join(installed_name("ragon")),
            None => std::env::current_exe()?.canonicalize()?,
        };
        crate::update_rollback::refuse_kept_version(&exe, generations)?;
    }
    // With `stage` the installed node is in the copy, and its old folder stays as it is.
    let live = source.install_dir.is_none() && stage.is_none();
    let installed_node = || live.then(crate::node_update::installed).flatten();
    let installed_mac = || {
        source
            .mac_node
            .clone()
            .or_else(|| live.then(crate::mac_node_update::installed).flatten())
    };
    // On a Windows node, `ragon` in a new shell is the node's own copy (C:\Ragon\bin is on the
    // machine PATH); it must not update itself, so it stops before anything is downloaded.
    if let Some(node) = installed_node() {
        crate::node_update::refuse_node_own(&std::env::current_exe()?, &node)?;
        // A job running on the node would make the swap refuse after the whole release (engine
        // included) was downloaded and staged; ask first. The swap asks again before it stops.
        crate::node_update::refuse_busy_node(&node)?;
    }
    // A Mac node's daemon runs its own root-owned copy of ragon: that one must not update itself
    // either, and a busy node is refused before the release is downloaded.
    if let Some(mac) = installed_mac() {
        crate::mac_node_update::refuse_node_own(&std::env::current_exe()?, &mac)?;
        crate::mac_node_update::refuse_busy_node(&mac)?;
    }
    let repo = std::env::var("RAGON_RELEASE_REPO")
        .ok()
        .filter(|repo| !repo.is_empty())
        .unwrap_or_else(|| RELEASE_REPO.to_string());
    let token = if source.install_dir.is_none() {
        github_token(&repo)
    } else {
        None
    };
    let mut client = release_client(RAGON_VERSION.unwrap_or("source"));
    if source.install_dir.is_some() {
        client = client.no_proxy().timeout(Duration::from_secs(15));
    }
    let client = client.build()?;
    let authorized = |url: &str, request: reqwest::RequestBuilder| match &token {
        Some(token) if sends_token(url) => request.bearer_auth(token),
        _ => request,
    };

    let mut trusted = release_signature::trusted_keys()?;
    trusted.extend(source.extra_keys.iter().copied());
    let public = match public_release_origin(source, &repo, token.is_some()) {
        Some(origin) => Some(
            read_public_release(&origin, &client, &repo, &target, &trusted)
                .await
                .map_err(|why| anyhow::anyhow!(
                    "Public release refused ({why}), so check the connection or set GH_TOKEN and retry."
                ))?,
        ),
        None => None,
    };
    let release = if public.is_none() {
        let latest_url = format!("{}repos/{repo}/releases/latest", source.api);
        let response = authorized(
            &latest_url,
            client
                .get(&latest_url)
                .timeout(RELEASE_METADATA_TIMEOUT)
                .header("Accept", "application/vnd.github+json"),
        )
        .send()
        .await
        .context("could not reach GitHub")?;
        if response.status() == reqwest::StatusCode::NOT_FOUND {
            bail!(
                "no published release found in {repo}. Drafts and pre-releases are not offered as \
                 updates; a private repository needs a token with access to it (GH_TOKEN, \
                 GITHUB_TOKEN or `gh auth login`)"
            );
        }
        let release: serde_json::Value = response.error_for_status()?.json().await?;
        let tag = release["tag_name"].as_str().unwrap_or_default();
        if !source.offer_prerelease && !offered_as_update(&release) {
            bail!(
                "GitHub named {tag} as the latest release of {repo}, but it is a draft or a \
                 pre-release; pre-releases are never offered as updates (install one by hand with \
                 install.sh --version)"
            );
        }
        release
    } else {
        serde_json::Value::Null
    };
    let tag = public.as_ref().map(|release| release.tag.as_str())
        .or_else(|| release["tag_name"].as_str()).unwrap_or_default();
    let latest = tag.trim_start_matches('v');

    let exe = match stage.or(source.install_dir.as_deref()) {
        Some(dir) => dir.canonicalize()?.join(installed_name("ragon")),
        None => std::env::current_exe()?.canonicalize()?,
    };
    let install_dir = exe
        .parent()
        .context("the running executable has no parent directory")?;
    let exe_name = exe
        .file_name()
        .context("the running executable has no file name")?
        .to_string_lossy()
        .into_owned();
    let app = installed_app(install_dir).filter(|(_, record)| app_is_behind(&record.version, latest));
    // A Windows node (install.ps1 -Role node) is updated with the client, and again on the next run
    // when its own update was rolled back.
    // Only one that is older than the release: an rc installed with -Version is not moved back.
    // Or one on the release that lacks the release's sidecars (left so by the updater from before
    // them) or has an interrupted swap: it passes through verification before being repaired.
    let node = installed_node().filter(|node| node_due(node, tag));
    // A Mac node (install.sh --role node), older than the release: its engine and the daemon's
    // ragon move with the client. Or one on it without the telemetry exporter.
    let mac = installed_mac().filter(|mac| mac_node_due(mac, tag));
    let has_node = |node: &Option<crate::node_update::NodeInstall>| node.is_some() || mac.is_some();

    // A ragon updated to this release by an updater without the mirror step (0.9.10 and
    // earlier) is current but has no plugin mirror: the next `ragon update` adds it.
    let mirror_missing = plugin_mirror_missing_beside(install_dir);
    // The version number does not say whose advisor program a DGX Spark has: an updater that does not know it
    // (0.9.11 and earlier) leaves none or an old one, and two candidates can have one number. The signed sums
    // and the bytes say it, so such a node always goes on to them.
    let advisor = (source.spark_node)();
    let sibling_missing = any_binary_sibling_missing_beside(install_dir) || mirror_missing || advisor;
    let version_decision = decide(source.running, latest);
    // The release that `VERSION` names afterwards. With nothing due that is the running one: no signature
    // is checked yet, and the tag may be another spelling of the version.
    let named = source.running.filter(|_| version_decision == Decision::UpToDate).unwrap_or(latest);
    if stage.is_none() && version_decision == Decision::UpToDate {
        // An updater from before `record_version` left the file at the release it replaced.
        #[cfg(test)]
        test_before_version();
        mend_version(install_dir, &exe_name, named).await;
    }
    // The copy is of the running version, so it is looked at only when that is the latest release.
    let (copy_exporter, copy_sidecars) = stage
        .and_then(Path::parent)
        .map(|copy| copy.join("node"))
        .filter(|node| version_decision == Decision::UpToDate && node.is_dir())
        .map_or(Ok((false, false)), |node| copy_lacks(&node))?;
    if should_short_circuit_before_manifest(
        &version_decision,
        sibling_missing,
        app.is_some(),
        has_node(&node) || copy_exporter || copy_sidecars,
    ) {
        say_current(&version_decision, latest);
        return Ok(None);
    }
    let mut binaries_due = match version_decision {
        Decision::UpToDate if sibling_missing => false,
        Decision::UpToDate | Decision::NewerThanRelease => {
            // A node on the release without its sidecars or its exporter is announced after the signed sums,
            // which decide whether it is updated at all.
            let older = mac.as_ref().is_some_and(|mac| mac_node_older(mac, tag)) || node.as_ref().is_some_and(|node| node_older(node, tag));
            if older || app.is_some() {
                println!("⬆️  ragon is current; updating {} to {latest}", if older { "the node" } else { "the desktop app" });
            }
            false
        }
        Decision::Install => {
            match source.running {
                Some(current) => println!("⬆️  Updating Ragon {current} → {latest}"),
                None => println!("⬆️  This ragon was built from source; installing release {latest}"),
            }
            true
        }
    };

    let [ragon_asset, host_asset, sums_asset] = asset_names(&target);
    let assets: HashMap<&str, &str> = if let Some(public) = &public {
        public.assets.iter().map(|(name, url)| (name.as_str(), url.as_str())).collect()
    } else {
        release["assets"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|asset| {
            Some((
                asset["name"].as_str()?,
                asset_download_url(asset, token.is_some())?,
            ))
        })
        .collect()
    };
    if !assets.contains_key(sums_asset.as_str()) {
        bail!("release {tag} has no {sums_asset}; it carries no ragon build for {target}");
    }

    let download = |name: String| {
        let request = assets.get(name.as_str()).map(|&url| {
            authorized(
                url,
                client
                    .get(url)
                    .header("Accept", "application/octet-stream"),
            )
        });
        async move {
            let request = request.with_context(|| format!("release {tag} has no {name}"))?;
            println!("📥 {name}");
            let response = request.send().await?.error_for_status()?;
            anyhow::Ok(response.bytes().await?.to_vec())
        }
    };

    let (all_sums, target_sums, signed_sums) = match &public {
        Some(public) => public.manifests.clone(),
        None => verify_target_manifests(&assets, &download, tag, &sums_asset, &target, &trusted, true)
            .await?,
    };
    let sums = parse_sums(&String::from_utf8_lossy(&target_sums));

    // A verified release can finish an interrupted swap even when the new tree is already current.
    let mac = match mac {
        Some(mac) if mac.prefix.join(crate::mac_node_update::PENDING_UPDATE).try_exists()? => {
            crate::mac_node_update::resume_pending(&mac)?;
            crate::mac_node_update::node_at(&mac.prefix)
        }
        mac => mac,
    };
    // The node kept for the signed sums: on the release without sidecars or the exporter, it is updated
    // only when the release has them: one without would be installed again in every run.
    let lacks_exporter = copy_exporter
        || mac.as_ref().is_some_and(|mac| mac_node_lacks_exporter(mac, tag))
        || node
            .as_ref()
            .is_some_and(|node| node_lacks_exporter(node, tag));
    let exporter = lacks_exporter && carries_exporter(&sums, &assets, &target, tag)?;
    let node = node.filter(|node| node_still_due(node, tag, &assets, &all_sums, exporter));
    let mac = mac.filter(|mac| mac_node_older(mac, tag) || exporter && mac_node_lacks_exporter(mac, tag));
    let has_node = |node: &Option<crate::node_update::NodeInstall>| node.is_some() || mac.is_some();
    let sidecar_archive = crate::node_update::sidecar_asset(tag);
    let copy_due = copy_exporter && exporter
        || copy_sidecars
            && (assets.contains_key(sidecar_archive.as_str())
                || parse_sums(&String::from_utf8_lossy(&all_sums)).contains_key(&sidecar_archive));
    if should_short_circuit_before_manifest(&version_decision, sibling_missing, app.is_some(), has_node(&node) || copy_due) {
        say_current(&version_decision, latest);
        return Ok(None);
    }
    if node.as_ref().is_some_and(|node| !node_older(node, tag)) || mac.as_ref().is_some_and(|mac| !mac_node_older(mac, tag)) {
        println!("⬆️  repairing the node installation at {latest}");
    }

    let mirror_wanted = mirror_missing
        && assets.contains_key(PLUGIN_MIRROR_ASSET)
        && parse_sums(&String::from_utf8_lossy(&all_sums)).contains_key(PLUGIN_MIRROR_ASSET);
    if version_decision == Decision::UpToDate && sibling_missing {
        let missing_command = [
            (AUTOMATIONS_RUNNER_COMMAND, runner_missing_beside(install_dir)),
            (AUTOMATIONS_CLI_COMMAND, automations_cli_missing_beside(install_dir)),
            (MONITOR_COMMAND, monitor_missing_beside(install_dir)),
            (DELEGATE_COMMAND, delegate_due_beside(install_dir)),
        ]
        .into_iter()
        .find(|(command, due)| *due && release_carries_sibling(command, &sums, &signed_sums, &assets, &target));
        let other_advisor = missing_command.is_none()
            && advisor
            && advisor_differs(install_dir, &download, &sums, &sums_asset, &target).await?;
        if let Some((missing_command, _)) = missing_command {
            println!(
                "⬆️  Ragon {latest} is without its own {missing_command}; installing release {tag}"
            );
            binaries_due = true;
        } else if other_advisor {
            println!("⬆️  {ADVISOR_COMMAND} beside ragon is not that of Ragon {latest}; installing release {tag}");
            binaries_due = true;
        } else if app.is_none() && !has_node(&node) && !mirror_wanted && !copy_due {
            println!("✅ Ragon {latest} is the latest release.");
            return Ok(None);
        } else if app.is_none() && !has_node(&node) && mirror_wanted {
            println!("⬆️  Ragon {latest} has no plugin mirror; adding the release's {PLUGIN_MIRROR_ASSET}");
        } else {
            println!(
                "⬆️  ragon is current; updating {} to {latest}",
                if has_node(&node) { "the node" } else { "the desktop app" }
            );
        }
    }

    if copy_due {
        println!("⬆️  the node is on {latest} without all of its programs; installing the release's again");
        binaries_due = true;
    }

    // The desktop app, downloaded and checked against the signed SHA256SUMS with everything else,
    // before anything is replaced. Written here, not by a browser: no quarantine mark, no Mark of
    // the Web.
    let work = match stage.or(source.install_dir.as_deref()) {
        Some(dir) => dir.join(".update-work"),
        None => std::env::temp_dir().join(format!("ragon-update-{}", std::process::id())),
    };
    let mut staged_app: Option<(PathBuf, PathBuf, AppRecord)> = None;
    if let Some((record_file, record)) = app {
        let asset = desktop_app_asset(assets.keys().copied(), std::env::consts::OS, std::env::consts::ARCH);
        // The place is known before the download: the work folder is made in it.
        let refused = asset.as_deref().filter(|asset| asset.ends_with(".exe")).zip(work.parent()).and_then(|(_, place)| {
            let administrator = ragon_update_rollback::is_administrator();
            may_start_setup(place, administrator, ragon_update_rollback::only_administrators_write).err()
        });
        let refused = refused.map(|why| format!("{why:#}"));
        let kept = asset.as_ref().filter(|_| refused.is_none()).and_then(|_| (source.app_running)().kept());
        match asset {
            None => println!("ℹ️  release {tag} carries no desktop app for this machine; keeping the installed one"),
            Some(_) if refused.is_some() => {
                println!("⚠️  The desktop app was not updated: {}", refused.unwrap_or_default());
            }
            Some(_) if kept.is_some() => println!("{}", kept.unwrap_or_default()),
            Some(asset) => {
                let expected = parse_sums(&String::from_utf8_lossy(&all_sums))
                    .remove(&asset)
                    .with_context(|| format!("{} has no checksum for {asset}; nothing was installed", release_signature::SUMS_ASSET))?;
                let bytes = download(asset.clone()).await?;
                if hex_sha256(&bytes) != expected {
                    bail!("{asset} does not match its checksum in {}; nothing was installed", release_signature::SUMS_ASSET);
                }
                std::fs::create_dir_all(&work)?;
                let staged = work.join(&asset);
                std::fs::write(&staged, &bytes).with_context(|| format!("could not write {}", staged.display()))?;
                staged_app = Some((staged, record_file, record));
            }
        }
    }
    // Fail before downloading release archives when the destination lock cannot be acquired.
    if binaries_due {
        if let Err(error) = acquire_destination_lock_async(install_dir).await {
            let _ = std::fs::remove_dir_all(&work);
            return Err(error);
        }
    }
    // The release's binaries, downloaded and checked once, for the client and for the node.
    let binaries = if binaries_due || has_node(&node) {
        match fetch_binaries(&assets, &download, &sums, &sums_asset, &target, tag, (ragon_asset, exe_name.clone()), host_asset, advisor).await {
            Ok(binaries) => binaries,
            Err(error) => {
                let _ = std::fs::remove_dir_all(&work);
                return Err(error);
            }
        }
    } else {
        Vec::new()
    };
    // The node stages the release's own ragon.exe, whatever the client's file is called.
    // A node in the copy is part of the same version.
    let node_copy = stage.and_then(Path::parent).filter(|copy| binaries_due && copy.join("node").is_dir());
    let windows = system_of(&target) == "windows";
    let node_name = |name: &str| if windows && !name.ends_with(".exe") { format!("{name}.exe") } else { name.to_string() };
    let node_binaries: Vec<(String, Vec<u8>)> = if has_node(&node) || node_copy.is_some() {
        binaries
            .iter()
            .enumerate()
            .map(|(i, (name, bytes))| (node_name(if i == 0 { "ragon" } else { name }), bytes.clone()))
            .collect()
    } else {
        Vec::new()
    };
    // The release's plugin mirror, for the primary that serves it (V18, S26): fetched and checked
    // when the client or the node is updated, written beside the install folder before anything
    // is replaced, and moved into place once the binaries are in.
    let plugin_mirror: Option<Vec<u8>> = if !binaries_due && !has_node(&node) && !mirror_wanted {
        None
    } else {
        const MIRROR_ASSET: &str = PLUGIN_MIRROR_ASSET;
        let listed = parse_sums(&String::from_utf8_lossy(&all_sums)).remove(MIRROR_ASSET);
        let carried = assets.contains_key(MIRROR_ASSET);
        match (listed, carried) {
            (Some(_), false) => {
                let _ = std::fs::remove_dir_all(&work);
                bail!(
                    "{} lists {MIRROR_ASSET}, but release {tag} does not carry it; nothing was installed",
                    release_signature::SUMS_ASSET
                );
            }
            (None, true) => {
                let _ = std::fs::remove_dir_all(&work);
                bail!(
                    "{} has no checksum for {MIRROR_ASSET}; nothing was installed",
                    release_signature::SUMS_ASSET
                );
            }
            (Some(expected), true) => {
                let bytes = match download(MIRROR_ASSET.to_string()).await {
                    Ok(bytes) => bytes,
                    Err(error) => {
                        let _ = std::fs::remove_dir_all(&work);
                        return Err(error);
                    }
                };
                if hex_sha256(&bytes) != expected {
                    let _ = std::fs::remove_dir_all(&work);
                    bail!(
                        "{MIRROR_ASSET} does not match its checksum in {}; nothing was installed",
                        release_signature::SUMS_ASSET
                    );
                }
                Some(bytes)
            }
            (None, false) => None,
        }
    };
    if let (Some(copy), Some((_, ragon))) = (node_copy, binaries.first()) {
        if windows {
            let live = source.windows_node.clone().or_else(crate::node_update::installed).context("the record of this node is missing; nothing was installed")?;
            crate::node_update::put_into_copy(copy, &live, tag, &assets, &download, &all_sums, &node_binaries).await?;
        } else {
            let engine = crate::mac_node_update::fetch_engine(tag, &assets, &download, &all_sums).await?;
            crate::mac_node_update::put_into_copy(copy, ragon, &node_binaries, &engine)?;
        }
    }
    let staged_mirror = match stage_plugin_mirror(install_dir, plugin_mirror) {
        Ok(staged) => staged,
        Err(error) => {
            let _ = std::fs::remove_dir_all(&work);
            return Err(error);
        }
    };
    #[cfg(test)]
    if let Some(run) = TEST_AFTER_MIRROR_STAGE.with(|run| run.borrow_mut().take()) {
        run();
    }
    if !binaries_due {
        if let Some(mirror) = staged_mirror {
            let dir = install_dir.to_path_buf();
            let launcher = exe_name.clone();
            let release = latest.to_string();
            let result = run_blocking("plugin mirror installation worker failed", move || {
                let _lock = acquire_destination_lock(&dir)?;
                let installed = installed_launcher_version(&dir, &launcher)?;
                if decide(Some(&installed), &release) == Decision::UpToDate {
                    place_plugin_mirror(Some(mirror));
                }
                Ok(())
            }).await;
            if let Err(error) = result {
                let _ = std::fs::remove_dir_all(&work);
                return Err(error);
            }
        }
        let node_result = update_nodes(&node, &mac, tag, &assets, &download, &all_sums, &node_binaries).await;
        finish_app(staged_app, &work, tag, source.app_running)?;
        return node_result.map(|()| Some(latest.into()));
    }
    // A staged copy is not the install: it gets no links and names no release in `VERSION`.
    if let Err(error) = install_binaries_async(
        install_dir, &exe_name, latest, source.running, binaries, stage.is_none(),
        stage.is_none().then_some(named), advisor, staged_mirror,
    )
    .await
    {
        let _ = std::fs::remove_dir_all(&work);
        return Err(error);
    }
    #[cfg(test)]
    test_before_version();
    if cfg!(windows) {
        println!("ℹ️  Windows builds are a preview and are not signed: Smart App Control must be off to run them.");
    }
    if stage.is_none() {
        println!("✅ Ragon {latest} installed in {}", install_dir.display());
    }
    let node_result = update_nodes(&node, &mac, tag, &assets, &download, &all_sums, &node_binaries).await;
    finish_app(staged_app, &work, tag, source.app_running)?;
    node_result.map(|()| Some(latest.into()))
}

/// The `VERSION` file that `install.sh` leaves beside the install folder, and the line it is to hold, when
/// it names something else. An install without the file (install.ps1 writes none) gets none, and a link
/// stays as it is.
fn version_behind(install_dir: &Path, version: &str) -> Option<(PathBuf, String)> {
    let file = install_dir.parent()?.join("VERSION");
    let line = format!("v{version}\n");
    if !std::fs::symlink_metadata(&file).is_ok_and(|meta| meta.is_file())
        || std::fs::read_to_string(&file).is_ok_and(|current| current == line)
    {
        return None;
    }
    Some((file, line))
}

/// Names the installed release in `VERSION`. The caller holds the destination lock, so that no other update
/// can put other programs there before the name is written. The programs are in place by now, so a failure
/// is only said.
fn record_version(install_dir: &Path, version: &str) {
    let Some((file, line)) = version_behind(install_dir, version) else { return };
    if let Err(error) = replace_version(&file, &line) {
        println!("⚠️  {} still names the previous release: {error}", file.display());
    }
}

/// Whether this `VERSION`, a plain file, is at install.sh's own place and is what install.sh writes there: one
/// word. `uninstall` asks the same of an install without a record. Here a file at the record's name that is a
/// link or another package's changes nothing (tracker #2919). Windows installs write no `VERSION`.
fn is_install_sh_folder(version: &Path) -> bool {
    cfg!(not(windows))
        && version.parent().is_some_and(|root| root.ends_with("dreamference/ragon"))
        && std::fs::read_to_string(version).is_ok_and(|text| text.split_whitespace().count() == 1)
}

/// Notes the new `VERSION` in the install record, as [`note_installed`] does for the programs, and puts it in
/// place. A `VERSION` that a whole record does not name is another package's: it stays.
fn replace_version(file: &Path, line: &str) -> std::io::Result<()> {
    use crate::install_record::{self, Record};
    let path = file.with_file_name(install_record::NAME);
    let mut sums = vec![hex_sha256(line.as_bytes())];
    // As `install_record::note` and `uninstall` do: what a link points to is not this folder's record (#2726).
    let is_file = std::fs::symlink_metadata(&path).is_ok_and(|meta| meta.is_file());
    let record = is_file.then(|| std::fs::read_to_string(&path).ok()).flatten().and_then(|text| Record::parse(&text).ok());
    // Without a whole record the folder must still be install.sh's own: another package's `VERSION` stays.
    if record.is_none() && !is_install_sh_folder(&file) {
        if cfg!(windows) {
            return Ok(());
        }
        return Err(std::io::Error::other("ownership could not be verified"));
    }
    if let Some(record) = record.filter(|record| !record.made(Path::new("")).contains_key(Path::new("VERSION"))) {
        if record.value_of("older").is_none() {
            return Ok(());
        }
        // The first line for it: the content that is there is Ragon's too, should the replacing fail.
        sums.insert(0, install_record::sha256(file)?);
    }
    let lines: Vec<_> = sums.into_iter().map(|sum| ("file", sum, "VERSION".to_string())).collect();
    install_record::note(&path, &lines)?;
    install_record::put(file, line)
}

/// The release asset with the plugin mirror the primary serves (V18, S26).
pub(crate) const PLUGIN_MIRROR_ASSET: &str = "plugins-mirror.tar.zst";

/// How the name of a mirror begins that is not in its place yet; `uninstall::mirror_files` looks for it.
pub(crate) const PLUGIN_MIRROR_STAGE: &str = ".plugins-mirror.tar.zst.new";

/// Whether the plugin mirror is absent beside the install folder (where the installers put it).
pub fn plugin_mirror_missing_beside(install_dir: &Path) -> bool {
    install_dir
        .parent()
        .is_some_and(|parent| !parent.join(PLUGIN_MIRROR_ASSET).is_file())
}

type StagedPluginMirror = (tempfile::TempPath, PathBuf);

/// Stages checked bytes in a unique file beside the destination, on the same filesystem.
fn stage_plugin_mirror(install_dir: &Path, bytes: Option<Vec<u8>>) -> anyhow::Result<Option<StagedPluginMirror>> {
    let (Some(bytes), Some(parent)) = (bytes, install_dir.parent()) else {
        return Ok(None);
    };
    let mut builder = tempfile::Builder::new();
    let prefix = format!("{PLUGIN_MIRROR_STAGE}.");
    builder.prefix(&prefix);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(std::fs::Permissions::from_mode(0o666));
    }
    let stage = (|| -> std::io::Result<_> {
        let mut stage = builder.tempfile_in(parent)?;
        stage.write_all(&bytes)?;
        Ok(stage.into_temp_path())
    })().with_context(|| format!("could not stage the plugin mirror beside {}; nothing was installed", install_dir.display()))?;
    Ok(Some((stage, parent.join(PLUGIN_MIRROR_ASSET))))
}

/// Publishes the checked mirror while the caller still holds the destination lock.
fn place_plugin_mirror(staged: Option<StagedPluginMirror>) {
    let Some((stage, dest)) = staged else {
        return;
    };
    if let Err(error) = stage.persist(&dest) {
        eprintln!(
            "⚠️  could not place the plugin mirror at {} ({error}); the primary keeps the mirror it had",
            dest.display()
        );
    }
}

/// Installs the staged desktop app, if any, records its release, and removes the work folder.
fn finish_app(
    staged: Option<(PathBuf, PathBuf, AppRecord)>,
    work: &Path,
    tag: &str,
    app_running: fn() -> AppProbe,
) -> anyhow::Result<()> {
    finish_app_with(staged, work, tag, root(), app_running)
}

/// [`finish_app`] with root's user id when the update has root's rights.
fn finish_app_with(
    staged: Option<(PathBuf, PathBuf, AppRecord)>,
    work: &Path,
    tag: &str,
    root: Option<u32>,
    app_running: fn() -> AppProbe,
) -> anyhow::Result<()> {
    let Some((staged, record_file, record)) = staged else {
        let _ = std::fs::remove_dir_all(work);
        return Ok(());
    };
    // With root's rights the record is judged again, before the app is touched: the download took a while.
    let opened = match root.map(|root| roots_record(&record_file, root, true)).transpose() {
        Ok(opened) => opened,
        Err(error) => {
            let _ = std::fs::remove_dir_all(work);
            return Err(error.context(format!(
                "the desktop app was not updated (it stays as it was): {} is not root's alone to change. Run \
                 `ragon update` again without sudo to update the app",
                record_file.display()
            )));
        }
    };
    // Silent Setup can close Desktop, including a session opened during the download.
    if staged.extension() == Some(OsStr::new("exe"))
        && let Some(kept) = app_running().kept()
    {
        println!("{kept}");
        let _ = std::fs::remove_dir_all(work);
        return Ok(());
    }
    println!("📦 Updating the desktop app at {}", record.path.display());
    let installed = if staged.extension() == Some(OsStr::new("dmg")) {
        install_app_from_dmg(&staged, work, &record.path, &run_tool)
    } else if staged.extension() == Some(OsStr::new("deb")) {
        install_app_from_deb(&staged, &record.path, &run_tool)
    } else {
        install_app_from_setup(&staged)
    };
    let _ = std::fs::remove_dir_all(work);
    installed.context(
        "the desktop app was not updated (it stays as it was); run `ragon update` again, or the \
         one-line installer",
    )?;
    let updated = AppRecord { path: record.path, version: tag.to_string() };
    let line = format_app_record(&updated);
    match opened {
        Some(mut file) => file.set_len(0).and_then(|()| std::io::Write::write_all(&mut file, line.as_bytes())),
        None => std::fs::write(&record_file, line),
    }
    .with_context(|| format!("could not write {}", record_file.display()))?;
    println!("✅ Desktop app {tag} installed at {}", updated.path.display());
    Ok(())
}

/// Downloads the release's binaries for `target`, checks each against the signed per-target sums
/// and unpacks it: `(installed file name, binary)`, ragon first (named `exe_name`). Nothing is
/// written, so a failure part-way leaves every installation as it was.
#[allow(clippy::too_many_arguments)]
async fn fetch_binaries<F, Fut>(
    assets: &HashMap<&str, &str>,
    download: &F,
    sums: &HashMap<String, String>,
    sums_asset: &str,
    target: &str,
    tag: &str,
    (ragon_asset, exe_name): (String, String),
    host_asset: String,
    advisor: bool,
) -> anyhow::Result<Vec<(String, Vec<u8>)>>
where
    F: Fn(String) -> Fut,
    Fut: std::future::Future<Output = anyhow::Result<Vec<u8>>>,
{
    for name in [&ragon_asset, &host_asset] {
        if !assets.contains_key(name.as_str()) {
            bail!("release {tag} has no {name}; it carries no ragon build for {target}");
        }
    }
    let mut wanted = vec![(ragon_asset, exe_name), (host_asset, installed_name(CODE_MODE_HOST))];
    for name in optional_on(system_of(target)).into_iter().chain(advisor.then_some(ADVISOR_COMMAND)) {
        let asset = format!("{name}-{target}.gz");
        if assets.contains_key(asset.as_str()) {
            wanted.push((asset, installed_name(name)));
        } else if matches!(
            name,
            AUTOMATIONS_RUNNER_COMMAND
                | AUTOMATIONS_CLI_COMMAND
                | MONITOR_COMMAND
                | DELEGATE_COMMAND
                | EXPORT_COMMAND
                | ADVISOR_COMMAND
        ) && sums.contains_key(&asset)
        {
            bail!(
                "release {tag} is missing {asset} listed in {sums_asset}; nothing was installed"
            );
        } else if name == ADVISOR_COMMAND {
            println!("ℹ️  release {tag} carries no {name}: the advisor is not available on this node");
        } else {
            println!("ℹ️  release {tag} carries no {name}; keeping the installed one");
        }
    }
    let mut binaries = Vec::new();
    for (asset, installed) in wanted {
        binaries.push((installed, fetch_binary(download, sums, sums_asset, asset).await?));
    }
    Ok(binaries)
}

/// Downloads one archive, checks it against the signed per-target sums and unpacks it.
async fn fetch_binary<F, Fut>(
    download: &F,
    sums: &HashMap<String, String>,
    sums_asset: &str,
    asset: String,
) -> anyhow::Result<Vec<u8>>
where
    F: Fn(String) -> Fut,
    Fut: std::future::Future<Output = anyhow::Result<Vec<u8>>>,
{
    let archive = download(asset.clone()).await?;
    let expected = sums
        .get(&asset)
        .with_context(|| format!("{sums_asset} has no checksum for {asset}"))?;
    if &hex_sha256(&archive) != expected {
        bail!("{asset} does not match its checksum in {sums_asset}; nothing was installed");
    }
    let mut binary = Vec::new();
    flate2::read::GzDecoder::new(archive.as_slice()).read_to_end(&mut binary)?;
    Ok(binary)
}

/// Whether the advisor's program beside `ragon` is another than the release's: other bytes, none, or one
/// though the release has none.
async fn advisor_differs<F, Fut>(
    install_dir: &Path,
    download: &F,
    sums: &HashMap<String, String>,
    sums_asset: &str,
    target: &str,
) -> anyhow::Result<bool>
where
    F: Fn(String) -> Fut,
    Fut: std::future::Future<Output = anyhow::Result<Vec<u8>>>,
{
    let installed = install_dir.join(ADVISOR_COMMAND);
    let asset = format!("{ADVISOR_COMMAND}-{target}.gz");
    if !sums.contains_key(&asset) {
        return Ok(std::fs::symlink_metadata(&installed).is_ok());
    }
    let released = fetch_binary(download, sums, sums_asset, asset).await?;
    Ok(!ragon_automations_sched::host::runner_is_executable(&installed)
        || std::fs::read(&installed).ok().as_ref() != Some(&released))
}

/// `record_version` for an update that has installed nothing. It takes the destination lock and looks again:
/// another update may have installed a newer release since this one started, and `VERSION` is then that one's.
async fn mend_version(install_dir: &Path, launcher_name: &str, version: &str) {
    if version_behind(install_dir, version).is_none() {
        return;
    }
    let dir = install_dir.to_path_buf();
    let launcher = launcher_name.to_string();
    let version = version.to_string();
    let mended = run_blocking("VERSION worker failed", move || {
        let _lock = acquire_destination_lock(&dir)?;
        let installed = installed_launcher_version(&dir, &launcher)?;
        if decide(Some(&installed), &version) != Decision::NewerThanRelease {
            record_version(&dir, &version);
        }
        Ok(())
    })
    .await;
    if let Err(error) = mended {
        println!("⚠️  VERSION beside {} still names another release: {error:#}", install_dir.display());
    }
}

/// Swaps the fetched binaries into the client's folder under the destination lock and links new
/// commands onto the PATH.
fn install_binaries(install_dir: &Path, binaries: Vec<(String, Vec<u8>)>) -> anyhow::Result<()> {
    let _lock = acquire_destination_lock(install_dir)?;
    install_binaries_locked(install_dir, binaries, true)
}

async fn install_binaries_async(
    install_dir: &Path,
    launcher_name: &str,
    latest: &str,
    running_release: Option<&str>,
    mut binaries: Vec<(String, Vec<u8>)>,
    links: bool,
    record: Option<&str>,
    advisor: bool,
    mirror: Option<StagedPluginMirror>,
) -> anyhow::Result<()> {
    let dir = install_dir.to_path_buf();
    let record = record.map(str::to_string);
    let launcher = launcher_name.to_string();
    let latest_version = latest.to_string();
    let running_from_source = running_release.is_none();
    run_blocking("binary installation worker failed", move || {
        let _lock = acquire_destination_lock(&dir)?;
        let destination = dir.join(&launcher);
        // An unstamped process may update its own on-disk executable. A replaced destination
        // must independently identify its release, even if this process was built from source.
        if !running_from_source || !is_running_executable(&destination) {
            let installed = installed_launcher_version(&dir, &launcher)
                .context("could not validate the destination launcher; nothing was installed")?;
            if release_order(&latest_version).is_none() {
                bail!("cannot compare installed launcher {installed} with release {latest_version}; nothing was installed");
            }
            if decide(Some(&installed), &latest_version) == Decision::NewerThanRelease {
                bail!(
                    "installed launcher at {} is now {installed}, newer than {latest_version}; refusing to overwrite it",
                    destination.display()
                );
            }
        }
        let advisor_gone = advisor && !binaries.iter().any(|(name, _)| name == ADVISOR_COMMAND);
        // The launcher's version decides whether the next update tries again.
        if binaries.first().is_some_and(|(name, _)| name == &launcher) {
            binaries.rotate_left(1);
        }
        install_binaries_locked(&dir, binaries, links)?;
        if advisor_gone {
            remove_advisor(&dir)?;
        }
        place_plugin_mirror(mirror);
        // Still under the lock: the release named is the one whose programs are there.
        if let Some(version) = record {
            record_version(&dir, &version);
        }
        Ok(())
    })
    .await
}

#[cfg(target_os = "linux")]
fn is_running_executable(destination: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;

    let (Ok(running), Ok(installed)) = (
        std::fs::metadata("/proc/self/exe"),
        std::fs::metadata(destination),
    ) else {
        return false;
    };
    (running.dev(), running.ino()) == (installed.dev(), installed.ino())
}

#[cfg(not(target_os = "linux"))]
fn is_running_executable(_destination: &Path) -> bool {
    // Use the advertised version where there is no /proc/self/exe for the loaded image.
    false
}

/// Notes the new programs in the client's install record, by which `ragon uninstall` knows them. An
/// install.sh client of before the record gets one here, which also names the programs that are replaced:
/// an update that is cut short leaves some of them. Another folder, and one on Windows, has none.
fn note_installed(bin: &Path, binaries: &[(String, Vec<u8>)]) -> anyhow::Result<()> {
    let record = bin.with_file_name(crate::install_record::NAME);
    let lines: Vec<_> = binaries.iter().map(|(name, binary)| ("file", hex_sha256(binary), format!("bin/{name}"))).collect();
    #[cfg(not(windows))]
    let begun = if crate::uninstall::not_an_install(bin).is_none() && !record.exists() {
        let replaced = binaries.iter().filter_map(|(name, _)| Some(("file", crate::install_record::sha256(&bin.join(name)).ok()?, format!("bin/{name}"))));
        crate::install_record::begin(&record, &std::iter::once(("older", "-".to_string(), "bin".to_string())).chain(replaced).collect::<Vec<_>>())
    } else {
        Ok(())
    };
    #[cfg(windows)]
    let begun = Ok(());
    begun
        .and_then(|()| crate::install_record::note(&record, &lines))
        .with_context(|| format!("could not write the install record {}; nothing was installed", record.display()))
}

fn install_binaries_locked(
    install_dir: &Path,
    binaries: Vec<(String, Vec<u8>)>,
    links: bool,
) -> anyhow::Result<()> {
    note_installed(install_dir, &binaries)?;
    for (installed, binary) in binaries {
        replace(install_dir, &installed, &binary)?;
        if links
            && optional_commands().contains(&installed.as_str()) && linked_onto_path(&installed) {
            link_onto_path(install_dir, &installed);
        }
    }
    Ok(())
}

/// Takes away the advisor's program of the release before this one.
fn remove_advisor(install_dir: &Path) -> anyhow::Result<()> {
    let file = install_dir.join(ADVISOR_COMMAND);
    match std::fs::remove_file(&file) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
            Err(error).with_context(|| format!("could not remove {}", file.display()))
        }
        _ => Ok(()),
    }
}

/// Refuses a release without `SHA256SUMS` and its signature, whatever its tag. `ragon update`
/// installs only the latest release, and every release since `SIGNED_SINCE` is signed by
/// Ragon's release job, so an unsigned latest did not come from it: going by the tag would
/// let whoever can publish a release skip the signature by tagging it below `SIGNED_SINCE`.
pub fn require_signature(has_sums: bool, has_signature: bool) -> anyhow::Result<()> {
    let missing = match (has_sums, has_signature) {
        (true, true) => return Ok(()),
        (false, true) => release_signature::SUMS_ASSET,
        (_, false) => release_signature::SIGNATURE_ASSET,
    };
    bail!(
        "is not signed (it has no {missing}); nothing was installed. `ragon update` installs only \
         the latest release, and every release from {} on is signed by Ragon's release key, \
         so an unsigned one did not come from its release job",
        release_signature::SIGNED_SINCE
    )
}

/// Whether the release carries `<command>-$target.gz` for a system that has it.
fn release_carries_sibling(
    command: &str,
    sums: &HashMap<String, String>,
    signed_sums: &HashMap<String, String>,
    assets: &HashMap<&str, &str>,
    target: &str,
) -> bool {
    if !sibling_built_here(command) {
        return false;
    }
    let asset = format!("{command}-{target}.gz");
    sums.contains_key(&asset)
        || signed_sums.contains_key(&asset)
        || assets.contains_key(asset.as_str())
}

/// Ensures the release-wide `SHA256SUMS` and the per-target `.sha256sums` agree when either lists
/// `ragon-automation-run-one-$target.gz`, `ragon-automations-$target.gz`, `ragon-node-monitor-$target.gz` or `ragon-delegate-$target.gz`, where this system has them,
/// or `ragon-telemetry-export-$target.gz` or the advisor's program, which only targets that have them are listed with.
pub fn check_manifest_runner_consistency(
    sums: &HashMap<String, String>,
    signed_sums: &HashMap<String, String>,
    sums_asset: &str,
    target: &str,
) -> anyhow::Result<()> {
    let siblings = [
        AUTOMATIONS_RUNNER_COMMAND,
        AUTOMATIONS_CLI_COMMAND,
        MONITOR_COMMAND,
        DELEGATE_COMMAND,
    ]
    .into_iter()
    .filter(|command| sibling_built_here(command));
    for command in siblings.chain([EXPORT_COMMAND, ADVISOR_COMMAND]) {
        let sibling_asset = format!("{command}-{target}.gz");
        if let Some(signed_digest) = signed_sums.get(&sibling_asset) {
            let Some(target_digest) = sums.get(&sibling_asset) else {
                bail!(
                    "{} lists {sibling_asset}, but {sums_asset} has no checksum for it; nothing was installed",
                    release_signature::SUMS_ASSET
                );
            };
            if signed_digest != target_digest {
                bail!(
                    "{sibling_asset} has mismatched checksums between {sums_asset} and {}; nothing was installed",
                    release_signature::SUMS_ASSET
                );
            }
        }
    }
    Ok(())
}

/// Downloads and verifies the release's `SHA256SUMS`, `SHA256SUMS.sig` and per-target
/// `.sha256sums` against `trusted`, checking runner-manifest consistency before any install. Returns the
/// bytes of `SHA256SUMS`, those of the per-target list, and the checksums of the first.
async fn verify_target_manifests<F, Fut>(
    assets: &HashMap<&str, &str>,
    download: &F,
    tag: &str,
    sums_asset: &str,
    target: &str,
    trusted: &[[u8; 32]],
    announce_stdout: bool,
) -> anyhow::Result<(Vec<u8>, Vec<u8>, HashMap<String, String>)>
where
    F: Fn(String) -> Fut,
    Fut: std::future::Future<Output = anyhow::Result<Vec<u8>>>,
{
    let sums_bytes = download(sums_asset.to_string()).await?;
    require_signature(
        assets.contains_key(release_signature::SUMS_ASSET),
        assets.contains_key(release_signature::SIGNATURE_ASSET),
    )
    .with_context(|| format!("release {tag}"))?;
    let all_sums = verify_signed_sums_with_keys(
        assets,
        download,
        tag,
        sums_asset,
        &sums_bytes,
        trusted,
        announce_stdout,
    )
    .await?;
    let sums = parse_sums(std::str::from_utf8(&sums_bytes)?);
    let signed_sums = parse_sums(&String::from_utf8_lossy(&all_sums));
    check_manifest_runner_consistency(&sums, &signed_sums, sums_asset, target)?;
    Ok((all_sums, sums_bytes, signed_sums))
}

/// Installs `ragon-automation-run-one` beside this executable before the Linux scheduler starts
/// when an earlier release's updater (`v0.9.9.2` and older) replaced `ragon` from a signed release
/// without fetching the new sibling runner.
///
/// Returns an explicit [`RunnerRepairStatus`] so callers never enter the scheduler admission loop
/// while the required sibling binary is still unavailable.
pub async fn reconcile_missing_runner(_codex_home: &Path) -> RunnerRepairStatus {
    reconcile_missing_sibling(AUTOMATIONS_RUNNER_COMMAND).await
}

/// Installs `ragon-automations` beside this executable on Linux when an earlier updater replaced
/// `ragon` from a signed release without fetching the new CLI sibling binary.
pub async fn reconcile_missing_automations_cli() -> RunnerRepairStatus {
    reconcile_missing_sibling(AUTOMATIONS_CLI_COMMAND).await
}

async fn reconcile_missing_sibling(command: &'static str) -> RunnerRepairStatus {
    if !sibling_built_here(command) {
        return RunnerRepairStatus::NotRequired;
    }
    let (install_dir, launcher_name) = match resolve_launcher_exe() {
        Ok(resolved) => resolved,
        Err(error) => {
            let reason = format!("{error:#}");
            eprintln!("⚠️  could not resolve launcher path for {command}: {reason}");
            return RunnerRepairStatus::Missing { reason };
        }
    };
    reconcile_missing_sibling_with(
        command,
        &install_dir,
        &launcher_name,
        RAGON_VERSION,
        || crate::airgapped::resolve(None).level == ragon_airgapped::Level::On,
        |dir, name, version| {
            let dir = dir.to_path_buf();
            let name = name.to_string();
            let version = version.to_string();
            async move { fetch_and_install_missing_sibling(command, &dir, &name, &version).await }
        },
    )
    .await
}

fn resolve_launcher_exe() -> anyhow::Result<(PathBuf, String)> {
    let raw = std::env::current_exe().context("could not resolve current executable")?;
    let resolved = match raw.canonicalize() {
        Ok(canon) => canon,
        Err(err) => {
            #[cfg(target_os = "linux")]
            if let Some(stripped) = raw
                .to_str()
                .and_then(|s| s.strip_suffix(" (deleted)"))
                .map(PathBuf::from)
                && let Some(parent) = stripped.parent()
                && let Ok(canon_parent) = parent.canonicalize()
                && let Some(name) = stripped.file_name()
            {
                canon_parent.join(name)
            } else {
                return Err(err).context("could not canonicalize current executable");
            }
            #[cfg(not(target_os = "linux"))]
            return Err(err).context("could not canonicalize current executable");
        }
    };
    let dir = resolved
        .parent()
        .context("the running executable has no parent directory")?
        .to_path_buf();
    let name = resolved
        .file_name()
        .context("the running executable has no file name")?
        .to_string_lossy()
        .into_owned();
    Ok((dir, name))
}

async fn reconcile_missing_runner_with<A, F, Fut>(
    install_dir: &Path,
    launcher_name: &str,
    current_version: Option<&str>,
    is_airgapped: A,
    installer: F,
) -> RunnerRepairStatus
where
    A: FnOnce() -> bool,
    F: FnOnce(&Path, &str, &str) -> Fut,
    Fut: std::future::Future<Output = anyhow::Result<bool>>,
{
    reconcile_missing_sibling_with(
        AUTOMATIONS_RUNNER_COMMAND,
        install_dir,
        launcher_name,
        current_version,
        is_airgapped,
        installer,
    )
    .await
}

async fn reconcile_missing_sibling_with<A, F, Fut>(
    command: &str,
    install_dir: &Path,
    launcher_name: &str,
    current_version: Option<&str>,
    is_airgapped: A,
    installer: F,
) -> RunnerRepairStatus
where
    A: FnOnce() -> bool,
    F: FnOnce(&Path, &str, &str) -> Fut,
    Fut: std::future::Future<Output = anyhow::Result<bool>>,
{
    if !sibling_built_here(command) {
        return RunnerRepairStatus::NotRequired;
    }
    if !sibling_missing_beside(install_dir, command) {
        return RunnerRepairStatus::Ready;
    }
    let exe_display = install_dir.join(launcher_name);
    let Some(current_version) = current_version else {
        let reason = format!(
            "{command} is absent or not executable beside unstamped build {}; run `ragon-admin codex build` or install a complete bundle",
            exe_display.display()
        );
        eprintln!("⚠️  {reason}");
        return RunnerRepairStatus::Missing { reason };
    };
    if is_airgapped() {
        let reason = format!(
            "{command} is absent or not executable beside {} and /airgapped is on; install from a release bundle (`install.sh --from <dir>`) before running automations",
            exe_display.display()
        );
        eprintln!("⚠️  {reason}.");
        return RunnerRepairStatus::Missing { reason };
    }
    let preflight_dir = install_dir.to_path_buf();
    let preflight_launcher = launcher_name.to_string();
    let preflight_version = current_version.to_string();
    let preflight_cmd = command.to_string();
    let preflight = run_blocking("sibling repair lock preflight failed", move || {
        let _lock = acquire_destination_lock(&preflight_dir)?;
        if !sibling_missing_beside(&preflight_dir, &preflight_cmd) {
            return Ok(false);
        }
        ensure_installed_launcher_matches(&preflight_dir, &preflight_launcher, &preflight_version)?;
        Ok(true)
    })
    .await;
    match preflight {
        Ok(false) => return RunnerRepairStatus::Ready,
        Ok(true) => {}
        Err(error) => {
            let reason = format!("{error:#}");
            eprintln!(
                "⚠️  could not install missing {command} for Ragon {current_version}: {reason}"
            );
            return RunnerRepairStatus::Missing { reason };
        }
    }
    match installer(install_dir, launcher_name, current_version).await {
        Ok(true) if !sibling_missing_beside(install_dir, command) => RunnerRepairStatus::Repaired,
        Ok(_) if !sibling_missing_beside(install_dir, command) => RunnerRepairStatus::Ready,
        Ok(_) => {
            let reason = format!(
                "release v{} does not carry {command} for this target",
                current_version.trim_start_matches('v')
            );
            eprintln!(
                "⚠️  could not install missing {command} for Ragon {current_version}: {reason}"
            );
            RunnerRepairStatus::Missing { reason }
        }
        Err(error) => {
            let reason = format!("{error:#}");
            eprintln!(
                "⚠️  could not install missing {command} for Ragon {current_version}: {reason}"
            );
            RunnerRepairStatus::Missing { reason }
        }
    }
}

/// Waits for the install folder's lock. An uninstall may unlink its file meanwhile, and a lock of a file that the
/// path does not name any more holds nobody off: then the file that is there now is locked instead. The folder
/// is never made.
#[cfg(unix)]
pub fn acquire_destination_lock(install_dir: &Path) -> anyhow::Result<DestinationLock> {
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    use std::os::unix::io::AsRawFd;
    /// Each one takes an uninstall that ended while this update waited.
    const TRIES: usize = 20;

    let lock_dir = install_dir
        .canonicalize()
        .unwrap_or_else(|_| install_dir.to_path_buf());
    let lock_path = lock_dir.join(DESTINATION_LOCK_FILE);
    for attempt in 0..TRIES {
        let opened = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .mode(0o600)
            .open(&lock_path);
        let file = match opened {
            Err(error) if attempt > 0 && error.kind() == std::io::ErrorKind::NotFound => anyhow::bail!(
                "the install folder {} was removed while this update waited for its lock; nothing was installed",
                lock_dir.display()
            ),
            opened => opened
                .with_context(|| format!("could not open destination lock {}", lock_path.display()))?,
        };
        // SAFETY: `file` owns a live descriptor; the advisory flock releases when `_file` drops.
        while unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX) } != 0 {
            let error = std::io::Error::last_os_error();
            if error.kind() != std::io::ErrorKind::Interrupted {
                return Err(error).with_context(|| {
                    format!("could not acquire destination lock {}", lock_path.display())
                });
            }
        }
        let held = file
            .metadata()
            .with_context(|| format!("could not look at destination lock {}", lock_path.display()))?;
        if std::fs::metadata(&lock_path)
            .is_ok_and(|now| (now.dev(), now.ino()) == (held.dev(), held.ino()))
        {
            return Ok(DestinationLock { _file: file });
        }
    }
    anyhow::bail!(
        "destination lock {} was replaced {TRIES} times while this update waited for it; nothing was installed",
        lock_path.display()
    )
}

#[cfg(not(unix))]
pub fn acquire_destination_lock(install_dir: &Path) -> anyhow::Result<DestinationLock> {
    use std::os::windows::fs::OpenOptionsExt;
    const ERROR_SHARING_VIOLATION: i32 = 32;

    let lock_dir = install_dir
        .canonicalize()
        .unwrap_or_else(|_| install_dir.to_path_buf());
    let lock_path = lock_dir.join(DESTINATION_LOCK_FILE);
    let deadline = std::time::Instant::now() + Duration::from_secs(120);
    loop {
        match std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .share_mode(0)
            .open(&lock_path)
        {
            Ok(file) => return Ok(DestinationLock { _file: file }),
            Err(error)
                if error.raw_os_error() == Some(ERROR_SHARING_VIOLATION)
                    && std::time::Instant::now() < deadline =>
            {
                std::thread::sleep(Duration::from_millis(25));
            }
            Err(error) => {
                return Err(error).with_context(|| {
                    format!("could not acquire destination lock {}", lock_path.display())
                });
            }
        }
    }
}

async fn acquire_destination_lock_async(install_dir: &Path) -> anyhow::Result<DestinationLock> {
    let dir = install_dir.to_path_buf();
    run_blocking("destination lock worker failed", move || acquire_destination_lock(&dir)).await
}

async fn await_blocking_task<T>(
    context_msg: &'static str,
    handle: tokio::task::JoinHandle<anyhow::Result<T>>,
) -> anyhow::Result<T> {
    handle.await.context(context_msg)?
}

async fn run_blocking<T, F>(context_msg: &'static str, work: F) -> anyhow::Result<T>
where
    T: Send + 'static,
    F: FnOnce() -> anyhow::Result<T> + Send + 'static,
{
    match tokio::runtime::Handle::try_current() {
        Ok(handle) => await_blocking_task(context_msg, handle.spawn_blocking(work)).await,
        Err(_) => work(),
    }
}

/// Parses the version token from `<launcher> --version` stdout (`ragon 0.9.11` -> `0.9.11`).
pub fn parse_launcher_version_output(stdout: &str) -> Option<String> {
    let mut fields = stdout.split_whitespace();
    if fields.next()? != "ragon" {
        return None;
    }
    let raw = fields.next()?;
    let display = raw.strip_prefix('v').unwrap_or(raw);
    // Promotion keeps the stable tag while the installed program names its build.
    let version = strip_build_commit(display);
    if fields.next().is_some() || release_order(version).is_none() {
        return None;
    }
    Some(version.to_owned())
}

/// The release text without the commit stamp appended to a candidate build.
pub(crate) fn strip_build_commit(version: &str) -> &str {
    version.split_once("+g").and_then(|(base, hash)| {
        (hash.len() == 12 && hash.bytes().all(|byte| byte.is_ascii_hexdigit())).then_some(base)
    }).unwrap_or(version)
}

/// How long an installed launcher has to say its version. The caller holds the destination lock meanwhile.
const VERSION_ANSWER: Duration = Duration::from_secs(20);

/// How long a short answer may be. A program that writes on loses its reader.
const ANSWER_BYTES: u64 = 64 * 1024;

/// What `command` prints until it ends, or `None` when it has not ended after `limit`: then it is stopped, with
/// what it started where the system can tell. Nothing here waits longer, also not for a program that cannot be
/// stopped, or for one that it left behind with its output open (tracker #2704). More than
/// [`ANSWER_BYTES`] in one of the two streams is an error, never the start of an answer.
pub(crate) fn output_within(command: &mut std::process::Command, limit: Duration) -> std::io::Result<Option<std::process::Output>> {
    use std::process::Stdio;
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(command, 0);
    let mut child = command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn()?;
    fn read(pipe: Option<impl Read + Send + 'static>) -> std::sync::mpsc::Receiver<Vec<u8>> {
        let (send, receive) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut bytes = Vec::new();
            let _ = pipe.map(|pipe| pipe.take(ANSWER_BYTES + 1).read_to_end(&mut bytes));
            let _ = send.send(bytes);
        });
        receive
    }
    let (stdout, stderr) = (read(child.stdout.take()), read(child.stderr.take()));
    let end = std::time::Instant::now() + limit;
    let left = || end.saturating_duration_since(std::time::Instant::now());
    let mut status = child.try_wait()?;
    while status.is_none() && !left().is_zero() {
        std::thread::sleep(Duration::from_millis(10));
        status = child.try_wait()?;
    }
    if let Some(status) = status
        && let Ok(stdout) = stdout.recv_timeout(left())
        && let Ok(stderr) = stderr.recv_timeout(left())
    {
        if stdout.len().max(stderr.len()) as u64 > ANSWER_BYTES {
            let why = format!("its answer is longer than {ANSWER_BYTES} bytes");
            return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, why));
        }
        return Ok(Some(std::process::Output { status, stdout, stderr }));
    }
    // SAFETY: no pointers; the group is the one made above, and a member of it is still there.
    #[cfg(unix)]
    unsafe {
        libc::killpg(child.id() as libc::pid_t, libc::SIGKILL);
    }
    let _ = child.kill();
    std::thread::spawn(move || child.wait());
    Ok(None)
}

fn installed_launcher_version(install_dir: &Path, launcher_name: &str) -> anyhow::Result<String> {
    let launcher = install_dir.join(launcher_name);
    let output = output_within(std::process::Command::new(&launcher).arg("--version"), VERSION_ANSWER)
        .with_context(|| format!("could not run `{} --version`", launcher.display()))?
        .with_context(|| {
            format!("`{} --version` did not answer within {} s and was stopped", launcher.display(), VERSION_ANSWER.as_secs())
        })?;
    if !output.status.success() {
        bail!(
            "`{} --version` exited with {}: {}",
            launcher.display(),
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    parse_launcher_version_output(&stdout).with_context(|| {
        format!(
            "could not parse version from `{} --version` output {:?}",
            launcher.display(),
            stdout.trim()
        )
    })
}

fn ensure_installed_launcher_matches(
    install_dir: &Path,
    launcher_name: &str,
    expected_release: &str,
) -> anyhow::Result<()> {
    let wanted = expected_release.trim_start_matches('v');
    let installed = installed_launcher_version(install_dir, launcher_name)?;
    if installed != wanted {
        bail!(
            "installed launcher at {} reports version {installed}, which does not match release {expected_release}; refusing to install stale {AUTOMATIONS_RUNNER_COMMAND}",
            install_dir.join(launcher_name).display()
        );
    }
    Ok(())
}

async fn fetch_and_install_missing_sibling(
    command: &'static str,
    install_dir: &Path,
    launcher_name: &str,
    current_version: &str,
) -> anyhow::Result<bool> {
    let Some(target) = target() else {
        return Ok(false);
    };
    let repo = std::env::var("RAGON_RELEASE_REPO")
        .ok()
        .filter(|repo| !repo.is_empty())
        .unwrap_or_else(|| RELEASE_REPO.to_string());
    let token = github_token(&repo);
    let client = release_client(current_version).build()?;
    let authorized = |url: &str, request: reqwest::RequestBuilder| match &token {
        Some(token) if sends_token(url) => request.bearer_auth(token),
        _ => request,
    };

    let wanted_version = current_version.trim_start_matches('v');
    let latest_url = format!("{}repos/{repo}/releases/latest", api_base());
    let latest_resp = authorized(
        &latest_url,
        client
            .get(&latest_url)
            .timeout(RELEASE_METADATA_TIMEOUT)
            .header("Accept", "application/vnd.github+json"),
    )
    .send()
    .await
    .context("could not reach GitHub")?;
    let release: serde_json::Value = if latest_resp.status().is_success() {
        let candidate: serde_json::Value = latest_resp.json().await?;
        let candidate_tag = candidate["tag_name"].as_str().unwrap_or_default();
        if candidate_tag.trim_start_matches('v') == wanted_version {
            candidate
        } else {
            let tag_url = format!("{}repos/{repo}/releases/tags/v{wanted_version}", api_base());
            authorized(
                &tag_url,
                client
                    .get(&tag_url)
                    .timeout(RELEASE_METADATA_TIMEOUT)
                    .header("Accept", "application/vnd.github+json"),
            )
            .send()
            .await
            .context("could not reach GitHub")?
            .error_for_status()?
            .json()
            .await?
        }
    } else {
        let tag_url = format!("{}repos/{repo}/releases/tags/v{wanted_version}", api_base());
        authorized(
            &tag_url,
            client
                .get(&tag_url)
                .timeout(RELEASE_METADATA_TIMEOUT)
                .header("Accept", "application/vnd.github+json"),
        )
        .send()
        .await
        .context("could not reach GitHub")?
        .error_for_status()?
        .json()
        .await?
    };

    let tag = release["tag_name"].as_str().unwrap_or_default();
    if tag.trim_start_matches('v') != wanted_version {
        bail!("release tag {tag:?} does not match installed Ragon {wanted_version}");
    }
    let assets: HashMap<&str, &str> = release["assets"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|asset| {
            Some((
                asset["name"].as_str()?,
                asset_download_url(asset, token.is_some())?,
            ))
        })
        .collect();
    let download = |name: String| {
        let request = assets.get(name.as_str()).map(|&url| {
            authorized(
                url,
                client
                    .get(url)
                    .header("Accept", "application/octet-stream"),
            )
        });
        async move {
            let request = request.with_context(|| format!("release {tag} has no {name}"))?;
            eprintln!("📥 {name}");
            let response = request.send().await?.error_for_status()?;
            anyhow::Ok(response.bytes().await?.to_vec())
        }
    };
    let trusted = release_signature::trusted_keys()?;
    reconcile_sibling_from_release(
        command,
        install_dir,
        launcher_name,
        &assets,
        &download,
        tag,
        &target,
        &trusted,
    )
    .await
}

#[cfg(test)]
async fn reconcile_runner_from_release<F, Fut>(
    install_dir: &Path,
    launcher_name: &str,
    assets: &HashMap<&str, &str>,
    download: &F,
    tag: &str,
    target: &str,
    trusted: &[[u8; 32]],
) -> anyhow::Result<bool>
where
    F: Fn(String) -> Fut,
    Fut: std::future::Future<Output = anyhow::Result<Vec<u8>>>,
{
    reconcile_sibling_from_release(
        AUTOMATIONS_RUNNER_COMMAND,
        install_dir,
        launcher_name,
        assets,
        download,
        tag,
        target,
        trusted,
    )
    .await
}

async fn reconcile_sibling_from_release<F, Fut>(
    command: &str,
    install_dir: &Path,
    launcher_name: &str,
    assets: &HashMap<&str, &str>,
    download: &F,
    tag: &str,
    target: &str,
    trusted: &[[u8; 32]],
) -> anyhow::Result<bool>
where
    F: Fn(String) -> Fut,
    Fut: std::future::Future<Output = anyhow::Result<Vec<u8>>>,
{
    let [_, _, sums_asset] = asset_names(target);
    if !assets.contains_key(sums_asset.as_str()) {
        bail!("release {tag} has no {sums_asset}; it carries no ragon build for {target}");
    }
    let (_, target_sums, signed_sums) =
        verify_target_manifests(assets, download, tag, &sums_asset, target, trusted, false).await?;
    let sums = parse_sums(&String::from_utf8_lossy(&target_sums));
    if !release_carries_sibling(command, &sums, &signed_sums, assets, target) {
        return Ok(false);
    }
    let sibling_asset = format!("{command}-{target}.gz");
    if !assets.contains_key(sibling_asset.as_str()) {
        bail!(
            "release {tag} is missing {sibling_asset} listed in {sums_asset}; nothing was installed"
        );
    }
    let expected = sums
        .get(&sibling_asset)
        .with_context(|| format!("{sums_asset} has no checksum for {sibling_asset}"))?;
    let archive = download(sibling_asset.clone()).await?;
    if &hex_sha256(&archive) != expected {
        bail!("{sibling_asset} does not match its checksum in {sums_asset}; nothing was installed");
    }
    let mut binary = Vec::new();
    flate2::read::GzDecoder::new(archive.as_slice()).read_to_end(&mut binary)?;
    let dir = install_dir.to_path_buf();
    let launcher = launcher_name.to_string();
    let tag_owned = tag.to_string();
    let cmd_owned = command.to_string();
    run_blocking("sibling installation worker failed", move || {
        let _lock = acquire_destination_lock(&dir)?;
        ensure_installed_launcher_matches(&dir, &launcher, &tag_owned)?;
        if sibling_missing_beside(&dir, &cmd_owned) {
            let sibling = [(installed_name(&cmd_owned), binary)];
            note_installed(&dir, &sibling)?;
            replace(&dir, &sibling[0].0, &sibling[0].1)?;
            eprintln!(
                "✅ Installed {cmd_owned} ({tag_owned}) in {}",
                dir.display()
            );
        }
        Ok(true)
    })
    .await
}

/// Downloads a release's `SHA256SUMS`, its signature and any key transition, and checks them with
/// [`check_signed_sums`].
async fn verify_signed_sums_with_keys<F, Fut>(
    assets: &HashMap<&str, &str>,
    download: &F,
    tag: &str,
    sums_asset: &str,
    sums_bytes: &[u8],
    trusted: &[[u8; 32]],
    announce_stdout: bool,
) -> anyhow::Result<Vec<u8>>
where
    F: Fn(String) -> Fut,
    Fut: std::future::Future<Output = anyhow::Result<Vec<u8>>>,
{
    let all_sums = download(release_signature::SUMS_ASSET.to_string()).await?;
    let signature = String::from_utf8(download(release_signature::SIGNATURE_ASSET.to_string()).await?)?;
    let transition = if assets.contains_key(release_signature::TRANSITION_KEY_ASSET)
        && assets.contains_key(release_signature::TRANSITION_SIGNATURE_ASSET)
    {
        Some((
            String::from_utf8(download(release_signature::TRANSITION_KEY_ASSET.to_string()).await?)?,
            String::from_utf8(
                download(release_signature::TRANSITION_SIGNATURE_ASSET.to_string()).await?,
            )?,
        ))
    } else {
        None
    };
    let signer = check_signed_sums(
        sums_asset,
        sums_bytes,
        &all_sums,
        &signature,
        transition.as_ref().map(|(key, sig)| (key.as_str(), sig.as_str())),
        trusted,
    )
    .with_context(|| format!("release {tag} failed its signature check; nothing was installed"))?;
    if announce_stdout {
        println!("🔏 {} is signed by {signer}", release_signature::SUMS_ASSET);
    } else {
        eprintln!("🔏 {} is signed by {signer}", release_signature::SUMS_ASSET);
    }
    Ok(all_sums)
}

/// The signature check without the network: `SHA256SUMS` must be signed by a trusted key (or one a
/// trusted key endorses), and the per-target checksum file must be the one it lists, which is what
/// ties every binary to the signature.
pub fn check_signed_sums(
    sums_asset: &str,
    sums_bytes: &[u8],
    all_sums: &[u8],
    signature: &str,
    transition: Option<(&str, &str)>,
    trusted: &[[u8; 32]],
) -> anyhow::Result<String> {
    let signer = release_signature::verify_release(all_sums, signature, transition, trusted)?;
    let listed = parse_sums(&String::from_utf8_lossy(all_sums));
    let expected = listed.get(sums_asset).with_context(|| {
        format!("{} has no checksum for {sums_asset}", release_signature::SUMS_ASSET)
    })?;
    if &hex_sha256(sums_bytes) != expected {
        bail!(
            "{sums_asset} does not match its checksum in {}",
            release_signature::SUMS_ASSET
        );
    }
    Ok(signer)
}

/// Links `~/.local/bin/<name>` to the installed command, as `ragon-admin codex build` does. Only
/// a missing file or an existing link is replaced: a real file of that name belongs to something
/// else, and is reported instead. Nothing on Windows, where install.ps1 puts the install folder
/// itself on PATH.
#[cfg(windows)]
fn link_onto_path(_install_dir: &Path, _name: &str) {}

static STAGING_COUNTER: AtomicU64 = AtomicU64::new(0);

fn next_staging_suffix() -> String {
    let seq = STAGING_COUNTER.fetch_add(1, Ordering::Relaxed);
    let nonce: u64 = rand::random();
    format!("{}.{seq}.{nonce:016x}", std::process::id())
}

#[cfg(unix)]
fn create_unique_staging_file(dir: &Path, name: &str, binary: &[u8]) -> anyhow::Result<PathBuf> {
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};

    for _ in 0..16 {
        let candidate = dir.join(format!(".{name}.update.{}", next_staging_suffix()));
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o755)
            .open(&candidate)
        {
            Ok(mut file) => {
                let write_res = file
                    .write_all(binary)
                    .and_then(|()| {
                        std::fs::set_permissions(&candidate, std::fs::Permissions::from_mode(0o755))
                    })
                    .and_then(|()| file.flush());
                drop(file);
                if let Err(error) = write_res {
                    let _ = std::fs::remove_file(&candidate);
                    return Err(error)
                        .with_context(|| format!("could not write to {}", dir.display()));
                }
                return Ok(candidate);
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => {
                return Err(error)
                    .with_context(|| format!("could not write to {}", dir.display()));
            }
        }
    }
    bail!("could not allocate unique staging file in {}", dir.display())
}

#[cfg(not(unix))]
fn create_unique_staging_file(dir: &Path, name: &str, binary: &[u8]) -> anyhow::Result<PathBuf> {
    for _ in 0..16 {
        let candidate = dir.join(format!(".{name}.update.{}", next_staging_suffix()));
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(mut file) => {
                let write_res = file.write_all(binary).and_then(|()| file.flush());
                drop(file);
                if let Err(error) = write_res {
                    let _ = std::fs::remove_file(&candidate);
                    return Err(error)
                        .with_context(|| format!("could not write to {}", dir.display()));
                }
                return Ok(candidate);
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => {
                return Err(error)
                    .with_context(|| format!("could not write to {}", dir.display()));
            }
        }
    }
    bail!("could not allocate unique staging file in {}", dir.display())
}

#[cfg(not(windows))]
fn link_onto_path(install_dir: &Path, name: &str) {
    let Some(home) = ragon_node_locator::home_dir() else {
        return;
    };
    let bin = Path::new(&home).join(".local").join("bin");
    let link = bin.join(name);
    if link.exists() && !link.is_symlink() {
        println!("⚠️  {} exists and is not a link; leaving it", link.display());
        return;
    }
    let staging = bin.join(format!(".{name}.link.{}", next_staging_suffix()));
    let linked = std::fs::create_dir_all(&bin)
        .and_then(|()| std::os::unix::fs::symlink(install_dir.join(name), &staging))
        .and_then(|()| std::fs::rename(&staging, &link));
    if let Err(error) = linked {
        let _ = std::fs::remove_file(&staging);
        println!("⚠️  could not link {}: {error}", link.display());
    }
}

/// Writes to a private per-attempt staging file next to the target and atomically renames over it,
/// so a running `ragon` keeps its own file and concurrent writers never share a staging path.
#[cfg(unix)]
fn replace(dir: &Path, name: &str, binary: &[u8]) -> anyhow::Result<()> {
    let staging = create_unique_staging_file(dir, name, binary)?;
    if let Err(error) = std::fs::rename(&staging, dir.join(name)) {
        let _ = std::fs::remove_file(&staging);
        return Err(error.into());
    }
    Ok(())
}

/// Windows cannot rename over a running `.exe`, but it can rename the running file itself. So the
/// old file is moved aside to `<name>.old` (or `<name>.<n>.old` while an older one is still in
/// use), the new one takes its name, and [`sweep_replaced_binaries`] deletes the leftovers at the
/// next start.
#[cfg(not(unix))]
fn replace(dir: &Path, name: &str, binary: &[u8]) -> anyhow::Result<()> {
    let staging = create_unique_staging_file(dir, name, binary)?;
    if let Err(error) = replace_aside(dir, name, &staging) {
        let _ = std::fs::remove_file(&staging);
        return Err(error);
    }
    Ok(())
}

/// Puts `staging` in place of `dir/name`, moving any existing file aside first. Portable, so its
/// test runs on Linux too.
pub fn replace_aside(dir: &Path, name: &str, staging: &Path) -> anyhow::Result<()> {
    let target = dir.join(name);
    let aside = if target.exists() {
        let mut aside = dir.join(format!("{name}{OLD_SUFFIX}"));
        let mut copy = 1;
        while aside.exists() && std::fs::remove_file(&aside).is_err() {
            copy += 1;
            aside = dir.join(format!("{name}.{copy}{OLD_SUFFIX}"));
        }
        std::fs::rename(&target, &aside).with_context(|| format!("could not move {} aside", target.display()))?;
        Some(aside)
    } else {
        None
    };
    if let Err(publish) = std::fs::rename(staging, &target) {
        if let Some(aside) = aside {
            std::fs::rename(&aside, &target).with_context(|| {
                format!("could not publish {} ({publish}) and could not restore the old launcher from {}", target.display(), aside.display())
            })?;
        }
        return Err(publish.into());
    }
    Ok(())
}

/// The suffix [`replace_aside`] gives a binary it moved aside.
pub const OLD_SUFFIX: &str = ".old";

/// Deletes the binaries a Windows update moved aside, now that they are no longer running. Called
/// first thing at start; one still in use (another `ragon` running) stays until a later start.
pub fn sweep_replaced_binaries() {
    let Ok(exe) = std::env::current_exe() else { return };
    let (Some(dir), Some(launcher)) = (exe.parent(), exe.file_name().and_then(|name| name.to_str())) else {
        return;
    };
    sweep_old_in(dir, launcher);
}

/// [`sweep_replaced_binaries`] for one folder.
fn sweep_old_in(dir: &Path, launcher: &str) {
    let managed: Vec<_> = optional_commands()
        .into_iter()
        .chain(WINDOWS_SANDBOX_HELPERS)
        .chain(["ragon", CODE_MODE_HOST])
        .map(|name| format!("{name}.exe"))
        .collect();
    let managed_name = |name: &str| {
        name.eq_ignore_ascii_case(launcher)
            || managed.iter().any(|program| program.eq_ignore_ascii_case(name))
    };
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let filename = entry.file_name();
        let Some(stem) = filename.to_str().and_then(|name| name.strip_suffix(OLD_SUFFIX)) else {
            continue;
        };
        let numbered = stem.rsplit_once('.').is_some_and(|(program, number)| {
            !number.starts_with('0')
                && number.bytes().all(|byte| byte.is_ascii_digit())
                && number.parse::<usize>().is_ok_and(|copy| copy >= 2)
                && managed_name(program)
        });
        if managed_name(stem) || numbered {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    #[test]
    async fn online_release_requests_time_out_on_stalled_headers_and_body() {
        use super::{Installed, ReleaseSource, asset_names, fetch_installed_release, target};
        use std::{net::Ipv4Addr, time::Duration};
        use tokio::{io::{AsyncReadExt, AsyncWriteExt}, net::TcpListener};

        async fn stall(asset_body: bool) {
            let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
            let api = format!("http://{}/", listener.local_addr().unwrap());
            let asset_url = format!("{api}asset");
            let (stalled, waiting) = tokio::sync::oneshot::channel();
            let server = tokio::spawn(async move {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut request = [0; 4096];
                assert!(socket.read(&mut request).await.unwrap() > 0);
                if asset_body {
                    let [_, _, sums] = asset_names(&target().unwrap());
                    let metadata = serde_json::json!({
                        "tag_name": "v0.9.13",
                        "assets": [{ "name": sums, "url": asset_url, "browser_download_url": asset_url }]
                    }).to_string();
                    let headers = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", metadata.len());
                    socket.write_all(headers.as_bytes()).await.unwrap();
                    socket.write_all(metadata.as_bytes()).await.unwrap();
                    drop(socket);
                    (socket, _) = listener.accept().await.unwrap();
                    assert!(socket.read(&mut request).await.unwrap() > 0);
                    socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\npartial").await.unwrap();
                }
                stalled.send(()).unwrap();
                // Keep the accepted socket alive until the verifier has observed the timeout.
                std::future::pending::<()>().await;
                drop(socket);
            });
            let source = ReleaseSource {
                api,
                install_dir: None,
                extra_keys: Vec::new(),
                offer_prerelease: true,
                running: None,
                here: None,
                generations: None,
                app_running: || AppProbe::NotRunning,
                spark_node: || false,
                target: None,
                mac_node: None,
                windows_node: None,
            };
            let installed = Installed::default();
            let (result, observed) = tokio::join!(
                tokio::time::timeout(Duration::from_secs(22), fetch_installed_release(&source, &installed, "0.9.13")),
                tokio::time::timeout(Duration::from_secs(5), waiting),
            );
            assert!(!server.is_finished(), "the fixture closed the connection");
            server.abort();
            observed.expect("the request did not reach the stall").unwrap();
            let result = result.expect("the release client did not time out before the test deadline");
            let Err(error) = result else { panic!("a stalled response succeeded"); };
            assert!(error.chain().any(|cause| {
                cause.downcast_ref::<reqwest::Error>().is_some_and(reqwest::Error::is_timeout)
            }), "expected a request timeout, got {error:#}");
        }

        tokio::join!(stall(false), stall(true));
    }

    #[test]
    fn promoted_launcher_reports_the_stable_update_tag() {
        assert_eq!(super::parse_launcher_version_output("ragon 0.9.12+g012345abcdef"), Some("0.9.12".into()));
        assert_eq!(super::parse_launcher_version_output("ragon 0.9.12+custom"), Some("0.9.12+custom".into()));
    }

    #[test]
    fn a_stand_in_release_api_is_only_a_loopback_origin() {
        let origin = Some("http://127.0.0.1:4100/".to_string());
        assert_eq!(super::loopback_origin("http://127.0.0.1:4100"), origin);
        assert_eq!(super::loopback_origin("http://127.0.0.1:4100/"), origin);
        for other in [
            "http://127.0.0.1:80@example.invalid/",
            "http://user@127.0.0.1:4100/",
            "http://127.0.0.1.example.invalid:4100/",
            "https://127.0.0.1:4100/",
            "http://127.0.0.1/",
            "http://127.0.0.1:4100/path",
            "http://127.0.0.1:4100/?q=1",
        ] {
            assert_eq!(super::loopback_origin(other), None, "{other}");
        }
    }

    use super::*;

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn interrupted_desktop_swap_restores_the_recorded_copy() {
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("bin");
        let record = AppRecord { path: dir.path().join("Ragon"), version: "v1".into() };
        let file = dir.path().join(APP_RECORD);
        let aside = dir.path().join(".Ragon.old");
        let staging = dir.path().join(".Ragon.new");
        std::fs::create_dir(&bin).unwrap();
        std::fs::create_dir(&aside).unwrap();
        std::fs::create_dir(&staging).unwrap();
        std::fs::write(aside.join("marker"), "installed").unwrap();
        std::fs::write(staging.join("marker"), "unfinished").unwrap();
        std::fs::write(&file, format_app_record(&record)).unwrap();

        let (_, found) = installed_app_with(&bin, None).expect("interrupted swap stays recorded");
        assert_eq!(found, record);
        assert_eq!(std::fs::read_to_string(record.path.join("marker")).unwrap(), "installed");
        assert_eq!(std::fs::read_to_string(staging.join("marker")).unwrap(), "unfinished");
        assert_eq!(std::fs::read_to_string(file).unwrap(), format_app_record(&record));
    }

    #[test]
    fn interrupted_desktop_swap_rolls_back_a_failed_publish() {
        let dir = tempfile::tempdir().unwrap();
        let app = dir.path().join("Ragon.app");
        std::fs::create_dir(&app).unwrap();
        std::fs::write(app.join("marker"), "installed").unwrap();
        // Successful tool exits with no staged directory force the final rename to fail.
        let result = install_app_from_dmg(&dir.path().join("app.dmg"), dir.path(), &app, &|_, _| Ok(()));
        assert!(result.is_err());
        assert_eq!(std::fs::read_to_string(app.join("marker")).unwrap(), "installed");
    }

    #[cfg(unix)]
    #[test]
    fn a_late_open_desktop_defers_windows_setup() {
        use std::os::unix::fs::PermissionsExt;

        let probes: [(bool, fn() -> AppProbe); 2] = [(false, || AppProbe::NotRunning), (true, || AppProbe::Running)];
        for (running, probe) in probes {
            let dir = tempfile::tempdir().unwrap();
            let work = dir.path().join("work");
            std::fs::create_dir(&work).unwrap();
            let setup = work.join("Ragon-Setup-2.0.0-x64.exe");
            std::fs::write(&setup, "#!/bin/sh\ntest \"$1\" = /S && touch \"$(dirname \"$0\")/../setup-ran\"\n").unwrap();
            std::fs::set_permissions(&setup, std::fs::Permissions::from_mode(0o700)).unwrap();
            let record_file = dir.path().join(APP_RECORD);
            let app = dir.path().join("app");
            let record = AppRecord { path: app.clone(), version: "v1.0.0".into() };
            std::fs::write(&record_file, format_app_record(&record)).unwrap();

            finish_app_with(Some((setup, record_file.clone(), record)), &work, "v2.0.0", None, probe)
                .expect("deferred Setup is a successful update");
            assert!(!work.exists());
            assert_eq!(dir.path().join("setup-ran").exists(), !running, "Setup must never run with Desktop open");
            let version = if running { "v1.0.0" } else { "v2.0.0" };
            assert_eq!(std::fs::read_to_string(record_file).unwrap(), format_app_record(&AppRecord {
                path: app,
                version: version.into(),
            }));
        }
    }

    /// #6908: the look just before Windows Setup says what it found, as the one before the download does.
    /// The lines are read from a second run of this test.
    #[cfg(unix)]
    #[test]
    fn a_late_look_for_the_app_says_what_it_found() {
        const CHILD: &str = "RAGON_TEST_LATE_LOOK";
        if let Some(found) = std::env::var_os(CHILD) {
            let dir = tempfile::tempdir().unwrap();
            let work = dir.path().join("work");
            std::fs::create_dir(&work).unwrap();
            let setup = stand_in(&work, "Ragon-Setup-2.0.0-x64.exe", "touch \"$(dirname \"$0\")/../setup-ran\"");
            let record_file = dir.path().join(APP_RECORD);
            let record = AppRecord { path: dir.path().join("app"), version: "v1.0.0".into() };
            let before = format_app_record(&record);
            std::fs::write(&record_file, &before).unwrap();
            let probe: fn() -> AppProbe = if found == "open" { || AppProbe::Running } else { || AppProbe::Failed };
            finish_app_with(Some((setup, record_file.clone(), record)), &work, "v2.0.0", None, probe).unwrap();
            assert!(!dir.path().join("setup-ran").exists(), "Setup ran");
            assert!(!work.exists());
            assert_eq!(std::fs::read_to_string(record_file).unwrap(), before);
            return;
        }
        let name = format!("{}::a_late_look_for_the_app_says_what_it_found", module_path!().split_once("::").unwrap().1);
        for (found, says, not) in
            [("open", "is running", "could not be looked for"), ("no answer", "could not be looked for", "is running")]
        {
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", &name, "--nocapture", "--test-threads=1"])
                .env(CHILD, found)
                .output()
                .unwrap();
            let said = String::from_utf8_lossy(&output.stdout);
            assert!(output.status.success() && said.contains("1 passed;"), "{found}: {said}");
            // The harness writes the name of the test before it on the same line.
            let line = said.lines().find_map(|line| line.find("⚠️  The desktop app").map(|at| &line[at..]));
            let line = line.unwrap_or_else(|| panic!("{found}: no line about the app: {said}"));
            assert!(line.contains("not updated"), "{found}: {line}");
            assert!(line.contains(says) && !line.contains(not), "{found}: {line}");
        }
    }

    /// Tracker #5155 (#4763): each way that restores nothing and keeps the record prints one line that
    /// says what to do. The lines are read from a second run of this test.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn an_app_left_unrestored_says_what_to_do() {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        if let Some(bin) = std::env::var_os("RAGON_TEST_APP_BIN") {
            let admin = std::env::var("RAGON_TEST_APP_ROOT").ok().map(|id| id.parse().unwrap());
            assert!(installed_app_with(Path::new(&bin), admin).is_none());
            return;
        }
        let temp = std::env::temp_dir().canonicalize().unwrap();
        for home in temp.ancestors().take(2).filter(|_| temp.with_file_name("test-case").is_file()) {
            std::fs::set_permissions(home, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        let name = format!("{}::an_app_left_unrestored_says_what_to_do", module_path!().split_once("::").unwrap().1);
        for case in ["roots own interrupted swap", "a link to nothing", "a copy that is no folder", "the record is a dangling link"] {
            let dir = tempfile::tempdir().unwrap();
            let folder = dir.path().canonicalize().unwrap();
            std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o755)).unwrap();
            let bin = folder.join("bin");
            std::fs::create_dir(&bin).unwrap();
            let app = folder.join("Ragon");
            let aside = folder.join(".Ragon.old");
            let file = folder.join(APP_RECORD);
            std::fs::write(&file, format_app_record(&AppRecord { path: app.clone(), version: "v1".into() })).unwrap();
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
            let mut child = std::process::Command::new(std::env::current_exe().unwrap());
            child.args(["--exact", &name, "--nocapture", "--test-threads=1"]).env("RAGON_TEST_APP_BIN", &bin).env_remove("RAGON_TEST_APP_ROOT");
            let named = match case {
                "roots own interrupted swap" => {
                    std::fs::create_dir(&aside).unwrap();
                    child.env("RAGON_TEST_APP_ROOT", std::fs::metadata(&folder).unwrap().uid().to_string());
                    &aside
                }
                "a link to nothing" => {
                    std::os::unix::fs::symlink(folder.join("nowhere"), &app).unwrap();
                    &app
                }
                "the record is a dangling link" => {
                    std::fs::create_dir(&aside).unwrap();
                    std::fs::remove_file(&file).unwrap();
                    std::os::unix::fs::symlink(folder.join("missing-record"), &file).unwrap();
                    &file
                }
                _ => {
                    std::fs::write(&aside, "not an app").unwrap();
                    &aside
                }
            };
            let output = child.output().unwrap();
            let said = String::from_utf8_lossy(&output.stdout);
            assert!(output.status.success(), "{case}: {said}");
            let lines: Vec<&str> = said.lines().filter(|line| line.contains("desktop app")).collect();
            assert_eq!(lines.len(), 1, "{case}: {said}");
            assert!(lines[0].contains(named.to_str().unwrap()) && lines[0].contains("`ragon update`"), "{case}: {}", lines[0]);
            assert!(file.symlink_metadata().is_ok(), "{case}: the record is kept");
            if case == "the record is a dangling link" {
                assert!(aside.is_dir() && !app.exists(), "{case}: the backup is kept");
            }
        }
    }

    /// Tracker #4169: with root's rights the record of the user's folder is a hint, never an order. The
    /// second argument is who counts as root.
    #[cfg(unix)]
    #[test]
    fn root_takes_the_apps_place_only_from_a_record_that_root_alone_can_change() {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let root = tempfile::tempdir().unwrap();
        let folder = root.path().canonicalize().unwrap();
        let mode = |path: &Path, mode| std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
        mode(&folder, 0o755);
        let bin = folder.join("bin");
        let app = folder.join("Ragon.app");
        let file = folder.join(APP_RECORD);
        let record = |path: &Path| {
            std::fs::write(&file, format_app_record(&AppRecord { path: path.into(), version: "v0.9.10".into() })).unwrap();
            mode(&file, 0o644);
        };
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::create_dir_all(&app).unwrap();
        let me = std::fs::metadata(&folder).unwrap().uid();
        let somebody_else = me + 1;
        // This test's own home (test_home.rs), where the temporary files are: by some umasks the group may write it.
        let temp = std::env::temp_dir().canonicalize().unwrap();
        for home in temp.ancestors().take(2).filter(|_| temp.with_file_name("test-case").is_file()) {
            mode(home, 0o700);
        }
        let place = |admin| installed_app_with(&bin, admin).map(|(_, record)| record.path);

        record(&app);
        assert_eq!(place(None), Some(app.clone()), "the user's own update takes it");
        assert_eq!(place(Some(me)), Some(app.clone()), "a record that only root can change counts");
        assert_eq!(place(Some(somebody_else)), None, "the record is somebody else's");
        mode(&file, 0o666);
        assert_eq!(place(Some(me)), None, "everybody can write the record");
        mode(&file, 0o644);
        mode(&folder, 0o777);
        assert_eq!(place(Some(me)), None, "everybody can put another record there");
        mode(&folder, 0o1777);
        assert_eq!(place(Some(me)), None, "everybody can put a record there when it is gone");
        mode(&folder, 0o755);
        let through = folder.join("through");
        std::os::unix::fs::symlink(&folder, &through).unwrap();
        let seen = installed_app_with(&through.join("bin"), Some(me));
        assert_eq!(seen.map(|(_, record)| record.path), None, "a link leads to the record");
        std::fs::remove_file(&through).unwrap();

        // The download takes minutes: the record is judged again before the app is replaced.
        let setup = folder.join("work").join("setup");
        let staged = |setup_does: &str| {
            std::fs::create_dir_all(folder.join("work")).unwrap();
            std::os::unix::fs::symlink(setup_does, &setup).unwrap();
            let (file, record) = installed_app_with(&bin, None).unwrap();
            Some((setup.clone(), file, record))
        };
        let finish = |staged| finish_app_with(staged, &folder.join("work"), "v0.9.12", Some(me), || AppProbe::NotRunning);
        let written = || parse_app_record(&std::fs::read_to_string(&file).unwrap()).unwrap().version;
        let ready = staged("/usr/bin/false");
        mode(&file, 0o666);
        let why = finish(ready).expect_err("everybody can write the record now").to_string();
        assert!(why.contains(APP_RECORD), "not what the setup said, which was not run: {why}");
        assert!(!folder.join("work").exists());
        assert_eq!(written(), "v0.9.10");
        mode(&file, 0o644);
        finish(staged("/usr/bin/true")).unwrap();
        assert_eq!(written(), "v0.9.12");

        // A record that does not count is not removed either, and a link is not followed.
        record(&folder.join("gone"));
        assert_eq!(place(Some(somebody_else)), None);
        assert!(file.exists(), "the record is the user's to remove");
        let other = folder.join("other");
        std::fs::rename(&file, &other).unwrap();
        std::os::unix::fs::symlink(&other, &file).unwrap();
        assert_eq!(place(Some(me)), None);
        assert!(file.is_symlink() && other.exists());
        std::fs::remove_file(&file).unwrap();
        record(&folder.join("gone"));
        let aside = folder.join(".gone.old");
        std::fs::create_dir(&aside).unwrap();
        assert_eq!(place(Some(me)), None);
        assert!(file.is_file() && aside.is_dir() && !folder.join("gone").exists());
        std::fs::remove_dir(&aside).unwrap();
        assert_eq!(place(None), None);
        assert!(!file.exists(), "the user's own update forgets an app that is gone");
    }


    #[test]
    fn homebrew_owns_updates_only_when_its_marker_is_present() {
        let keg = tempfile::tempdir().unwrap();
        assert!(ensure_self_update_allowed(keg.path()).is_ok());

        std::fs::write(keg.path().join(".ragon-homebrew-managed"), b"").unwrap();
        let err = ensure_self_update_allowed(keg.path()).unwrap_err();
        assert!(err.to_string().contains("brew upgrade dreamference/tap/ragon"));
    }

    #[test]

    fn scoop_owns_updates_when_its_install_and_manifest_records_are_present() {
        let version_dir = tempfile::tempdir().unwrap();
        let install = version_dir.path().join("install.json");
        let manifest = version_dir.path().join("manifest.json");

        std::fs::write(&install, br#"{"architecture":"64bit","bucket":"dreamference"}"#).unwrap();
        assert!(ensure_self_update_allowed(version_dir.path()).is_ok());
        std::fs::remove_file(&install).unwrap();

        std::fs::write(&manifest, br#"{"version":"0.9.12","bin":["ragon.exe"]}"#).unwrap();
        assert!(ensure_self_update_allowed(version_dir.path()).is_ok());

        std::fs::write(&install, br#"{"architecture":"64bit","bucket":"dreamference"}"#).unwrap();
        let error = ensure_self_update_allowed(version_dir.path())
            .expect_err("self-update must leave a Scoop-managed installation to Scoop");
        assert!(error.to_string().contains("scoop update ragon"), "{error:#}");
    }

    #[test]
    fn anonymous_downloads_prefer_browser_download_url_and_authenticated_ones_keep_the_api_url() {
        let both = serde_json::json!({
            "name": "ragon.gz",
            "url": "https://api.github.com/repos/dreamference/ragon/releases/assets/42",
            "browser_download_url": "https://github.com/dreamference/ragon/releases/download/v0.9.12/ragon.gz",
        });
        assert_eq!(
            asset_download_url(&both, false),
            Some("https://github.com/dreamference/ragon/releases/download/v0.9.12/ragon.gz")
        );
        assert_eq!(
            asset_download_url(&both, true),
            Some("https://api.github.com/repos/dreamference/ragon/releases/assets/42")
        );
        let api_only = serde_json::json!({
            "name": "ragon.gz",
            "url": "http://127.0.0.1:9000/assets/0",
        });
        assert_eq!(asset_download_url(&api_only, false), Some("http://127.0.0.1:9000/assets/0"));
        assert_eq!(asset_download_url(&api_only, true), Some("http://127.0.0.1:9000/assets/0"));
    }

    #[test]
    fn the_plugin_mirror_is_staged_beside_the_install_folder_and_moved_into_place() {
        let root = tempfile::tempdir().unwrap();
        let bin = root.path().join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        assert!(plugin_mirror_missing_beside(&bin));
        assert!(stage_plugin_mirror(&bin, None).unwrap().is_none());
        let staged = stage_plugin_mirror(&bin, Some(b"mirror".to_vec())).unwrap();
        let (stage, dest) = staged.as_ref().unwrap();
        let stage = stage.to_path_buf();
        let dest = dest.clone();
        assert_eq!(dest, root.path().join(PLUGIN_MIRROR_ASSET));
        assert_eq!(std::fs::read(&stage).unwrap(), b"mirror");
        // Staged is not placed: the mirror is still missing until the move.
        assert!(plugin_mirror_missing_beside(&bin));
        place_plugin_mirror(staged);
        assert!(!stage.exists());
        assert_eq!(std::fs::read(&dest).unwrap(), b"mirror");
        assert!(!plugin_mirror_missing_beside(&bin));
    }

    #[test]
    fn a_failed_mirror_write_is_an_error_and_a_failed_move_leaves_the_old_mirror() {
        let root = tempfile::tempdir().unwrap();
        // The install folder's parent does not exist: the stage cannot be written.
        let bin = root.path().join("gone").join("bin");
        let error = stage_plugin_mirror(&bin, Some(b"mirror".to_vec())).unwrap_err();
        assert!(format!("{error:#}").contains("nothing was installed"));
        // A destination that is a folder refuses the move; the stage is removed, the folder kept.
        let bin = root.path().join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let dest = root.path().join(PLUGIN_MIRROR_ASSET);
        std::fs::create_dir_all(dest.join("keep")).unwrap();
        let staged = stage_plugin_mirror(&bin, Some(b"new".to_vec())).unwrap();
        let stage = staged.as_ref().unwrap().0.to_path_buf();
        place_plugin_mirror(staged);
        assert!(!stage.exists());
        assert!(dest.join("keep").is_dir());
    }

    /// #3696: Windows refuses an ordinary account's `tasklist` over ssh. The app may be running then.
    #[test]
    fn an_app_that_could_not_be_looked_for_counts_as_running() {
        let said = |code: i32, text: &str| Some((Some(code), text.to_string()));
        assert_eq!(said_running(true, said(0, "Ragon.exe   4242 Console   1   90,000 K")), AppProbe::Running);
        // A filter that matches nothing is a success.
        let none = said(0, "INFO: No tasks are running which match the specified criteria.");
        assert_eq!(said_running(true, none), AppProbe::NotRunning);
        // Neither replaces the app: only `NotRunning` does.
        assert_eq!(said_running(true, said(1, "")), AppProbe::Failed);
        assert_eq!(said_running(true, None), AppProbe::Failed);
        // `pgrep` ends with 1 when it finds nothing.
        assert_eq!(said_running(false, said(0, "4242")), AppProbe::Running);
        assert_eq!(said_running(false, said(1, "")), AppProbe::NotRunning);
        assert_eq!(said_running(false, said(2, "")), AppProbe::Failed);
        assert_eq!(said_running(false, None), AppProbe::Failed);
    }

    /// A program of this test that stands in for `pgrep` or `tasklist`.
    #[cfg(unix)]
    fn stand_in(dir: &Path, name: &str, body: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let program = dir.join(name);
        std::fs::write(&program, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o700)).unwrap();
        program
    }

    /// #6908: `pgrep` says "not running" with 1 only. Any other end, or no `pgrep`, is no answer.
    #[cfg(unix)]
    #[test]
    fn a_pgrep_that_gives_no_answer_is_a_failed_look() {
        let dir = tempfile::tempdir().unwrap();
        let asked = r#"[ "$*" = "-x Ragon" ] || exit 9"#;
        let look = |name: &str, end: &str| look_for_app(false, &stand_in(dir.path(), name, &format!("{asked}\n{end}")));
        let found = [
            ("found", look("found", "echo 4242"), AppProbe::Running),
            ("found nothing", look("nothing", "exit 1"), AppProbe::NotRunning),
            ("wrong use", look("usage", "exit 2"), AppProbe::Failed),
            ("fatal error", look("fatal", "exit 3"), AppProbe::Failed),
            ("ended by a signal", look("signal", "kill -9 $$"), AppProbe::Failed),
            ("no pgrep", look_for_app(false, &dir.path().join("missing")), AppProbe::Failed),
        ];
        let wrong: Vec<_> = found.iter().filter(|(_, got, want)| got != want).collect();
        assert!(wrong.is_empty(), "(case, got, wanted): {wrong:?}");
    }

    /// #6908: the look of Windows with a real process in `tasklist`'s place.
    #[cfg(unix)]
    #[test]
    fn a_tasklist_that_gives_no_answer_is_a_failed_look() {
        let dir = tempfile::tempdir().unwrap();
        let asked = r#"[ "$*" = "/FI IMAGENAME eq Ragon.exe /NH" ] && [ $# = 3 ] || exit 9"#;
        let look = |name: &str, end: &str| look_for_app(true, &stand_in(dir.path(), name, &format!("{asked}\n{end}")));
        assert_eq!(look("open", "echo 'Ragon.exe   4242 Console   1   90,000 K'"), AppProbe::Running);
        let none = "echo 'INFO: No tasks are running which match the specified criteria.'";
        assert_eq!(look("none", none), AppProbe::NotRunning);
        assert_eq!(look("refused", "echo 'ERROR: Access is denied.' >&2; exit 1"), AppProbe::Failed);
        assert_eq!(look_for_app(true, &dir.path().join("missing")), AppProbe::Failed);
    }

    #[test]
    fn a_patch_release_is_shown_in_its_release_form() {
        assert_eq!(release_form("0.9.8+1").as_deref(), Some("0.9.8.1"));
        assert_eq!(release_form("0.9.8+12").as_deref(), Some("0.9.8.12"));
        assert_eq!(release_form("0.9.8"), None);
        assert_eq!(release_form("0.9.8+abc"), None);
        assert_eq!(release_form("0.9.8-rc.1+1"), None);
        // The shown form still sorts between its release and the next one.
        let shown = release_form("0.9.8+1").unwrap();
        assert_eq!(decide(Some("0.9.8"), &shown), Decision::Install);
        assert_eq!(decide(Some(&shown), "0.9.9"), Decision::Install);
        assert_eq!(decide(Some(&shown), "0.9.8"), Decision::NewerThanRelease);
        assert_eq!(decide(Some(&shown), "0.9.8.1"), Decision::UpToDate);
    }

    #[test]
    fn the_shown_version_is_the_release_this_binary_was_built_as() {
        let shown = shown_version("0.9.8+1");
        match RAGON_VERSION {
            // A release candidate also names its commit: `0.9.12+g0123456789ab`.
            Some(release) => match option_env!("RAGON_DISPLAY_VERSION").filter(|display| !display.is_empty()) {
                Some(display) => {
                    assert_eq!(shown, display);
                    assert!(shown.starts_with(&format!("{release}+g")), "{shown} is not a candidate of {release}");
                }
                None => assert_eq!(shown, release),
            },
            None => {
                assert_eq!(shown, "0.9.8.1");
                assert_eq!(shown_version("<VERSION>"), "<VERSION>", "an earlier answer is not another version's");
            }
        }
        assert!(!shown.contains("+1"), "Cargo's stamp is not shown");
    }
    use crate::release_signature::testing::{key_line, sign};
    use std::ffi::OsString;
    use ed25519_dalek::SigningKey;

    /// A release's per-target sums file and the SHA256SUMS that lists it, as the release job
    /// writes them.
    fn signed_release(key: &SigningKey) -> (Vec<u8>, Vec<u8>, String) {
        let per_target = b"aaaa  ragon-x.gz\nbbbb  codex-code-mode-host-x.gz\n".to_vec();
        let all = format!(
            "{}  ragon-x.sha256sums\ncccc  ragon-admin.whl\n",
            hex_sha256(&per_target)
        )
        .into_bytes();
        let signature = sign(&all, key, release_signature::RELEASE_NAMESPACE);
        (per_target, all, signature)
    }

    #[test]
    fn the_version_is_read_from_a_desktop_installers_name() {
        for (name, version) in [
            ("Ragon-0.9.10.1-arm64-preview.dmg", Some("0.9.10.1")),
            ("Ragon-0.9.12-x64.dmg", Some("0.9.12")),
            ("Ragon-Setup-0.9.12-rc.1-arm64.exe", Some("0.9.12-rc.1")),
            ("Ragon-arm64.dmg", None),
            ("ragon_0.9.12_arm64.deb", None),
        ] {
            assert_eq!(desktop_app_version(name), version, "{name}");
        }
    }

    #[test]
    fn the_installers_record_of_the_app_reads_back() {
        let record = AppRecord { path: PathBuf::from("/Applications/Ragon.app"), version: "v0.9.1".into() };
        assert_eq!(parse_app_record(&format_app_record(&record)), Some(record));
        // install.ps1 writes Windows line endings.
        let windows = parse_app_record("\u{feff}path=C:\\Users\\a\\AppData\\Local\\Programs\\Ragon\\App\r\nversion=v0.9.1\r\n");
        assert_eq!(windows.map(|record| record.version), Some("v0.9.1".to_string()));
        assert_eq!(parse_app_record("version=v0.9.1\n"), None);
        assert_eq!(parse_app_record("path=\n"), None);
    }

    #[test]
    fn the_app_is_updated_only_when_its_release_is_older() {
        assert!(app_is_behind("v0.9.1", "0.9.2"));
        assert!(!app_is_behind("v0.9.1", "0.9.1"));
        assert!(!app_is_behind("v0.10.0", "0.9.1"));
        // A record without a version is of an unknown release: updated.
        assert!(app_is_behind("", "0.9.1"));
    }

    #[test]
    fn the_app_asset_is_the_one_for_this_machine() {
        let names = [
            "ragon-aarch64-apple-darwin.sha256sums",
            "Ragon-0.9.1-arm64-preview.dmg",
            "Ragon-0.9.1-x64-preview.dmg",
            "Ragon-Setup-0.9.1-arm64.exe",
            "Ragon-Setup-0.9.1-x64.exe",
            "ragon_0.9.1_arm64.deb",
        ];
        let pick = |os, arch| desktop_app_asset(names, os, arch);
        assert_eq!(pick("macos", "aarch64").as_deref(), Some("Ragon-0.9.1-arm64-preview.dmg"));
        assert_eq!(pick("macos", "x86_64").as_deref(), Some("Ragon-0.9.1-x64-preview.dmg"));
        assert_eq!(pick("windows", "aarch64").as_deref(), Some("Ragon-Setup-0.9.1-arm64.exe"));
        assert_eq!(pick("windows", "x86_64").as_deref(), Some("Ragon-Setup-0.9.1-x64.exe"));
        assert_eq!(pick("linux", "aarch64").as_deref(), Some("ragon_0.9.1_arm64.deb"));
        assert_eq!(pick("linux", "x86_64"), None);
        assert_eq!(desktop_app_asset(["ragon_0.9.1_amd64.deb"], "linux", "x86_64").as_deref(), Some("ragon_0.9.1_amd64.deb"));
        // A signed dmg will drop "-preview".
        assert_eq!(
            desktop_app_asset(["Ragon-0.10.0-arm64.dmg"], "macos", "aarch64").as_deref(),
            Some("Ragon-0.10.0-arm64.dmg")
        );
    }

    /// A stand-in for hdiutil, ditto and xattr: attach "mounts" an app whose Info.plist says
    /// `new`, ditto copies it (or fails when `ditto_fails`), and every call is recorded.
    fn fake_tools(calls: &std::sync::Mutex<Vec<String>>, ditto_fails: bool) -> impl Fn(&str, &[&OsStr]) -> anyhow::Result<()> + '_ {
        move |program: &str, args: &[&OsStr]| {
            let args: Vec<String> = args.iter().map(|arg| arg.to_string_lossy().into_owned()).collect();
            calls.lock().unwrap().push(format!("{program} {}", args.join(" ")));
            match (program, args.first().map(String::as_str)) {
                ("hdiutil", Some("attach")) => {
                    let mount = Path::new(&args[args.len() - 1]);
                    std::fs::create_dir_all(mount.join("Ragon.app/Contents"))?;
                    std::fs::write(mount.join("Ragon.app/Contents/Info.plist"), "new")?;
                }
                ("hdiutil", Some("detach")) => std::fs::remove_dir_all(Path::new(&args[1]).join("Ragon.app"))?,
                ("ditto", _) if ditto_fails => bail!("ditto: No space left on device"),
                ("ditto", _) => {
                    let to = Path::new(&args[1]);
                    std::fs::create_dir_all(to.join("Contents"))?;
                    std::fs::copy(Path::new(&args[0]).join("Contents/Info.plist"), to.join("Contents/Info.plist"))?;
                }
                _ => {}
            }
            Ok(())
        }
    }

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ragon-update-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("Applications/Ragon.app/Contents")).unwrap();
        std::fs::write(dir.join("Applications/Ragon.app/Contents/Info.plist"), "old").unwrap();
        std::fs::write(dir.join("Applications/Ragon.app/Contents/left-over"), "old").unwrap();
        dir
    }

    #[test]
    fn a_dmg_replaces_the_app_in_place_and_is_detached() {
        let dir = scratch("dmg");
        let app = dir.join("Applications/Ragon.app");
        let calls = std::sync::Mutex::new(Vec::new());
        install_app_from_dmg(&dir.join("app.dmg"), &dir.join("work"), &app, &fake_tools(&calls, false)).unwrap();
        assert_eq!(std::fs::read_to_string(app.join("Contents/Info.plist")).unwrap(), "new");
        assert!(!app.join("Contents/left-over").exists());
        let names: Vec<_> = std::fs::read_dir(dir.join("Applications")).unwrap().flatten().map(|entry| entry.file_name()).collect();
        assert_eq!(names, vec![OsString::from("Ragon.app")]);
        let calls = calls.into_inner().unwrap();
        let attach = calls.iter().position(|call| call.starts_with("hdiutil attach")).unwrap();
        for flag in ["-nobrowse", "-readonly", "-noautoopen", "-mountpoint"] {
            assert!(calls[attach].split(' ').any(|word| word == flag), "{}", calls[attach]);
        }
        assert!(calls.iter().any(|call| call.starts_with("hdiutil detach")));
        assert_eq!(calls.last().unwrap(), &format!("xattr -dr com.apple.quarantine {}", app.display()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A stand-in for dpkg-deb: `-x deb dir` "unpacks" an app whose Ragon file holds `new`
    /// (or fails when `fails`).
    fn fake_dpkg(fails: bool) -> impl Fn(&str, &[&OsStr]) -> anyhow::Result<()> {
        move |program, args| {
            assert_eq!(program, "dpkg-deb");
            if fails {
                bail!("dpkg-deb failed: not a Debian format archive");
            }
            let to = Path::new(args[2]).join("usr/lib/ragon");
            std::fs::create_dir_all(&to)?;
            std::fs::write(to.join("Ragon"), "new")?;
            Ok(())
        }
    }

    #[test]
    fn a_deb_replaces_the_linux_app_in_place() {
        let dir = scratch("deb");
        let app = dir.join("app");
        std::fs::create_dir_all(&app).unwrap();
        std::fs::write(app.join("Ragon"), "old").unwrap();
        std::fs::write(app.join("left-over"), "old").unwrap();
        install_app_from_deb(&dir.join("app.deb"), &app, &fake_dpkg(false)).unwrap();
        assert_eq!(std::fs::read_to_string(app.join("Ragon")).unwrap(), "new");
        assert!(!app.join("left-over").exists());
        let mut names: Vec<_> = std::fs::read_dir(&dir).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        names.sort();
        assert_eq!(names, vec!["Applications", "app"], "no hidden folder is left behind");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_deb_that_will_not_unpack_keeps_the_old_linux_app() {
        let dir = scratch("deb-fails");
        let app = dir.join("app");
        std::fs::create_dir_all(&app).unwrap();
        std::fs::write(app.join("Ragon"), "old").unwrap();
        assert!(install_app_from_deb(&dir.join("app.deb"), &app, &fake_dpkg(true)).is_err());
        assert_eq!(std::fs::read_to_string(app.join("Ragon")).unwrap(), "old");
        let hidden = std::fs::read_dir(&dir).unwrap().flatten().filter(|e| e.file_name().to_string_lossy().starts_with(".app")).count();
        assert_eq!(hidden, 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_deb_without_the_app_binary_is_refused() {
        let dir = scratch("deb-empty");
        let app = dir.join("app");
        let nothing = |_: &str, args: &[&OsStr]| -> anyhow::Result<()> {
            std::fs::create_dir_all(Path::new(args[2]).join("usr/lib/ragon"))?;
            Ok(())
        };
        assert!(install_app_from_deb(&dir.join("app.deb"), &app, &nothing).is_err());
        assert!(!app.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_copy_that_fails_keeps_the_old_app_and_still_detaches() {
        let dir = scratch("dmg-fails");
        let app = dir.join("Applications/Ragon.app");
        let calls = std::sync::Mutex::new(Vec::new());
        let result = install_app_from_dmg(&dir.join("app.dmg"), &dir.join("work"), &app, &fake_tools(&calls, true));
        assert!(result.is_err());
        assert_eq!(std::fs::read_to_string(app.join("Contents/Info.plist")).unwrap(), "old");
        assert!(!dir.join("Applications/.Ragon.app.new").exists());
        assert!(calls.into_inner().unwrap().iter().any(|call| call.starts_with("hdiutil detach")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_unsigned_latest_release_is_refused_whatever_its_tag() {
        // `ragon update` only ever installs the latest release, and its tag is whatever the
        // publisher chose, so no tag lets a release install on its checksums alone: the check
        // takes no version.
        require_signature(true, true).unwrap();
        for (sums, signature, missing) in [
            (true, false, release_signature::SIGNATURE_ASSET),
            (false, false, release_signature::SIGNATURE_ASSET),
            (false, true, release_signature::SUMS_ASSET),
        ] {
            let error = format!("{:#}", require_signature(sums, signature).unwrap_err());
            assert!(error.contains("is not signed"), "{error}");
            assert!(error.contains(missing), "{error}");
            assert!(error.contains("nothing was installed"), "{error}");
        }
    }

    #[test]
    async fn mac_client_update_reconciles_a_replaced_web_agent() {
        let restart = || vec![String::from("replaced fixture agent restarted")];
        let lines = web_update_messages("macos", restart).await;
        assert_eq!(lines, ["replaced fixture agent restarted"]);
        let lines = web_update_messages("linux", || panic!("unexpected web restart")).await;
        assert!(lines.is_empty());
    }

    #[test]
    async fn windows_update_names_the_web_restart_commands() {
        let lines = web_update_messages("windows", || panic!("unexpected web restart")).await;
        assert!(lines.iter().any(|line| {
            line.contains("ragon web stop") && line.contains("ragon web start")
        }), "{lines:?}");
    }

    #[test]
    fn a_signed_release_ties_the_target_sums_to_the_signature() {
        let key = SigningKey::from_bytes(&[3; 32]);
        let trusted = [key.verifying_key().to_bytes()];
        let (per_target, all, signature) = signed_release(&key);
        check_signed_sums("ragon-x.sha256sums", &per_target, &all, &signature, None, &trusted)
            .unwrap();
    }

    #[test]
    fn a_swapped_target_sums_file_is_refused_even_with_a_good_signature() {
        let key = SigningKey::from_bytes(&[3; 32]);
        let trusted = [key.verifying_key().to_bytes()];
        let (_, all, signature) = signed_release(&key);
        let swapped = b"ffff  ragon-x.gz\n";
        let error =
            check_signed_sums("ragon-x.sha256sums", swapped, &all, &signature, None, &trusted)
                .unwrap_err();
        assert!(format!("{error:#}").contains("does not match its checksum in SHA256SUMS"));
    }

    #[test]
    fn a_release_signed_by_another_key_is_refused() {
        let key = SigningKey::from_bytes(&[3; 32]);
        let attacker = SigningKey::from_bytes(&[4; 32]);
        let trusted = [key.verifying_key().to_bytes()];
        let (per_target, all, signature) = signed_release(&attacker);
        assert!(
            check_signed_sums("ragon-x.sha256sums", &per_target, &all, &signature, None, &trusted)
                .is_err()
        );
    }

    #[test]
    fn a_release_after_a_key_rotation_installs_through_the_transition() {
        let old = SigningKey::from_bytes(&[3; 32]);
        let new = SigningKey::from_bytes(&[5; 32]);
        let trusted = [old.verifying_key().to_bytes()];
        let (per_target, all, signature) = signed_release(&new);
        let line = key_line(&new);
        let endorsement = sign(line.as_bytes(), &old, release_signature::KEY_NAMESPACE);
        check_signed_sums(
            "ragon-x.sha256sums",
            &per_target,
            &all,
            &signature,
            Some((&line, &endorsement)),
            &trusted,
        )
        .unwrap();
    }

    #[test]
    fn windows_assets_are_named_for_the_msvc_targets() {
        assert_eq!(target_for("aarch64", "windows").as_deref(), Some("aarch64-pc-windows-msvc"));
        assert_eq!(target_for("x86_64", "windows").as_deref(), Some("x86_64-pc-windows-msvc"));
        assert_eq!(target_for("aarch64", "linux").as_deref(), Some("aarch64-unknown-linux-gnu"));
        assert_eq!(asset_names("aarch64-pc-windows-msvc")[0], "ragon-aarch64-pc-windows-msvc.gz");
    }

    #[test]
    fn replace_aside_restores_old_binary_on_publish_failure() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("ragon.exe");
        std::fs::write(&target, b"old launcher").unwrap();
        let error = super::replace_aside(dir.path(), "ragon.exe", &dir.path().join("missing.exe")).unwrap_err();
        assert_eq!(error.downcast_ref::<std::io::Error>().unwrap().kind(), std::io::ErrorKind::NotFound);
        assert_eq!(std::fs::read(&target).expect("old launcher is still at its original path"), b"old launcher");
    }

    #[test]
    fn a_running_binary_is_moved_aside_and_swept_later() {
        let dir = std::env::temp_dir().join(format!("ragon-update-aside-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap_or_default();
        std::fs::write(dir.join("ragon.exe"), b"old").unwrap_or_default();
        std::fs::write(dir.join(".ragon.exe.update"), b"new").unwrap_or_default();
        replace_aside(&dir, "ragon.exe", &dir.join(".ragon.exe.update")).unwrap_or_default();
        assert_eq!(std::fs::read(dir.join("ragon.exe")).unwrap_or_default(), b"new");
        assert_eq!(std::fs::read(dir.join("ragon.exe.old")).unwrap_or_default(), b"old");
        // A second update before the next start finds the first leftover removable.
        std::fs::write(dir.join(".ragon.exe.update"), b"newer").unwrap_or_default();
        replace_aside(&dir, "ragon.exe", &dir.join(".ragon.exe.update")).unwrap_or_default();
        assert_eq!(std::fs::read(dir.join("ragon.exe")).unwrap_or_default(), b"newer");
        assert_eq!(std::fs::read(dir.join("ragon.exe.old")).unwrap_or_default(), b"new");
        sweep_old_in(&dir, "ragon.exe");
        assert!(!dir.join("ragon.exe.old").exists());
        assert!(dir.join("ragon.exe").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_sweep_leaves_files_that_are_not_moved_aside_programs() {
        let dir = tempfile::tempdir().unwrap();
        let leftovers = [
            "ragon.exe.old",
            "ragon.exe.2.old",
            "ragon-search.exe.3.old",
            "Renamed.exe.old",
        ];
        let unrelated = ["notes.old", "ragon.exe.backup.old", "ragon.exe.02.old", "ragon.exe.1.old"];
        for name in leftovers.into_iter().chain(unrelated) {
            std::fs::write(dir.path().join(name), name).unwrap();
        }

        sweep_old_in(dir.path(), "renamed.exe");

        for name in leftovers {
            assert!(!dir.path().join(name).exists(), "left updater backup {name}");
        }
        for name in unrelated {
            assert_eq!(
                std::fs::read(dir.path().join(name)).ok().as_deref(),
                Some(name.as_bytes()),
                "removed unrelated file {name}"
            );
        }
    }

    #[test]
    fn a_patch_releases_candidate_sorts_before_it_and_after_the_one_before() {
        assert_eq!(decide(Some("0.9.9.2-rc.1"), "0.9.9.2"), Decision::Install);
        assert_eq!(decide(Some("0.9.9.2-rc.1"), "0.9.9.2-rc.2"), Decision::Install);
        assert_eq!(decide(Some("0.9.9.2-rc.1"), "0.9.10"), Decision::Install);
        assert_eq!(decide(Some("0.9.9.2-rc.1"), "0.9.9.1"), Decision::NewerThanRelease);
        assert_eq!(decide(Some("0.9.9.2"), "0.9.9.2-rc.1"), Decision::NewerThanRelease);
        assert!(release_order("0.9.9.2-rc.1").is_some() && release_order("0.9.9.x-rc.1").is_none());
    }

    /// A server that answers every request with `status` and `body`; its URL.
    async fn answering(status: &'static str, body: &'static str) -> String {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let _ = stream.read(&mut [0; 2048]).await;
                let reply = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(reply.as_bytes()).await;
            }
        });
        url
    }

    #[test]
    async fn the_desktop_notice_reads_a_native_nodes_advertised_release() {
        // An older engine on the model port has no version route: it answers 404.
        let native = answering("404 Not Found", "{}").await;
        let says = |version: &'static str| move |_: &str| Some(version.to_string());
        assert_eq!(newer_desktop_version(&native, "0.9.11", says("0.9.12")).await.as_deref(), Some("0.9.12"));
        assert_eq!(newer_desktop_version(&native, "0.9.12", says("0.9.12")).await, None);
        assert_eq!(newer_desktop_version(&native, "0.9.11", says("0.9.12-rc.1")).await, None);
        assert_eq!(newer_desktop_version(&native, "0.9.11", |_: &str| None).await, None);
        // A candidate of a patch release is told about that release.
        assert_eq!(newer_desktop_version(&native, "0.9.9.2-rc.1", says("0.9.9.2")).await.as_deref(), Some("0.9.9.2"));
        // A gate that says its version is not asked for again on the network.
        let gate = answering("200 OK", r#"{"version":"0.9.12"}"#).await;
        let unasked = |_: &str| -> Option<String> { panic!("the network was browsed") };
        assert_eq!(newer_desktop_version(&gate, "0.9.11", unasked).await.as_deref(), Some("0.9.12"));
    }

    /// The engine of [`notice_from_a_silent_node`], in a process of its own: the same test again
    /// (another one would not get this test's private home), with a `--port`; without one this
    /// returns. It answers as ragon-serve does: the version route says the release in its
    /// environment, or null.
    async fn be_the_engine_if_started_as_one() {
        let args: Vec<String> = std::env::args().collect();
        let Some(port) = args.iter().position(|arg| arg == "--port").and_then(|at| args.get(at + 1)) else { return };
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", port.parse().unwrap())).await.unwrap();
        let release = std::env::var("RAGON_RELEASE").ok().filter(|release| !release.is_empty());
        serve_as_the_engine(listener, release).await;
    }

    /// Each connection in a task of its own: on Windows the desktop notice test's first "is it up"
    /// connection stays open and idle after the test dropped it, and a server that reads one
    /// connection after the other never gets past it.
    async fn serve_as_the_engine(listener: tokio::net::TcpListener, release: Option<String>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        while let Ok((mut stream, _)) = listener.accept().await {
            let release = release.clone();
            tokio::spawn(async move {
                let mut request = [0; 2048];
                let read = stream.read(&mut request).await.unwrap_or(0);
                let body = if request[..read].starts_with(b"GET /ragon/v1/version ") {
                    serde_json::json!({ "version": release })
                } else {
                    serde_json::json!({ "object": "list", "data": [{ "id": "m", "object": "model" }] })
                };
                let body = body.to_string();
                let head = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                let _ = stream.write_all((head + &body).as_bytes()).await;
            });
        }
    }

    /// The idle connection of bug #3016, made on purpose, so that every platform sees it and not
    /// only Windows.
    #[test]
    async fn the_stand_in_engine_answers_while_an_earlier_connection_is_idle() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let engine = tokio::spawn(serve_as_the_engine(listener, Some("0.9.12".to_string())));
        // Connected first, so accepted first; it never sends a byte.
        let idle = tokio::net::TcpStream::connect(address).await.unwrap();
        let mut asking = tokio::net::TcpStream::connect(address).await.unwrap();
        asking.write_all(b"GET /ragon/v1/version HTTP/1.1\r\nHost: engine\r\n\r\n").await.unwrap();
        let mut answer = String::new();
        tokio::time::timeout(std::time::Duration::from_secs(10), asking.read_to_string(&mut answer))
            .await
            .expect("no answer while an earlier connection is open and idle")
            .unwrap();
        assert!(answer.ends_with(r#"{"version":"0.9.12"}"#), "{answer}");
        drop(idle);
        engine.abort();
    }

    struct Node(Option<&'static str>);

    impl ragon_supervisor::cli::NodeHooks for Node {
        fn release(&self) -> Option<&str> {
            self.0
        }
    }

    /// What a desktop at 0.9.11 is told of by a native node of `release` that it reaches by its
    /// address: the node's own supervisor runs the engine, and nothing is advertised.
    async fn notice_from_a_silent_node(release: Option<&'static str>) -> Option<String> {
        use std::sync::atomic::{AtomicBool, Ordering};
        be_the_engine_if_started_as_one().await;
        let test = std::fs::read_to_string(std::env::var("RAGON_TEST_CASE_FILE").unwrap()).unwrap();
        let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port().to_string();
        let state = std::env::temp_dir().join(format!("ragon-silent-node-{}-{port}", std::process::id()));
        let program = std::env::current_exe().unwrap().display().to_string();
        let state_dir = state.display().to_string();
        let words = [
            "run", "--state-dir", &state_dir, "--port", &port, "--", &program, &test, "--exact",
            "--include-ignored", "--nocapture", "--", "--port", &port,
        ];
        let opts = ragon_supervisor::cli::parse(&words.map(String::from)).unwrap();
        let stop = std::sync::Arc::new(AtomicBool::new(false));
        let stopped = stop.clone();
        let node = std::thread::spawn(move || ragon_supervisor::cli::supervise_with(&opts, &stopped, &mut Node(release)));
        let until = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while tokio::net::TcpStream::connect(format!("127.0.0.1:{port}")).await.is_err() {
            assert!(std::time::Instant::now() < until, "the node's engine did not start");
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        let notice = newer_desktop_version(&format!("http://127.0.0.1:{port}"), "0.9.11", |_: &str| None).await;
        stop.store(true, Ordering::SeqCst);
        assert_eq!(node.join().unwrap(), 0);
        let _ = std::fs::remove_dir_all(&state);
        notice
    }

    #[test]
    async fn the_desktop_notice_comes_from_a_native_node_that_advertises_nothing() {
        assert_eq!(notice_from_a_silent_node(Some("0.9.12")).await.as_deref(), Some("0.9.12"));
        assert_eq!(notice_from_a_silent_node(Some("0.9.11")).await, None);
    }

    #[test]
    async fn a_native_node_that_does_not_know_its_release_gives_no_notice() {
        assert_eq!(notice_from_a_silent_node(None).await, None);
    }

    #[test]
    fn versions_decide_whether_to_install() {
        assert_eq!(decide(Some("0.9.1"), "0.9.1"), Decision::UpToDate);
        assert_eq!(decide(Some("0.9.0"), "0.9.1"), Decision::Install);
        assert_eq!(decide(Some("0.10.0"), "0.9.1"), Decision::NewerThanRelease);
        assert_eq!(decide(Some("0.9.1-rc.1"), "0.9.1"), Decision::Install);
        assert_eq!(decide(None, "0.9.1"), Decision::Install);
        // An install from the old numbering is not "newer" than the reset releases.
        assert_eq!(decide(Some("1.9.0"), "0.9.1"), Decision::Install);
        assert_eq!(decide(Some("2.0.0"), "0.9.1"), Decision::Install);
        // Once releases reach 1.x, a build ahead of the latest is still newer.
        assert_eq!(decide(Some("1.1.0"), "1.0.0"), Decision::NewerThanRelease);
        assert_eq!(decide(Some("0.9.0"), "1.0.0"), Decision::Install);
    }

    #[test]
    fn a_pre_release_or_a_draft_is_never_offered_as_an_update() {
        use serde_json::json;
        let beta = |prerelease: bool, draft: bool| {
            json!({"tag_name": "v0.9.11-beta.1", "prerelease": prerelease, "draft": draft})
        };
        assert!(!offered_as_update(&beta(true, false)));
        assert!(!offered_as_update(&beta(false, true)));
        let full = json!({"tag_name": "v0.9.10.1", "prerelease": false, "draft": false});
        assert!(offered_as_update(&full));
        // A response without the fields (an older API answer) is a full release, as before.
        assert!(offered_as_update(&json!({"tag_name": "v0.9.10.1"})));
    }

    #[test]
    fn a_weekly_pre_release_sorts_after_the_patch_releases_and_before_its_candidates() {
        // 0.9.10.1 < 0.9.11-beta.1 < 0.9.11-beta.2 < 0.9.11-rc.1 < 0.9.11.
        assert_eq!(decide(Some("0.9.10.1"), "0.9.11-beta.1"), Decision::Install);
        assert_eq!(decide(Some("0.9.11-beta.1"), "0.9.11-beta.2"), Decision::Install);
        assert_eq!(decide(Some("0.9.11-beta.2"), "0.9.11-rc.1"), Decision::Install);
        assert_eq!(decide(Some("0.9.11-beta.2"), "0.9.11"), Decision::Install);
        // A tester on a pre-release is not moved back to the older full release.
        assert_eq!(decide(Some("0.9.11-beta.1"), "0.9.10.1"), Decision::NewerThanRelease);
    }

    #[test]
    fn a_patch_release_of_a_release_sorts_between_it_and_the_next() {
        // 0.9.8 < 0.9.8.1 < 0.9.9, in both directions.
        assert_eq!(decide(Some("0.9.8"), "0.9.8.1"), Decision::Install);
        assert_eq!(decide(Some("0.9.8.1"), "0.9.8"), Decision::NewerThanRelease);
        assert_eq!(decide(Some("0.9.8.1"), "0.9.9"), Decision::Install);
        assert_eq!(decide(Some("0.9.9"), "0.9.8.1"), Decision::NewerThanRelease);
        assert_eq!(decide(Some("0.9.8.1"), "0.9.8.1"), Decision::UpToDate);
        assert_eq!(decide(Some("0.9.8.1"), "0.9.8.2"), Decision::Install);
        assert_eq!(decide(Some("0.9.8.2"), "0.9.8.1"), Decision::NewerThanRelease);
        assert_eq!(decide(Some("0.9.8.1"), "0.9.9-rc.1"), Decision::Install);
        // Not a version: the release the user asked for installs, as before.
        assert_eq!(decide(Some("0.9.8.x"), "0.9.8"), Decision::Install);
    }

    #[test]
    fn the_token_goes_to_the_github_api_and_nowhere_else() {
        assert!(sends_token("https://api.github.com/repos/o/r/releases/assets/1"));
        assert!(!sends_token("https://objects.githubusercontent.com/x"));
        assert!(!sends_token("https://api.github.com.evil.example/repos/o/r"));
        assert!(!sends_token("http://api.github.com/repos/o/r"));
        assert!(!sends_token("https://evil.example/?https://api.github.com/"));
    }

    #[test]
    fn checksum_lines_parse_in_both_sha256sum_modes() {
        let sums = parse_sums("ABC123  ragon-x.gz\ndef456 *codex-code-mode-host-x.gz\n\n");
        assert_eq!(sums.get("ragon-x.gz").map(String::as_str), Some("abc123"));
        assert_eq!(
            sums.get("codex-code-mode-host-x.gz").map(String::as_str),
            Some("def456")
        );
    }

    /// As install.sh and install.ps1 have them (tests/test_update_rollback_packaging.py compares the lists).
    #[test]
    fn an_update_brings_every_program_that_an_installer_puts_there() {
        const MAC: [&str; 9] = [
            "ragon-search",
            "ragon-fetch",
            "ragon-code",
            "ragon-automation-run-one",
            "ragon-rescue",
            "ragon-primary-watchdog",
            "ragon-telemetry-export",
            "ragon-name",
            "ragon-profile",
        ];
        const WINDOWS: [&str; 11] = [
            "ragon-search",
            "ragon-fetch",
            "ragon-code",
            "ragon-automation-run-one",
            "ragon-rescue",
            "ragon-primary-watchdog",
            "ragon-telemetry-export",
            "ragon-name",
            "ragon-profile",
            "codex-windows-sandbox-setup",
            "codex-command-runner",
        ];
        assert_eq!(optional_on("macos"), MAC);
        assert_eq!(optional_on("windows"), WINDOWS);
        let mut linux = optional_commands().to_vec();
        linux.retain(|&name| name != EXPORT_COMMAND);
        assert_eq!(optional_on("linux"), linux);
    }

    #[test]
    fn assets_are_named_after_the_target() {
        let [ragon, host, sums] = asset_names("aarch64-unknown-linux-gnu");
        assert_eq!(ragon, "ragon-aarch64-unknown-linux-gnu.gz");
        assert_eq!(host, "codex-code-mode-host-aarch64-unknown-linux-gnu.gz");
        assert_eq!(sums, "ragon-aarch64-unknown-linux-gnu.sha256sums");
        assert_eq!(hex_sha256(b"abc").len(), 64);
        assert_eq!(
            optional_asset_names("aarch64-unknown-linux-gnu"),
            [
                "ragon-search-aarch64-unknown-linux-gnu.gz".to_string(),
                "ragon-fetch-aarch64-unknown-linux-gnu.gz".to_string(),
                "ragon-code-aarch64-unknown-linux-gnu.gz".to_string(),
                "ragon-docs-aarch64-unknown-linux-gnu.gz".to_string(),
                "ragon-signal-aarch64-unknown-linux-gnu.gz".to_string(),
                "ragon-delegate-aarch64-unknown-linux-gnu.gz".to_string(),
                "ragon-node-monitor-aarch64-unknown-linux-gnu.gz".to_string(),
                "ragon-automation-run-one-aarch64-unknown-linux-gnu.gz".to_string(),
                "ragon-automations-aarch64-unknown-linux-gnu.gz".to_string(),
                "ragon-rescue-aarch64-unknown-linux-gnu.gz".to_string(),
                "ragon-primary-watchdog-aarch64-unknown-linux-gnu.gz".to_string(),
                "ragon-telemetry-export-aarch64-unknown-linux-gnu.gz".to_string(),
                "ragon-name-aarch64-unknown-linux-gnu.gz".to_string(),
                "ragon-profile-aarch64-unknown-linux-gnu.gz".to_string()
            ]
        );
        // `ragon signal setup` and the automations scheduler/CLI find their sibling binaries beside
        // `ragon`, and nothing puts them on PATH.
        assert!(optional_commands().contains(&"ragon-signal"));
        assert!(optional_commands().contains(&"ragon-automation-run-one"));
        assert!(optional_commands().contains(&"ragon-automations"));
        assert!(!linked_onto_path("ragon-signal") && linked_onto_path("ragon-code"));
        assert!(!linked_onto_path("ragon-automation-run-one"));
        assert!(!linked_onto_path("ragon-rescue"));
        assert!(!linked_onto_path("ragon-primary-watchdog"));
        assert!(!linked_onto_path("ragon-telemetry-export"));
        assert!(!linked_onto_path("ragon-name"));
        assert!(!linked_onto_path("ragon-profile"));
        assert!(optional_commands().contains(&"ragon-node-monitor"));
        assert!(linked_onto_path("ragon-node-monitor"));
        assert!(linked_onto_path("ragon-delegate"));
        assert!(!linked_onto_path("ragon-automations"));
        // The launcher finds the router and the file index by these names beside `ragon`
        // (code_index::binary, docs_index::binary).
        assert!(optional_commands().contains(&"ragon-code"));
        assert!(optional_commands().contains(&"ragon-docs"));
    }

    /// tests/test_shipped_programs.py compares this list with the installer and the packages.
    #[test]
    fn an_update_on_linux_brings_the_programs_that_only_linux_has() {
        const LINUX_ONLY: [&str; 5] = [
            "ragon-docs",
            "ragon-signal",
            "ragon-delegate",
            "ragon-node-monitor",
            "ragon-automations",
        ];
        let elsewhere = [optional_on("macos"), optional_on("windows")].concat();
        let mut only = optional_on("linux");
        only.retain(|name| !elsewhere.contains(name));
        assert_eq!(only, LINUX_ONLY);
    }

    /// A DGX Spark by its GPU on the PCI bus, whoever made the machine; nobody else is offered the program.
    #[test]
    fn the_advisors_program_is_for_a_dgx_spark_and_not_for_every_linux() {
        let bus = install_scratch("pci");
        // Linux names a device's folder with colons, which Windows allows in no name.
        let slot = |name: &str| if cfg!(windows) { name.replace(':', "_") } else { name.to_string() };
        for (name, vendor, device) in [("0000:00:00.0", "0x10de", "0x22ce"), ("0000:01:00.0", "0x8086", "0x2e12")] {
            let slot = slot(name);
            std::fs::create_dir_all(bus.join(&slot)).unwrap();
            std::fs::write(bus.join(&slot).join("vendor"), format!("{vendor}\n")).unwrap();
            std::fs::write(bus.join(&slot).join("device"), format!("{device}\n")).unwrap();
        }
        assert!(!has_gb10(&bus));
        std::fs::write(bus.join(slot("0000:00:00.0")).join("device"), "0x2e12\n").unwrap();
        assert!(has_gb10(&bus));
        assert!(!has_gb10(&bus.join("not there")));
        for system in ["linux", "macos", "windows"] {
            assert!(!optional_on(system).contains(&ADVISOR_COMMAND));
        }
        std::fs::remove_dir_all(bus).unwrap();
    }

    #[test]
    fn every_released_platform_has_a_target_and_others_have_none() {
        // The same names install.sh and the release workflow give the assets.
        assert_eq!(target_for("aarch64", "linux").as_deref(), Some("aarch64-unknown-linux-gnu"));
        assert_eq!(target_for("x86_64", "linux").as_deref(), Some("x86_64-unknown-linux-gnu"));
        assert_eq!(target_for("aarch64", "macos").as_deref(), Some("aarch64-apple-darwin"));
        assert_eq!(target_for("x86_64", "macos").as_deref(), Some("x86_64-apple-darwin"));
        assert_eq!(target_for("riscv64", "linux"), None);
        assert_eq!(target_for("x86_64", "freebsd"), None);
        assert!(target().is_some());
    }

    fn gz(bytes: &[u8]) -> Vec<u8> {
        use std::io::Write;
        let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        encoder.write_all(bytes).unwrap();
        encoder.finish().unwrap()
    }

    fn install_scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ragon-update-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// The inode of the lock's file in `dir`, as its path names it now.
    #[cfg(target_os = "linux")]
    fn lock_inode(dir: &Path) -> u64 {
        use std::os::unix::fs::MetadataExt;
        std::fs::metadata(dir.join(DESTINATION_LOCK_FILE)).unwrap().ino()
    }

    /// An update that waits for the lock of `dir`, once the kernel lists it as waiting.
    #[cfg(target_os = "linux")]
    fn waiting_update(dir: &Path) -> std::thread::JoinHandle<anyhow::Result<DestinationLock>> {
        let (inode, owned) = (lock_inode(dir), dir.to_path_buf());
        let update = std::thread::spawn(move || acquire_destination_lock(&owned));
        until("the update never waited for the held lock", || waits_for(inode));
        update
    }

    /// Whether someone waits for the lock of `inode`: `1: -> FLOCK ADVISORY WRITE 4711 08:01:<inode> 0 EOF`.
    #[cfg(target_os = "linux")]
    fn waits_for(inode: u64) -> bool {
        let file = format!(":{inode}");
        std::fs::read_to_string("/proc/locks").unwrap().lines().any(|line| {
            line.contains("-> FLOCK") && line.split_whitespace().any(|word| word.ends_with(&file))
        })
    }

    #[cfg(target_os = "linux")]
    fn until(never: &str, mut done: impl FnMut() -> bool) {
        let end = std::time::Instant::now() + Duration::from_secs(60);
        while !done() {
            assert!(std::time::Instant::now() < end, "{never}");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    /// #4533: an uninstall unlinks the lock's file while an update waits for it, and the next update makes the file
    /// anew. The one that waited gets the lock of the old file, which holds nobody off: it takes the new one.
    #[cfg(target_os = "linux")]
    #[test]
    fn an_update_that_waited_for_an_unlinked_lock_holds_none_beside_the_next_update() {
        use std::os::unix::fs::MetadataExt;
        let dir = install_scratch("lock-unlinked");
        let holder = acquire_destination_lock(&dir).unwrap();
        let waiter = waiting_update(&dir);
        std::fs::remove_file(dir.join(DESTINATION_LOCK_FILE)).unwrap();
        let next = acquire_destination_lock(&dir).unwrap();
        let made_anew = lock_inode(&dir);
        drop(holder);
        until("the update neither took a lock nor waited for the new one", || waiter.is_finished() || waits_for(made_anew));
        assert!(!waiter.is_finished(), "two updates hold the install lock at the same time");
        drop(next);
        let lock = waiter.join().unwrap().unwrap();
        assert_eq!(lock._file.metadata().unwrap().ino(), lock_inode(&dir), "the lock of the file that is there");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// #4533: the uninstall took the folder too. The update that waited ends with an error and makes no folder.
    #[cfg(target_os = "linux")]
    #[test]
    fn an_update_that_waited_while_the_install_folder_went_ends_with_an_error() {
        let dir = install_scratch("lock-folder-gone");
        let holder = acquire_destination_lock(&dir).unwrap();
        let waiter = waiting_update(&dir);
        std::fs::remove_dir_all(&dir).unwrap();
        drop(holder);
        until("the update neither ended nor failed", || waiter.is_finished());
        let error = waiter.join().unwrap().err().expect("an update holds a lock in a folder that is gone");
        assert!(format!("{error:#}").contains("was removed while this update waited"), "{error:#}");
        assert!(!dir.exists(), "the folder is not made again");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn update_dispatches_the_shipped_night_migration_command() {
        use std::os::unix::fs::PermissionsExt;

        let dir = install_scratch("night-migration");
        let admin = dir.join("ragon-admin");
        std::fs::write(
            &admin,
            r#"#!/bin/sh
[ "$#" = 3 ] && [ "$1" = night ] && [ "$2" = migrate ] &&
    [ "$3" = --from-update ] || exit 99
[ ! -e "$0.fail" ]
"#,
        )
        .unwrap();
        std::fs::set_permissions(&admin, std::fs::Permissions::from_mode(0o700)).unwrap();

        run_night_migration(&admin).unwrap();
        std::fs::write(dir.join("ragon-admin.fail"), "").unwrap();
        let error = run_night_migration(&admin).unwrap_err();
        assert!(error.to_string().contains("exit status: 1"), "{error:#}");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn update_asks_the_node_package_what_changed_and_names_the_installer_when_it_is_older() {
        use std::os::unix::fs::PermissionsExt;

        let dir = install_scratch("node-upgrade");
        let admin = dir.join("ragon-admin");
        let script = "#!/bin/sh\n[ \"$*\" = \"node upgrade --notice\" ] || exit 99\nexit $(cat \"$0.code\")\n";
        std::fs::write(&admin, script).unwrap();
        std::fs::set_permissions(&admin, std::fs::Permissions::from_mode(0o700)).unwrap();
        let code = dir.join("ragon-admin.code");

        std::fs::write(&code, "0").unwrap();
        tell_node_upgrade(&admin).unwrap();
        // What argparse of an older package answers to a word it does not know.
        std::fs::write(&code, "2").unwrap();
        let error = tell_node_upgrade(&admin).unwrap_err().to_string();
        assert!(error.contains("Run the release installer here"), "{error}");
        std::fs::write(&code, "1").unwrap();
        let error = tell_node_upgrade(&admin).unwrap_err().to_string();
        assert!(error.contains("exit status: 1"), "{error}");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn an_update_tells_why_the_nodes_own_part_failed() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let admin = dir.path().join("ragon-admin");
        std::fs::write(
            &admin,
            "#!/bin/sh\n[ \"$*\" = \"node upgrade --notice\" ] || exit 99\necho 'the node registry is damaged' >&2\nexit 1\n",
        )
        .unwrap();
        std::fs::set_permissions(&admin, std::fs::Permissions::from_mode(0o700)).unwrap();

        let error = tell_node_upgrade(&admin).unwrap_err().to_string();
        assert!(error.contains("exit status: 1"), "{error}");
        assert!(error.contains("the node registry is damaged"), "{error}");
    }

    /// Runs `install_binaries` for a release that carries only the two required assets, serving
    /// `served` (asset name to bytes) from memory: no network. Returns the result and how many
    /// downloads were asked for.
    fn install_from(
        served: &HashMap<String, Vec<u8>>,
        sums: &HashMap<String, String>,
        dir: &Path,
        present: &[&str],
    ) -> (anyhow::Result<()>, usize) {
        let asked = std::sync::atomic::AtomicUsize::new(0);
        let assets: HashMap<&str, &str> = present.iter().map(|name| (*name, "unused")).collect();
        let download = |name: String| {
            asked.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let found = served.get(&name).cloned();
            async move { found.ok_or_else(|| anyhow::anyhow!("no such asset {name}")) }
        };
        let result = futures::executor::block_on(fetch_binaries(
            &assets,
            &download,
            sums,
            "ragon-x.sha256sums",
            "x",
            "v0.9.9",
            ("ragon-x.gz".to_string(), "ragon".to_string()),
            "codex-code-mode-host-x.gz".to_string(),
            false,
        ))
        .and_then(|binaries| install_binaries(dir, binaries));
        (result, asked.load(std::sync::atomic::Ordering::SeqCst))
    }

    #[test]
    fn the_node_gets_the_release_binaries_checked_against_the_sums_not_a_client_copy() {
        // The node stages what fetch_binaries returns: the release's bytes, ragon first.
        let ragon = gz(b"release ragon");
        let host = gz(b"release host");
        let sums = sums_of(&[("ragon-x.gz", &ragon), ("codex-code-mode-host-x.gz", &host)]);
        let served = HashMap::from([
            ("ragon-x.gz".to_string(), ragon),
            ("codex-code-mode-host-x.gz".to_string(), host),
        ]);
        let assets: HashMap<&str, &str> =
            ["ragon-x.gz", "codex-code-mode-host-x.gz"].iter().map(|name| (*name, "unused")).collect();
        let download = |name: String| {
            let found = served.get(&name).cloned();
            async move { found.ok_or_else(|| anyhow::anyhow!("no such asset {name}")) }
        };
        let binaries = futures::executor::block_on(fetch_binaries(
            &assets,
            &download,
            &sums,
            "ragon-x.sha256sums",
            "x",
            "v0.9.9",
            ("ragon-x.gz".to_string(), "renamed-client".to_string()),
            "codex-code-mode-host-x.gz".to_string(),
            false,
        ))
        .unwrap();
        assert_eq!(binaries[0], ("renamed-client".to_string(), b"release ragon".to_vec()));
        assert_eq!(binaries[1], (installed_name(CODE_MODE_HOST), b"release host".to_vec()));
    }

    fn sums_of(entries: &[(&str, &[u8])]) -> HashMap<String, String> {
        entries.iter().map(|(name, bytes)| (name.to_string(), hex_sha256(bytes))).collect()
    }

    #[test]
    fn a_truncated_download_fails_its_checksum_and_installs_nothing() {
        let dir = install_scratch("truncated");
        let whole = gz(&b"ragon binary ".repeat(200));
        let host = gz(b"host");
        let sums = sums_of(&[("ragon-x.gz", &whole), ("codex-code-mode-host-x.gz", &host)]);
        let served = HashMap::from([
            ("ragon-x.gz".to_string(), whole[..whole.len() / 2].to_vec()),
            ("codex-code-mode-host-x.gz".to_string(), host),
        ]);
        let (result, _) = install_from(&served, &sums, &dir, &["ragon-x.gz", "codex-code-mode-host-x.gz"]);
        let error = format!("{:#}", result.unwrap_err());
        assert!(error.contains("does not match its checksum"), "{error}");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_later_bad_asset_leaves_the_earlier_good_one_uninstalled() {
        let dir = install_scratch("rollback");
        std::fs::write(dir.join("ragon"), b"old ragon").unwrap();
        let ragon = gz(b"new ragon");
        let host = gz(b"new host");
        let sums = sums_of(&[("ragon-x.gz", &ragon), ("codex-code-mode-host-x.gz", &host)]);
        let served = HashMap::from([
            ("ragon-x.gz".to_string(), ragon),
            ("codex-code-mode-host-x.gz".to_string(), b"garbage".to_vec()),
        ]);
        let (result, asked) =
            install_from(&served, &sums, &dir, &["ragon-x.gz", "codex-code-mode-host-x.gz"]);
        assert!(result.is_err());
        assert_eq!(asked, 2);
        // Every download is checked before the first file is replaced.
        assert_eq!(std::fs::read(dir.join("ragon")).unwrap(), b"old ragon");
        assert!(!dir.join(installed_name(CODE_MODE_HOST)).exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_archive_that_matches_its_checksum_but_is_not_gzip_is_refused() {
        let dir = install_scratch("not-gzip");
        let junk = b"this is not a gzip stream".to_vec();
        let host = gz(b"host");
        let sums = sums_of(&[("ragon-x.gz", &junk), ("codex-code-mode-host-x.gz", &host)]);
        let served = HashMap::from([
            ("ragon-x.gz".to_string(), junk),
            ("codex-code-mode-host-x.gz".to_string(), host),
        ]);
        let (result, _) = install_from(&served, &sums, &dir, &["ragon-x.gz", "codex-code-mode-host-x.gz"]);
        assert!(result.is_err());
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_asset_without_a_listed_checksum_is_refused() {
        let dir = install_scratch("no-checksum");
        let ragon = gz(b"ragon");
        let host = gz(b"host");
        let sums = sums_of(&[("ragon-x.gz", &ragon)]);
        let served = HashMap::from([
            ("ragon-x.gz".to_string(), ragon),
            ("codex-code-mode-host-x.gz".to_string(), host),
        ]);
        let (result, _) = install_from(&served, &sums, &dir, &["ragon-x.gz", "codex-code-mode-host-x.gz"]);
        let error = format!("{:#}", result.unwrap_err());
        assert!(error.contains("has no checksum for codex-code-mode-host-x.gz"), "{error}");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_release_missing_a_required_asset_downloads_nothing() {
        let dir = install_scratch("missing-asset");
        let (result, asked) =
            install_from(&HashMap::new(), &HashMap::new(), &dir, &["ragon-x.gz"]);
        let error = format!("{:#}", result.unwrap_err());
        assert!(error.contains("has no codex-code-mode-host-x.gz"), "{error}");
        assert_eq!(asked, 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn good_archives_are_installed_executable_with_no_staging_file_left() {
        use std::os::unix::fs::PermissionsExt;
        let dir = install_scratch("good");
        let ragon = gz(b"new ragon");
        let host = gz(b"new host");
        let sums = sums_of(&[("ragon-x.gz", &ragon), ("codex-code-mode-host-x.gz", &host)]);
        let served = HashMap::from([
            ("ragon-x.gz".to_string(), ragon),
            ("codex-code-mode-host-x.gz".to_string(), host),
        ]);
        let (result, asked) =
            install_from(&served, &sums, &dir, &["ragon-x.gz", "codex-code-mode-host-x.gz"]);
        result.unwrap();
        assert_eq!(asked, 2);
        assert_eq!(std::fs::read(dir.join("ragon")).unwrap(), b"new ragon");
        assert_eq!(std::fs::read(dir.join(CODE_MODE_HOST)).unwrap(), b"new host");
        let mode = std::fs::metadata(dir.join("ragon")).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o755);
        assert!(!dir.join(".ragon.update").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn every_release_brings_the_runner_and_only_linux_the_other_siblings() {
        let linux = cfg!(target_os = "linux");
        assert!(sibling_built_here(AUTOMATIONS_RUNNER_COMMAND));
        let dir = install_scratch("runner-beside");
        assert!(runner_missing_beside(&dir));
        // Its file on Windows has `.exe`, the name the scheduler starts.
        let runner = dir.join(ragon_automations_sched::host::RUNNER_NAME);
        std::fs::write(&runner, "runner").unwrap();
        #[cfg(unix)]
        std::fs::set_permissions(&runner, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        assert!(!runner_missing_beside(&dir));
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(sibling_built_here(AUTOMATIONS_CLI_COMMAND), linux);
        assert_eq!(sibling_built_here(MONITOR_COMMAND), linux);
    }

    #[cfg(unix)]
    #[test]
    fn the_automations_runner_is_updated_beside_ragon_without_a_path_link() {
        use std::os::unix::fs::PermissionsExt;
        let dir = install_scratch("automations-runner");
        let ragon = gz(b"new ragon");
        let host = gz(b"new host");
        let runner = gz(b"new runner");
        let sums = sums_of(&[
            ("ragon-x.gz", &ragon),
            ("codex-code-mode-host-x.gz", &host),
            ("ragon-automation-run-one-x.gz", &runner),
        ]);
        let served = HashMap::from([
            ("ragon-x.gz".to_string(), ragon),
            ("codex-code-mode-host-x.gz".to_string(), host),
            ("ragon-automation-run-one-x.gz".to_string(), runner),
        ]);
        let (result, asked) = install_from(
            &served,
            &sums,
            &dir,
            &["ragon-x.gz", "codex-code-mode-host-x.gz", "ragon-automation-run-one-x.gz"],
        );
        result.unwrap();
        assert_eq!(asked, 3);
        assert_eq!(std::fs::read(dir.join(AUTOMATIONS_RUNNER_COMMAND)).unwrap(), b"new runner");
        let mode =
            std::fs::metadata(dir.join(AUTOMATIONS_RUNNER_COMMAND)).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o755);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn omitting_the_runner_archive_listed_in_target_sums_fails_closed_without_partial_install() {
        let dir = install_scratch("missing-listed-runner");
        std::fs::write(dir.join("ragon"), b"old ragon").unwrap();
        let ragon = gz(b"new ragon");
        let host = gz(b"new host");
        let runner = gz(b"new runner");
        let sums = sums_of(&[
            ("ragon-x.gz", &ragon),
            ("codex-code-mode-host-x.gz", &host),
            ("ragon-automation-run-one-x.gz", &runner),
        ]);
        let served = HashMap::from([
            ("ragon-x.gz".to_string(), ragon),
            ("codex-code-mode-host-x.gz".to_string(), host),
        ]);
        let (result, asked) =
            install_from(&served, &sums, &dir, &["ragon-x.gz", "codex-code-mode-host-x.gz"]);
        let error = format!("{:#}", result.unwrap_err());
        assert!(error.contains("missing ragon-automation-run-one-x.gz"), "{error}");
        assert!(error.contains("nothing was installed"), "{error}");
        assert_eq!(asked, 0);
        assert_eq!(std::fs::read(dir.join("ragon")).unwrap(), b"old ragon");
        assert!(!dir.join(CODE_MODE_HOST).exists());
        assert!(!dir.join(AUTOMATIONS_RUNNER_COMMAND).exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn signed_manifest_runner_consistency_catches_omitted_or_mismatched_target_entry() {
        let ragon = gz(b"new ragon");
        let host = gz(b"new host");
        let runner = gz(b"new runner");
        let target_without_runner =
            sums_of(&[("ragon-x.gz", &ragon), ("codex-code-mode-host-x.gz", &host)]);
        let signed_with_runner = sums_of(&[
            ("ragon-x.gz", &ragon),
            ("codex-code-mode-host-x.gz", &host),
            ("ragon-automation-run-one-x.gz", &runner),
        ]);
        let missing = check_manifest_runner_consistency(
            &target_without_runner,
            &signed_with_runner,
            "ragon-x.sha256sums",
            "x",
        )
        .unwrap_err();
        assert!(format!("{missing:#}").contains("has no checksum for it"));

        let mut target_wrong_digest = signed_with_runner.clone();
        target_wrong_digest.insert("ragon-automation-run-one-x.gz".to_string(), "00".repeat(32));
        let mismatch = check_manifest_runner_consistency(
            &target_wrong_digest,
            &signed_with_runner,
            "ragon-x.sha256sums",
            "x",
        )
        .unwrap_err();
        assert!(format!("{mismatch:#}").contains("mismatched checksums"));

        // Older release manifests omit the runner and CLI in both files and stay valid.
        check_manifest_runner_consistency(
            &target_without_runner,
            &target_without_runner,
            "ragon-x.sha256sums",
            "x",
        )
        .unwrap();

        // Signed manifest listing `ragon-automations-x.gz` also requires a matching per-target entry.
        let cli_bin = gz(b"new cli");
        let signed_with_cli = sums_of(&[
            ("ragon-x.gz", &ragon),
            ("codex-code-mode-host-x.gz", &host),
            ("ragon-automations-x.gz", &cli_bin),
        ]);
        assert!(
            check_manifest_runner_consistency(
                &target_without_runner,
                &signed_with_cli,
                "ragon-x.sha256sums",
                "x",
            )
            .is_err()
        );

        // The monitor is held to the same rule: omitted or mismatched per-target entry fails.
        let mon = gz(b"new monitor");
        let signed_with_mon = sums_of(&[
            ("ragon-x.gz", &ragon),
            ("codex-code-mode-host-x.gz", &host),
            ("ragon-node-monitor-x.gz", &mon),
        ]);
        let omitted = check_manifest_runner_consistency(
            &target_without_runner,
            &signed_with_mon,
            "ragon-x.sha256sums",
            "x",
        )
        .unwrap_err();
        assert!(format!("{omitted:#}").contains("has no checksum for it"));
        let mut target_bad_mon = signed_with_mon.clone();
        target_bad_mon.insert("ragon-node-monitor-x.gz".to_string(), "00".repeat(32));
        let mismatched = check_manifest_runner_consistency(
            &target_bad_mon,
            &signed_with_mon,
            "ragon-x.sha256sums",
            "x",
        )
        .unwrap_err();
        assert!(format!("{mismatched:#}").contains("mismatched checksums"));
        check_manifest_runner_consistency(
            &signed_with_mon,
            &signed_with_mon,
            "ragon-x.sha256sums",
            "x",
        )
        .unwrap();
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn reconciling_automations_cli_installs_missing_sibling_and_enforces_listed_checksums() {
        let dir = install_scratch("reconcile-automations-cli");
        write_fake_launcher(&dir, "ragon", "0.9.11");
        assert!(automations_cli_missing_beside(&dir));

        let key = SigningKey::from_bytes(&[11; 32]);
        let trusted = [key.verifying_key().to_bytes()];
        let ragon = gz(b"#!/bin/sh\necho \"ragon 0.9.11\"\n");
        let host = gz(b"already latest host");
        let cli_bin = gz(b"verified sibling cli");
        let per_target = format!(
            "{}  ragon-x.gz\n{}  codex-code-mode-host-x.gz\n{}  ragon-automations-x.gz\n",
            hex_sha256(&ragon),
            hex_sha256(&host),
            hex_sha256(&cli_bin),
        )
        .into_bytes();
        let all_sums = format!(
            "{}  ragon-x.sha256sums\n{}  ragon-x.gz\n{}  codex-code-mode-host-x.gz\n{}  ragon-automations-x.gz\n",
            hex_sha256(&per_target),
            hex_sha256(&ragon),
            hex_sha256(&host),
            hex_sha256(&cli_bin),
        )
        .into_bytes();
        let signature = sign(&all_sums, &key, release_signature::RELEASE_NAMESPACE);

        // Omitting the listed CLI archive fails closed without partial install.
        let missing_served = HashMap::from([
            ("ragon-x.sha256sums".to_string(), per_target.clone()),
            (release_signature::SUMS_ASSET.to_string(), all_sums.clone()),
            (
                release_signature::SIGNATURE_ASSET.to_string(),
                signature.clone().into_bytes(),
            ),
        ]);
        let missing_assets: HashMap<&str, &str> = missing_served
            .keys()
            .map(|name| (name.as_str(), "unused"))
            .collect();
        let missing_dl = |name: String| {
            let found = missing_served.get(&name).cloned();
            async move { found.ok_or_else(|| anyhow::anyhow!("no such asset {name}")) }
        };
        let err = futures::executor::block_on(reconcile_sibling_from_release(
            AUTOMATIONS_CLI_COMMAND,
            &dir,
            "ragon",
            &missing_assets,
            &missing_dl,
            "v0.9.11",
            "x",
            &trusted,
        ))
        .unwrap_err();
        assert!(format!("{err:#}").contains("missing ragon-automations-x.gz"));
        assert!(automations_cli_missing_beside(&dir));

        // Serving the verified archive reconciles `ragon-automations` beside `ragon`.
        let mut full_served = missing_served;
        full_served.insert("ragon-x.gz".to_string(), ragon);
        full_served.insert("codex-code-mode-host-x.gz".to_string(), host);
        full_served.insert("ragon-automations-x.gz".to_string(), cli_bin);
        let full_assets: HashMap<&str, &str> = full_served
            .keys()
            .map(|name| (name.as_str(), "unused"))
            .collect();
        let full_dl = |name: String| {
            let found = full_served.get(&name).cloned();
            async move { found.ok_or_else(|| anyhow::anyhow!("no such asset {name}")) }
        };
        let ok = futures::executor::block_on(reconcile_sibling_from_release(
            AUTOMATIONS_CLI_COMMAND,
            &dir,
            "ragon",
            &full_assets,
            &full_dl,
            "v0.9.11",
            "x",
            &trusted,
        ))
        .unwrap();
        assert!(ok);
        assert!(!automations_cli_missing_beside(&dir));
        assert_eq!(
            std::fs::read(dir.join(AUTOMATIONS_CLI_COMMAND)).unwrap(),
            b"verified sibling cli"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    fn write_fake_launcher(dir: &Path, name: &str, version: &str) {
        use std::os::unix::fs::PermissionsExt;
        let path = dir.join(name);
        std::fs::write(&path, format!("#!/bin/sh\necho \"ragon {version}\"\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    #[cfg(unix)]
    fn has_leftover_staging(dir: &Path) -> bool {
        std::fs::read_dir(dir)
            .unwrap()
            .flatten()
            .any(|entry| entry.file_name().to_string_lossy().contains(".update."))
    }

    /// Tracker #2704: `ragon --version` of a damaged install can stand still, and the update asks while it holds
    /// the lock. It waits a while, says so, and leaves nothing of the program running.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_launcher_that_never_says_its_version_does_not_hold_up_the_update() {
        use std::os::unix::fs::PermissionsExt;
        let dir = install_scratch("mute-launcher");
        let path = dir.join("ragon");
        // The child holds the pipes open as well. Both end on their own, so that a test that fails ends too.
        let started = dir.join("child");
        let script = format!("#!/bin/sh\nsleep 60 &\necho $! > '{}'\nwait\necho 'ragon 0.9.11'\n", started.display());
        std::fs::write(&path, script).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        let before = std::time::Instant::now();
        let answer = installed_launcher_version(&dir, "ragon");
        assert!(before.elapsed() < std::time::Duration::from_secs(40), "it waited {:?}", before.elapsed());
        let error = format!("{:#}", answer.expect_err("it never answered"));
        assert!(error.contains("ragon --version") && error.contains("did not answer"), "{error}");
        let child = std::fs::read_to_string(&started).unwrap();
        // Gone, or dead and not collected yet by whoever inherited it.
        let gone = || {
            std::fs::read_to_string(format!("/proc/{}/stat", child.trim()))
                .map_or(true, |stat| stat.rsplit(')').next().is_some_and(|rest| rest.trim_start().starts_with('Z')))
        };
        let end = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !gone() && std::time::Instant::now() < end {
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        assert!(gone(), "what it started still runs");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// #4942: an answer is whole, or it is an error: the start of a longer one can say what the whole does not.
    #[cfg(target_os = "linux")]
    #[test]
    fn an_answer_over_the_limit_is_an_error_and_not_its_start() {
        use std::os::unix::fs::PermissionsExt;
        let dir = install_scratch("long-answer");
        let path = dir.join("ragon");
        let [out, err] = ["out", "err"].map(|name| dir.join(name));
        std::fs::write(&path, format!("#!/bin/sh\ncat '{}'\ncat '{}' >&2\n", out.display(), err.display())).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        let ask = |stdout: &str, stderr: &str| {
            std::fs::write(&out, stdout).unwrap();
            std::fs::write(&err, stderr).unwrap();
            installed_launcher_version(&dir, "ragon")
        };
        let limit = ANSWER_BYTES as usize;
        // Not a padded `format!`: its width ends one below this limit.
        let version = "ragon 0.9.11";
        let whole = format!("{version}{}", " ".repeat(limit - version.len()));
        assert_eq!(whole.len(), limit);
        assert_eq!(ask(&whole, &whole).expect("both answers are as long as they may be"), "0.9.11");
        // One byte more, and it is no version any more.
        let longer = format!("{whole}x");
        for (stdout, stderr) in [(&longer, &whole), (&whole, &longer)] {
            let error = format!("{:#}", ask(stdout, stderr).expect_err("the start of an answer was taken for all of it"));
            assert!(error.contains("ragon --version") && error.contains("longer than 65536 bytes"), "{error}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn same_version_install_with_every_sibling_but_the_monitor_is_not_current() {
        let dir = install_scratch("same-version-monitor");
        write_fake_launcher(&dir, "ragon", "0.9.11");
        write_fake_launcher(&dir, AUTOMATIONS_RUNNER_COMMAND, "0.9.11");
        write_fake_launcher(&dir, AUTOMATIONS_CLI_COMMAND, "0.9.11");
        assert!(!runner_missing_beside(&dir) && !automations_cli_missing_beside(&dir));
        assert!(monitor_missing_beside(&dir));
        assert!(!should_short_circuit_before_manifest(
            &decide(Some("0.9.11"), "0.9.11"),
            any_binary_sibling_missing_beside(&dir),
            false,
            false,
        ));
        write_fake_launcher(&dir, MONITOR_COMMAND, "0.9.11");
        assert!(!monitor_missing_beside(&dir));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Tracker #1905: a delegate that the signed lists name and the release lacks, or that they name differently,
    /// ends the update before anything is written.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_delegate_that_the_lists_and_the_release_do_not_agree_on_ends_the_update() {
        let dir = install_scratch("missing-listed-delegate");
        std::fs::write(dir.join("ragon"), b"old ragon").unwrap();
        let (ragon, host) = (gz(b"new ragon"), gz(b"new host"));
        let sums = sums_of(&[
            ("ragon-x.gz", &ragon),
            ("codex-code-mode-host-x.gz", &host),
            ("ragon-delegate-x.gz", &gz(b"new delegate")),
        ]);
        let served = HashMap::from([("ragon-x.gz".to_string(), ragon), ("codex-code-mode-host-x.gz".to_string(), host)]);
        let (result, asked) = install_from(&served, &sums, &dir, &["ragon-x.gz", "codex-code-mode-host-x.gz"]);
        let error = format!("{:#}", result.expect_err("the listed delegate is not in the release"));
        assert!(error.contains("missing ragon-delegate-x.gz") && error.contains("nothing was installed"), "{error}");
        assert_eq!(asked, 0);
        assert_eq!(std::fs::read(dir.join("ragon")).unwrap(), b"old ragon");

        let list = |sum: &str| HashMap::from([("ragon-delegate-x.gz".to_string(), sum.to_string())]);
        for of_target in [HashMap::new(), list("bb")] {
            let error = check_manifest_runner_consistency(&of_target, &list("aa"), "ragon-x.sha256sums", "x")
                .expect_err("the two lists differ")
                .to_string();
            assert!(error.contains("ragon-delegate-x.gz") && error.contains("nothing was installed"), "{error}");
        }
        check_manifest_runner_consistency(&list("aa"), &list("aa"), "ragon-x.sha256sums", "x").unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn omitting_the_monitor_archive_listed_in_target_sums_fails_closed_without_partial_install() {
        let dir = install_scratch("missing-listed-monitor");
        std::fs::write(dir.join("ragon"), b"old ragon").unwrap();
        let ragon = gz(b"new ragon");
        let host = gz(b"new host");
        let monitor = gz(b"new monitor");
        let sums = sums_of(&[
            ("ragon-x.gz", &ragon),
            ("codex-code-mode-host-x.gz", &host),
            ("ragon-node-monitor-x.gz", &monitor),
        ]);
        let served = HashMap::from([
            ("ragon-x.gz".to_string(), ragon),
            ("codex-code-mode-host-x.gz".to_string(), host),
        ]);
        let (result, asked) =
            install_from(&served, &sums, &dir, &["ragon-x.gz", "codex-code-mode-host-x.gz"]);
        let error = format!("{:#}", result.unwrap_err());
        assert!(error.contains("missing ragon-node-monitor-x.gz"), "{error}");
        assert!(error.contains("nothing was installed"), "{error}");
        assert_eq!(asked, 0);
        assert_eq!(std::fs::read(dir.join("ragon")).unwrap(), b"old ragon");
        assert!(!dir.join(CODE_MODE_HOST).exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn same_version_install_without_runner_does_not_short_circuit_and_reconciles_from_signed_release()
    {
        let dir = install_scratch("same-version-reconcile");
        write_fake_launcher(&dir, "ragon", "0.9.11");
        assert!(runner_missing_beside(&dir));
        assert!(!should_short_circuit_before_manifest(
            &decide(Some("0.9.11"), "0.9.11"),
            runner_missing_beside(&dir),
            false,
            false,
        ));
        assert!(should_short_circuit_before_manifest(
            &decide(Some("0.9.12"), "0.9.11"),
            runner_missing_beside(&dir),
            false,
            false,
        ));

        let key = SigningKey::from_bytes(&[7; 32]);
        let trusted = [key.verifying_key().to_bytes()];
        let ragon = gz(b"#!/bin/sh\necho \"ragon 0.9.11\"\n");
        let host = gz(b"already latest host");
        let runner = gz(b"verified sibling runner");
        let per_target = format!(
            "{}  ragon-x.gz\n{}  codex-code-mode-host-x.gz\n{}  ragon-automation-run-one-x.gz\n",
            hex_sha256(&ragon),
            hex_sha256(&host),
            hex_sha256(&runner),
        )
        .into_bytes();
        let all_sums = format!(
            "{}  ragon-x.sha256sums\n{}  ragon-x.gz\n{}  codex-code-mode-host-x.gz\n{}  ragon-automation-run-one-x.gz\n",
            hex_sha256(&per_target),
            hex_sha256(&ragon),
            hex_sha256(&host),
            hex_sha256(&runner),
        )
        .into_bytes();
        let signature = sign(&all_sums, &key, release_signature::RELEASE_NAMESPACE);

        let served = HashMap::from([
            ("ragon-x.sha256sums".to_string(), per_target),
            (release_signature::SUMS_ASSET.to_string(), all_sums),
            (release_signature::SIGNATURE_ASSET.to_string(), signature.into_bytes()),
            ("ragon-x.gz".to_string(), ragon),
            ("codex-code-mode-host-x.gz".to_string(), host),
            ("ragon-automation-run-one-x.gz".to_string(), runner),
        ]);
        let assets: HashMap<&str, &str> =
            served.keys().map(|name| (name.as_str(), "unused")).collect();
        let download = |name: String| {
            let found = served.get(&name).cloned();
            async move { found.ok_or_else(|| anyhow::anyhow!("no such asset {name}")) }
        };

        let installed = futures::executor::block_on(reconcile_runner_from_release(
            &dir,
            "ragon",
            &assets,
            &download,
            "v0.9.11",
            "x",
            &trusted,
        ))
        .unwrap();
        assert!(installed);
        assert!(!runner_missing_beside(&dir));
        assert!(!has_leftover_staging(&dir));
        assert_eq!(
            std::fs::read(dir.join(AUTOMATIONS_RUNNER_COMMAND)).unwrap(),
            b"verified sibling runner"
        );
        // Once the sibling runner is present, same-version update short-circuits before manifest fetch.
        assert!(should_short_circuit_before_manifest(
            &decide(Some("0.9.11"), "0.9.11"),
            runner_missing_beside(&dir),
            false,
            false,
        ));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn reconciling_runner_fails_closed_when_signed_release_omits_listed_runner_archive() {
        let dir = install_scratch("reconcile-missing-archive");
        write_fake_launcher(&dir, "ragon", "0.9.11");
        let key = SigningKey::from_bytes(&[9; 32]);
        let trusted = [key.verifying_key().to_bytes()];
        let ragon = gz(b"#!/bin/sh\necho \"ragon 0.9.11\"\n");
        let host = gz(b"already latest host");
        let runner = gz(b"verified sibling runner");
        let per_target = format!(
            "{}  ragon-x.gz\n{}  codex-code-mode-host-x.gz\n{}  ragon-automation-run-one-x.gz\n",
            hex_sha256(&ragon),
            hex_sha256(&host),
            hex_sha256(&runner),
        )
        .into_bytes();
        let all_sums = format!(
            "{}  ragon-x.sha256sums\n{}  ragon-automation-run-one-x.gz\n",
            hex_sha256(&per_target),
            hex_sha256(&runner),
        )
        .into_bytes();
        let signature = sign(&all_sums, &key, release_signature::RELEASE_NAMESPACE);
        let served = HashMap::from([
            ("ragon-x.sha256sums".to_string(), per_target),
            (release_signature::SUMS_ASSET.to_string(), all_sums),
            (release_signature::SIGNATURE_ASSET.to_string(), signature.into_bytes()),
        ]);
        let assets: HashMap<&str, &str> =
            served.keys().map(|name| (name.as_str(), "unused")).collect();
        let download = |name: String| {
            let found = served.get(&name).cloned();
            async move { found.ok_or_else(|| anyhow::anyhow!("no such asset {name}")) }
        };
        let error = futures::executor::block_on(reconcile_runner_from_release(
            &dir,
            "ragon",
            &assets,
            &download,
            "v0.9.11",
            "x",
            &trusted,
        ))
        .unwrap_err();
        assert!(format!("{error:#}").contains("missing ragon-automation-run-one-x.gz"));
        assert!(!dir.join(AUTOMATIONS_RUNNER_COMMAND).exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `ragon uninstall` goes by the client's install record, so an update adds its programs to it.
    #[test]
    async fn an_update_notes_its_programs_in_the_install_record() {
        use crate::install_record::{self, Made, Record};
        let root = install_scratch("install-record");
        let bin = root.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let new = || vec![("ragon".to_string(), b"new".to_vec())];
        let record = root.join(install_record::NAME);
        install_binaries(&bin, new()).unwrap();
        assert!(!record.exists(), "nothing shows that this folder is install.sh's");
        std::fs::write(&record, format!("{}\nfile\told\tbin/ragon\n", install_record::HEADER)).unwrap();
        install_binaries(&bin, new()).unwrap();
        let made = Record::parse(&std::fs::read_to_string(&record).unwrap()).unwrap().made(Path::new(""));
        let sum = install_record::sha256(&bin.join("ragon")).unwrap();
        assert_eq!(made[Path::new("bin/ragon")], Made::File(vec!["old".into(), sum]));
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Review 3 of #269, point 5: in a shared folder a file of that name can be another package's.
    #[test]
    async fn an_update_leaves_a_record_of_another_package_alone() {
        for name in ["install-record", crate::install_record::NAME] {
            let root = install_scratch("foreign-record");
            let bin = root.join("dreamference/ragon/bin");
            std::fs::create_dir_all(&bin).unwrap();
            std::fs::write(bin.with_file_name("VERSION"), "v0.9.11\n").unwrap();
            std::fs::write(bin.with_file_name(name), "another package's\n").unwrap();
            install_binaries(&bin, vec![("ragon".to_string(), b"new".to_vec())]).unwrap();
            assert_eq!(std::fs::read(bin.join("ragon")).unwrap(), b"new");
            assert_eq!(std::fs::read_to_string(bin.with_file_name(name)).unwrap(), "another package's\n", "{name}");
            let _ = std::fs::remove_dir_all(&root);
        }
    }

    /// #2558: a folder with no install record that is not install.sh's place has a `VERSION` of another
    /// package's: an update leaves it as it is.
    #[test]
    async fn an_update_leaves_the_version_of_another_package_alone() {
        let root = install_scratch("foreign-version");
        let bin = root.join("opt/pkg/bin");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::write(bin.with_file_name("VERSION"), "2.3.4\n").unwrap();
        record_version(&bin, "0.9.12");
        assert_eq!(std::fs::read_to_string(bin.with_file_name("VERSION")).unwrap(), "2.3.4\n");
        assert!(!bin.with_file_name(crate::install_record::NAME).exists(), "no record is begun beside it");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Tracker #2919: at install.sh's own place `VERSION` is Ragon's, also beside a file at the record's name that
    /// is a link or another package's. That file is neither used nor changed.
    #[cfg(unix)]
    #[test]
    async fn an_update_names_the_version_at_its_own_place_beside_a_record_that_is_not_its_own() {
        use crate::install_record;
        for link in [false, true] {
            for (text, now) in [("v0.9.11\n", "v0.9.12\n"), ("another package 4.2\n", "another package 4.2\n")] {
                let root = install_scratch("own-place");
                let bin = root.join("dreamference/ragon/bin");
                std::fs::create_dir_all(&bin).unwrap();
                let (version, record) = (bin.with_file_name("VERSION"), bin.with_file_name(install_record::NAME));
                std::fs::write(&version, text).unwrap();
                let elsewhere = root.join("elsewhere");
                let theirs = format!("{}\nfile\taa\tbin/ragon\n", install_record::HEADER);
                std::fs::write(&elsewhere, &theirs).unwrap();
                if link {
                    std::os::unix::fs::symlink(&elsewhere, &record).unwrap();
                } else {
                    std::fs::write(&record, "another package's\n").unwrap();
                }
                record_version(&bin, "0.9.12");
                assert_eq!(std::fs::read_to_string(&version).unwrap(), now, "link: {link}");
                assert_eq!(std::fs::symlink_metadata(&record).unwrap().is_symlink(), link);
                assert_eq!(std::fs::read_to_string(&elsewhere).unwrap(), theirs);
                if !link {
                    assert_eq!(std::fs::read_to_string(&record).unwrap(), "another package's\n");
                }
                let _ = std::fs::remove_dir_all(&root);
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_legacy_custom_install_warns_when_its_version_stays_stale() {
        const CHILD_BIN: &str = "RAGON_TEST_LEGACY_CUSTOM_INSTALL_BIN";
        if let Some(bin) = std::env::var_os(CHILD_BIN) {
            tokio::runtime::Builder::new_current_thread()
                .build()
                .unwrap()
                .block_on(mend_version(Path::new(&bin), "ragon", "0.9.12"));
            return;
        }

        let root = tempfile::tempdir().unwrap();
        let bin = root.path().join("custom-install/bin");
        let version = bin.with_file_name("VERSION");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::write(&version, "v0.9.10\n").unwrap();
        write_fake_launcher(&bin, "ragon", "0.9.12");

        // Use a child to capture the real update notice without changing global test state.
        let module = module_path!().split_once("::").unwrap().1;
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "--nocapture", "--include-ignored"])
            .arg(format!("{module}::a_legacy_custom_install_warns_when_its_version_stays_stale"))
            .env(CHILD_BIN, &bin)
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(output.status.success() && stdout.contains("1 passed"), "{output:?}");
        assert_eq!(std::fs::read_to_string(&version).unwrap(), "v0.9.10\n");
        assert!(!bin.with_file_name(crate::install_record::NAME).exists());
        assert!(
            stdout.lines().any(|line| line.contains(&format!(
                "{} still names the previous release: ownership could not be verified",
                version.display()
            ))),
            "expected a notice that VERSION was left unchanged: {stdout}"
        );
    }

    /// #2726: a link at the record's name is no record of this folder, so another package's `VERSION` stays.
    #[cfg(unix)]
    #[test]
    async fn an_update_does_not_read_the_install_record_through_a_link() {
        use crate::install_record;
        let root = install_scratch("linked-record");
        let bin = root.join("opt/pkg/bin");
        std::fs::create_dir_all(&bin).unwrap();
        let version = bin.with_file_name("VERSION");
        std::fs::write(&version, "2.3.4\n").unwrap();
        let elsewhere = root.join("client-record");
        let sum = install_record::sha256(&version).unwrap();
        std::fs::write(&elsewhere, format!("{}\nfile\t{sum}\tVERSION\n", install_record::HEADER)).unwrap();
        std::os::unix::fs::symlink(&elsewhere, bin.with_file_name(install_record::NAME)).unwrap();
        record_version(&bin, "0.9.12");
        assert_eq!(std::fs::read_to_string(&version).unwrap(), "2.3.4\n");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A client of before the record gets one from its first update. It names the programs of the update,
    /// and those they replace, so that an update that was cut short leaves nothing unnamed.
    #[cfg(unix)]
    #[test]
    async fn the_first_update_of_an_older_client_begins_its_install_record() {
        use crate::install_record::{self, Made, Record};
        use std::os::unix::fs::PermissionsExt;
        let root = install_scratch("first-record");
        let dir = root.join("dreamference/ragon");
        let bin = dir.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        for (file, text) in [("bin/ragon", "old"), ("bin/ragon-search", "old search"), ("VERSION", "v0.9.11\n")] {
            std::fs::write(dir.join(file), text).unwrap();
        }
        let old = install_record::sha256(&bin.join("ragon")).unwrap();
        // Review 4 of #269: the folder may be shared, and this file somebody else's.
        let beside = dir.join("ragon-install-record.new");
        std::fs::write(&beside, "a person's").unwrap();
        install_binaries(&bin, vec![("ragon".to_string(), b"new".to_vec()), ("ragon-code".to_string(), b"code".to_vec())]).unwrap();
        let record = dir.join(install_record::NAME);
        let begun = Record::parse(&std::fs::read_to_string(&record).expect("the update began a record")).unwrap();
        assert!(begun.value_of("older").is_some());
        assert_eq!(std::fs::read_to_string(&beside).unwrap(), "a person's");
        assert_eq!(std::fs::metadata(&record).unwrap().permissions().mode() & 0o777, 0o644);
        let sum = |file: &str| install_record::sha256(&bin.join(file)).unwrap();
        assert_eq!(begun.made(Path::new("")), std::collections::BTreeMap::from([
            ("bin/ragon".into(), Made::File(vec![old, sum("ragon")])),
            ("bin/ragon-code".into(), Made::File(vec![sum("ragon-code")])),
        ]));
        install_binaries(&bin, vec![("ragon".to_string(), b"newer".to_vec())]).unwrap();
        assert_eq!(std::fs::read_to_string(&record).unwrap().lines().filter(|line| line.starts_with("older\t")).count(), 1);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(target_os = "linux")]
    #[test]
    async fn destination_lock_failure_aborts_update_and_runner_repair_without_touching_binaries() {
        let dir = install_scratch("lock-failure");
        write_fake_launcher(&dir, "ragon", "0.9.11");
        let original_launcher = std::fs::read(dir.join("ragon")).unwrap();

        // Make `.install.lock` a directory while `dir` itself stays writable, matching the exact
        // failure mode where lock open fails even though binary writes in `dir` would succeed.
        std::fs::create_dir(dir.join(DESTINATION_LOCK_FILE)).unwrap();

        let update_err = install_binaries(
            &dir,
            vec![("ragon".to_string(), b"unserialized overwrite".to_vec())],
        )
        .unwrap_err();
        assert!(
            format!("{update_err:#}").contains("could not open destination lock"),
            "{update_err:#}"
        );
        assert_eq!(std::fs::read(dir.join("ragon")).unwrap(), original_launcher);
        assert!(!has_leftover_staging(&dir));

        let downloads = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let downloads_check = downloads.clone();
        let status = reconcile_missing_runner_with(
            &dir,
            "ragon",
            Some("0.9.11"),
            || false,
            move |_, _, _| {
                let downloads_check = downloads_check.clone();
                async move {
                    downloads_check.fetch_add(1, Ordering::SeqCst);
                    Ok(true)
                }
            },
        )
        .await;
        match status {
            RunnerRepairStatus::Missing { ref reason } => {
                assert!(reason.contains("could not open destination lock"), "{reason}");
            }
            other => panic!("expected Missing on lock failure, got {other:?}"),
        }
        assert!(!status.can_admit_runs());
        assert_eq!(downloads.load(Ordering::SeqCst), 0, "must not fetch without lock");
        assert!(!dir.join(AUTOMATIONS_RUNNER_COMMAND).exists());

        // Aborted blocking lock task propagates as an error rather than an unlocked fallback.
        let aborted = tokio::spawn(async {
            std::future::pending::<anyhow::Result<()>>().await
        });
        aborted.abort();
        let join_err = await_blocking_task("destination lock worker failed", aborted)
            .await
            .unwrap_err();
        assert!(format!("{join_err:#}").contains("destination lock worker failed"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn concurrent_update_and_startup_repair_stage_uniquely_serialize_and_recheck_launcher_version()
    {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
        let dir = install_scratch("concurrent-update-repair");
        write_fake_launcher(&dir, "ragon", "0.9.11");

        // Unique per-attempt staging creates distinct private paths in the destination directory.
        let stage_a = create_unique_staging_file(&dir, AUTOMATIONS_RUNNER_COMMAND, b"a").unwrap();
        let stage_b = create_unique_staging_file(&dir, AUTOMATIONS_RUNNER_COMMAND, b"b").unwrap();
        assert_ne!(stage_a, stage_b);
        std::fs::remove_file(&stage_a).unwrap();
        std::fs::remove_file(&stage_b).unwrap();

        // Start a 0.9.11 startup repair that pauses mid-download while an explicit update upgrades
        // the shared destination to 0.9.12 (both with a 0.9.12 runner and without one).
        let key = SigningKey::from_bytes(&[11; 32]);
        let trusted = [key.verifying_key().to_bytes()];
        let ragon_0911 = gz(b"#!/bin/sh\necho \"ragon 0.9.11\"\n");
        let host_0911 = gz(b"host-0.9.11");
        let runner_0911 = gz(b"stale-runner-0.9.11");
        let per_target = format!(
            "{}  ragon-x.gz\n{}  codex-code-mode-host-x.gz\n{}  ragon-automation-run-one-x.gz\n",
            hex_sha256(&ragon_0911),
            hex_sha256(&host_0911),
            hex_sha256(&runner_0911),
        )
        .into_bytes();
        let all_sums = format!(
            "{}  ragon-x.sha256sums\n{}  ragon-x.gz\n{}  codex-code-mode-host-x.gz\n{}  ragon-automation-run-one-x.gz\n",
            hex_sha256(&per_target),
            hex_sha256(&ragon_0911),
            hex_sha256(&host_0911),
            hex_sha256(&runner_0911),
        )
        .into_bytes();
        let signature = sign(&all_sums, &key, release_signature::RELEASE_NAMESPACE);
        let served = std::sync::Arc::new(HashMap::from([
            ("ragon-x.sha256sums".to_string(), per_target),
            (release_signature::SUMS_ASSET.to_string(), all_sums),
            (release_signature::SIGNATURE_ASSET.to_string(), signature.into_bytes()),
            ("ragon-x.gz".to_string(), ragon_0911),
            ("codex-code-mode-host-x.gz".to_string(), host_0911),
            ("ragon-automation-run-one-x.gz".to_string(), runner_0911),
        ]));

        let in_download = std::sync::Arc::new(tokio::sync::Notify::new());
        let resume_download = std::sync::Arc::new(tokio::sync::Notify::new());
        let in_download_hook = in_download.clone();
        let resume_download_hook = resume_download.clone();
        let served_hook = served.clone();
        let repair_dir = dir.clone();

        let repair_task = tokio::spawn(async move {
            let assets: HashMap<&str, &str> =
                served_hook.keys().map(|name| (name.as_str(), "unused")).collect();
            let download = |name: String| {
                let found = served_hook.get(&name).cloned();
                let in_dl = in_download_hook.clone();
                let resume_dl = resume_download_hook.clone();
                async move {
                    if name == "ragon-automation-run-one-x.gz" {
                        in_dl.notify_one();
                        resume_dl.notified().await;
                    }
                    found.ok_or_else(|| anyhow::anyhow!("no such asset {name}"))
                }
            };
            reconcile_runner_from_release(
                &repair_dir,
                "ragon",
                &assets,
                &download,
                "v0.9.11",
                "x",
                &trusted,
            )
            .await
        });

        in_download.notified().await;

        // Explicit update upgrades the shared destination to 0.9.12 under the destination lock.
        install_binaries_async(
            &dir,
            "ragon",
            "0.9.12",
            Some("0.9.11"),
            vec![
                ("ragon".to_string(), b"#!/bin/sh\necho \"ragon 0.9.12\"\n".to_vec()),
                (CODE_MODE_HOST.to_string(), b"host-0.9.12".to_vec()),
                (AUTOMATIONS_RUNNER_COMMAND.to_string(), b"runner-0.9.12".to_vec()),
            ],
            true,
            None,
            false,
            None,
        )
        .await
        .unwrap();

        // Hold the destination lock briefly while waking the paused 0.9.11 repair so both paths
        // contend directly on `.install.lock`.
        let held_lock = acquire_destination_lock(&dir).unwrap();
        resume_download.notify_one();
        tokio::time::sleep(Duration::from_millis(40)).await;
        assert!(!repair_task.is_finished(), "repair must wait for destination lock");
        drop(held_lock);

        let mismatch_err = repair_task.await.unwrap().unwrap_err();
        let message = format!("{mismatch_err:#}");
        assert!(
            message.contains("reports version 0.9.12") && message.contains("v0.9.11"),
            "{message}"
        );
        assert_eq!(
            std::fs::read(dir.join(AUTOMATIONS_RUNNER_COMMAND)).unwrap(),
            b"runner-0.9.12",
            "stale 0.9.11 repair must not overwrite 0.9.12 sibling runner"
        );
        assert!(!has_leftover_staging(&dir));
        let _ = std::fs::remove_dir_all(&dir);
        });
    }

    #[cfg(target_os = "linux")]
    #[test]
    async fn explicit_update_preserves_changed_destination_without_a_valid_version() {
        let dir = install_scratch("inconclusive-update");
        write_fake_launcher(&dir, "ragon", "0.9.11");
        let launcher = dir.join("ragon");
        let runner = dir.join(AUTOMATIONS_RUNNER_COMMAND);
        let invalid_launchers: &[(&[u8], u32)] = &[
            (b"new launcher without execute permission", 0o644),
            (b"#!/bin/sh\nexit 1\n", 0o755),
            (b"#!/bin/sh\necho 'ragon unknown'\n", 0o755),
            (b"#!/bin/sh\necho 'error: expected 0.9.11'\n", 0o755),
        ];
        use std::os::unix::fs::PermissionsExt;
        for (replacement, mode) in invalid_launchers {
            // Simulate another updater replacing the launcher and sibling during the download.
            let lock = acquire_destination_lock(&dir).unwrap();
            replace(&dir, "ragon", replacement).unwrap();
            std::fs::set_permissions(&launcher, std::fs::Permissions::from_mode(*mode)).unwrap();
            replace(&dir, AUTOMATIONS_RUNNER_COMMAND, b"new runner").unwrap();
            drop(lock);

            for running_release in [Some("0.9.11"), None] {
                let error = install_binaries_async(
                    &dir,
                    "ragon",
                    "0.9.12",
                    running_release,
                    vec![
                        ("ragon".into(), b"stale launcher".to_vec()),
                        (AUTOMATIONS_RUNNER_COMMAND.into(), b"stale runner".to_vec()),
                    ],
                    true,
                    None,
                    false,
                    None,
                )
                .await
                .unwrap_err();
                assert!(error.to_string().contains("could not validate"), "{error:#}");
                assert_eq!(std::fs::read(&launcher).unwrap(), *replacement);
                assert_eq!(std::fs::read(&runner).unwrap(), b"new runner");
                assert!(!has_leftover_staging(&dir));
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(target_os = "linux")]
    #[test]
    async fn explicit_update_can_replace_the_verified_source_build() {
        let dir = install_scratch("source-update");
        let launcher = dir.join("ragon");
        std::os::unix::fs::symlink("/proc/self/exe", &launcher).unwrap();
        assert!(is_running_executable(&launcher));

        // Publication replaces the destination symlink, leaving the running test image intact.
        install_binaries_async(
            &dir,
            "ragon",
            "0.9.12",
            None,
            vec![
                ("ragon".into(), b"release launcher".to_vec()),
                (AUTOMATIONS_RUNNER_COMMAND.into(), b"release runner".to_vec()),
            ],
            true,
            None,
            false,
            None,
        )
        .await
        .unwrap();
        assert_eq!(std::fs::read(&launcher).unwrap(), b"release launcher");
        assert!(!is_running_executable(&launcher));
        assert_eq!(
            std::fs::read(dir.join(AUTOMATIONS_RUNNER_COMMAND)).unwrap(),
            b"release runner"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    async fn reconcile_missing_runner_reports_explicit_status_across_all_gate_states() {
        let dir = install_scratch("repair-statuses");
        write_fake_launcher(&dir, "ragon", "0.9.11");

        // A regular file without execute permission still requires repair and prevents the
        // same-version update shortcut.
        let runner = dir.join(AUTOMATIONS_RUNNER_COMMAND);
        std::fs::write(&runner, b"not executable").unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&runner, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert!(runner_missing_beside(&dir));
        assert!(!should_short_circuit_before_manifest(
            &Decision::UpToDate,
            runner_missing_beside(&dir),
            false,
            false,
        ));

        // Unstamped build with an unusable runner -> Missing without network.
        let unstamped = reconcile_missing_runner_with(
            &dir,
            "ragon",
            None,
            || false,
            |_, _, _| async { panic!("must not fetch when unstamped") },
        )
        .await;
        assert!(!unstamped.can_admit_runs());
        assert!(crate::require_runner_ready_for_client_scheduler(&unstamped).is_err());

        // Airgapped On with missing runner -> Missing without network.
        let airgapped = reconcile_missing_runner_with(
            &dir,
            "ragon",
            Some("0.9.11"),
            || true,
            |_, _, _| async { panic!("must not fetch when airgapped") },
        )
        .await;
        assert!(!airgapped.can_admit_runs());

        // Transient network failure -> Missing.
        let failed = reconcile_missing_runner_with(
            &dir,
            "ragon",
            Some("0.9.11"),
            || false,
            |_, _, _| async { bail!("network unreachable") },
        )
        .await;
        assert!(!failed.can_admit_runs());

        // Successful installation -> Repaired, and subsequent check -> Ready even if airgapped/unstamped.
        let repaired = reconcile_missing_runner_with(
            &dir,
            "ragon",
            Some("0.9.11"),
            || false,
            |install_dir, _, _| {
                let install_dir = install_dir.to_path_buf();
                async move {
                    replace(&install_dir, AUTOMATIONS_RUNNER_COMMAND, b"#!/bin/sh\nexit 0\n")?;
                    Ok(true)
                }
            },
        )
        .await;
        assert_eq!(repaired, RunnerRepairStatus::Repaired);
        assert!(repaired.can_admit_runs());
        assert!(crate::require_runner_ready_for_client_scheduler(&repaired).is_ok());

        let ready = reconcile_missing_runner_with(
            &dir,
            "ragon",
            None,
            || true,
            |_, _, _| async { panic!("must not fetch when runner is already beside ragon") },
        )
        .await;
        assert_eq!(ready, RunnerRepairStatus::Ready);
        assert!(ready.can_admit_runs());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_release_without_sums_or_without_a_signature_is_refused() {
        assert!(require_signature(true, true).is_ok());
        let no_sums = format!("{:#}", require_signature(false, true).unwrap_err());
        assert!(no_sums.contains(release_signature::SUMS_ASSET), "{no_sums}");
        let no_signature = format!("{:#}", require_signature(true, false).unwrap_err());
        assert!(no_signature.contains(release_signature::SIGNATURE_ASSET), "{no_signature}");
        let neither = format!("{:#}", require_signature(false, false).unwrap_err());
        assert!(neither.contains(release_signature::SIGNATURE_ASSET), "{neither}");
    }

    #[test]
    fn a_signed_sums_file_that_does_not_list_the_target_sums_is_refused() {
        let key = SigningKey::from_bytes(&[3; 32]);
        let trusted = [key.verifying_key().to_bytes()];
        let (per_target, all, signature) = signed_release(&key);
        let error = check_signed_sums("ragon-y.sha256sums", &per_target, &all, &signature, None, &trusted)
            .unwrap_err();
        assert!(format!("{error:#}").contains("has no checksum for ragon-y.sha256sums"));
    }

    #[test]
    fn checksum_lines_are_read_leniently() {
        let sums = parse_sums("ABCD  *ragon-x.gz\nlonely\n\n  ef01 other.gz extra\n");
        assert_eq!(sums.get("ragon-x.gz").map(String::as_str), Some("abcd"));
        assert_eq!(sums.get("other.gz").map(String::as_str), Some("ef01"));
        assert_eq!(sums.len(), 2);
    }

    #[test]
    fn a_windows_node_in_the_copy_is_seen_without_its_exporter_or_sidecars() {
        let copy = tempfile::tempdir().unwrap();
        let node = copy.path().join("node");
        std::fs::create_dir_all(node.join("bin/sidecars")).unwrap();
        assert_eq!(copy_lacks(&node).unwrap(), (true, true));
        std::fs::write(node.join("bin").join(format!("{EXPORT_COMMAND}.exe")), "x").unwrap();
        assert_eq!(copy_lacks(&node).unwrap(), (false, true));
        std::fs::write(node.join("bin/sidecars/voice.json"), r#"{"schema":1,"id":"voice","program":"voice/ragon-voice.exe"}"#).unwrap();
        assert_eq!(copy_lacks(&node).unwrap(), (false, true), "described, but its program is not there");
        std::fs::create_dir_all(node.join("bin/voice")).unwrap();
        std::fs::write(node.join("bin/voice/ragon-voice.exe"), "x").unwrap();
        assert_eq!(copy_lacks(&node).unwrap(), (false, true), "no list says that these are all");
        std::fs::write(node.join(ragon_node_package::manifest::MANIFEST), r#"{"schema":1,"version":"0.9.11","target":"windows-x86_64","sidecars":[],"files":[]}"#).unwrap();
        assert_eq!(copy_lacks(&node).unwrap(), (false, false));
        std::fs::write(node.join("bin/sidecars/voice.json"), "{").unwrap();
        assert!(copy_lacks(&node).is_err(), "what cannot be read is not missing");
    }

    #[test]
    fn a_same_release_node_with_an_interrupted_swap_is_due_for_recovery() {
        let root = tempfile::tempdir().unwrap();
        let record = "tag=v0.9.11\nservice=ragon-node\nport=8000\nstate=node\n";
        let node = crate::node_update::parse_record(record, root.path()).unwrap();
        let current = node.current();
        std::fs::create_dir_all(current.join("bin/sidecars")).unwrap();
        std::fs::create_dir_all(current.join("bin/voice")).unwrap();
        std::fs::write(
            current.join("bin/sidecars/voice.json"),
            r#"{"schema":1,"id":"voice","program":"voice/ragon-voice.exe"}"#,
        )
        .unwrap();
        std::fs::write(current.join("bin/voice/ragon-voice.exe"), "voice").unwrap();
        std::fs::write(current.join("bin/ragon-telemetry-export.exe"), "exporter").unwrap();
        std::fs::write(
            current.join(ragon_node_package::manifest::MANIFEST),
            r#"{"schema":1,"version":"0.9.11","target":"windows-x86_64","sidecars":[],"files":[]}"#,
        )
        .unwrap();

        let assets = HashMap::new();
        assert!(!node_due(&node, "v0.9.11"));
        assert!(!node_still_due(&node, "v0.9.11", &assets, b"", false));
        std::fs::write(root.path().join(".node-swap"), format!("{}\nfalse\n", "a".repeat(32))).unwrap();

        assert_eq!(
            (node_due(&node, "v0.9.11"), node_still_due(&node, "v0.9.11", &assets, b"", false)),
            (true, true)
        );
        assert!(!node_due(&node, "v0.9.10"));
        assert!(!node_still_due(&node, "v0.9.10", &assets, b"", false));
    }

    #[test]
    fn a_node_the_old_updater_left_on_the_release_without_its_sidecars_is_updated_again() {
        // Review rv3/rv4: the updater from before the sidecars staged the client and the engine and
        // recorded the new tag. `ragon update` must not take that node for current before it has
        // read the signed sums, whatever the release's asset list says.
        let root = std::env::temp_dir().join(format!("ragon-update-adopt-{}", std::process::id())).join("Ragon");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("current/bin")).unwrap();
        std::fs::create_dir_all(root.join("current/engine")).unwrap();
        std::fs::write(root.join("current/bin/ragon.exe"), "0.9.11").unwrap();
        std::fs::write(root.join("current/engine/ragon-serve.exe"), "0.9.11").unwrap();
        let record = "tag=v0.9.11\r\nservice=ragon-node\r\nport=8000\r\nstate=C:\\ProgramData\\Ragon\\node\r\n";
        std::fs::write(root.join(crate::node_update::RECORD), record).unwrap();
        let node = crate::node_update::parse_record(record, &root).unwrap();
        // Before the sums: due, so the run does not return early (the asset list is not asked).
        assert!(node_due(&node, "v0.9.11"));
        assert!(!should_short_circuit_before_manifest(&Decision::UpToDate, false, false, true));
        // After the signed sums, read from SHA256SUMS text: carried, or listed though not carried
        // (the node update then refuses, node_update.rs test
        // a_sidecar_archive_the_signed_sums_list_but_the_release_lacks_stops_the_update_before_anything),
        // keeps it due; neither lets the run end as current.
        let archive = crate::node_update::sidecar_asset("v0.9.11");
        let sums_asset = "ragon-0.9.11-windows-x86_64.sha256";
        let listing = format!("{}  {sums_asset}\n{}  {archive}\n", "a".repeat(64), "b".repeat(64));
        let without = format!("{}  {sums_asset}\n", "a".repeat(64));
        let assets_with: HashMap<&str, &str> = [(sums_asset, "u1"), (archive.as_str(), "u2")].into();
        let assets_without: HashMap<&str, &str> = [(sums_asset, "u1")].into();
        assert!(node_still_due(&node, "v0.9.11", &assets_with, listing.as_bytes(), false));
        assert!(node_still_due(&node, "v0.9.11", &assets_without, listing.as_bytes(), false), "listed in the signed sums, missing from the assets");
        assert!(node_still_due(&node, "v0.9.11", &assets_with, without.as_bytes(), false));
        assert!(!node_still_due(&node, "v0.9.11", &assets_without, without.as_bytes(), false));
        assert!(should_short_circuit_before_manifest(&Decision::UpToDate, false, false, false));
        // An older node is due either way.
        assert!(
            node_due(&node, "v0.9.12")
                && node_still_due(&node, "v0.9.12", &assets_without, without.as_bytes(), false)
        );
        // A node with sidecars on the release is current before and after.
        std::fs::create_dir_all(root.join("current/bin/sidecars")).unwrap();
        std::fs::write(root.join("current/bin/sidecars/voice.json"), r#"{"schema":1,"id":"voice","program":"voice/ragon-voice.exe"}"#).unwrap();
        std::fs::create_dir_all(root.join("current/bin/voice")).unwrap();
        std::fs::write(root.join("current/bin/voice/ragon-voice.exe"), "0.9.11").unwrap();
        let list = r#"{"schema":1,"version":"0.9.11","target":"windows-x86_64","sidecars":[],"files":[]}"#;
        std::fs::write(root.join("current").join(ragon_node_package::manifest::MANIFEST), list).unwrap();
        // #2640: but not without the telemetry exporter, which that updater did not know either, when the
        // release has one (`carries_exporter`).
        assert!(node_due(&node, "v0.9.11"));
        assert!(node_still_due(&node, "v0.9.11", &assets_without, without.as_bytes(), true));
        assert!(!node_still_due(&node, "v0.9.11", &assets_without, without.as_bytes(), false));
        std::fs::write(root.join("current/bin/ragon-telemetry-export.exe"), "0.9.11").unwrap();
        assert!(!node_still_due(&node, "v0.9.11", &assets_without, without.as_bytes(), true));
        assert!(!node_due(&node, "v0.9.11"));
        assert!(!node_still_due(
            &node,
            "v0.9.11",
            &assets_with,
            listing.as_bytes(),
            false
        ));
        let _ = std::fs::remove_dir_all(root.parent().unwrap());
    }

    // Re-exec just this test with a disposable environment. Sibling tests may read the same
    // environment variables concurrently, and the host may actually have a node installed.
    pub(crate) fn with_update_fixture(test: &str, check: impl FnOnce()) {
        const CHILD: &str = "RAGON_UPDATE_TEST_CHILD";
        if std::env::var(CHILD).ok().as_deref() == Some(test) {
            check();
            return;
        }

        let home = tempfile::tempdir().unwrap();
        let localhost = std::net::Ipv4Addr::LOCALHOST;
        // Hold the port without serving HTTP. Unexpected HTTPS requests from the updater stay
        // on loopback, including when a regression ignores the release API fixture.
        let closed_api = std::net::TcpListener::bind((localhost, 0)).unwrap();
        let proxy = format!("http://{}", closed_api.local_addr().unwrap());
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", test, "--nocapture"])
            .env(CHILD, test)
            .env("HOME", home.path())
            .env("USERPROFILE", home.path())
            .env("RAGON_MAC_PREFIX", home.path())
            .env("RAGON_NODE_PROGRAM_FILES", home.path())
            // Always set on Windows; the updater looks for its rollback record there.
            .env("ProgramFiles", home.path())
            .env("RAGON_RELEASE_API", &proxy)
            .env("RAGON_RELEASE_REPO", "fixture/ragon")
            .env("GH_TOKEN", "synthetic-release-credential")
            .env_remove("GITHUB_TOKEN")
            .env("RAGON_STANDIN_RELEASE_API", format!("{proxy}/"))
            .env_remove("HTTP_PROXY")
            .env_remove("http_proxy")
            .env_remove("https_proxy")
            .env_remove("ALL_PROXY")
            .env_remove("all_proxy")
            .env_remove("no_proxy")
            .env("HTTPS_PROXY", &proxy)
            .env("NO_PROXY", localhost.to_string())
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{test} failed in its isolated environment:\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(
            String::from_utf8_lossy(&output.stdout).contains("1 passed;"),
            "isolated invocation did not run {test}"
        );
    }

    #[test]
    fn update_release_ignores_the_installers_release_api() {
        with_update_fixture(
            "update::tests::update_release_ignores_the_installers_release_api",
            || {
                assert!(std::env::var_os("RAGON_RELEASE_API").is_some());
                // The test build's own address counts only with its feature, which no release has.
                let standin = std::env::var("RAGON_STANDIN_RELEASE_API").unwrap();
                let expected = if cfg!(feature = "standin-release") { standin.as_str() } else { GITHUB_API };
                assert_eq!(api_base(), expected);
            },
        );
    }

    async fn stand_in_release_request(
        listener: tokio::net::TcpListener,
        status: &str,
        json: &str,
    ) -> std::io::Result<String> {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let (mut stream, _) = listener.accept().await?;
        let mut head = Vec::new();
        while !head.ends_with(b"\r\n\r\n") {
            if head.len() == 8192 {
                return Err(std::io::Error::other(
                    "release request headers exceed 8192 bytes",
                ));
            }
            head.push(stream.read_u8().await?);
        }
        let reply = format!(
            "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{json}",
            json.len()
        );
        stream.write_all(reply.as_bytes()).await?;
        Ok(String::from_utf8_lossy(&head).into_owned())
    }

    async fn run_update_against_fixture(status: &str, json: &str) -> String {
        let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let api = format!("http://{}/", listener.local_addr().unwrap());
        // The current-thread test runtime keeps the endpoint local to this updater call.
        TEST_RELEASE_API.with(|base| *base.borrow_mut() = Some(api));
        let result = tokio::time::timeout(Duration::from_secs(5), async {
            tokio::join!(stand_in_release_request(listener, status, json), run())
        })
        .await;
        TEST_RELEASE_API.with(|base| *base.borrow_mut() = None);
        let (head, result) = result.expect("release fixture did not complete within 5 seconds");
        let head = head.expect("release fixture could not read or answer the request");

        // Never include captured headers in the assertion output.
        assert!(
            head.lines().next() == Some("GET /repos/fixture/ragon/releases/latest HTTP/1.1"),
            "release fixture received an unexpected request line"
        );
        let lower = head.to_ascii_lowercase();
        assert!(
            lower
                .lines()
                .any(|line| line == "accept: application/vnd.github+json")
        );
        assert!(
            lower
                .lines()
                .any(|line| line.starts_with("user-agent: ragon/"))
        );
        assert!(
            !lower.lines().any(|line| line.starts_with("authorization:")),
            "stand-in release request carried an Authorization header"
        );
        format!("{:#}", result.unwrap_err())
    }

    #[test]
    fn update_release_asks_the_release_server_for_the_latest_and_refuses_a_prerelease() {
        with_update_fixture(
            "update::tests::update_release_asks_the_release_server_for_the_latest_and_refuses_a_prerelease",
            || {
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .unwrap();
                let error = runtime.block_on(run_update_against_fixture(
                    "200 OK",
                    r#"{"tag_name":"v9.9.9-rc1","prerelease":true,"draft":false,"assets":[]}"#,
                ));
                assert!(error.contains("pre-release"), "{error}");
                assert!(error.contains("v9.9.9-rc1"), "{error}");
            },
        );
    }

    #[test]
    fn update_release_names_the_repository_when_the_server_has_no_release() {
        with_update_fixture(
            "update::tests::update_release_names_the_repository_when_the_server_has_no_release",
            || {
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .unwrap();
                let error = runtime.block_on(run_update_against_fixture(
                    "404 Not Found",
                    r#"{"message":"Not Found"}"#,
                ));
                assert!(
                    error.contains("no published release found in fixture/ragon"),
                    "{error}"
                );
            },
        );
    }

    #[test]
    fn a_mac_node_is_updated_by_ragon_update_not_skipped() {
        // update_nodes once knew the Windows node only: on a Mac the client was updated and the
        // daemon's ragon and engine were left on the old release with no restart.
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("bin")).unwrap();
        std::fs::write(dir.path().join("bin/ragon"), "old").unwrap();
        std::fs::create_dir_all(dir.path().join("engine-0.9.10")).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink("engine-0.9.10", dir.path().join("engine")).unwrap();
        let mac = crate::mac_node_update::node_at(dir.path());
        if cfg!(unix) {
            assert!(mac.as_ref().is_some_and(|mac| mac_node_older(mac, "v0.9.11") && !mac_node_older(mac, "v0.9.10")));
        }
        let assets: HashMap<&str, &str> = HashMap::new();
        let download = |_name: String| async { anyhow::Ok(Vec::new()) };
        let result = futures::executor::block_on(update_nodes(&None, &mac, "v0.9.11", &assets, &download, b"", &[]));
        if cfg!(unix) {
            let error = result.unwrap_err().to_string();
            assert!(error.contains("the node was not updated"), "the Mac node's update ran: {error}");
        }
    }

    /// The answer of `load`, a loader of the app's files, for a release that carries `assets`.
    fn loaded(
        assets: &[(&str, &[u8])],
        sums: &str,
        load: impl AsyncFnOnce(
            &mut super::Release,
            &dyn Fn(String) -> futures::future::BoxFuture<'static, anyhow::Result<Vec<u8>>>,
            &std::collections::HashMap<String, String>,
        ) -> anyhow::Result<()>,
    ) -> Result<super::Release, String> {
        let assets: std::collections::HashMap<String, Vec<u8>> =
            assets.iter().map(|(name, bytes)| ((*name).to_string(), bytes.to_vec())).collect();
        let download = |name: String| -> futures::future::BoxFuture<'static, anyhow::Result<Vec<u8>>> {
            let bytes = assets.get(&name).cloned();
            Box::pin(async move { bytes.ok_or_else(|| anyhow::anyhow!("release v0.9.12 has no {name}")) })
        };
        let mut found = super::Release::new("0.9.12");
        let added = super::sums_named_once("SHA256SUMS", sums.as_bytes())
            .and_then(|signed| futures::executor::block_on(load(&mut found, &download, &signed)));
        added.map(|()| found).map_err(|error| format!("{error:#}"))
    }

    /// Tracker #1979: the measure for the programs of an installed Windows app.
    #[test]
    fn the_windows_app_is_compared_with_the_list_in_the_signed_sums() {
        assert_eq!(super::app_files_asset("0.9.12-rc.1", "aarch64"), "ragon-desktop-0.9.12-rc.1-windows-arm64.files");
        let asset = super::app_files_asset("0.9.12", "x86_64");
        let digest = |text: &str| super::hex_sha256(text.as_bytes());
        let list = format!("{}  Ragon.exe\n{}  resources/a name.dll\n", digest("app"), digest("library"));
        let signed = |list: &str| format!("{}  {asset}\n", digest(list));
        let fetch = |carried: Option<&str>, sums: &str| {
            let assets: Vec<(&str, &[u8])> = carried.map(|list| (&*asset, list.as_bytes())).into_iter().collect();
            loaded(&assets, sums, async |found, download, signed| {
                super::add_app_files(found, "0.9.12", "x86_64", &download, signed).await
            })
        };
        let mut expected = super::Release::new("0.9.12");
        expected.add_bytes("app/Ragon.exe", b"app");
        expected.add_bytes("app/resources/a name.dll", b"library");
        assert_eq!(fetch(Some(&list), &signed(&list)), Ok(expected));
        for (carried, sums, why) in [
            (None, &*signed(&list), "has no ragon-desktop"),
            (Some(&*list), "", "no checksum"),
            (Some("other"), &signed(&list), "does not match"),
            (Some(&list), &format!("{}{}", signed("other"), signed(&list)), "twice"),
        ] {
            let error = fetch(carried, sums).unwrap_err();
            assert!(error.contains(why), "{error}");
        }
        // Signed all the same, and no list of the files of one app.
        let one = digest("app");
        for (list, why) in [
            ("other".to_string(), "has the line"),
            (format!("{one} Ragon.exe\n"), "has the line"),
            (format!("{}  Ragon.exe\n", &one[..63]), "has the line"),
            (format!("{}  Ragon.exe\n", one.to_uppercase()), "has the line"),
            (format!("{one}  \n"), "has the line"),
            (format!("{one}  ../Ragon.exe\n"), "has the line"),
            (format!("{one}  /Ragon.exe\n"), "has the line"),
            (format!("{one}  resources\\ragon.exe\n"), "has the line"),
            (format!("{one}  C:/Ragon.exe\n"), "has the line"),
            (format!("{one}  Ragon.exe\n{}  Ragon.exe\n", digest("older")), "twice"),
            (format!("{one}  Ragon.exe\n{one}  ragon.EXE\n"), "twice"),
        ] {
            let error = fetch(Some(&list), &signed(&list)).unwrap_err();
            assert!(error.contains(why), "{list:?}: {error}");
        }
        // On a Mac the comparison asks for the seal and for the files of a Mac app.
        if cfg!(target_os = "macos") {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let app = dir.path().join("Ragon");
        let files = [("Ragon.exe", "MZ app"), ("resources/ragon.exe", "MZ launcher"), ("resources/app.version", "0.9.12\n")];
        std::fs::create_dir_all(app.join("resources")).unwrap();
        for (name, text) in files.into_iter().chain([("Uninstall Ragon.exe", "MZ")]) {
            std::fs::write(app.join(name), text).unwrap();
        }
        let folders = ragon_update_rollback::Folders {
            generations: dir.path().join("generations"),
            state: dir.path().join("state"),
        };
        let installed = super::Installed { app: Some(app.clone()), ..Default::default() };
        let layout = ragon_update_rollback::Layout::unix(&folders, &installed);
        let answer = |files: &[(&str, &str)]| {
            let list: String = files.iter().map(|(name, text)| format!("{}  {name}\n", digest(text))).collect();
            fetch(Some(&list), &signed(&list))?.check_old(&layout)
        };
        assert_eq!(answer(&files), Ok(()));
        // A signed list without one of them says nothing of that one, installed or not.
        for lacks in 0..files.len() {
            let listed: Vec<_> = files.iter().copied().filter(|file| *file != files[lacks]).collect();
            let why = answer(&listed).unwrap_err();
            assert!(why.contains(files[lacks].0) && why.contains("does not say"), "{why}");
            std::fs::write(app.join("Ragon.exe"), "MZ of another version").unwrap();
            answer(&listed).unwrap_err();
            std::fs::write(app.join("Ragon.exe"), "MZ app").unwrap();
        }
        let why = answer(&files[2..]).unwrap_err();
        assert!(why.contains("Ragon.exe is not among them"), "{why}");
    }

    /// Tracker #1858: the measure for the desktop app of a Mac is the app in the disk image of the release.
    #[test]
    fn the_mac_app_is_compared_with_the_disk_image_in_the_signed_sums() {
        let digest = |bytes: &str| super::hex_sha256(bytes.as_bytes());
        let line = |name: &str| format!("{}  {name}\n", digest("the image"));
        let calls = std::sync::Mutex::new(Vec::new());
        let fetch = |carried: &[(&str, &str)], sums: &str, ditto_fails: bool| {
            calls.lock().unwrap().clear();
            let assets: Vec<(&str, &[u8])> = carried.iter().map(|(name, bytes)| (*name, bytes.as_bytes())).collect();
            loaded(&assets, sums, async |found, download, signed| {
                let run = fake_tools(&calls, ditto_fails);
                super::add_mac_app(found, "0.9.12", "aarch64", &download, signed, &run).await
            })
        };
        let (image, other) = ("Ragon-0.9.12-arm64.dmg", "Ragon-0.9.12-arm64-preview.dmg");
        let mut expected = super::Release::new("0.9.12");
        expected.add_bytes("app/Contents/Info.plist", b"new");
        for image in [image, other] {
            // Neither the app for another Mac nor one of another version is the measure.
            let sums = ["Ragon-0.9.12-x64.dmg", "Ragon-0.9.11-arm64.dmg", image].map(line).concat();
            assert_eq!(fetch(&[(image, "the image")], &sums, false), Ok(expected.clone()));
            assert!(calls.lock().unwrap().iter().any(|call| call.starts_with("hdiutil detach")));
        }
        for (carried, sums, ditto_fails, why) in [
            (&[(image, "the image")][..], line("Ragon-0.9.11-arm64.dmg"), false, "names 0 disk images"),
            (&[(image, "the image")], line(image) + &line(other), false, "names 2 disk images"),
            (&[(image, "the image")], line(image) + &line(image), false, "twice"),
            (&[], line(image), false, "has no Ragon-0.9.12"),
            (&[(image, "another")], line(image), false, "does not match its checksum"),
            (&[(image, "the image")], line(image), true, "No space left"),
        ] {
            let error = fetch(carried, &sums, ditto_fails).unwrap_err();
            assert!(error.contains(why), "{error}");
            assert_eq!(calls.lock().unwrap().is_empty(), !ditto_fails, "nothing is mounted: {why}");
        }
    }
}

#[cfg(all(test, unix))]
#[path = "update_e2e.rs"]
mod e2e;

#[cfg(test)]
#[path = "update_app_record_tests.rs"]
mod app_record_tests;

/// `ragon update` on Windows from the published release to the build under test (tracker #1021, #699).
/// windows.yml installs the one, signs and serves the other, starts this test by name and compares
/// the programs afterwards; only GitHub and the release key are stood in for.
#[cfg(all(test, windows))]
mod windows_candidate {
    use super::*;

    fn given(name: &str) -> String {
        std::env::var(name).unwrap_or_else(|_| panic!("{name} is not set; windows.yml sets it"))
    }

    #[test]
    #[ignore = "needs an installed release and a served candidate; windows.yml runs it by name"]
    fn the_installed_release_updates_to_the_candidate() {
        let folder = PathBuf::from(given("RAGON_UPDATE_TEST_FOLDER"));
        let running = installed_launcher_version(&folder, &installed_name("ragon")).unwrap();
        let key = std::fs::read_to_string(given("RAGON_UPDATE_TEST_KEY")).unwrap();
        let source = ReleaseSource {
            api: loopback_origin(&given("RAGON_UPDATE_TEST_API")).expect("a loopback address"),
            install_dir: Some(folder),
            extra_keys: release_signature::parse_keys(&key).unwrap(),
            offer_prerelease: false,
            running: Some(running.leak()),
            here: None,
            generations: None,
            app_running: || AppProbe::NotRunning,
            spark_node: || false,
            target: None,
            mac_node: None,
            windows_node: None,
        };
        let updated = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(update_release_from(source));
        updated.unwrap_or_else(|error| panic!("not updated: {error:#}"));
    }
}
