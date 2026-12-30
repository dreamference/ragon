//! `ragon ide install`: Ragon's editor extension into the VS Code family editors on this machine
//! (specs/DREAMFERENCE_RAGON_IDE_EXTENSION.md, row I11).
//!
//! The extension is one platform-neutral `.vsix`, `ragon-vscode-<version>.vsix`. No release carries
//! one yet, so for now the command needs `--vsix`; the release workflow can build it
//! (`.github/workflows/ide-extension.yml`), list it in the release's signed `SHA256SUMS` and attach
//! it to the release, and the download below then finds it. This command:
//!
//! 1. takes the `.vsix` from `--vsix <file>` when given (an offline install, or a package built
//!    with `cd ide/vscode && npm run package`); otherwise downloads the one of this `ragon`'s own
//!    release (the latest release for a build from source) and checks it against the release's
//!    `SHA256SUMS`, whose signature is checked first, exactly as `ragon update` checks a desktop app;
//! 2. finds the editors' command-line tools: `code`, `code-insiders`, `codium` and
//!    `codium-insiders` on `PATH`, then where their installers put them ([`known_locations`]), or
//!    the ones `--editor` names;
//! 3. runs `<editor> --install-extension <file> --force` for each.
//!
//! The extension carries no binary and uses this machine's `ragon` (§10 Q9), so the two are
//! installed and updated separately: run this again after `ragon update`.

use std::collections::HashMap;
use std::ffi::{OsStr, OsString};
use std::io::Write;
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, bail};

use crate::release_signature;
use crate::update::{Decision, RAGON_VERSION, RELEASE_REPO, decide, hex_sha256, parse_sums, require_signature};

/// The extension's identifier on the registries and in the editors.
pub const EXTENSION_ID: &str = "dreamference.ragon";

/// The command-line tools of the VS Code family that can install a `.vsix`, in the order they are
/// tried: VS Code, its Insiders build, and the open-source builds.
pub const EDITOR_COMMANDS: [&str; 4] = ["code", "code-insiders", "codium", "codium-insiders"];

/// What to do while no release carries the `.vsix`.
const NO_PACKAGE_YET: &str = "no package of the editor extension comes with Ragon yet; build one from Ragon's source \
    (docs/ide.md says how) and pass it with --vsix <file>";

const USAGE: &str = "\
Usage: ragon ide install [--vsix <file>] [--editor <name or path>]... [--dry-run]

Installs Ragon's extension into the VS Code family editors on this machine (VS Code, VS Code
Insiders, VSCodium): every one found, or those --editor names.

No package of the extension comes with Ragon yet. Until one does, build one from Ragon's source
(docs/ide.md says how) and pass the file with --vsix.

  --vsix <file>     install this .vsix instead of looking for one in the release
  --editor <tool>   an editor's command-line tool, by name (code, code-insiders, codium,
                    codium-insiders) or by path; may be given more than once
  --dry-run         say what would be installed where, and change nothing";

/// What the command line asks for.
#[derive(Debug, PartialEq, Eq)]
enum Request {
    Help,
    Install(Options),
}

#[derive(Debug, Default, PartialEq, Eq)]
struct Options {
    vsix: Option<PathBuf>,
    editors: Vec<String>,
    dry_run: bool,
}

/// An editor's command-line tool, found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Editor {
    /// How it is named to the user: the command's name, or the path `--editor` gave.
    pub name: String,
    pub path: PathBuf,
}

/// `ragon ide …`: returns the process's exit code.
pub async fn run_cli(args: &[String]) -> i32 {
    let request = match parse(args) {
        Ok(request) => request,
        Err(message) => {
            eprintln!("❌ {message}\n\n{USAGE}");
            return 2;
        }
    };
    let options = match request {
        Request::Help => {
            println!("{USAGE}");
            return 0;
        }
        Request::Install(options) => options,
    };
    match install(options).await {
        Ok(()) => 0,
        Err(error) => {
            eprintln!("❌ {error:#}");
            1
        }
    }
}

fn parse(args: &[String]) -> Result<Request, String> {
    let Some((first, rest)) = args.split_first() else {
        return Ok(Request::Help);
    };
    match first.as_str() {
        "help" | "--help" | "-h" => return Ok(Request::Help),
        "install" => {}
        other => return Err(format!("`ragon ide {other}` is not a command")),
    }
    let mut options = Options::default();
    let mut words = rest.iter();
    while let Some(word) = words.next() {
        let (flag, inline) = match word.split_once('=') {
            Some((flag, value)) if flag.starts_with("--") => (flag, Some(value.to_string())),
            _ => (word.as_str(), None),
        };
        let mut value = |name: &str| {
            inline
                .clone()
                .or_else(|| words.next().cloned())
                .filter(|value| !value.is_empty())
                .ok_or_else(|| format!("{name} needs a value"))
        };
        match flag {
            "--vsix" => {
                if options.vsix.is_some() {
                    return Err("--vsix is given twice".to_string());
                }
                options.vsix = Some(PathBuf::from(value("--vsix")?));
            }
            "--editor" => options.editors.push(value("--editor")?),
            "--dry-run" if inline.is_none() => options.dry_run = true,
            "--help" | "-h" => return Ok(Request::Help),
            other => return Err(format!("unknown argument {other}")),
        }
    }
    Ok(Request::Install(options))
}

/// The `.vsix` a release carries.
pub fn vsix_asset(version: &str) -> String {
    format!("ragon-vscode-{}.vsix", version.trim_start_matches('v'))
}

/// The arguments that install `vsix` into an editor, replacing an installed version of it.
///
/// Strips a Windows extended-length `\\?\C:\…` drive prefix first, because `code.cmd` and Node's
/// CLI argument handling reject verbatim drive paths returned by `std::fs::canonicalize`.
pub fn install_args(vsix: &Path) -> Vec<OsString> {
    let vsix = crate::uninstall::strip_verbatim(vsix);
    vec!["--install-extension".into(), vsix.into_os_string(), "--force".into()]
}

/// Where the editors' installers put their command-line tools when they do not put them on `PATH`:
/// inside the macOS app bundles, and in the per-user Windows installs.
pub fn known_locations(os: &str, local_app_data: Option<&Path>) -> Vec<(&'static str, PathBuf)> {
    match os {
        "macos" => [
            ("code", "Visual Studio Code.app", "code"),
            ("code-insiders", "Visual Studio Code - Insiders.app", "code-insiders"),
            ("codium", "VSCodium.app", "codium"),
            ("codium-insiders", "VSCodium - Insiders.app", "codium-insiders"),
        ]
        .into_iter()
        .map(|(name, app, tool)| (name, Path::new("/Applications").join(app).join("Contents/Resources/app/bin").join(tool)))
        .collect(),
        "windows" => {
            // A folder that is not named in full leads into the one that the command runs in.
            let full = |base: &&Path| base.to_str().is_some_and(ragon_safegit::programs::is_full_on_windows);
            let Some(base) = local_app_data.filter(full) else {
                return Vec::new();
            };
            [
                ("code", "Microsoft VS Code", "code.cmd"),
                ("code-insiders", "Microsoft VS Code Insiders", "code-insiders.cmd"),
                ("codium", "VSCodium", "codium.cmd"),
                ("codium-insiders", "VSCodium Insiders", "codium-insiders.cmd"),
            ]
            .into_iter()
            .map(|(name, folder, tool)| (name, base.join("Programs").join(folder).join("bin").join(tool)))
            .collect()
        }
        _ => Vec::new(),
    }
}

/// The file names a command has on this platform: `code` here, `code.cmd` or `code.exe` on Windows. The
/// `.cmd` is only for the editors known to install one: for another name it would be a guess.
fn file_names(name: &str, os: &str) -> Vec<String> {
    let mut names = ragon_safegit::programs::names_on(os == "windows", name);
    if os == "windows" && EDITOR_COMMANDS.contains(&name) {
        names.insert(0, format!("{name}.cmd"));
    }
    names
}

fn is_runnable(path: &Path) -> bool {
    let Ok(metadata) = std::fs::metadata(path) else {
        return false;
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        metadata.is_file() && metadata.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        metadata.is_file()
    }
}

/// Whether a canonical target dispatches on `argv[0]`'s file name (Ubuntu's `/usr/bin/snap`), so
/// two links to it with different command names (`/snap/bin/code`, `/snap/bin/codium`) are
/// distinct editors rather than two names for one binary.
fn is_argv0_dispatcher(real: &Path) -> bool {
    matches!(real.file_name().and_then(|name| name.to_str()), Some("snap" | "snap.exe"))
}

/// The editors' command-line tools: those `wanted` names (each a command name or a path), or every
/// one of [`EDITOR_COMMANDS`] found, first on `path` and then in `known` locations. One tool that is
/// reached by two names (a link) is listed once, except when both link to an `argv[0]` dispatcher
/// like `/usr/bin/snap` under different command names.
pub fn find_editors(
    wanted: &[String],
    path: Option<&OsStr>,
    known: &[(&'static str, PathBuf)],
    os: &str,
) -> Result<Vec<Editor>, String> {
    let dirs = ragon_safegit::programs::folders(path);
    let lookup = |name: &str| -> Option<PathBuf> {
        dirs.iter()
            .flat_map(|dir| file_names(name, os).into_iter().map(move |file| dir.join(file)))
            .chain(known.iter().filter(|(known_name, _)| *known_name == name).map(|(_, path)| path.clone()))
            .find(|candidate| is_runnable(candidate))
    };
    let mut found: Vec<Editor> = Vec::new();
    let mut seen: Vec<(PathBuf, Option<OsString>)> = Vec::new();
    let mut add = |name: &str, path: PathBuf| {
        let real = std::fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
        let invoked = is_argv0_dispatcher(&real).then(|| path.file_name().map(OsStr::to_os_string)).flatten();
        let key = (real, invoked);
        if !seen.contains(&key) {
            seen.push(key);
            found.push(Editor { name: name.to_string(), path });
        }
    };
    if wanted.is_empty() {
        for name in EDITOR_COMMANDS {
            if let Some(path) = lookup(name) {
                add(name, path);
            }
        }
        return Ok(found);
    }
    for name in wanted {
        let given = Path::new(name);
        let path = if given.components().count() > 1 || given.is_absolute() {
            let given = ragon_safegit::programs::chosen(given.as_os_str(), Path::new(".")).map_err(|error| error.to_string())?;
            Some(given).filter(|given| is_runnable(given))
        } else {
            lookup(name)
        };
        match path {
            Some(path) => add(name, path),
            None => return Err(format!("no editor command {name} on this machine")),
        }
    }
    Ok(found)
}

/// The `.vsix` named `asset`, downloaded with `download` and checked against the release's
/// `SHA256SUMS`, itself checked against its signature by a `trusted` key (or one a trusted key's
/// transition endorses) first. `assets` maps a release's asset names to their download URLs.
pub async fn verified_vsix<F, Fut>(
    assets: &HashMap<String, String>,
    download: &F,
    tag: &str,
    asset: &str,
    trusted: &[[u8; 32]],
) -> anyhow::Result<Vec<u8>>
where
    F: Fn(String) -> Fut,
    Fut: std::future::Future<Output = anyhow::Result<Vec<u8>>>,
{
    if !assets.contains_key(asset) {
        bail!("release {tag} carries no {asset}: {NO_PACKAGE_YET}");
    }
    require_signature(
        assets.contains_key(release_signature::SUMS_ASSET),
        assets.contains_key(release_signature::SIGNATURE_ASSET),
    )
    .with_context(|| format!("release {tag}"))?;
    let sums = download(release_signature::SUMS_ASSET.to_string()).await?;
    let signature = String::from_utf8(download(release_signature::SIGNATURE_ASSET.to_string()).await?)?;
    let transition = if assets.contains_key(release_signature::TRANSITION_KEY_ASSET)
        && assets.contains_key(release_signature::TRANSITION_SIGNATURE_ASSET)
    {
        Some((
            String::from_utf8(download(release_signature::TRANSITION_KEY_ASSET.to_string()).await?)?,
            String::from_utf8(download(release_signature::TRANSITION_SIGNATURE_ASSET.to_string()).await?)?,
        ))
    } else {
        None
    };
    let signer = release_signature::verify_release(
        &sums,
        &signature,
        transition.as_ref().map(|(key, signature)| (key.as_str(), signature.as_str())),
        trusted,
    )
    .with_context(|| format!("release {tag} failed its signature check; nothing was installed"))?;
    println!("🔏 {} is signed by {signer}", release_signature::SUMS_ASSET);
    let expected = parse_sums(&String::from_utf8_lossy(&sums))
        .remove(asset)
        .with_context(|| format!("{} has no checksum for {asset}; nothing was installed", release_signature::SUMS_ASSET))?;
    let bytes = download(asset.to_string()).await?;
    if hex_sha256(&bytes) != expected {
        bail!("{asset} does not match its checksum in {}; nothing was installed", release_signature::SUMS_ASSET);
    }
    Ok(bytes)
}

fn is_single_normal_filename(name: &str) -> bool {
    if name.is_empty() || name.contains('/') || name.contains('\\') || name.contains("..") || name.contains('\0') {
        return false;
    }
    let mut components = Path::new(name).components();
    matches!(components.next(), Some(Component::Normal(_))) && components.next().is_none()
}

fn is_valid_release_version(version: &str) -> bool {
    let (numbers, suffix) = match version.split_once('-') {
        Some((numbers, suffix)) => (numbers, Some(suffix)),
        None => (version, None),
    };
    let parts: Vec<&str> = numbers.split('.').collect();
    if !(3..=4).contains(&parts.len())
        || parts.iter().any(|part| part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()))
    {
        return false;
    }
    if let Some(suffix) = suffix
        && (suffix.is_empty()
            || suffix.starts_with('.')
            || suffix.ends_with('.')
            || suffix.contains("..")
            || !suffix.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.'))
    {
        return false;
    }
    true
}

fn validated_release_repo(repo: &str) -> anyhow::Result<&str> {
    let valid_part = |part: &str| {
        !part.is_empty()
            && part != "."
            && part != ".."
            && part.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
    };
    match repo.split_once('/') {
        Some((owner, name)) if !name.contains('/') && valid_part(owner) && valid_part(name) => Ok(repo),
        _ => bail!("invalid RAGON_RELEASE_REPO {repo:?}; expected owner/name"),
    }
}

/// Validates the release API payload's `tag_name` against `wanted_tag` (when this binary carries a
/// compiled `RAGON_VERSION`) and returns `(tag, asset)` with path traversal and downgrade checks.
fn validated_release(release: &serde_json::Value, wanted_tag: Option<&str>) -> anyhow::Result<(String, String)> {
    let tag = release["tag_name"].as_str().context("the release has no tag")?;
    let Some(version) = tag.strip_prefix('v') else {
        bail!("refusing untrusted release tag {tag:?}: expected v<version>");
    };
    if !is_single_normal_filename(tag) || !is_valid_release_version(version) {
        bail!("refusing invalid release tag {tag:?}");
    }
    let effective_tag = match wanted_tag {
        Some(wanted) => {
            let Some(wanted_version) = wanted.strip_prefix('v') else {
                bail!("invalid wanted release tag {wanted:?}");
            };
            if !is_single_normal_filename(wanted) || !is_valid_release_version(wanted_version) {
                bail!("invalid wanted release tag {wanted:?}");
            }
            if tag != wanted {
                bail!("asked GitHub for release {wanted}, got {tag}; refusing to install a different version");
            }
            wanted
        }
        None => {
            if release["draft"].as_bool() == Some(true) || release["prerelease"].as_bool() == Some(true) {
                bail!("refusing draft or pre-release {tag} from latest release endpoint");
            }
            if decide(Some("0.9.10"), version) == Decision::NewerThanRelease {
                bail!("refusing release {tag} older than 0.9.10: {NO_PACKAGE_YET}");
            }
            tag
        }
    };
    let asset = vsix_asset(effective_tag);
    if !is_single_normal_filename(&asset) {
        bail!("refusing invalid asset name {asset:?}");
    }
    Ok((effective_tag.to_string(), asset))
}

/// At `/airgapped on` nothing is downloaded; `--vsix <file>` installs an offline package instead.
fn refuse_when_airgapped(level: ragon_airgapped::Level, source: &str) -> anyhow::Result<()> {
    if level == ragon_airgapped::Level::On {
        bail!(
            "ragon ide install without --vsix needs the network, and airgapped is on ({source}). \
             Pass a local package with `ragon ide install --vsix <file>`, or turn the air gap off \
             first (`ragon airgapped` shows where `on` comes from)."
        );
    }
    Ok(())
}

/// Exclusive `0700` temporary staging folder for a downloaded `.vsix`.
fn staging_tempdir() -> anyhow::Result<tempfile::TempDir> {
    let dir = tempfile::Builder::new()
        .prefix("ragon-ide-install-")
        .tempdir()
        .context("could not create temporary staging folder")?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700))
            .with_context(|| format!("could not secure {}", dir.path().display()))?;
    }
    Ok(dir)
}

/// Writes verified `.vsix` bytes to a brand-new `0600` file inside `dir` (`O_CREAT | O_EXCL`).
fn write_staged_vsix(dir: &Path, asset: &str, bytes: &[u8]) -> anyhow::Result<PathBuf> {
    if !is_single_normal_filename(asset) {
        bail!("refusing invalid asset name {asset:?}");
    }
    let path = dir.join(asset);
    let mut open = std::fs::OpenOptions::new();
    open.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        open.mode(0o600);
    }
    let mut file = open.open(&path).with_context(|| format!("could not create {}", path.display()))?;
    file.write_all(bytes).with_context(|| format!("could not write {}", path.display()))?;
    file.sync_all().with_context(|| format!("could not sync {}", path.display()))?;
    Ok(path)
}

/// The release whose `.vsix` this `ragon` installs: its own, or the latest for a build from source.
fn release_url(repo: &str) -> (String, Option<String>) {
    // Where the release is read from is no part of what is trusted: every package goes through `verified_vsix`.
    let api = crate::update::api_base();
    match RAGON_VERSION {
        Some(version) => {
            let tag = format!("v{}", version.trim_start_matches('v'));
            (format!("{api}repos/{repo}/releases/tags/{tag}"), Some(tag))
        }
        None => (format!("{api}repos/{repo}/releases/latest"), None),
    }
}

/// The download URL of each of a release's assets, by name. `authenticated` says a token is at hand.
fn asset_urls(release: &serde_json::Value, authenticated: bool) -> HashMap<String, String> {
    release["assets"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|asset| {
            let url = crate::update::asset_download_url(asset, authenticated)?;
            Some((asset["name"].as_str()?.to_string(), url.to_string()))
        })
        .collect()
}

/// Downloads and checks the release's `.vsix` into the exclusive temporary folder `dir`; returns its path.
async fn download_vsix(dir: &Path) -> anyhow::Result<PathBuf> {
    let airgapped = ragon_airgapped::resolve_for_command();
    refuse_when_airgapped(airgapped.level, &airgapped.source.label())?;
    let raw_repo = std::env::var("RAGON_RELEASE_REPO")
        .ok()
        .filter(|repo| !repo.is_empty())
        .unwrap_or_else(|| RELEASE_REPO.to_string());
    let repo = validated_release_repo(&raw_repo)?;
    let token = crate::update::github_token(repo);
    let client = crate::update::release_client(RAGON_VERSION.unwrap_or("source")).build()?;
    let authorized = |url: &str, request: reqwest::RequestBuilder| match &token {
        Some(token) if crate::update::sends_token(url) => request.bearer_auth(token),
        _ => request,
    };
    let (url, wanted_tag) = release_url(repo);
    if wanted_tag.is_none() {
        println!("ℹ️  This ragon was built from source; installing the latest release's extension");
    }
    let response = authorized(
        &url,
        client.get(&url)
            .timeout(crate::update::RELEASE_METADATA_TIMEOUT)
            .header("Accept", "application/vnd.github+json"),
    )
        .send()
        .await
        .context("could not reach GitHub; with no network, pass the .vsix with --vsix <file>")?;
    if response.status() == reqwest::StatusCode::NOT_FOUND {
        bail!(
            "found no release {} of {repo}: {NO_PACKAGE_YET}",
            wanted_tag.as_deref().unwrap_or("(latest)")
        );
    }
    let release: serde_json::Value = response.error_for_status()?.json().await?;
    let (tag, asset) = validated_release(&release, wanted_tag.as_deref())?;
    let assets = asset_urls(&release, token.is_some());
    let download = |name: String| {
        let request = assets.get(&name).map(|url| {
            authorized(url, client.get(url).header("Accept", "application/octet-stream"))
        });
        async move {
            let request = request.with_context(|| format!("release has no {name}"))?;
            println!("📥 {name}");
            let response = request.send().await?.error_for_status()?;
            anyhow::Ok(response.bytes().await?.to_vec())
        }
    };
    let trusted = release_signature::trusted_keys()?;
    let bytes = verified_vsix(&assets, &download, &tag, &asset, &trusted).await?;
    write_staged_vsix(dir, &asset, &bytes)
}

/// Runs each editor's install of `vsix`; returns the editors that failed.
pub fn install_into(editors: &[Editor], vsix: &Path) -> Vec<String> {
    let mut failed = Vec::new();
    for editor in editors {
        println!("🧩 {}: installing {EXTENSION_ID}", editor.name);
        let status = ragon_safegit::programs::given(&editor.path)
            .and_then(|mut command| command.args(install_args(vsix)).stdin(std::process::Stdio::null()).status());
        match status {
            Ok(status) if status.success() => println!("✅ {}: {EXTENSION_ID} installed", editor.name),
            Ok(status) => {
                eprintln!("⚠️  {}: the install exited with {status}", editor.name);
                failed.push(editor.name.clone());
            }
            Err(error) => {
                eprintln!("⚠️  {}: could not run {}: {error}", editor.name, editor.path.display());
                failed.push(editor.name.clone());
            }
        }
    }
    failed
}

async fn install(options: Options) -> anyhow::Result<()> {
    if let Some(vsix) = &options.vsix
        && !vsix.is_file()
    {
        bail!("{} is not a file", vsix.display());
    }
    if options.vsix.is_none() && !options.dry_run {
        let airgapped = ragon_airgapped::resolve_for_command();
        refuse_when_airgapped(airgapped.level, &airgapped.source.label())?;
    }
    let local_app_data = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
    let known = known_locations(std::env::consts::OS, local_app_data.as_deref());
    let path = std::env::var_os("PATH");
    let editors = find_editors(&options.editors, path.as_deref(), &known, std::env::consts::OS).map_err(anyhow::Error::msg)?;
    if editors.is_empty() {
        bail!(
            "found no VS Code family editor here (looked for {} on PATH and in the usual install \
             folders); install one, or name its command-line tool with --editor <path>",
            EDITOR_COMMANDS.join(", ")
        );
    }
    if options.dry_run {
        let source = match &options.vsix {
            Some(vsix) => vsix.display().to_string(),
            None => match RAGON_VERSION {
                Some(version) => format!("{} from release v{}, checked against its signed SHA256SUMS", vsix_asset(version), version.trim_start_matches('v')),
                None => "the latest release's .vsix, checked against its signed SHA256SUMS".to_string(),
            },
        };
        println!("Would install {EXTENSION_ID} from {source} into:");
        for editor in &editors {
            println!("  {} ({})", editor.name, editor.path.display());
        }
        return Ok(());
    }
    let (_staging, vsix) = match &options.vsix {
        Some(vsix) => {
            let canonical = std::fs::canonicalize(vsix).with_context(|| format!("could not read {}", vsix.display()))?;
            (None, crate::uninstall::strip_verbatim(&canonical))
        }
        None => {
            let staging = staging_tempdir()?;
            let path = download_vsix(staging.path()).await?;
            (Some(staging), crate::uninstall::strip_verbatim(&path))
        }
    };
    let failed = install_into(&editors, &vsix);
    drop(_staging);
    if !failed.is_empty() {
        bail!("{EXTENSION_ID} was not installed into {}", failed.join(", "));
    }
    println!("💡 Open the Ragon view in the editor's side bar. Run `ragon ide install` again after `ragon update`.");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::release_signature::testing::{key_line, sign};
    use ed25519_dalek::SigningKey;

    fn args(words: &[&str]) -> Vec<String> {
        words.iter().map(|word| word.to_string()).collect()
    }

    #[test]
    fn ide_install_parses_its_command_line() {
        assert_eq!(parse(&[]), Ok(Request::Help));
        assert_eq!(parse(&args(&["help"])), Ok(Request::Help));
        assert_eq!(parse(&args(&["install", "--help"])), Ok(Request::Help));
        assert_eq!(parse(&args(&["install"])), Ok(Request::Install(Options::default())));
        assert_eq!(
            parse(&args(&["install", "--vsix", "a.vsix", "--editor=codium", "--editor", "/opt/x/code", "--dry-run"])),
            Ok(Request::Install(Options {
                vsix: Some(PathBuf::from("a.vsix")),
                editors: vec!["codium".into(), "/opt/x/code".into()],
                dry_run: true,
            }))
        );
        assert!(parse(&args(&["uninstall"])).unwrap_err().contains("not a command"));
        assert!(parse(&args(&["install", "--vsix"])).unwrap_err().contains("needs a value"));
        assert!(parse(&args(&["install", "--vsix="])).unwrap_err().contains("needs a value"));
        assert!(parse(&args(&["install", "--vsix", "a", "--vsix", "b"])).unwrap_err().contains("twice"));
        assert!(parse(&args(&["install", "--force"])).unwrap_err().contains("unknown argument"));
        assert!(parse(&args(&["install", "--dry-run=yes"])).unwrap_err().contains("unknown argument"));
    }

    #[test]
    fn ide_install_names_the_release_asset_as_the_workflow_does() {
        // ide/vscode/scripts/package.sh writes ragon-vscode-<version>.vsix; the release tag has a v.
        assert_eq!(vsix_asset("0.9.11"), "ragon-vscode-0.9.11.vsix");
        assert_eq!(vsix_asset("v0.9.11-rc.1"), "ragon-vscode-0.9.11-rc.1.vsix");
        // The script, the workflow and the manifest are outside this crate's export; their side is
        // tests/test_release_dry_run.py.
    }

    #[test]
    fn ide_install_downloads_without_a_token_outside_the_api() {
        // api.github.com allows 60 anonymous requests an hour; the public download address does not count.
        let release = serde_json::json!({ "assets": [{
            "name": "SHA256SUMS",
            "url": "https://api.github.com/repos/o/r/releases/assets/1",
            "browser_download_url": "https://github.com/o/r/releases/download/v1/SHA256SUMS",
        }] });
        let url = |authenticated| asset_urls(&release, authenticated).remove("SHA256SUMS").unwrap();
        assert_eq!(url(false), "https://github.com/o/r/releases/download/v1/SHA256SUMS");
        assert_eq!(url(true), "https://api.github.com/repos/o/r/releases/assets/1");
    }

    #[test]
    fn ide_install_replaces_an_installed_version_and_strips_windows_verbatim_paths() {
        let args = install_args(Path::new("/tmp/ragon-vscode-0.9.11.vsix"));
        assert_eq!(args, vec![OsString::from("--install-extension"), "/tmp/ragon-vscode-0.9.11.vsix".into(), "--force".into()]);
        let win = install_args(Path::new(r"\\?\C:\Temp\ragon-vscode-0.9.11.vsix"));
        assert_eq!(win, vec![OsString::from("--install-extension"), r"C:\Temp\ragon-vscode-0.9.11.vsix".into(), "--force".into()]);
        let unc = install_args(Path::new(r"\\?\UNC\server\share\ragon-vscode-0.9.11.vsix"));
        assert_eq!(unc, vec![OsString::from("--install-extension"), r"\\?\UNC\server\share\ragon-vscode-0.9.11.vsix".into(), "--force".into()]);
    }

    #[test]
    fn ide_install_knows_where_installers_put_the_editors_tools() {
        let mac = known_locations("macos", None);
        assert_eq!(mac.len(), 4);
        assert_eq!(mac[0], ("code", PathBuf::from("/Applications/Visual Studio Code.app/Contents/Resources/app/bin/code")));
        let windows = known_locations("windows", Some(Path::new("C:/L")));
        assert_eq!(windows[0], ("code", PathBuf::from("C:/L/Programs/Microsoft VS Code/bin/code.cmd")));
        assert!(known_locations("windows", None).is_empty());
        assert!(known_locations("linux", Some(Path::new("/L"))).is_empty());
    }

    #[cfg(unix)]
    fn tool(dir: &Path, name: &str, script: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let path = dir.join(name);
        std::fs::write(&path, format!("#!/bin/sh\n{script}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    /// `LOCALAPPDATA` that names no full folder leads into the folder the command runs in.
    #[test]
    fn ide_install_knows_no_editor_below_a_folder_that_is_not_full() {
        for base in ["", "AppData", r"\AppData\Local", r"C:AppData\Local", "../Local"] {
            assert!(known_locations("windows", Some(Path::new(base))).is_empty(), "{base:?}");
        }
        for base in [r"C:\Users\me\AppData\Local", r"\\server\home\Local"] {
            assert_eq!(known_locations("windows", Some(Path::new(base))).len(), 4, "{base:?}");
        }
    }

    /// The editors' tools on Windows are scripts of a known name; a name with its ending is only itself.
    #[cfg(unix)]
    #[test]
    fn ide_install_takes_a_windows_name_with_its_ending_as_it_is() {
        let root = tempfile::tempdir().unwrap();
        let (first, second) = (root.path().join("a"), root.path().join("b"));
        for dir in [&first, &second] {
            std::fs::create_dir(dir).unwrap();
        }
        for name in ["code.exe.cmd", "code.exe.exe", "code.cmd.exe", "my-editor.cmd"] {
            tool(&first, name, "exit 0");
        }
        let (program, script) = (tool(&second, "code.exe", "exit 0"), tool(&second, "code.cmd", "exit 0"));
        let path = std::env::join_paths([&first, &second]).unwrap();
        let one = |name: &str| find_editors(&[name.to_string()], Some(&path), &[], "windows").map(|found| found[0].path.clone());
        assert_eq!(one("code.exe"), Ok(program));
        assert_eq!(one("code.cmd"), Ok(script.clone()));
        assert_eq!(one("code"), Ok(script), "the installers' own script comes first");
        assert!(one("my-editor").is_err(), "no script is made up for a name that is not a known editor's");
    }

    /// The command runs in a project: an entry of the search path that is read there is not one.
    #[cfg(unix)]
    #[test]
    fn ide_install_takes_no_editor_from_a_relative_entry_of_the_path() {
        let root = tempfile::tempdir().unwrap();
        let (project, tools) = (root.path().join("project"), root.path().join("tools"));
        for dir in [&project, &tools] {
            std::fs::create_dir(dir).unwrap();
            tool(dir, "code", "exit 0");
        }
        let up: PathBuf = std::env::current_dir().unwrap().components().skip(1).map(|_| "..").collect();
        let relative = up.join(project.strip_prefix("/").unwrap());
        assert!(relative.join("code").is_file(), "{}", relative.display());
        let path = std::env::join_paths([&relative, &tools]).unwrap();
        let found = find_editors(&[], Some(&path), &[], "linux").unwrap();
        assert_eq!(found, vec![Editor { name: "code".into(), path: tools.join("code") }]);
        assert!(find_editors(&["code".to_string()], Some(relative.as_os_str()), &[], "linux").is_err());
    }

    #[cfg(unix)]
    #[test]
    fn ide_install_finds_the_editors_on_path_then_in_their_install_folders() {
        let root = tempfile::tempdir().unwrap();
        let (first, second, bundle) = (root.path().join("a"), root.path().join("b"), root.path().join("app"));
        for dir in [&first, &second, &bundle] {
            std::fs::create_dir(dir).unwrap();
        }
        let code = tool(&first, "code", "exit 0");
        // Not executable: not an editor.
        std::fs::write(second.join("code-insiders"), "").unwrap();
        // The same tool reached by a second name is listed once.
        std::os::unix::fs::symlink(&code, second.join("codium")).unwrap();
        let insiders = tool(&bundle, "code-insiders", "exit 0");
        let known = vec![("code-insiders", insiders.clone()), ("codium-insiders", bundle.join("missing"))];
        let path = std::env::join_paths([&first, &second]).unwrap();

        let found = find_editors(&[], Some(&path), &known, "linux").unwrap();
        assert_eq!(
            found,
            vec![Editor { name: "code".into(), path: code.clone() }, Editor { name: "code-insiders".into(), path: insiders }]
        );
        assert!(find_editors(&[], None, &[], "linux").unwrap().is_empty());

        // --editor by name and by path; an unknown one is an error, not a skip.
        let fork = tool(root.path(), "my-editor", "exit 0");
        let named = vec!["code".to_string(), fork.to_string_lossy().into_owned()];
        let found = find_editors(&named, Some(&path), &known, "linux").unwrap();
        assert_eq!(found.iter().map(|editor| editor.path.clone()).collect::<Vec<_>>(), vec![code, fork]);
        let error = find_editors(&["codium-insiders".to_string()], Some(&path), &known, "linux").unwrap_err();
        assert!(error.contains("codium-insiders"), "{error}");
        assert!(find_editors(&["./nowhere/code".to_string()], Some(&path), &known, "linux").is_err());
    }

    #[cfg(unix)]
    #[test]
    fn ide_install_keeps_distinct_snap_editors_that_share_usr_bin_snap() {
        let root = tempfile::tempdir().unwrap();
        let (snap_dir, snap_bin, snap_alias) = (
            root.path().join("usr-bin"),
            root.path().join("snap-bin"),
            root.path().join("var-snap-bin"),
        );
        for dir in [&snap_dir, &snap_bin, &snap_alias] {
            std::fs::create_dir(dir).unwrap();
        }
        let snap = tool(&snap_dir, "snap", "exit 0");
        for name in ["code", "code-insiders", "codium"] {
            std::os::unix::fs::symlink(&snap, snap_bin.join(name)).unwrap();
        }
        // Duplicate entry for the same snap (`code`) on a second PATH folder is still listed once.
        std::os::unix::fs::symlink(&snap, snap_alias.join("code")).unwrap();
        let path = std::env::join_paths([&snap_bin, &snap_alias]).unwrap();

        let found = find_editors(&[], Some(&path), &[], "linux").unwrap();
        assert_eq!(
            found.iter().map(|editor| editor.name.as_str()).collect::<Vec<_>>(),
            vec!["code", "code-insiders", "codium"]
        );
        let explicit = find_editors(&["code".into(), "codium".into()], Some(&path), &[], "linux").unwrap();
        assert_eq!(
            explicit.iter().map(|editor| editor.name.as_str()).collect::<Vec<_>>(),
            vec!["code", "codium"]
        );
    }

    #[test]
    fn ide_install_verifies_wanted_tag_and_rejects_downgrade_or_traversal() {
        let json = |tag: &str, draft: bool, prerelease: bool| {
            serde_json::json!({ "tag_name": tag, "draft": draft, "prerelease": prerelease })
        };
        assert_eq!(
            validated_release(&json("v0.9.15", false, false), Some("v0.9.15")).unwrap(),
            ("v0.9.15".into(), "ragon-vscode-0.9.15.vsix".into())
        );
        assert_eq!(
            validated_release(&json("v0.9.15.2-rc.1", false, true), Some("v0.9.15.2-rc.1")).unwrap(),
            ("v0.9.15.2-rc.1".into(), "ragon-vscode-0.9.15.2-rc.1.vsix".into())
        );
        // Silent downgrade attempt when RAGON_VERSION is compiled in.
        let downgrade = validated_release(&json("v0.9.10", false, false), Some("v0.9.15")).unwrap_err();
        assert!(format!("{downgrade:#}").contains("refusing to install a different version"), "{downgrade:#}");

        // Source build (`wanted_tag` is None): rejects drafts, pre-releases, pre-0.9.10 tags and traversal.
        assert!(validated_release(&json("v0.9.11", true, false), None).is_err());
        assert!(validated_release(&json("v0.9.11-rc.1", false, true), None).is_err());
        assert!(validated_release(&json("v0.9.9", false, false), None).is_err());
        assert_eq!(
            validated_release(&json("v0.9.11.1", false, false), None).unwrap(),
            ("v0.9.11.1".into(), "ragon-vscode-0.9.11.1.vsix".into())
        );
        for bad in ["0.9.11", "v../0.9.11", "v0.9.11/evil", r"v0.9.11\evil", "v0.9..11", "v0.9.11-.."] {
            assert!(validated_release(&json(bad, false, false), None).is_err(), "{bad}");
        }
        assert!(validated_release_repo("dreamference/ragon").is_ok());
        for bad_repo in ["dreamference", "dreamference/../evil", "a/b/c", "a/..", "a/b?x=1"] {
            assert!(validated_release_repo(bad_repo).is_err(), "{bad_repo}");
        }
    }

    #[test]
    fn ide_install_refuses_network_download_when_airgapped() {
        assert!(refuse_when_airgapped(ragon_airgapped::Level::Off, "default").is_ok());
        let error = refuse_when_airgapped(ragon_airgapped::Level::On, "this session").unwrap_err();
        let text = format!("{error:#}");
        assert!(text.contains("airgapped is on") && text.contains("--vsix <file>"), "{text}");
    }

    #[cfg(unix)]
    #[test]
    async fn ide_install_stages_downloads_in_exclusive_0700_dir_and_leaves_temp_untouched_for_vsix() {
        use std::os::unix::fs::PermissionsExt;
        let staging = staging_tempdir().unwrap();
        let dir_mode = std::fs::metadata(staging.path()).unwrap().permissions().mode() & 0o777;
        assert_eq!(dir_mode, 0o700);
        let written = write_staged_vsix(staging.path(), "ragon-vscode-0.9.11.vsix", b"PK\x03\x04").unwrap();
        let file_mode = std::fs::metadata(&written).unwrap().permissions().mode() & 0o777;
        assert_eq!(file_mode, 0o600);
        // Existing file or symlink is refused (`create_new`), and traversal names are refused.
        assert!(write_staged_vsix(staging.path(), "ragon-vscode-0.9.11.vsix", b"second").is_err());
        std::os::unix::fs::symlink("/dev/null", staging.path().join("ragon-vscode-0.9.12.vsix")).unwrap();
        assert!(write_staged_vsix(staging.path(), "ragon-vscode-0.9.12.vsix", b"via-link").is_err());
        assert!(write_staged_vsix(staging.path(), "../evil.vsix", b"x").is_err());

        // Passing --vsix never removes a predictable `$TMPDIR/ragon-ide-install-<pid>` directory.
        let root = tempfile::tempdir().unwrap();
        let editor = tool(root.path(), "code", "exit 0");
        let vsix = root.path().join("local.vsix");
        std::fs::write(&vsix, b"PK").unwrap();
        let decoy = std::env::temp_dir().join(format!("ragon-ide-install-{}", std::process::id()));
        let created_decoy = std::fs::create_dir(&decoy).is_ok();
        let result = install(Options {
            vsix: Some(vsix),
            editors: vec![editor.to_string_lossy().into_owned()],
            dry_run: false,
        })
        .await;
        let decoy_survived = decoy.exists();
        if created_decoy {
            let _ = std::fs::remove_dir(&decoy);
        }
        result.unwrap();
        if created_decoy {
            assert!(decoy_survived, "--vsix removed an uncreated predictable temp dir");
        }
    }

    #[cfg(unix)]
    #[test]
    fn ide_install_runs_each_editors_install_and_reports_the_ones_that_failed() {
        let root = tempfile::tempdir().unwrap();
        let log = root.path().join("log");
        let good = tool(root.path(), "code", &format!("printf '%s\\n' \"$@\" >> '{}'", log.display()));
        let bad = tool(root.path(), "codium", "exit 3");
        let vsix = root.path().join("ragon-vscode-0.9.11.vsix");
        std::fs::write(&vsix, b"PK").unwrap();
        let editors = vec![
            Editor { name: "code".into(), path: good },
            Editor { name: "codium".into(), path: bad },
            Editor { name: "gone".into(), path: root.path().join("gone") },
        ];
        assert_eq!(install_into(&editors, &vsix), vec!["codium".to_string(), "gone".to_string()]);
        assert_eq!(std::fs::read_to_string(&log).unwrap(), format!("--install-extension\n{}\n--force\n", vsix.display()));
    }

    /// A release as the release job makes it: SHA256SUMS listing every file, signed.
    fn release(key: &SigningKey, files: &[(&str, &[u8])]) -> HashMap<String, Vec<u8>> {
        let sums: String = files.iter().map(|(name, bytes)| format!("{}  {name}\n", hex_sha256(bytes))).collect();
        let mut release: HashMap<String, Vec<u8>> = files.iter().map(|(name, bytes)| (name.to_string(), bytes.to_vec())).collect();
        release.insert(release_signature::SIGNATURE_ASSET.into(), sign(sums.as_bytes(), key, release_signature::RELEASE_NAMESPACE).into_bytes());
        release.insert(release_signature::SUMS_ASSET.into(), sums.into_bytes());
        release
    }

    async fn fetch(release: &HashMap<String, Vec<u8>>, trusted: &[[u8; 32]], asset: &str) -> anyhow::Result<Vec<u8>> {
        let assets: HashMap<String, String> = release.keys().map(|name| (name.clone(), format!("https://x.invalid/{name}"))).collect();
        let download = |name: String| {
            let bytes = release.get(&name).cloned();
            async move { bytes.with_context(|| format!("no {name}")) }
        };
        verified_vsix(&assets, &download, "v0.9.11", asset, trusted).await
    }

    #[test]
    async fn ide_install_takes_the_vsix_only_when_the_signed_sums_list_it() {
        let key = SigningKey::from_bytes(&[1; 32]);
        let trusted = release_signature::parse_keys(&key_line(&key)).unwrap();
        let asset = vsix_asset("0.9.11");
        let good = release(&key, &[(&asset, b"the extension"), ("ragon-x.gz", b"other")]);
        assert_eq!(fetch(&good, &trusted, &asset).await.unwrap(), b"the extension");

        // A .vsix swapped after signing.
        let mut swapped = good.clone();
        swapped.insert(asset.clone(), b"something else".to_vec());
        let error = fetch(&swapped, &trusted, &asset).await.unwrap_err();
        assert!(format!("{error:#}").contains("does not match its checksum"), "{error:#}");

        // Signed by a key Ragon does not trust.
        let attacker = SigningKey::from_bytes(&[9; 32]);
        let forged = release(&attacker, &[(&asset, b"the extension")]);
        let error = fetch(&forged, &trusted, &asset).await.unwrap_err();
        assert!(format!("{error:#}").contains("signature check"), "{error:#}");

        // Unsigned, or carrying no extension, or not listing it.
        let mut unsigned = good.clone();
        unsigned.remove(release_signature::SIGNATURE_ASSET);
        assert!(format!("{:#}", fetch(&unsigned, &trusted, &asset).await.unwrap_err()).contains("not signed"));
        let older = release(&key, &[("ragon-x.gz", b"other")]);
        let error = format!("{:#}", fetch(&older, &trusted, &asset).await.unwrap_err());
        assert!(error.contains("carries no"), "{error}");
        // No release has carried one so far: the command says so, and what to do instead (tracker #4053).
        for text in [error.as_str(), USAGE] {
            assert!(text.to_lowercase().contains("no package of the") && text.contains("comes with Ragon yet") && text.contains("--vsix"), "{text}");
        }
        let mut unlisted = release(&key, &[("ragon-x.gz", b"other")]);
        unlisted.insert(asset.clone(), b"the extension".to_vec());
        assert!(format!("{:#}", fetch(&unlisted, &trusted, &asset).await.unwrap_err()).contains("has no checksum"));
    }

    /// A release server on this machine. It keeps the head of every request; the thread ends with the process.
    fn serve(listener: std::net::TcpListener, tag: &str, files: HashMap<String, Vec<u8>>) -> std::sync::Arc<std::sync::Mutex<Vec<String>>> {
        use std::io::Read;
        let base = format!("http://{}", listener.local_addr().unwrap());
        let assets: Vec<_> = files
            .keys()
            .map(|name| serde_json::json!({ "name": name, "url": format!("{base}/api/{name}"), "browser_download_url": format!("{base}/web/{name}") }))
            .collect();
        let release = serde_json::json!({ "tag_name": tag, "draft": false, "prerelease": false, "assets": assets }).to_string();
        let heads = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let kept = heads.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let mut head = Vec::new();
                let mut byte = [0u8];
                while !head.ends_with(b"\r\n\r\n") && stream.read(&mut byte).unwrap() == 1 {
                    head.push(byte[0]);
                }
                let head = String::from_utf8_lossy(&head).into_owned();
                let path = head.split(' ').nth(1).unwrap_or_default().to_string();
                kept.lock().unwrap().push(head);
                let body = match path.rsplit_once('/') {
                    Some(("/api" | "/web", name)) => files.get(name).cloned(),
                    _ if path.starts_with("/repos/fixture/ragon/releases/") => Some(release.clone().into_bytes()),
                    _ => None,
                };
                let status = if body.is_some() { "200 OK" } else { "404 Not Found" };
                let body = body.unwrap_or_default();
                let _ = write!(stream, "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                let _ = stream.write_all(&body);
            }
        });
        heads
    }

    /// The whole download against a release server of this machine: the address it comes from changes nothing about
    /// the checks, a server that is not GitHub never gets the token, and airgapped on connects to nothing.
    #[test]
    fn ide_install_checks_a_package_from_another_address_like_one_from_github() {
        crate::update::tests::with_update_fixture(
            "ide_install::tests::ide_install_checks_a_package_from_another_address_like_one_from_github",
            || {
                let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
                let download = |listener: &std::net::TcpListener| {
                    let api = format!("http://{}/", listener.local_addr().unwrap());
                    crate::update::TEST_RELEASE_API.with(|base| *base.borrow_mut() = Some(api));
                    let staging = staging_tempdir().unwrap();
                    let result = runtime.block_on(async {
                        tokio::time::timeout(Duration::from_secs(20), download_vsix(staging.path()))
                            .await
                            .unwrap_or_else(|_| Err(anyhow::anyhow!("no answer in 20 seconds: not the address of the test")))
                    });
                    let left = std::fs::read_dir(staging.path()).unwrap().count();
                    let bytes = result.map(|path| std::fs::read(path).unwrap()).map_err(|error| format!("{error:#}"));
                    assert_eq!(left, usize::from(bytes.is_ok()), "a refused package was left behind");
                    bytes
                };
                let key = SigningKey::from_bytes(&[1; 32]);
                release_signature::testing::TEST_KEYS
                    .with(|keys| *keys.borrow_mut() = release_signature::parse_keys(&key_line(&key)).unwrap());
                let tag = RAGON_VERSION.map_or("v0.9.99".to_string(), |version| format!("v{}", version.trim_start_matches('v')));
                let asset = vsix_asset(tag.trim_start_matches('v'));
                let bind = || std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();

                let silent = bind();
                silent.set_nonblocking(true).unwrap();
                // SAFETY: this process runs only this test, and no other thread of it is running yet.
                unsafe { std::env::set_var(ragon_airgapped::ENV_VAR, "on") };
                let error = download(&silent).unwrap_err();
                unsafe { std::env::set_var(ragon_airgapped::ENV_VAR, "off") };
                assert!(error.contains("airgapped is on"), "{error}");
                assert_eq!(silent.accept().unwrap_err().kind(), std::io::ErrorKind::WouldBlock);

                let good = release(&key, &[(&asset, b"the extension")]);
                let mut altered = good.clone();
                altered.insert(asset.clone(), b"something else".to_vec());
                let mut unsigned = good.clone();
                unsigned.remove(release_signature::SIGNATURE_ASSET);
                let mut unlisted = release(&key, &[("ragon-x.gz", b"other")]);
                unlisted.insert(asset.clone(), b"the extension".to_vec());
                let stranger = release(&SigningKey::from_bytes(&[9; 32]), &[(&asset, b"the extension")]);
                for (name, files, refusal) in [
                    ("signed", good, None),
                    ("altered", altered, Some("does not match its checksum")),
                    ("unsigned", unsigned, Some("not signed")),
                    ("signed by a key nobody trusts", stranger, Some("signature check")),
                    ("not in the signed list", unlisted, Some("has no checksum")),
                ] {
                    let listener = bind();
                    let heads = serve(listener.try_clone().unwrap(), &tag, files);
                    let got = download(&listener);
                    match refusal {
                        None => assert_eq!(got.as_deref(), Ok(b"the extension".as_slice()), "{name}"),
                        Some(text) => assert!(got.as_ref().is_err_and(|error| error.contains(text)), "{name}: {got:?}"),
                    }
                    let heads = heads.lock().unwrap();
                    assert!(heads.len() > usize::from(name != "unsigned"), "{name}: {} requests", heads.len());
                    assert!(!heads.iter().any(|head| head.to_ascii_lowercase().contains("authorization")), "{name}: the token was sent");
                }
            },
        );
    }
}
