//! `ragon uninstall [--purge] [--yes]`: removes a release install of the client
//! (specs/DREAMFERENCE_RAGON_WINDOWS_ARM.md §16.4, bug W5 of §23.4).
//!
//! It removes exactly what the release installers write, and only release files by name, so a
//! folder that holds anything else keeps it:
//!
//! - **Windows** (`install.ps1`): the binaries in `%LOCALAPPDATA%\Programs\Ragon\bin` (the
//!   folder of the running `ragon.exe`), that folder's entry in the user's `Path`, and the mDNS
//!   firewall rules whose program is in this install's folders (an Administrator step, as in
//!   `install.ps1`; over SSH it prints the command for an administrator instead). A running `.exe`
//!   cannot delete itself, so a detached PowerShell waits for this process to end and removes the
//!   rest. The desktop app has its own uninstaller (Settings, Apps), and while it is installed its
//!   firewall rules stay; the sandbox accounts stay too, since upstream Codex may use them.
//!   The plugin mirror beside `bin` goes too.
//! - **Linux and macOS** (`install.sh`'s client): the binaries in
//!   `~/.local/share/dreamference/ragon/bin`, its `VERSION`, the plugin mirror, and the links in `~/.local/bin`
//!   that point there (on a Mac the desktop app install.sh put in Applications stays, as on
//!   Windows; the installers' record of it goes once the app is gone). `install.sh` writes no PATH line into a shell's rc file, so there is none to
//!   take out. Which files are the installer's is in the client's install record
//!   (`install_record.rs`); without one only the default folder of a release install is taken.
//!   On a Mac the agent `ragon web start` wrote goes too, and on Windows its task.
//!   A node's `ragon` is part of the node (Night Shift, jobs, the web UI), so a node is
//!   refused. A source build (`ragon-admin codex build`) uses the same folder and stays unless
//!   install.sh recorded it as an installed checkout bundle.
//!
//! **A node, `ragon uninstall --node`** (Linux, opt in with `[features] node_uninstall = true`
//! in the user's Dreamference config): the node's own services first, each through
//! `ragon-admin` and best effort (`node door --remove`, `night disable`, `node disable`, `server stop`,
//! `server remove`),
//! then docs and code runtimes, the installer and admin logs and log salt, and `ragon-admin`'s venv
//! (`RAGON_VENV` or `~/.local/share/dreamference/venv`) with its link in `~/.local/bin`; of a folder only
//! what the installer and the set-ups put there (src/uninstall_venv.rs). The node's identity and this
//! `ragon` go when all of that went: while a step fails they stay, so `--node` can be run again.
//! The model weights and caches (`~/.cache/dreamference`), the Docker images and the host settings
//! `sudo ragon-admin node prepare` made stay: they are not Ragon's alone. On Windows the node is
//! `install.ps1 -Role node -Uninstall`'s (a service, accounts and ACLs: an elevated shell); the
//! command prints that line. A Mac node is src/uninstall_mac.rs's.
//!
//! `~/.ragon` (`CODEX_HOME`: sessions, settings, the remembered node) stays unless `--purge`;
//! another folder that `CODEX_HOME` names stays always, and so does a `~/.ragon` that is a link.
//! The pure parts (rule names, PATH editing, which files are the release's, the scripts) are
//! tested on every platform; only the registry and the spawning are Windows code.

use std::path::Path;
use std::path::PathBuf;

use sha2::Digest;
use sha2::Sha256;

/// Runs uninstall before launcher startup creates a home or temporary helper links.
pub(crate) fn exit_if_requested(command: &clap::Command, argv: &[std::ffi::OsString]) {
    if !argv.iter().skip(1).any(|arg| arg == "uninstall") {
        return;
    }
    // Helper invocations own their arguments, even if a filename is "uninstall".
    let program = argv.first().and_then(|arg| Path::new(arg).file_name()).and_then(|arg| arg.to_str());
    let first = argv.get(1).and_then(|arg| arg.to_str());
    if matches!(program, Some("apply_patch" | "applypatch" | "codex-linux-sandbox" | "codex-execve-wrapper"))
        || first.is_some_and(|arg| arg.starts_with("--codex-run-as-")
            || matches!(arg, "--__codex-windows-mxc" | "--run-as-windows-sandbox"))
    {
        return;
    }
    let args = crate::refine::without_flags(argv.to_vec());
    let compat = crate::compat::flag_value(&args);
    let args = crate::compat::without_flag(args);
    let (args, _) = crate::adapter::without_flag(args);
    let words: Vec<_> = args.iter().skip(1).map(|arg| arg.to_string_lossy().into_owned()).collect();
    let mut command = command.clone();
    command.build();
    if crate::compat_print::is_print(&words, |word| {
        command.find_subcommand(word).is_some() || crate::LAUNCHER_SUBCOMMANDS.contains(&word)
    }) && compat.as_deref().map_or_else(crate::compat::mode_now, |value| {
        crate::compat::Mode::parse(value).unwrap_or(crate::compat::Mode::Off)
    }) == crate::compat::Mode::Claude
    {
        return;
    }
    if let Some(index) = crate::first_command(&command, &words)
        && words[index] == "uninstall"
    {
        std::process::exit(run_cli(&words[index + 1..]));
    }
}

const USAGE: &str = "Usage: ragon uninstall [--purge] [--yes]";
const NODE_USAGE: &str = "Usage: ragon uninstall [--node] [--purge] [--yes]";

fn node_uninstall_enabled() -> bool {
    crate::compat::user_config_file()
        .and_then(|path| std::fs::read_to_string(path).ok())
        .and_then(|text| text.parse::<toml::Table>().ok())
        .and_then(|table| table.get("features")?.get("node_uninstall")?.as_bool())
        .unwrap_or(false)
}

/// Every mDNS firewall rule of an install is named with this prefix (install.ps1).
pub const RULE_PREFIX: &str = "Ragon-mDNS-";

/// What the command line asked for.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Options {
    /// `--node`: also take down the node: Linux's services, `ragon-admin` and its venv and the node
    /// id; a Mac's daemons, root-owned files and account (src/uninstall_mac.rs).
    pub node: bool,
    pub purge: bool,
    pub yes: bool,
}

/// Parses `ragon uninstall`'s arguments; `None` for anything else.
pub fn parse(args: &[String]) -> Option<Options> {
    let mut options = Options::default();
    for arg in args {
        match arg.as_str() {
            "--node" => options.node = true,
            "--purge" => options.purge = true,
            "--yes" | "-y" => options.yes = true,
            _ => return None,
        }
    }
    Some(options)
}

/// The firewall rule of one program (§16.4): the prefix and the first 8 hex digits of the SHA-256
/// of its full path, lowercased, in UTF-8. install.ps1 computes the same in PowerShell
/// (`RuleName`); tests/test_install_ps1.py holds the same examples.
pub fn rule_name(program: &str) -> String {
    let digest = Sha256::digest(program.to_lowercase().as_bytes());
    let hex: String = digest[..4].iter().map(|byte| format!("{byte:02x}")).collect();
    format!("{RULE_PREFIX}{hex}")
}

/// The program names a release installs beside `ragon`, by both installers and `ragon update`.
fn release_names() -> Vec<&'static str> {
    let mut names = vec!["ragon", crate::update::CODE_MODE_HOST];
    names.extend(crate::update::optional_commands());
    names.extend(crate::update::WINDOWS_SANDBOX_HELPERS);
    // Listed in §16.2; no release carries it yet, and one that does must not leave it behind.
    names.push("codex-windows-sandbox-service");
    names
}

/// The release's file names with this platform's suffix (`.exe` on Windows).
pub fn release_files(exe_suffix: &str) -> Vec<String> {
    let advisor = (cfg!(target_os = "linux") && exe_suffix.is_empty()).then_some(crate::update::ADVISOR_COMMAND);
    release_names().into_iter().chain(advisor).map(|name| format!("{name}{exe_suffix}")).collect()
}

/// Whether a file in the install folder is the release's: one of `files`, or what an install or an
/// update left of one (`<name>.old` and `<name>.<n>.old` moved aside on Windows, `.<name>.update`
/// staged by `ragon update`, `.<name>.new` staged by install.sh).
pub fn is_release_file(file: &str, files: &[String]) -> bool {
    files.iter().any(|name| {
        if file == name || file == format!(".{name}.update") || file == format!(".{name}.new") {
            return true;
        }
        let Some(middle) = file.strip_prefix(name.as_str()).and_then(|rest| rest.strip_suffix(crate::update::OLD_SUFFIX)) else {
            return false;
        };
        middle.is_empty() || middle.strip_prefix('.').is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
    })
}

/// Expands `%NAME%` in a PATH entry as Windows does, leaving a name `lookup` does not know as written.
pub fn expand_vars(text: &str, lookup: impl Fn(&str) -> Option<String>) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(start) = rest.find('%') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        match after.find('%') {
            Some(end) if end > 0 => match lookup(&after[..end]) {
                Some(value) => {
                    out.push_str(&value);
                    rest = &after[end + 1..];
                }
                None => {
                    out.push('%');
                    rest = after;
                }
            },
            _ => {
                out.push('%');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

/// One PATH entry as compared: expanded, unquoted, without a trailing separator, `/` as `\`, and
/// lowercased, since Windows paths ignore case.
fn path_key(entry: &str) -> String {
    entry.trim().trim_matches('"').replace('/', "\\").trim_end_matches('\\').to_lowercase()
}

/// The user's PATH value, as stored (`%VARS%` unexpanded), without every entry naming `dir`; the
/// other entries stay exactly as written, in order. `None` when no entry names it, so nothing is
/// written.
pub fn path_without(value: &str, dir: &str, lookup: impl Fn(&str) -> Option<String>) -> Option<String> {
    let wanted = path_key(dir);
    if wanted.is_empty() {
        return None;
    }
    let entries: Vec<&str> = value.split(';').collect();
    let kept: Vec<&str> = entries.iter().copied().filter(|entry| path_key(&expand_vars(entry, &lookup)) != wanted).collect();
    (kept.len() != entries.len()).then(|| kept.join(";"))
}

/// A PowerShell single-quoted string.
fn quoted(text: &str) -> String {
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

/// The PowerShell that removes the mDNS rules whose program is in one of `dirs`, whatever their
/// name, as install.ps1 does before it adds its own.
/// One line, so it is also what an administrator pastes.
pub fn firewall_command(dirs: &[PathBuf]) -> String {
    let mine: Vec<String> = dirs
        .iter()
        .map(|dir| quoted(&format!("{}\\", dir.to_string_lossy().trim_end_matches('\\'))))
        .collect();
    format!(
        "$Mine = @({}); Get-NetFirewallRule | Where-Object {{ $_.Name -like '{RULE_PREFIX}*' }} | Where-Object {{ $Program = [string]($_ | Get-NetFirewallApplicationFilter).Program; @($Mine | Where-Object {{ $Program.StartsWith($_, 'OrdinalIgnoreCase') }}).Count -gt 0 }} | Remove-NetFirewallRule -ErrorAction Stop",
        mine.join(", ")
    )
}

/// The PowerShell that removes what install.ps1's Administrator step left under Program Files: a folder for
/// each run, with its log. One of the last hour may be another user's that still runs, so it stays. Logs that
/// cannot be removed fail nothing: the next install.ps1 tries again. Only in a folder that is as the step
/// makes it (`Closed` in install.ps1): one that others can change is not Ragon's, so nothing goes from it.
pub fn raised_step_command() -> String {
    "$Steps = Join-Path ([Environment]::GetFolderPath('ProgramFiles')) 'Ragon Setup'; $Admins = @('S-1-5-18', 'S-1-5-32-544'); $Closed = try { $Item = Get-Item -Force -LiteralPath $Steps -ErrorAction Stop; $List = Get-Acl -LiteralPath $Steps -ErrorAction Stop; $Kind = [Security.Principal.SecurityIdentifier]; $Rules = @($List.GetAccessRules($true, $true, $Kind)); $Item.PSIsContainer -and -not ($Item.Attributes -band [IO.FileAttributes]::ReparsePoint) -and $List.AreAccessRulesProtected -and ($Admins -contains $List.GetOwner($Kind).Value) -and ($Rules.Count -gt 0) -and (@($Rules | Where-Object { ($Admins -notcontains $_.IdentityReference.Value) -and (([string]$_.AccessControlType -ne 'Allow') -or ([int]$_.FileSystemRights -band -bnot 0x1200A9)) }).Count -eq 0) } catch { $false }; if ($Closed) { Get-ChildItem -LiteralPath $Steps -Directory | Where-Object { $_.Name -match '^[0-9a-f]{32}$' -and $_.CreationTime -lt (Get-Date).AddHours(-1) } | Remove-Item -Recurse -Force -ErrorAction SilentlyContinue; if (-not (Get-ChildItem -LiteralPath $Steps -Force)) { Remove-Item -LiteralPath $Steps -ErrorAction SilentlyContinue } }".to_string()
}

/// What `powershell.exe -EncodedCommand` takes: the script in UTF-16LE, in base64. No quoting of
/// a command line can then go wrong.
pub fn encoded(script: &str) -> String {
    use base64::Engine;
    let bytes: Vec<u8> = script.encode_utf16().flat_map(u16::to_le_bytes).collect();
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

/// The first statement of every script the uninstaller runs: the PowerShell's own modules, nothing else.
const OWN_MODULES: &str = "$env:PSModulePath = Join-Path $PSHOME 'Modules'; ";

/// The PowerShell of the system folder `system`, about to run `script`, with its own modules. A name alone
/// is looked up beside ragon.exe and in the user's `Path`, where the user can put another.
///
/// Windows PowerShell 5.1 puts `%ProgramFiles%\WindowsPowerShell\Modules` in front of the inherited
/// `PSModulePath` when it starts (folders a plain user cannot write to, but the list is no longer ours), so the
/// script sets the variable itself as its first statement, as the raised one does: only `$PSHOME\Modules` is searched.
pub fn system_powershell(system: &Path, script: &str) -> std::process::Command {
    let home = system.join("WindowsPowerShell").join("v1.0");
    let mut shell = std::process::Command::new(home.join("powershell.exe"));
    shell.args(["-NoProfile", "-NonInteractive", "-EncodedCommand", &encoded(&format!("{OWN_MODULES}{script}"))]).env("PSModulePath", home.join("Modules"));
    shell
}

/// Exit codes of [`elevation_script`].
pub const ELEVATED_DONE: i32 = 0;
pub const ELEVATED_FAILED: i32 = 1;
pub const NO_DESKTOP: i32 = 3;
pub const DECLINED: i32 = 4;

/// Runs `command` with Administrator rights the way install.ps1 does: directly in an elevated
/// process, through the UAC prompt in a desktop session, and not at all in a session with no
/// desktop (SSH, a service: session 0), where the prompt cannot appear (W7). The PowerShell and its modules
/// are the system's own, by their full path: a name alone is looked up where the user can put another.
/// The encoded command is in it once: encoded again, it has to fit Windows's longest command line.
pub fn elevation_script(command: &str) -> String {
    let inner = format!("$env:PSModulePath = Join-Path $PSHOME 'Modules'; $ErrorActionPreference = 'Stop'; try {{ {command}; exit {ELEVATED_DONE} }} catch {{ exit {ELEVATED_FAILED} }}");
    format!(
        "$Shell = Join-Path ([Environment]::SystemDirectory) 'WindowsPowerShell\\v1.0\\powershell.exe'\n\
         $Principal = New-Object Security.Principal.WindowsPrincipal([Security.Principal.WindowsIdentity]::GetCurrent())\n\
         $Code = '{code}'\n\
         if ($Principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {{ & $Shell -NoProfile -NonInteractive -EncodedCommand $Code; exit $LASTEXITCODE }}\n\
         if (-not [Environment]::UserInteractive) {{ exit {NO_DESKTOP} }}\n\
         try {{ $Run = Start-Process -FilePath $Shell -ArgumentList ('-NoProfile -NonInteractive -EncodedCommand ' + $Code) -Verb RunAs -Wait -PassThru -WindowStyle Hidden; exit $Run.ExitCode }} catch {{ exit {DECLINED} }}\n",
        code = encoded(&inner)
    )
}

/// Whether two paths lead to one folder, as the system resolves them: letter case, slashes, a trailing
/// separator, a `\\?\` prefix and short names are its business. A path it cannot resolve is no proof.
fn same_folder(a: &Path, b: &Path) -> bool {
    matches!((a.canonicalize(), b.canonicalize()), (Ok(a), Ok(b)) if a == b)
}

/// Whether the last name of `path` is itself a link (on Windows a junction too). With a trailing separator
/// the system would look at what the link leads to, so that goes first.
fn is_link(path: &Path) -> bool {
    std::fs::symlink_metadata(path.components().collect::<PathBuf>()).is_ok_and(|meta| meta.is_symlink())
}

/// Whether `path` itself is a folder: no link to one, and no file.
fn is_real_folder(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|meta| meta.is_dir())
}

/// Whether `--purge` may remove this `CODEX_HOME`: only `~/.ragon` itself, a real folder, is Ragon's alone. A
/// folder that the variable names, or that a link leads to, may be Codex's own, or shared (tracker #1722).
pub fn is_ragons_home(home: Option<&Path>, codex_home: &Path) -> bool {
    home.map(|home| home.join(".ragon")).is_some_and(|own| is_real_folder(&own) && !is_link(codex_home) && same_folder(&own, codex_home))
}

/// What `--purge` removes of `CODEX_HOME` and `~/.ragon`, and the `Kept:` lines for what stays: each folder
/// that is there is named once, however the variable spells it.
pub fn purge_choice(home: Option<&Path>, codex_home: Option<&Path>, purge: bool) -> (Option<PathBuf>, Vec<String>) {
    let own = home.map(|home| home.join(".ragon"));
    let ours = codex_home.is_some_and(|dir| is_ragons_home(home, dir));
    if let Some(own) = own.as_ref().filter(|_| ours) {
        return if purge { (Some(own.clone()), Vec::new()) } else { (None, vec![format!("Kept: {} (sessions, settings; --purge removes it).", own.display())]) };
    }
    let mut lines = Vec::new();
    // A path that cannot be looked at is named: only one that is not there leaves nothing to keep.
    let there = |path: &Path| !matches!(std::fs::symlink_metadata(path), Err(error) if error.kind() == std::io::ErrorKind::NotFound);
    let own = own.filter(|own| there(own));
    // The two are one folder, or one name: said once, under the name it has in the home folder.
    let one = codex_home.zip(own.as_deref()).is_some_and(|(dir, own)| dir == own || same_folder(dir, own));
    if let Some(dir) = codex_home.filter(|dir| !one && there(dir)) {
        lines.push(format!("Kept: {} (it may not be Ragon's alone: --purge removes only ~/.ragon, when that is a real folder and CODEX_HOME names no other).", dir.display()));
    }
    if let Some(own) = own.filter(|_| purge || one) {
        let why = if is_link(&own) {
            "a link, which --purge does not follow; look where it leads, and remove by hand what is yours"
        } else if !is_real_folder(&own) {
            "not a folder, so not what Ragon made; look at it, and remove it by hand if it is yours"
        } else if one {
            "CODEX_HOME reaches it through a link, so --purge does not remove it; remove it by hand if it is yours"
        } else {
            "--purge did not remove it: CODEX_HOME names another folder; remove it by hand if it is yours"
        };
        lines.push(format!("Kept: {} ({why}).", own.display()));
    }
    (None, lines)
}

/// The PowerShell a detached process runs once `pid` (this `ragon`) has exited: it removes the
/// files left in `dir` (the running `ragon.exe` at least), `dir` and `parent` when empty, and
/// `purge` with everything in it, and writes what it could not remove to `log`.
pub fn cleanup_script(pid: u32, dir: &Path, files: &[String], parent: Option<&Path>, purge: Option<&Path>, log: &Path) -> String {
    let mut lines = vec![
        format!("Wait-Process -Id {pid} -Timeout 120 -ErrorAction SilentlyContinue"),
        "Start-Sleep -Milliseconds 500".to_string(),
        "$Left = @()".to_string(),
        format!("$Dir = {}", quoted(&dir.to_string_lossy())),
    ];
    for file in files {
        lines.push(format!(
            "$File = Join-Path $Dir {}; if (Test-Path -LiteralPath $File) {{ Remove-Item -LiteralPath $File -Force -ErrorAction SilentlyContinue; if (Test-Path -LiteralPath $File) {{ $Left += $File }} }}",
            quoted(file)
        ));
    }
    // `ragon update` leaves its lock there: it goes when nothing else stays.
    lines.push(format!(
        "$Lock = Join-Path $Dir {}; if ((Test-Path -LiteralPath $Lock) -and @(Get-ChildItem -LiteralPath $Dir -Force).Count -eq 1) {{ Remove-Item -LiteralPath $Lock -Force -ErrorAction SilentlyContinue }}",
        quoted(crate::update::DESTINATION_LOCK_FILE)
    ));
    lines.push("if ((Test-Path -LiteralPath $Dir) -and -not (Get-ChildItem -LiteralPath $Dir -Force)) { Remove-Item -LiteralPath $Dir -Force -ErrorAction SilentlyContinue }".to_string());
    if let Some(parent) = parent {
        lines.push(format!(
            "$Parent = {}; if ((Test-Path -LiteralPath $Parent) -and -not (Get-ChildItem -LiteralPath $Parent -Force)) {{ Remove-Item -LiteralPath $Parent -Force -ErrorAction SilentlyContinue }}",
            quoted(&parent.to_string_lossy())
        ));
    }
    if let Some(home) = purge {
        lines.push(format!(
            "$Home2 = {}; if (Test-Path -LiteralPath $Home2) {{ Remove-Item -LiteralPath $Home2 -Recurse -Force -ErrorAction SilentlyContinue; if (Test-Path -LiteralPath $Home2) {{ $Left += $Home2 }} }}",
            quoted(&home.to_string_lossy())
        ));
    }
    lines.push(format!(
        "if ($Left.Count -gt 0) {{ Set-Content -LiteralPath {} -Value $Left -Encoding UTF8 }}",
        quoted(&log.to_string_lossy())
    ));
    lines.join("\n") + "\n"
}

/// The links in `link_dir` that point into `bin` under one of `names` (install.sh's, and
/// `ragon update`'s): the ones to remove. A real file of that name, or a link elsewhere, is not ours.
pub fn links_into(link_dir: &Path, bin: &Path, names: &[String]) -> Vec<PathBuf> {
    let resolved_bin = bin.canonicalize().unwrap_or_else(|_| bin.to_path_buf());
    names
        .iter()
        .map(|name| link_dir.join(name))
        .filter(|link| {
            link.is_symlink()
                && std::fs::read_link(link).is_ok_and(|target| {
                    let target = if target.is_absolute() { target } else { link_dir.join(target) };
                    let parent = target.parent().map(Path::to_path_buf).unwrap_or_default();
                    parent == bin || parent.canonicalize().is_ok_and(|parent| parent == resolved_bin)
                })
        })
        .collect()
}

/// The installers' record of the desktop app beside `bin` (`update::APP_RECORD`, which `ragon update`
/// reads): the record's path, and the app it names when that is still there. The app has its own way
/// out (Settings > Apps on Windows, the Trash on a Mac), so a present app and its record stay; the
/// record of an app that is gone goes with the client.
pub fn app_record(bin: &Path) -> Option<(PathBuf, Option<PathBuf>)> {
    let record = bin.parent()?.join(crate::update::APP_RECORD);
    let text = std::fs::read_to_string(&record).ok()?;
    let app = crate::update::parse_app_record(&text).map(|parsed| parsed.path).filter(|path| path.exists());
    Some((record, app))
}

/// The desktop app's folder as its installer registered it (or its one place), for `ragon app`.
#[cfg(windows)]
pub fn registered_app_dir() -> Option<PathBuf> {
    platform::app_dir()
}

/// The plugin mirror the installers and the updater put beside `bin`, and the copies that cut-off ones
/// left there (tracker #1673): each update stages under a name of its own.
pub(crate) fn mirror_files(bin: &Path) -> Vec<PathBuf> {
    let staged = crate::update::PLUGIN_MIRROR_STAGE;
    let is_mirror = |name: &str| {
        name == crate::update::PLUGIN_MIRROR_ASSET
            || name.strip_prefix(staged).is_some_and(|rest| rest.is_empty() || rest.starts_with('.'))
    };
    let mut found: Vec<PathBuf> = bin
        .parent()
        .and_then(|dir| std::fs::read_dir(dir).ok())
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.file_name().to_str().is_some_and(is_mirror))
        .map(|entry| entry.path())
        .filter(|file| file.is_file())
        .collect();
    found.sort();
    found
}

/// The release files present in `dir`, by file name, sorted.
pub fn release_files_in(dir: &Path, files: &[String]) -> Vec<String> {
    let mut found: Vec<String> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| is_release_file(name, files))
        .collect();
    found.sort();
    found
}

/// Why this `ragon` cannot uninstall itself: an unstamped build in a shared install location
/// without installer ownership, a binary outside an installer's `bin` folder, or a node.
pub fn refusal(version: Option<&str>, bin: &Path, is_node: bool, refuse_source_build: bool) -> Option<String> {
    if refuse_source_build && version.is_none_or(str::is_empty) {
        return Some(format!(
            "this ragon was built from source (`ragon-admin codex build`), not installed from a release; its files in {} belong to that build, so `ragon uninstall` leaves them",
            bin.display()
        ));
    }
    if bin.file_name().is_none_or(|name| !name.eq_ignore_ascii_case("bin")) {
        return Some(format!("{} is not an installer's bin folder; remove this ragon by hand", bin.display()));
    }
    if is_node {
        return Some(
            "this machine is a Ragon node (it has ~/.config/dreamference/node-id): its ragon is part of the node \
             (Night Shift, jobs, the web UI), so `ragon uninstall` removes client installs only"
                .to_string(),
        );
    }
    None
}

/// Performs the administrator steps in the Windows client uninstall after confirmation.
#[cfg(any(windows, test))]
fn windows_client_admin_cleanup(
    rule_dirs: &[PathBuf],
    run_elevated: impl Fn(&str) -> Result<(), String>,
    left: &mut Vec<String>,
) {
    let command = format!("{}; {}", firewall_command(rule_dirs), raised_step_command());
    match run_elevated(&command) {
        Ok(()) => println!("✅ Firewall: this install's mDNS rules removed."),
        Err(why) => {
            println!("⚠️  Firewall: {why}. An administrator removes this install's rules with, in an Administrator PowerShell:");
            println!("   {command}");
            left.push("the mDNS firewall rules (the command above)".to_string());
        }
    }
}

fn client_refusal(version: Option<&str>, exe: &Path, bin: &Path, is_node: bool) -> Option<String> {
    #[cfg(not(windows))]
    {
        let installed_bundle = version.is_none_or(str::is_empty) && platform::recorded_checkout_bundle(exe, bin);
        refusal(version, bin, is_node, !installed_bundle).or_else(|| platform::not_an_install(bin))
    }
    #[cfg(windows)]
    {
        let _ = exe;
        refusal(version, bin, is_node, false)
    }
}

/// What `--node` says on Windows, where the node is the installer's.
#[cfg(any(windows, test))]
const WINDOWS_NODE: &str = "❌ A Windows node is removed by its installer, from an elevated shell (it takes down the service, \
its firewall rules and accounts): install.ps1 -Role node -Uninstall (add -RemoveData to delete the node's data too).";

/// Validates the Windows route before any uninstall work starts.
#[cfg(any(windows, test))]
fn windows_uninstall_refusal(explicit_node: bool, exe: &Path, node_root: Option<&Path>) -> Option<&'static str> {
    (explicit_node || node_root.is_some_and(|root| crate::node_update::launcher_is_under(exe, root))).then_some(WINDOWS_NODE)
}

/// Runs `ragon uninstall …` and returns the exit code.
pub fn run_cli(args: &[String]) -> i32 {
    let help = crate::help::requested(args);
    let Some(options) = parse(args).filter(|_| !help) else {
        println!("{}", if node_uninstall_enabled() { NODE_USAGE } else { USAGE });
        println!("Removes this Ragon install; --purge also removes ~/.ragon (sessions, settings); --yes asks nothing.");
        return if help { 0 } else { 2 };
    };
    if options.node && !node_uninstall_enabled() {
        eprintln!("❌ ragon uninstall: --node is disabled. To enable it, set node_uninstall = true under [features] in ~/.config/dreamference/config.toml.");
        return 2;
    }
    let Ok(exe) = std::env::current_exe() else {
        eprintln!("❌ ragon uninstall: could not find the running ragon");
        return 1;
    };
    let exe = resolved_exe(&exe);
    let Some(bin) = exe.parent().map(Path::to_path_buf) else {
        eprintln!("❌ ragon uninstall: {} has no folder", exe.display());
        return 1;
    };
    #[cfg(unix)]
    if options.node && let Some(mac) = mac::Mac::here() {
        return uninstall_mac_node(&mac, args, &options, &exe, bin);
    }
    let is_node = !cfg!(windows) && ragon_node_locator::is_node();
    #[cfg(windows)]
    let node_root = std::env::var_os("ProgramFiles").filter(|base| !base.is_empty()).map(|base| PathBuf::from(base).join("Ragon"));
    #[cfg(windows)]
    if let Some(reason) = windows_uninstall_refusal(options.node, &exe, node_root.as_deref()) {
        eprintln!("{reason}");
        return 2;
    }
    if options.node && !is_node {
        #[cfg(target_os = "linux")]
        if ragon_node_locator::home_dir().as_deref().is_some_and(venv::unfinished_node_install) {
            eprintln!("❌ Not uninstalled: the first node install did not finish. Run the node installer again with the same options, then retry `ragon uninstall --node`.");
            return 1;
        }
        eprintln!("❌ Not uninstalled: this machine is not a Ragon node (no ~/.config/dreamference/node-id); `ragon uninstall` removes the client.");
        return 1;
    }
    let undo = match crate::update_rollback::undo_before_uninstall() {
        Ok(undo) => undo,
        Err(reason) => {
            eprintln!("❌ Not uninstalled: {reason}.");
            return 1;
        }
    };
    let bin = undo.as_ref().map_or(bin, |undo| undo.client.clone());
    if let Some(reason) = client_refusal(crate::update::RAGON_VERSION, &exe, &bin, is_node && !options.node) {
        eprintln!("❌ Not uninstalled: {reason}.");
        return 1;
    }
    if let Some(undo) = undo {
        return undo.then_uninstall(args, options.yes, ragon_update_rollback::is_administrator());
    }
    let codex_home = ragon_node_locator::codex_home();
    platform::run(&options, &exe, &bin, codex_home.as_deref())
}

/// `--node` on a Mac: the node, then this user's client. The node's own ragon, which goes with the
/// node, can do the first half alone (the client may be gone already).
#[cfg(unix)]
fn uninstall_mac_node(mac: &mac::Mac, args: &[String], options: &Options, exe: &Path, bin: PathBuf) -> i32 {
    let undo = match crate::update_rollback::undo_before_uninstall() {
        Ok(undo) => undo,
        Err(reason) => {
            eprintln!("❌ Not uninstalled: {reason}.");
            return 1;
        }
    };
    let bin = &undo.as_ref().map_or(bin, |undo| undo.client.clone());
    let codex_home = ragon_node_locator::codex_home();
    let nodes_own = bin.starts_with(resolved_exe(&mac.prefix));
    let refused = (!nodes_own)
        .then(|| client_refusal(crate::update::RAGON_VERSION, exe, bin, false))
        .flatten();
    if let Some(reason) = refused {
        eprintln!("❌ Not uninstalled: {reason}.");
        return 1;
    }
    // The daemons run the kept versions there, so their set-up goes first and the installed client goes on.
    if let Some(undo) = undo {
        return undo.then_uninstall(args, options.yes, ragon_update_rollback::is_administrator());
    }
    let home = ragon_node_locator::home_dir();
    let client = (!nodes_own).then(|| {
        let mut lines: Vec<String> =
            platform::client_files(home.as_deref(), bin).iter().map(|file| format!("{} (this user's client)", file.display())).collect();
        if let Some(settings) = codex_home.as_deref().filter(|dir| options.purge && is_ragons_home(home.as_deref(), dir)) {
            lines.push(format!("{} (--purge: sessions, settings, the remembered node)", settings.display()));
        }
        lines.join("\n")
    });
    if let Some(code) = mac::run(mac, options, exe, client.as_deref()) {
        return code;
    }
    // Agreed to above, with the node.
    let client = Options { node: false, yes: true, ..*options };
    platform::run(&client, exe, bin, codex_home.as_deref())
}

/// The running `ragon` as the install folder holds it. On macOS `current_exe` is the path as invoked,
/// `~/.local/bin/ragon` when run through install.sh's link, so links are resolved there (and on
/// Linux, where it changes nothing). On Windows the path stays as written, without the `\\?\` a
/// resolution would add: the rule names and the Path entry are of install.ps1's form.
pub fn resolved_exe(exe: &Path) -> PathBuf {
    if cfg!(windows) { strip_verbatim(exe) } else { exe.canonicalize().unwrap_or_else(|_| exe.to_path_buf()) }
}

/// `\\?\C:\…` as `C:\…`: the form install.ps1 wrote, which the rule names and PATH entries are of.
pub fn strip_verbatim(path: &Path) -> PathBuf {
    let text = path.to_string_lossy();
    match text.strip_prefix(r"\\?\") {
        Some(rest) if !rest.starts_with("UNC\\") => PathBuf::from(rest),
        _ => path.to_path_buf(),
    }
}

/// Shows what is about to be removed and asks; without a terminal the answer has to be `--yes`.
fn confirmed(plan: &[String], yes: bool) -> Result<bool, String> {
    use std::io::IsTerminal;
    println!("ragon uninstall will remove:");
    for line in plan {
        println!("  {line}");
    }
    if yes {
        return Ok(true);
    }
    if !std::io::stdin().is_terminal() {
        return Err("Not uninstalled: nobody to ask. Run it again with --yes after reading the above.".to_string());
    }
    print!("Remove Ragon? [y/N] ");
    let _ = std::io::Write::flush(&mut std::io::stdout());
    let mut answer = String::new();
    std::io::stdin().read_line(&mut answer).map_err(|error| error.to_string())?;
    Ok(matches!(answer.trim().to_ascii_lowercase().as_str(), "y" | "yes"))
}

/// Asks, and says why nothing happened when the answer is no.
fn go_ahead(plan: &[String], yes: bool) -> Option<i32> {
    match confirmed(plan, yes) {
        Ok(true) => None,
        Ok(false) => {
            println!("Nothing removed.");
            Some(1)
        }
        Err(message) => {
            eprintln!("{message}");
            Some(1)
        }
    }
}

#[cfg(unix)]
#[path = "uninstall_mac.rs"]
mod mac;

#[cfg(not(windows))]
#[path = "uninstall_venv.rs"]
mod venv;

#[cfg(not(windows))]
#[path = "uninstall_units.rs"]
mod units;

#[cfg(not(windows))]
mod platform {
    use super::*;
    use crate::install_record::{self, Made, Record};

    /// install.sh's client: links, binaries, `VERSION`, the folders when empty; `~/.ragon` with
    /// `--purge`.
    pub fn run(options: &Options, _exe: &Path, bin: &Path, codex_home: Option<&Path>) -> i32 {
        let paths = UninstallPaths {
            state_home: env_path("XDG_STATE_HOME"),
            venv: env_path("RAGON_VENV"),
            system_trust: crate::remote_join::system_store()
                .as_ref()
                .and_then(crate::remote_join::untrust_lines),
            watchdog: watchdog_program(),
            systemctl: ragon_safegit::programs::find("systemctl").ok(),
            docker: ragon_safegit::programs::find("docker").ok(),
        };
        run_with_paths(ragon_node_locator::home_dir().as_deref(), options, bin, codex_home, paths)
    }

    #[derive(Default)]
    struct UninstallPaths {
        state_home: Option<PathBuf>,
        venv: Option<PathBuf>,
        system_trust: Option<(String, String)>,
        /// Root's copy of the primary's watchdog, and the program that gives root's rights.
        watchdog: Option<(PathBuf, PathBuf)>,
        /// `systemctl` and `docker`, for the user units and containers that no `ragon-admin` step takes down.
        systemctl: Option<PathBuf>,
        docker: Option<PathBuf>,
    }

    fn watchdog_program() -> Option<(PathBuf, PathBuf)> {
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        let program = PathBuf::from(ragon_primary_watchdog::service::PROGRAM);
        program.is_file().then(|| ("sudo".into(), program))
    }

    /// The watchdog removes its own service. With `--yes` nothing is asked: a sudo that wants a
    /// password is a refused one.
    fn remove_watchdog(sudo: &Path, program: &Path, options: &Options) -> Option<String> {
        let purge = options.purge.then_some("--purge");
        let done = ragon_safegit::programs::given(sudo).and_then(|mut command| {
            command.args(options.yes.then_some("-n")).arg(program).arg("uninstall").args(purge).status()
        });
        let why = match done {
            Ok(status) if status.success() => return None,
            Ok(_) => "it was not removed".to_string(),
            Err(error) => error.to_string(),
        };
        let words = format!("sudo {} uninstall {}", program.display(), purge.unwrap_or_default());
        Some(format!("the primary's watchdog: {why}; remove it with: {}", words.trim_end()))
    }

    fn env_path(name: &str) -> Option<PathBuf> {
        std::env::var_os(name).filter(|dir| !dir.is_empty()).map(PathBuf::from)
    }

    /// The client's install record, which install.sh writes beside `bin`; `None` for an install of before it.
    fn client_record(bin: &Path) -> Result<Option<Record>, String> {
        let path = bin.with_file_name(install_record::NAME);
        let bad = |why: String| format!("{}: {why}", path.display());
        match std::fs::symlink_metadata(&path) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Ok(meta) if meta.is_file() => {
                let text = std::fs::read_to_string(&path).map_err(|error| bad(error.to_string()))?;
                Record::parse(&text).map(Some).map_err(bad)
            }
            Ok(_) => Err(bad("it is not a file".into())),
            Err(error) => Err(bad(error.to_string())),
        }
    }

    /// The installer writes both the checkout tag and checksums for it and the launcher.
    /// A source build alone, including one over a changed launcher, has no matching receipt.
    pub fn recorded_checkout_bundle(exe: &Path, bin: &Path) -> bool {
        let version = bin.with_file_name("VERSION");
        if exe != bin.join("ragon") || !std::fs::symlink_metadata(&version).is_ok_and(|meta| meta.is_file()) {
            return false;
        }
        let Ok(tag) = std::fs::read_to_string(&version) else { return false };
        if !tag.trim_end().strip_prefix("this-").is_some_and(|suffix| !suffix.is_empty() && !suffix.contains(char::is_whitespace)) {
            return false;
        }
        let Ok(Some(record)) = client_record(bin) else { return false };
        let made = record.made(Path::new(""));
        [(exe, "bin/ragon"), (version.as_path(), "VERSION")].into_iter().all(|(path, field)| {
            matches!(made.get(Path::new(field)), Some(Made::File(sums)) if install_record::sha256(path).is_ok_and(|sum| sums.contains(&sum)))
        })
    }

    /// Why `bin` is not install.sh's folder: a package manager's or a hand-made `bin` also holds a
    /// release's `ragon`, beside files that are not this install's. install.sh keeps a record of its own.
    /// An install of before it is known by its place, which nothing else uses, and by the `VERSION` that
    /// install.sh wrote last, one word: the release's tag, `bundle`, or `this-` and more for a build copied
    /// from another node. Elsewhere such a `VERSION` says nothing: other packages have one too.
    pub fn not_an_install(bin: &Path) -> Option<String> {
        match client_record(bin) {
            Ok(Some(record)) if record.path_of("root", "prefix").is_some() => {
                return Some("this is the Mac node's ragon; use `ragon uninstall --node` to remove the node".into());
            }
            Ok(Some(_)) => return None,
            Ok(None) => {}
            Err(why) => return Some(why),
        }
        let version = bin.with_file_name("VERSION");
        let ours = bin.ends_with("dreamference/ragon/bin")
            && std::fs::symlink_metadata(&version).is_ok_and(|meta| meta.is_file())
            && std::fs::read_to_string(&version).is_ok_and(|text| text.split_whitespace().count() == 1);
        (!ours).then(|| {
            format!("{} was not made by install.sh, as far as its files show (it has no install record); remove this ragon with what installed it, or by hand", bin.display())
        })
    }

    /// What of a client is install.sh's, and what has a name of a release's but is not.
    pub struct Client {
        /// The names in `bin` that go.
        pub present: Vec<String>,
        /// `VERSION` and the record, which go last: they say whose the folder is.
        pub last: Vec<PathBuf>,
        /// The rest, with why each stays.
        pub kept: Vec<(PathBuf, &'static str)>,
    }

    /// The lock of the install folder (`bin/.install.lock`), made when there is none and taken without waiting;
    /// `true` with it when this run made the file. `None`: there is no lock to take (a link or a folder is there,
    /// or none can be made, where no file can be removed either). An error when an update or a repair holds it.
    fn lock_install_folder(bin: &Path) -> Result<Option<(std::fs::File, bool)>, String> {
        use std::io::ErrorKind;
        use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
        use std::os::unix::io::AsRawFd;
        let path = bin.join(crate::update::DESTINATION_LOCK_FILE);
        let fail = |error: std::io::Error| format!("{}: {error}", path.display());
        loop {
            let new = match std::fs::symlink_metadata(&path) {
                Ok(meta) if meta.is_file() => false,
                Ok(_) => return Ok(None),
                Err(error) if error.kind() == ErrorKind::NotFound => true,
                Err(error) => return Err(fail(error)),
            };
            let mut open = std::fs::OpenOptions::new();
            open.write(true).create(true).truncate(false).mode(0o600).custom_flags(libc::O_NOFOLLOW);
            let file = match open.open(&path) {
                Ok(file) => file,
                Err(error) if new && matches!(error.kind(), ErrorKind::NotFound | ErrorKind::PermissionDenied) => return Ok(None),
                Err(error) => return Err(fail(error)),
            };
            // SAFETY: `file` owns a live descriptor; the advisory lock goes with it.
            while unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
                let error = std::io::Error::last_os_error();
                match error.kind() {
                    ErrorKind::Interrupted => continue,
                    ErrorKind::WouldBlock => return Err(format!("{} is held: ragon update is running", path.display())),
                    _ => return Err(fail(error)),
                }
            }
            // Another uninstall may have unlinked the file between the open and the lock: a lock of a file that is
            // not there any more holds nobody off.
            let held = file.metadata().map_err(fail)?;
            if std::fs::symlink_metadata(&path).is_ok_and(|now| (now.dev(), now.ino()) == (held.dev(), held.ino())) {
                return Ok(Some((file, new)));
            }
        }
    }

    /// The client's files by the install record: a program goes when its content is one that Ragon put there.
    /// Without a record the folder is install.sh's own ([`not_an_install`]), and the names are enough; so
    /// they are for what a record that an update began (`older`) does not name.
    pub fn client(bin: &Path) -> Client {
        let version = bin.with_file_name("VERSION");
        let files = release_files("");
        let mut client = Client { present: Vec::new(), last: Vec::new(), kept: Vec::new() };
        let record = client_record(bin).ok().flatten();
        let older = record.as_ref().is_some_and(|record| record.value_of("older").is_some());
        let made = record.map(|record| record.made(Path::new("")));
        // The content of `file`, noted for the name `noted` in the install folder.
        let ours = |file: &Path, noted: &str| match made.as_ref().map(|made| made.get(Path::new(noted))) {
            None => Ok(()),
            Some(Some(Made::File(sums))) if install_record::sha256(file).is_ok_and(|sum| sums.contains(&sum)) => Ok(()),
            Some(Some(_)) => Err("changed since the install"),
            Some(None) if older => Ok(()),
            Some(None) => Err("not in the install record"),
        };
        for name in release_files_in(bin, &files) {
            // What an install or an update that was cut short staged for a program is that program's.
            let staged = name.strip_prefix('.').and_then(|name| name.strip_suffix(".new").or_else(|| name.strip_suffix(".update")));
            match ours(&bin.join(&name), &format!("bin/{}", staged.unwrap_or(&name))) {
                Ok(()) => client.present.push(name),
                Err(why) => client.kept.push((bin.join(name), why)),
            }
        }
        if version.is_file() {
            match ours(&version, "VERSION") {
                Ok(()) => client.last.push(version),
                Err(why) => client.kept.push((version, why)),
            }
        }
        if made.is_some() {
            client.last.push(bin.with_file_name(install_record::NAME));
        }
        client
    }

    /// The links to the programs that go.
    fn client_links(link_dir: &Path, bin: &Path, client: &Client) -> Vec<PathBuf> {
        let stays = |name: &String| client.kept.iter().any(|(path, _)| *path == bin.join(name));
        links_into(link_dir, bin, &release_files("").into_iter().filter(|name| !stays(name)).collect::<Vec<_>>())
    }

    /// The client's links and files that go, as they are now.
    pub fn client_files(home: Option<&Path>, bin: &Path) -> Vec<PathBuf> {
        let client = client(bin);
        let links = home.map(|home| client_links(&home.join(".local").join("bin"), bin, &client)).unwrap_or_default();
        let app = app_record(bin).and_then(|(file, app)| app.is_none().then_some(file));
        links.into_iter().chain(client.present.iter().map(|file| bin.join(file))).chain(mirror_files(bin)).chain(app).chain(client.last).collect()
    }

    /// The services of a node, as `ragon-admin` stops them: each a best effort, since the node may be
    /// half installed; what fails is listed at the end.
    const NODE_SERVICES: [&[&str]; 4] = [&["night", "disable"], &["node", "disable"], &["server", "stop"], &["server", "remove"]];
    /// The cluster's door is root's: sudo asks at this terminal, and what it says is shown. With
    /// `--yes` nothing is asked: a sudo that wants a password is a refused one.
    const CLOSE_DOOR: [&str; 3] = ["node", "door", "--remove"];
    const DOOR_SOCKET: &str = "/etc/systemd/system/ragon-door.socket";
    /// The same by hand, for when `ragon-admin` is gone (`ClusterDoorSetup.removal`; a test compares them).
    pub const DOOR_BY_HAND: &str = "sudo systemctl disable --now ragon-door.socket ragon-door.service && sudo rm -f /etc/systemd/system/ragon-door.socket /etc/systemd/system/ragon-door.service && sudo systemctl daemon-reload";

    /// Stops the node's services while `ragon-admin` is still there; returns what is left.
    pub fn stop_node(admin: &Path, yes: bool) -> Vec<String> {
        let mut left = Vec::new();
        let door = |why: String| format!("the cluster's door, which holds port 443: {why}; remove it with: {DOOR_BY_HAND}");
        if !admin.is_file() {
            left.push(format!("the node's services: {} is missing, so `ragon-admin` could not stop them", admin.display()));
            if Path::new(DOOR_SOCKET).exists() {
                left.push(door("still installed".to_string()));
            }
            return left;
        }
        match std::process::Command::new(admin).args(CLOSE_DOOR).args(yes.then_some("--yes")).status() {
            Ok(status) if status.success() => {}
            Ok(_) => left.push(door("it was not removed".to_string())),
            Err(error) => left.push(door(error.to_string())),
        }
        for args in NODE_SERVICES {
            let ran = std::process::Command::new(admin).args(args).stdin(std::process::Stdio::null()).output();
            match ran {
                Ok(out) if out.status.success() => {}
                Ok(out) => left.push(format!("ragon-admin {}: {}", args.join(" "), String::from_utf8_lossy(&out.stderr).trim())),
                Err(error) => left.push(format!("ragon-admin {}: {error}", args.join(" "))),
            }
        }
        left
    }

    /// Logs named by install.sh's `install-$(date +%Y%m%d-%H%M%S).log`.
    fn is_install_log(name: &str) -> bool {
        name.strip_prefix("install-")
            .and_then(|name| name.strip_suffix(".log"))
            .and_then(|stamp| stamp.split_once('-'))
            .is_some_and(|(date, time)| {
                date.len() == 8 && time.len() == 6
                    && date.bytes().chain(time.bytes()).all(|byte| byte.is_ascii_digit())
            })
    }

    fn remove_node_file(path: &Path, left: &mut Vec<String>) {
        if let Err(error) = std::fs::remove_file(path)
            && error.kind() != std::io::ErrorKind::NotFound
        {
            left.push(format!("{}: {error}", path.display()));
        }
    }

    /// Exact names from the admin file sink, including interrupted gzip rotation.
    fn is_admin_log(name: &str) -> bool {
        if matches!(name, "admin.log" | "admin.lock") {
            return true;
        }
        name.strip_prefix("admin.")
            .and_then(|name| name.split_once('.'))
            .is_some_and(|(number, suffix)| {
                !number.is_empty() && number.bytes().all(|byte| byte.is_ascii_digit())
                    && matches!(suffix, "log" | "log.gz" | "log.gz.tmp")
            })
    }

    fn matching_logs(dir: &Path, matches: fn(&str) -> bool) -> std::io::Result<Vec<PathBuf>> {
        let entries = match std::fs::read_dir(dir) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(error),
        };
        let mut logs = Vec::new();
        for entry in entries {
            let entry = entry?;
            if entry.file_name().to_str().is_some_and(matches)
                && entry.file_type()?.is_file()
            {
                logs.push(entry.path());
            }
        }
        logs.sort();
        Ok(logs)
    }

    /// The note that the services stopped, beside the node id. It counts while `ragon-admin` is gone: the run that
    /// wrote it took that out next, and an install since puts it back.
    const STOPPED: &str = "node-services-stopped";

    /// The venv of this node's `ragon-admin` when the chosen one has none: where its link leads, or the default.
    fn other_venv(home: &Path, admin: &Path, link: &Path) -> Option<PathBuf> {
        let linked = std::fs::read_link(link).ok();
        let default = home.join(".local/share/dreamference/venv/bin/ragon-admin");
        let other = linked.into_iter().chain([default]).find(|other| other.ends_with("bin/ragon-admin") && other.is_file())?;
        (!admin.is_file()).then(|| other.ancestors().nth(2).map(Path::to_path_buf)).flatten()
    }

    /// What goes of a folder; a folder that stays whole, and what stays in one, are named.
    fn surveyed(folder: &Path, survey: Result<venv::Survey, String>) -> Option<venv::Survey> {
        match survey {
            Ok(survey) => {
                for path in &survey.kept {
                    println!("Kept: {} (not the node's).", path.display());
                }
                Some(survey)
            }
            Err(why) => {
                println!("Kept: {} ({why}).", folder.display());
                None
            }
        }
    }

    fn clean_node_logs(state: &Path, left: &mut Vec<String>) {
        let log_dir = state.join("logs");
        // Do not traverse a redirected logs directory.
        if std::fs::symlink_metadata(&log_dir).is_ok_and(|meta| meta.is_dir()) {
            match matching_logs(&log_dir, is_admin_log) {
                Ok(logs) => {
                    for path in logs {
                        remove_node_file(&path, left);
                    }
                }
                Err(error) => left.push(format!("{}: {error}", log_dir.display())),
            }
            let _ = std::fs::remove_dir(&log_dir);
        }
        remove_node_file(&state.join("log-salt"), left);
    }

    /// Uninstall from an explicit home without consulting host path overrides or its CA store.
    pub fn run_at(home: Option<&Path>, options: &Options, bin: &Path, codex_home: Option<&Path>) -> i32 {
        run_with_paths(home, options, bin, codex_home, UninstallPaths::default())
    }

    /// The same with a watchdog and a `sudo` of the caller's.
    #[cfg(test)]
    pub fn run_with_watchdog(home: &Path, options: &Options, bin: &Path, watchdog: (PathBuf, PathBuf)) -> i32 {
        let paths = UninstallPaths { watchdog: Some(watchdog), ..UninstallPaths::default() };
        run_with_paths(Some(home), options, bin, Some(&home.join(".ragon")), paths)
    }

    /// The same with a `systemctl` and a `docker` of the caller's.
    #[cfg(test)]
    pub fn run_with_host(home: &Path, options: &Options, bin: &Path, systemctl: PathBuf, docker: PathBuf) -> i32 {
        let paths = UninstallPaths { systemctl: Some(systemctl), docker: Some(docker), ..UninstallPaths::default() };
        run_with_paths(Some(home), options, bin, Some(&home.join(".ragon")), paths)
    }

    /// The same with a `RAGON_VENV` of the caller's.
    #[cfg(test)]
    pub fn run_with_venv(home: &Path, options: &Options, bin: &Path, venv: PathBuf) -> i32 {
        let paths = UninstallPaths { venv: Some(venv), ..UninstallPaths::default() };
        run_with_paths(Some(home), options, bin, Some(&home.join(".ragon")), paths)
    }

    fn run_with_paths(
        home: Option<&Path>,
        options: &Options,
        bin: &Path,
        codex_home: Option<&Path>,
        paths: UninstallPaths,
    ) -> i32 {
        // Asked here too, where the files go: no caller can forget it.
        if let Some(reason) = not_an_install(bin) {
            eprintln!("❌ Not uninstalled: {reason}.");
            return 1;
        }
        let client = client(bin);
        let present = &client.present;
        let install_dir = bin.parent().map(Path::to_path_buf);
        let mirror = mirror_files(bin);
        let link_dir = home.map(|home| home.join(".local").join("bin"));
        let links = link_dir.as_ref().map(|dir| client_links(dir, bin, &client)).unwrap_or_default();
        let record = app_record(bin);

        let mut plan: Vec<String> = links.iter().map(|link| format!("the link {}", link.display())).collect();
        let venv_given = paths.venv.clone();
        let node_home = home.filter(|_| options.node);
        let node = node_home.map(|home| {
            let venv = paths.venv.unwrap_or_else(|| home.join(".local/share/dreamference/venv"));
            let admin = venv.join("bin").join("ragon-admin");
            let link = home.join(".local/bin/ragon-admin");
            (venv, admin, link)
        });
        let stopped = node_home.map(|home| home.join(".config/dreamference").join(STOPPED));
        if let (Some(home), Some((venv, admin, link)), Some(stopped)) = (node_home, &node, &stopped)
            && !stopped.is_file()
            && let Some(other) = other_venv(home, admin, link)
        {
            eprintln!("❌ Nothing removed: {} has no ragon-admin; this node's is in {}. Run this again with RAGON_VENV={}", venv.display(), other.display(), crate::compat_hooks::shell_word(&other.to_string_lossy()));
            return 1;
        }
        let log_dir = node_home.map(|home| {
            paths.state_home.unwrap_or_else(|| home.join(".local/state")).join("dreamference")
        });
        let log_dir = log_dir.filter(|dir| {
            let why = venv::redirected(dir);
            if let Some(why) = why {
                println!("Kept: the logs in {} ({why}).", dir.display());
            }
            why.is_none()
        });
        let logs = log_dir.as_deref().map(|dir| matching_logs(dir, is_install_log)).transpose();
        let mut node_trees = Vec::new();
        let mut node_files = Vec::new();
        if let Some(home) = node_home {
            let config = home.join(".config/dreamference");
            // `node disable` writes this file even when the node was never advertised.
            node_files.extend(["node-advertise.json", "joins-cluster"].map(|name| config.join(name)));
            if let Some(dir) = &install_dir {
                for (tree, names) in venv::TREES {
                    let tree = dir.join(tree);
                    // `lib` and `models` too are no links.
                    if tree.parent().is_some_and(|parent| std::fs::symlink_metadata(parent).is_ok_and(|meta| meta.is_dir())) {
                        node_trees.push((tree, names));
                    }
                }
            }
        }
        if let Ok(Some(logs)) = &logs {
            node_files.extend(logs.iter().cloned());
        }
        if let Some((venv, admin, link)) = &node {
            plan.push("the node's services (ragon-admin node door --remove, which asks for sudo; night disable, node disable, server stop, server remove)".to_string());
            if std::fs::read_link(link).is_ok() || link.is_file() {
                plan.push(format!("the link {}", link.display()));
            }
            if let Some(home) = node_home {
                if surveyed(venv, venv::survey(venv, home)).is_some() {
                    plan.push(format!("{} (ragon-admin's venv; {})", venv.display(), if admin.is_file() { "installed" } else { "no ragon-admin in it" }));
                }
                for (tree, names) in &node_trees {
                    if surveyed(tree, venv::tree(tree, names, home)).is_some() && tree.exists() {
                        plan.push(tree.display().to_string());
                    }
                }
                plan.push(home.join(".config/dreamference/node-id").display().to_string());
                plan.push("the user units and containers that are this install's; others are named and stay".to_string());
                for folder in units::data_folders(home) {
                    println!("Kept: {} (the node's data).", folder.display());
                }
            }
            plan.extend(node_files.iter().filter(|path| path.exists()).map(|path| path.display().to_string()));
            if let Some(dir) = &log_dir {
                plan.push(format!("the installer and admin logs and log salt in {}", dir.display()));
            }
            println!("Kept: the model weights and caches (~/.cache/dreamference), Docker images and the host settings `ragon-admin node prepare` made.");
        }
        plan.push(format!("{} ({} file(s): {})", bin.display(), present.len(), present.join(", ")));
        plan.extend(client.last.iter().chain(&mirror).map(|file| file.display().to_string()));
        for (path, why) in &client.kept {
            println!("Kept: {} ({why}).", path.display());
        }
        match &record {
            Some((_, Some(app))) => println!("{}", kept_app_line(app)),
            Some((file, None)) => plan.push(format!("{} (the record of a desktop app that is gone)", file.display())),
            None => {}
        }
        let (purged, kept_homes) = purge_choice(home, codex_home, options.purge);
        for line in &kept_homes {
            println!("{line}");
        }
        if let Some(dir) = &purged {
            plan.push(format!("{} (--purge: sessions, settings, the remembered node)", dir.display()));
        }
        // The primaries' CAs the installer put in the system store (A11; Linux only, macOS keeps
        // them elsewhere): named in the plan, since the store changes and sudo asks. The hand-made
        // commands are literal: `ragon` itself is removed below.
        let untrust = paths.system_trust;
        if let Some((line, _)) = &untrust {
            plan.push(line.clone());
        }
        // It is root's, and so is the file that says whose node it watches: without `--node` this may
        // be another account's client.
        let watchdog = paths.watchdog.filter(|(_, program)| {
            if !options.node {
                println!("{}", kept_watchdog_line(program));
            }
            options.node
        });
        if let Some((_, program)) = &watchdog {
            plan.push(format!("the primary's watchdog and its service ({} uninstall, which asks for sudo)", program.display()));
        }
        if let Some(code) = go_ahead(&plan, options.yes) {
            return code;
        }

        // `ragon update` holds the install folder's lock while it swaps files: files that it works on are not
        // removed under it (#2724). The next run finishes. Held until this function returns.
        let install_lock = match lock_install_folder(bin) {
            Ok(lock) => lock,
            Err(why) => {
                eprintln!("❌ Not uninstalled: {why}. Nothing was removed; run `ragon uninstall` again when it has finished.");
                return 1;
            }
        };
        // Looked at again under the lock: an update may have ended since the plan was shown.
        let client = self::client(bin);
        let present = &client.present;
        let mirror = mirror_files(bin);
        let links = link_dir.as_ref().map(|dir| client_links(dir, bin, &client)).unwrap_or_default();
        let stale_record = app_record(bin).and_then(|(file, app)| app.is_none().then_some(file));
        let mut left = Vec::new();
        left.extend(remove_web_service(home, codex_home, bin));
        // First: it would start the services below again.
        if let Some((sudo, program)) = &watchdog {
            left.extend(remove_watchdog(sudo, program, options));
        }
        // What no later run can do either, which so does not hold this one up.
        let mut unasked = Vec::new();
        if let (Some(home), Some((venv, admin, _)), Some(stopped)) = (node_home, &node, &stopped) {
            if left.is_empty() {
                if admin.is_file() {
                    left.extend(stop_node(admin, options.yes));
                    if left.is_empty()
                        && let Err(error) = std::fs::write(stopped, "")
                    {
                        left.push(format!("{}: {error}", stopped.display()));
                    }
                } else if !stopped.is_file() {
                    unasked = stop_node(admin, options.yes);
                }
            }
            if left.is_empty() {
                // While the venv is there: a unit's stop may run its program.
                let node = units::Node { home, venv, bin };
                unasked.extend(units::sweep(&node, paths.systemctl.as_deref(), paths.docker.as_deref(), &mut left));
            }
            if !left.is_empty() {
                left.append(&mut unasked);
                return node_stays(left, "everything else of the node: it stays until that is gone");
            }
            for (tree, names) in &node_trees {
                if let Ok(survey) = venv::tree(tree, names, home) {
                    survey.remove(&mut left);
                }
            }
            if let Some(dir) = &log_dir {
                // Admin commands can create or rotate logs during teardown.
                clean_node_logs(dir, &mut left);
            }
            for path in &node_files {
                remove_node_file(path, &mut left);
            }
            if let (Err(error), Some(dir)) = (logs, &log_dir) {
                left.push(format!("{}: {error}", dir.display()));
            }
        }
        if let Some((_, by_hand)) = &untrust
            && let Err(error) = crate::remote_join::untrust_primary_cas()
        {
            left.push(format!("the primary's CA in the system store: {error}; take it out with: {by_hand}"));
        }
        if let (Some(home), Some((venv, admin, link)), Some(stopped)) = (node_home, &node, &stopped) {
            if left.is_empty()
                && let Ok(survey) = venv::survey(venv, home)
            {
                survey.remove(&mut left);
            }
            // The link only when it is ragon-admin's, and that is gone: a real file of the user's stays.
            if !admin.is_file() && std::fs::read_link(link).is_ok_and(|target| target.starts_with(venv)) {
                remove_node_file(link, &mut left);
            }
            // The id says that this is a node still, and the note that its services are gone.
            for path in [&home.join(".config/dreamference/node-id"), stopped] {
                if left.is_empty() {
                    remove_node_file(path, &mut left);
                }
            }
            if !left.is_empty() {
                return node_stays(left, "the node's id, and this user's client");
            }
        }
        left.extend(unasked);
        let before = left.len();
        for path in links.iter().cloned().chain(present.iter().map(|file| bin.join(file))).chain(mirror).chain(stale_record) {
            if let Err(error) = std::fs::remove_file(&path) {
                left.push(format!("{}: {error}", path.display()));
            }
        }
        // They say whose the folder is (`not_an_install`), so they stay for the next run while a file does.
        let last = if left.len() == before { client.last.as_slice() } else { &[] };
        for file in last {
            if let Err(error) = std::fs::remove_file(file) {
                left.push(format!("{}: {error}", file.display()));
            }
        }
        // `ragon update` leaves its lock in `bin`. It goes last: with a node uninstall that removed all, when this
        // run made it, or when nothing else is in the install folder (a node that stays keeps it). While something of
        // the release stays, so does the lock: an update may wait for it (#4533).
        let lock = bin.join(crate::update::DESTINATION_LOCK_FILE);
        let holds_only = |dir: &Path, only: &Path| {
            std::fs::read_dir(dir).is_ok_and(|mut entries| entries.all(|entry| entry.is_ok_and(|entry| entry.path() == only)))
        };
        // A kept file of a person's in the install folder does not keep it: only a node that remains does.
        let node_remains = !options.node
            && home.is_some_and(|home| {
                venv_given.unwrap_or_else(|| home.join(".local/share/dreamference/venv")).join("bin").join("ragon-admin").exists()
            });
        let release_stays = !client.kept.is_empty() || left.len() > before;
        // Only a lock that this run holds is unlinked.
        if let Some((_, made)) = &install_lock
            && !release_stays
            && (*made || (options.node && left.is_empty()) || holds_only(bin, &lock) && (!node_remains || install_dir.as_deref().is_some_and(|dir| holds_only(dir, bin))))
        {
            let _ = std::fs::remove_file(&lock);
        }
        // Each folder only once it is empty: anything else in it is not the release's.
        let _ = std::fs::remove_dir(bin);
        if let Some(dir) = &install_dir {
            if options.node {
                let _ = std::fs::remove_dir(dir.join("lib"));
                let _ = std::fs::remove_dir(dir.join("models"));
            }
            let _ = std::fs::remove_dir(dir);
        }
        if let Some(home) = node_home {
            if let Some(dir) = log_dir {
                let _ = std::fs::remove_dir(dir);
            }
            // Only installer-created paths, and only when empty. In particular, keep a custom
            // XDG_STATE_HOME itself and leave cache content and unrelated user files alone.
            for relative in [
                ".config/dreamference", ".config",
                ".cache/dreamference/vllm", ".cache/dreamference", ".cache",
                ".local/share/dreamference", ".local/share", ".local/state",
                ".local/bin", ".local",
            ] {
                let _ = std::fs::remove_dir(home.join(relative));
            }
        }
        if let Some(dir) = purged.filter(|dir| std::fs::symlink_metadata(dir).is_ok()) {
            // Looked at again: the steps above take time, and a link now would lead to somebody else's files.
            if !is_real_folder(&dir) {
                left.push(format!("{}: no longer the folder it was; look at it, and remove it by hand if it is yours", dir.display()));
            } else if let Err(error) = std::fs::remove_dir_all(&dir) {
                left.push(format!("{}: {error}", dir.display()));
            }
        }
        let kept: Vec<_> = client.kept.iter().map(|(path, _)| path.clone()).collect();
        if let Some(line) = by_hand("rm -f", &kept).filter(|_| left.is_empty()) {
            println!("{line}");
        }
        finish(&left, bin)
    }
}

#[cfg(not(windows))]
pub use platform::{not_an_install, run_at};
#[cfg(all(test, not(windows)))]
use platform::{DOOR_BY_HAND, run_with_host, run_with_venv, run_with_watchdog, stop_node};

/// The closing lines when a step of the node failed: what the next run needs is still there, as on a Mac.
#[cfg(not(windows))]
fn node_stays(mut left: Vec<String>, rest: &str) -> i32 {
    left.push(rest.to_string());
    eprintln!("❌ The Ragon node is not all removed. Left:");
    for line in &left {
        eprintln!("   - {line}");
    }
    eprintln!("This user's ragon stays, so you can run `ragon uninstall --node` again.");
    1
}

/// The one line that says how to remove by hand what an uninstall kept; `None` when it kept nothing.
#[cfg(not(windows))]
fn by_hand(remove: &str, kept: &[PathBuf]) -> Option<String> {
    let paths: Vec<_> = kept.iter().map(|path| crate::compat_hooks::shell_word(&path.to_string_lossy())).collect();
    (!kept.is_empty()).then(|| format!("To remove the rest by hand, look at it first, then: {remove} {}", paths.join(" ")))
}

/// The line that names the desktop app `ragon uninstall` leaves, and how to remove it by hand.
#[cfg(not(windows))]
fn kept_app_line(app: &Path) -> String {
    format!(
        "Kept: the desktop app, {} (it has its own way out: move it to the Trash, or run: rm -rf \"{}\").",
        app.display(),
        app.display()
    )
}

/// The line that names the primary's watchdog, which a client's uninstall leaves to the node.
#[cfg(not(windows))]
fn kept_watchdog_line(program: &Path) -> String {
    format!(
        "Kept: the primary's watchdog, which belongs to this machine's node (if that node is gone, run: sudo {} uninstall).",
        program.display()
    )
}

/// Removes this install's web service and returns the line for what could not be removed.
fn remove_web_service(home: Option<&Path>, codex_home: Option<&Path>, bin: &Path) -> Option<String> {
    match ragon_web_server::remove_service(home?, codex_home?, &bin.join("ragon")) {
        Ok(true) => println!("✅ Web server: stopped, and no longer started at your sign-in."),
        Ok(false) => {}
        Err(why) => return Some(format!("the web server's start at your sign-in: {why}")),
    }
    None
}

/// The closing lines.
fn finish(left: &[String], bin: &Path) -> i32 {
    if left.is_empty() {
        println!("✅ Ragon removed from {}.", bin.display());
        return 0;
    }
    println!("⚠️  Ragon removed from {}, except:", bin.display());
    for line in left {
        println!("   - {line}");
    }
    1
}

#[cfg(windows)]
mod platform {
    use super::*;
    use std::os::windows::process::CommandExt;

    /// `CREATE_BREAKAWAY_FROM_JOB`: an SSH session's job may end its processes when the session
    /// ends, which can come right after this one exits.
    const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;
    /// `CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP`: the removal's PowerShell gets a console of its
    /// own, hidden. Not `DETACHED_PROCESS`: powershell.exe started with no console at all exits
    /// before it runs its script (CI and the test PC), which left ragon.exe behind.
    const HIDDEN_CONSOLE: u32 = 0x0800_0000 | 0x0000_0200;

    /// The desktop app's folder: where its installer says it is, else its one place.
    pub fn app_dir() -> Option<PathBuf> {
        registry::read_string(r"Software\Microsoft\Windows\CurrentVersion\Uninstall\Ragon", "InstallLocation")
            .map(|(text, _)| PathBuf::from(text))
            .filter(|dir| !dir.as_os_str().is_empty())
            .or_else(|| std::env::var_os("LOCALAPPDATA").map(|dir| PathBuf::from(dir).join(r"Programs\Ragon\App")))
    }

    /// install.ps1's client: the firewall rules, the PATH entry, the binaries, the folders when
    /// empty; `~/.ragon` with `--purge`.
    pub fn run(options: &Options, exe: &Path, bin: &Path, codex_home: Option<&Path>) -> i32 {
        let files = release_files(".exe");
        let present = release_files_in(bin, &files);
        let app = app_dir();
        let app_installed = app.as_ref().is_some_and(|dir| dir.join("Ragon.exe").is_file());
        // The app's rules go only with the app; while it is installed it still listens.
        let mut rule_dirs = vec![bin.to_path_buf()];
        if let Some(app) = app.as_ref().filter(|_| !app_installed) {
            rule_dirs.push(app.clone());
        }
        let parent = bin.parent().map(Path::to_path_buf);
        // install.ps1's record of the app it installed (update.rs, APP_RECORD), in `parent`.
        let stale_record = app_record(bin).filter(|_| !app_installed).map(|(file, _)| file);

        let mut plan = vec![
            format!("{} ({} file(s): {})", bin.display(), present.len(), present.join(", ")),
            format!("its entry in your Path ({})", bin.display()),
            format!("the mDNS firewall rules of {} and the setup's logs in Program Files (an Administrator step)", rule_dirs.iter().map(|dir| dir.display().to_string()).collect::<Vec<_>>().join(" and ")),
        ];
        if let Some(file) = &stale_record {
            plan.push(format!("{} (the record of a desktop app that is gone)", file.display()));
        }
        let mirror = mirror_files(bin);
        plan.extend(mirror.iter().map(|file| file.display().to_string()));
        let (purge, kept_homes) = purge_choice(ragon_node_locator::home_dir().as_deref(), codex_home, options.purge);
        for line in &kept_homes {
            println!("{line}");
        }
        if let Some(dir) = &purge {
            plan.push(format!("{} (--purge: sessions, settings, the remembered node)", dir.display()));
        }
        if app_installed {
            println!("Kept: the desktop app and its firewall rules (remove it in Settings > Apps > Installed apps).");
        }
        println!("Kept: the sandbox accounts CodexSandboxOffline and CodexSandboxOnline (upstream Codex may use them).");
        plan.push("the task that starts `ragon web` at your sign-in, if there is one; the web server stops (a CODEX_HOME that is not your own .ragon keeps the task)".to_string());
        if let Some(code) = go_ahead(&plan, options.yes) {
            return code;
        }

        let mut left = Vec::new();
        left.extend(remove_web_service(ragon_node_locator::home_dir().as_deref(), codex_home, bin));
        windows_client_admin_cleanup(&rule_dirs, run_elevated, &mut left);
        match registry::remove_from_user_path(bin) {
            Ok(true) => println!("✅ Path: {} removed (new terminals see it).", bin.display()),
            Ok(false) => {}
            Err(why) => left.push(format!("the Path entry {}: {why}", bin.display())),
        }
        // What is not running goes now; the running ragon.exe, and anything another ragon still
        // holds, goes once this process has ended.
        for file in &present {
            let path = bin.join(file);
            if path != exe {
                let _ = std::fs::remove_file(&path);
            }
        }
        if let Some(file) = &stale_record {
            let _ = std::fs::remove_file(file);
        }
        for file in &mirror {
            if let Err(error) = std::fs::remove_file(file) {
                left.push(format!("{}: {error}", file.display()));
            }
        }
        let remaining = release_files_in(bin, &files);
        let log = std::env::temp_dir().join("ragon-uninstall-left.txt");
        let _ = std::fs::remove_file(&log);
        let script = cleanup_script(std::process::id(), bin, &remaining, parent.as_deref(), purge.as_deref(), &log);
        let spawn = |flags: u32| {
            powershell(&script)?
                .current_dir(std::env::temp_dir())
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .creation_flags(flags)
                .spawn()
        };
        let spawned = spawn(HIDDEN_CONSOLE | CREATE_BREAKAWAY_FROM_JOB).or_else(|_| spawn(HIDDEN_CONSOLE));
        match spawned {
            Ok(_) => println!(
                "The rest of {}{} is removed as soon as this command exits; anything that could not be is listed in {}.",
                bin.display(),
                purge.as_ref().map(|home| format!(" and {}", home.display())).unwrap_or_default(),
                log.display()
            ),
            Err(error) => left.push(format!("{} (could not start the removal: {error}); delete it once ragon has exited", bin.display())),
        }
        finish(&left, bin)
    }

    /// [`system_powershell`] in the folder that Windows itself names, not a variable or a search path.
    pub(super) fn powershell(script: &str) -> std::io::Result<std::process::Command> {
        use std::os::windows::ffi::OsStringExt;
        let mut name = [0u16; 260];
        // SAFETY: the buffer is valid for the length that is passed.
        let length = unsafe { windows_sys::Win32::System::SystemInformation::GetSystemDirectoryW(name.as_mut_ptr(), name.len() as u32) } as usize;
        // 0 is an error; more than the buffer holds is the length that it would need.
        if length == 0 || length >= name.len() {
            return Err(std::io::Error::last_os_error());
        }
        Ok(system_powershell(Path::new(&std::ffi::OsString::from_wide(&name[..length])), script))
    }

    /// Runs `command` with Administrator rights through [`elevation_script`].
    fn run_elevated(command: &str) -> Result<(), String> {
        let status = powershell(&elevation_script(command))
            .and_then(|mut shell| shell.status())
            .map_err(|error| format!("could not start PowerShell ({error})"))?;
        match status.code() {
            Some(ELEVATED_DONE) => Ok(()),
            Some(NO_DESKTOP) => Err("this session (SSH, or a service) has no desktop to show the Administrator prompt on".to_string()),
            Some(DECLINED) => Err("the Administrator prompt was declined".to_string()),
            _ => Err("removing them failed".to_string()),
        }
    }

    /// The user's environment in the registry, read and written as stored.
    mod registry {
        use std::path::Path;

        use windows_sys::Win32::Foundation::ERROR_FILE_NOT_FOUND;
        use windows_sys::Win32::Foundation::ERROR_SUCCESS;
        use windows_sys::Win32::System::Registry::HKEY;
        use windows_sys::Win32::System::Registry::HKEY_CURRENT_USER;
        use windows_sys::Win32::System::Registry::KEY_QUERY_VALUE;
        use windows_sys::Win32::System::Registry::KEY_SET_VALUE;
        use windows_sys::Win32::System::Registry::REG_EXPAND_SZ;
        use windows_sys::Win32::System::Registry::REG_SZ;
        use windows_sys::Win32::System::Registry::RegCloseKey;
        use windows_sys::Win32::System::Registry::RegOpenKeyExW;
        use windows_sys::Win32::System::Registry::RegQueryValueExW;
        use windows_sys::Win32::System::Registry::RegSetValueExW;
        use windows_sys::Win32::UI::WindowsAndMessaging::HWND_BROADCAST;
        use windows_sys::Win32::UI::WindowsAndMessaging::SMTO_ABORTIFHUNG;
        use windows_sys::Win32::UI::WindowsAndMessaging::SendMessageTimeoutW;
        use windows_sys::Win32::UI::WindowsAndMessaging::WM_SETTINGCHANGE;

        fn wide(text: &str) -> Vec<u16> {
            text.encode_utf16().chain(Some(0)).collect()
        }

        /// An open key of HKEY_CURRENT_USER, closed when dropped.
        struct Key(HKEY);

        impl Key {
            fn open(path: &str, access: u32) -> Result<Key, u32> {
                let path = wide(path);
                let mut key: HKEY = 0;
                // SAFETY: `path` is NUL-terminated and outlives the call; `key` is a valid out pointer.
                let status = unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, path.as_ptr(), 0, access, &mut key) };
                if status == ERROR_SUCCESS { Ok(Key(key)) } else { Err(status) }
            }

            /// A string value and its kind (`REG_SZ`, `REG_EXPAND_SZ`, ...), exactly as stored.
            fn query(&self, name: &str) -> Result<Option<(String, u32)>, String> {
                let name = wide(name);
                let mut kind = 0u32;
                let mut size = 0u32;
                // SAFETY: a size query: no data pointer, `kind` and `size` valid out pointers.
                let status = unsafe { RegQueryValueExW(self.0, name.as_ptr(), std::ptr::null(), &mut kind, std::ptr::null_mut(), &mut size) };
                if status == ERROR_FILE_NOT_FOUND {
                    return Ok(None);
                }
                if status != ERROR_SUCCESS {
                    return Err(format!("could not read it (error {status})"));
                }
                let mut buffer = vec![0u16; size as usize / 2 + 1];
                let mut bytes = (buffer.len() * 2) as u32;
                // SAFETY: `buffer` holds `bytes` bytes; the other pointers are valid.
                let status = unsafe {
                    RegQueryValueExW(self.0, name.as_ptr(), std::ptr::null(), &mut kind, buffer.as_mut_ptr().cast::<u8>(), &mut bytes)
                };
                if status != ERROR_SUCCESS {
                    return Err(format!("could not read it (error {status})"));
                }
                let mut length = (bytes as usize / 2).min(buffer.len());
                while length > 0 && buffer[length - 1] == 0 {
                    length -= 1;
                }
                let text = String::from_utf16(&buffer[..length]).map_err(|_| "it is not valid text".to_string())?;
                Ok(Some((text, kind)))
            }

            fn set(&self, name: &str, text: &str, kind: u32) -> Result<(), String> {
                let name = wide(name);
                let data = wide(text);
                // SAFETY: `data` holds `data.len() * 2` bytes, NUL included, as the API expects.
                let status = unsafe { RegSetValueExW(self.0, name.as_ptr(), 0, kind, data.as_ptr().cast::<u8>(), (data.len() * 2) as u32) };
                if status == ERROR_SUCCESS { Ok(()) } else { Err(format!("could not write it (error {status})")) }
            }
        }

        impl Drop for Key {
            fn drop(&mut self) {
                // SAFETY: the key was opened by `Key::open` and is closed once.
                unsafe { RegCloseKey(self.0) };
            }
        }

        /// A string value of a key under HKEY_CURRENT_USER.
        pub fn read_string(path: &str, name: &str) -> Option<(String, u32)> {
            Key::open(path, KEY_QUERY_VALUE).ok()?.query(name).ok().flatten()
        }

        /// Takes `dir` out of `HKCU\Environment\Path`, keeping the value's kind and every other
        /// entry as written (`%USERPROFILE%\…` unexpanded), and tells running programs, as install.ps1's
        /// write did. `Ok(false)` when it was not there.
        pub fn remove_from_user_path(dir: &Path) -> Result<bool, String> {
            let key = Key::open("Environment", KEY_QUERY_VALUE | KEY_SET_VALUE).map_err(|status| format!("could not open it (error {status})"))?;
            let Some((value, kind)) = key.query("Path")? else {
                return Ok(false);
            };
            if kind != REG_SZ && kind != REG_EXPAND_SZ {
                return Err(format!("it is of kind {kind}, not a string; left as it is"));
            }
            let Some(updated) = super::super::path_without(&value, &dir.to_string_lossy(), |name| std::env::var(name).ok()) else {
                return Ok(false);
            };
            key.set("Path", &updated, kind)?;
            let environment = wide("Environment");
            let mut result = 0usize;
            // SAFETY: `environment` is NUL-terminated and outlives the call; `result` is valid.
            unsafe {
                SendMessageTimeoutW(HWND_BROADCAST, WM_SETTINGCHANGE, 0, environment.as_ptr() as isize, SMTO_ABORTIFHUNG, 5000, &mut result);
            }
            Ok(true)
        }
    }
}

#[cfg(test)]
mod tests {
    #[cfg(not(windows))]
    #[test]
    fn the_kept_desktop_app_is_named_with_how_to_remove_it() {
        let line = super::kept_app_line(Path::new("/Applications/Ragon.app"));
        assert!(line.contains("/Applications/Ragon.app") && line.contains("Trash") && line.contains("rm -rf \"/Applications/Ragon.app\""), "{line}");
    }

    use super::*;

    /// `uninstall --node` on a Mac looks for it there.
    #[cfg(unix)]
    #[test]
    fn a_macs_watchdog_is_in_the_default_prefix() {
        let expected = Path::new(crate::mac_node_update::DEFAULT_PREFIX).join(mac::WATCHDOG);
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        {
            use ragon_primary_watchdog::service;
            assert_eq!((expected.as_path(), mac::WATCHDOG_LABEL, mac::WATCHDOG_DATA), (Path::new(service::PROGRAM), service::LAUNCHD_LABEL, service::MAC_FOLDER));
        }
    }

    #[cfg(not(windows))]
    #[test]
    fn the_kept_watchdog_is_named_with_how_to_remove_it() {
        let line = kept_watchdog_line(Path::new("/lib/watchdog"));
        assert!(line.starts_with("Kept: ") && line.contains("sudo /lib/watchdog uninstall)"), "{line}");
    }

    #[test]
    fn a_typographic_quote_in_a_path_cannot_end_the_string() {
        for quote in ['\'', '\u{2018}', '\u{2019}', '\u{201A}', '\u{201B}'] {
            let path = format!("C:\\Users\\O{quote}Brien\\x.exe");
            assert_eq!(quoted(&path), format!("'C:\\Users\\O{quote}{quote}Brien\\x.exe'"), "{quote:?}");
        }
        assert_eq!(quoted(""), "''");
    }

    /// The same pairs as tests/test_install_ps1.py, computed there in Python: the scheme is one.
    #[test]
    fn rule_names_follow_the_scheme_install_ps1_uses() {
        assert_eq!(rule_name(r"C:\Users\Émile Test\AppData\Local\Programs\Ragon\bin\ragon.exe"), "Ragon-mDNS-e3dfdf36");
        assert_eq!(rule_name(r"C:\Users\Jane\AppData\Local\Programs\Ragon\App\Ragon.exe"), "Ragon-mDNS-f3f04289");
        assert_eq!(rule_name(r"C:\USERS\JANE\APPDATA\LOCAL\PROGRAMS\RAGON\APP\RAGON.EXE"), "Ragon-mDNS-f3f04289");
    }

    #[test]
    fn arguments_are_node_purge_and_yes_only() {
        assert_eq!(parse(&[]), Some(Options::default()));
        assert_eq!(parse(&["--purge".into(), "-y".into()]), Some(Options { purge: true, yes: true, ..Options::default() }));
        assert_eq!(parse(&["--yes".into()]), Some(Options { yes: true, ..Options::default() }));
        assert_eq!(parse(&["--node".into(), "--yes".into()]), Some(Options { node: true, yes: true, ..Options::default() }));
        assert_eq!(parse(&["now".into()]), None);
    }

    const BIN: &str = r"C:\Users\Jane\AppData\Local\Programs\Ragon\bin";

    fn lookup(name: &str) -> Option<String> {
        match name {
            "USERPROFILE" => Some(r"C:\Users\Jane".to_string()),
            "LOCALAPPDATA" => Some(r"C:\Users\Jane\AppData\Local".to_string()),
            _ => None,
        }
    }

    /// Row 2 of §23.3: the value install.ps1 leaves, `REG_EXPAND_SZ` with the first entry unexpanded.
    #[test]
    fn only_the_install_folder_leaves_the_path_and_the_rest_stays_as_written() {
        let value = format!(r"%USERPROFILE%\AppData\Local\Microsoft\WindowsApps;{BIN}");
        assert_eq!(path_without(&value, BIN, lookup).as_deref(), Some(r"%USERPROFILE%\AppData\Local\Microsoft\WindowsApps"));
        let value = format!(r"C:\Tools;{BIN};%UNKNOWN%\x;;D:\bin");
        assert_eq!(path_without(&value, BIN, lookup).as_deref(), Some(r"C:\Tools;%UNKNOWN%\x;;D:\bin"));
    }

    #[test]
    fn the_entry_is_found_however_it_is_written() {
        for entry in [
            BIN.to_string(),
            format!("{BIN}\\"),
            BIN.to_uppercase(),
            format!("\"{BIN}\""),
            r"%LOCALAPPDATA%\Programs\Ragon\bin".to_string(),
            BIN.replace('\\', "/"),
        ] {
            let value = format!(r"C:\Tools;{entry}");
            assert_eq!(path_without(&value, BIN, lookup).as_deref(), Some(r"C:\Tools"), "{entry}");
        }
        // Twice (an older install wrote it again): both go.
        assert_eq!(path_without(&format!("{BIN};C:\\Tools;{BIN}"), BIN, lookup).as_deref(), Some(r"C:\Tools"));
        // The only entry: the value is left empty, not removed.
        assert_eq!(path_without(BIN, BIN, lookup).as_deref(), Some(""));
    }

    #[test]
    fn a_path_without_the_entry_is_not_rewritten() {
        assert_eq!(path_without(r"C:\Tools;C:\Users\Jane\AppData\Local\Programs\Ragon\bin2", BIN, lookup), None);
        assert_eq!(path_without("", BIN, lookup), None);
        assert_eq!(path_without(r"C:\Tools", "", lookup), None);
    }

    #[test]
    fn variables_expand_as_windows_does() {
        assert_eq!(expand_vars(r"%USERPROFILE%\x", lookup), r"C:\Users\Jane\x");
        assert_eq!(expand_vars(r"%NOPE%\x;100%", lookup), r"%NOPE%\x;100%");
        assert_eq!(expand_vars("%%LOCALAPPDATA%", lookup), r"%C:\Users\Jane\AppData\Local");
    }

    #[test]
    fn only_the_releases_files_and_their_leftovers_are_ours() {
        let files = release_files(".exe");
        for name in [
            "ragon.exe",
            "codex-code-mode-host.exe",
            "ragon-search.exe",
            "ragon-fetch.exe",
            "ragon-code.exe",
            "ragon-rescue.exe",
            "ragon-primary-watchdog.exe",
            "ragon-name.exe",
            "codex-windows-sandbox-setup.exe",
            "codex-command-runner.exe",
            "ragon.exe.old",
            "ragon.exe.2.old",
            ".ragon.exe.update",
        ] {
            assert!(is_release_file(name, &files), "{name}");
        }
        for name in ["notes.txt", "ragon.exe.bak", "ragon.exe.x.old", "ragon.exe..old", "my-ragon.exe", "git.exe"] {
            assert!(!is_release_file(name, &files), "{name}");
        }
        let files = release_files("");
        for name in ["ragon", "ragon-docs", "ragon-signal", "ragon-rescue", "ragon-name", ".ragon.new", ".ragon-search.update"] {
            assert!(is_release_file(name, &files), "{name}");
        }
        assert!(!is_release_file("VERSION", &files));
    }

    #[test]
    fn the_firewall_command_matches_programs_in_these_folders_only() {
        let command = firewall_command(&[PathBuf::from(BIN), PathBuf::from(r"C:\Users\O'Brien\App\")]);
        assert!(command.starts_with(r"$Mine = @('C:\Users\Jane\AppData\Local\Programs\Ragon\bin\', 'C:\Users\O''Brien\App\');"), "{command}");
        assert!(command.contains("$_.Name -like 'Ragon-mDNS-*'"));
        assert!(command.contains("$Program.StartsWith($_, 'OrdinalIgnoreCase')"));
        assert!(command.ends_with("Remove-NetFirewallRule -ErrorAction Stop"));
        assert!(!command.contains('\n'), "one line, to paste");
    }

    #[test]
    fn the_raised_steps_logs_go_from_the_folder_install_ps1_makes() {
        let command = raised_step_command();
        assert!(command.starts_with("$Steps = Join-Path ([Environment]::GetFolderPath('ProgramFiles')) 'Ragon Setup'; "), "{command}");
        assert!(command.contains("$_.Name -match '^[0-9a-f]{32}$'"));
        assert_eq!(command.matches("Remove-Item").count(), command.matches("-ErrorAction SilentlyContinue").count());
        assert!(!command.contains('\n') && !command.contains('"'), "one line, to paste");
    }

    #[test]
    fn windows_per_user_uninstall_keeps_primary_watchdog() {
        let temp = tempfile::tempdir().unwrap();
        let watchdog = temp.path().join("ragon-primary-watchdog.exe");
        std::fs::write(&watchdog, b"machine-owned watchdog fixture").unwrap();
        let client_bin = temp.path().join("client/bin");
        let commands = std::cell::RefCell::new(Vec::new());
        let mut left = Vec::new();
        windows_client_admin_cleanup(
            &[client_bin],
            |command| {
                commands.borrow_mut().push(command.to_owned());
                Ok(())
            },
            &mut left,
        );
        let commands = commands.into_inner();
        assert_eq!(commands.len(), 1, "client uninstall only elevates for client cleanup: {commands:?}");
        assert!(commands[0].contains("Get-NetFirewallRule"));
        assert_eq!(std::fs::read(&watchdog).unwrap(), b"machine-owned watchdog fixture");
        assert!(left.is_empty());
    }

    #[test]
    fn scripts_travel_as_utf16_base64() {
        assert_eq!(encoded("a"), "YQA=");
        assert_eq!(encoded("é"), "6QA=");
    }

    #[test]
    fn the_elevation_never_asks_where_no_prompt_can_appear() {
        let script = elevation_script("Remove-Thing");
        let admin = script.find("IsInRole").unwrap();
        let desktop = script.find("[Environment]::UserInteractive").unwrap();
        let prompt = script.find("-Verb RunAs").unwrap();
        assert!(admin < desktop && desktop < prompt);
        assert!(script.contains(&format!("exit {NO_DESKTOP}")) && script.contains(&format!("exit {DECLINED}")));
        // #4205: the system's own PowerShell and modules, whatever the user's search paths name.
        assert!(!script.contains("-FilePath powershell.exe") && !script.contains("{ powershell.exe"));
        assert!(script.starts_with("$Shell = Join-Path ([Environment]::SystemDirectory) 'WindowsPowerShell\\v1.0\\powershell.exe'\n"));
        assert_eq!(script.matches("$Shell ").count(), 3, "{script}");
        let inner = format!("$env:PSModulePath = Join-Path $PSHOME 'Modules'; $ErrorActionPreference = 'Stop'; try {{ Remove-Thing; exit {ELEVATED_DONE} }} catch {{ exit {ELEVATED_FAILED} }}");
        assert_eq!(script.matches(&encoded(&inner)).count(), 1, "once, for the length");
    }

    #[test]
    fn what_the_uninstaller_runs_with_administrator_rights_fits_a_command_line() {
        let longest = PathBuf::from(format!(r"C:\Users\{}", "x".repeat(250)));
        let command = format!("{}; {}", firewall_command(&[longest.clone(), longest]), raised_step_command());
        let shell = system_powershell(Path::new(r"C:\Windows\System32"), &elevation_script(&command));
        let length: usize = shell.get_args().map(|argument| argument.len() + 1).sum();
        assert!(length < 32_767 - 200, "{length}");
    }

    /// #4205: a name alone is looked up beside ragon.exe and in the user's Path.
    #[test]
    fn the_powershell_that_removes_things_is_the_systems_own() {
        let system = Path::new("the").join("system32");
        let shell = system_powershell(&system, "Remove-Thing");
        let home = system.join("WindowsPowerShell").join("v1.0");
        assert_eq!(Path::new(shell.get_program()), home.join("powershell.exe"));
        let modules = home.join("Modules");
        assert_eq!(shell.get_envs().collect::<Vec<_>>(), [(std::ffi::OsStr::new("PSModulePath"), Some(modules.as_os_str()))]);
        let arguments: Vec<_> = shell.get_args().collect();
        assert_eq!(arguments, ["-NoProfile", "-NonInteractive", "-EncodedCommand", &encoded("$env:PSModulePath = Join-Path $PSHOME 'Modules'; Remove-Thing")]);
    }

    /// The same on Windows, as the uninstaller starts it, from a process whose variables name other modules.
    #[cfg(windows)]
    #[test]
    fn windows_names_the_powershell_and_its_modules() {
        let say = "$ErrorActionPreference = 'Stop'; [Console]::Out.Write((Get-Process -Id $PID).Path + '|' + $env:PSModulePath + '|' + (Get-Command Get-NetFirewallRule).Module.Path)";
        let run = super::platform::powershell(say).unwrap().output().unwrap();
        let said = String::from_utf8_lossy(&run.stdout).to_lowercase();
        let home = PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join(r"System32\WindowsPowerShell\v1.0");
        let home = home.to_string_lossy().to_lowercase();
        let parts: Vec<&str> = said.split('|').collect();
        assert_eq!(parts[..2], [format!(r"{home}\powershell.exe"), format!(r"{home}\modules")], "{said}");
        assert!(parts[2].starts_with(&format!(r"{home}\modules\netsecurity")), "{said}");
    }

    #[test]
    fn the_cleanup_waits_for_this_process_and_removes_only_what_it_is_given() {
        let script = cleanup_script(
            4242,
            Path::new(BIN),
            &["ragon.exe".to_string(), "ragon.exe.old".to_string()],
            Some(Path::new(r"C:\Users\Jane\AppData\Local\Programs\Ragon")),
            Some(Path::new(r"C:\Users\Jane\.ragon")),
            Path::new(r"C:\Temp\left.txt"),
        );
        assert!(script.starts_with("Wait-Process -Id 4242 "));
        assert!(script.contains(r"$Dir = 'C:\Users\Jane\AppData\Local\Programs\Ragon\bin'"));
        assert!(script.contains("Join-Path $Dir 'ragon.exe';") && script.contains("Join-Path $Dir 'ragon.exe.old';"));
        assert!(script.contains(r"$Parent = 'C:\Users\Jane\AppData\Local\Programs\Ragon'; if ((Test-Path -LiteralPath $Parent) -and -not (Get-ChildItem"));
        assert!(script.contains(r"$Home2 = 'C:\Users\Jane\.ragon'; if (Test-Path -LiteralPath $Home2) { Remove-Item -LiteralPath $Home2 -Recurse"));
        assert_eq!(script.matches("-Recurse").count(), 1, "only the purge recurses");
        let kept = cleanup_script(1, Path::new(BIN), &[], None, None, Path::new("left.txt"));
        assert!(!kept.contains("$Home2") && !kept.contains("$Parent"));
        let lock = script.find("$Lock = Join-Path $Dir '.install.lock';").expect("the lock that an update left goes too");
        assert!(script.find("'ragon.exe.old'").unwrap() < lock && lock < script.find("-not (Get-ChildItem -LiteralPath $Dir").unwrap());
    }

    /// The lock of `ragon update` kept the install folder; beside a file that stays, it stays.
    #[cfg(windows)]
    #[test]
    fn the_removal_takes_an_updates_lock_only_when_nothing_else_stays() {
        for (other, stays) in [(None, false), (Some("another.txt"), true)] {
            let dir = std::env::temp_dir().join(format!("ragon-uninstall-lock-{}-{stays}", std::process::id()));
            let bin = dir.join("bin");
            std::fs::create_dir_all(&bin).unwrap();
            for name in ["ragon.exe", crate::update::DESTINATION_LOCK_FILE].into_iter().chain(other) {
                std::fs::write(bin.join(name), "").unwrap();
            }
            let script = cleanup_script(0, &bin, &["ragon.exe".to_string()], Some(&dir), None, &dir.with_extension("txt"));
            let script = script.split_once('\n').unwrap().1;
            let run = std::process::Command::new("powershell.exe")
                .args(["-NoProfile", "-NonInteractive", "-EncodedCommand", &encoded(script)])
                .status()
                .unwrap();
            let left = (dir.exists(), bin.join(crate::update::DESTINATION_LOCK_FILE).exists(), bin.join("ragon.exe").exists());
            let _ = std::fs::remove_dir_all(&dir);
            assert!(run.success());
            assert_eq!(left, (stays, stays, false));
        }
    }

    /// A link to a folder: a junction on Windows, which needs no right that a user may lack.
    fn link_folder(target: &Path, link: &Path) {
        #[cfg(unix)]
        std::os::unix::fs::symlink(target, link).unwrap();
        #[cfg(windows)]
        assert!(std::process::Command::new("cmd").args(["/C", "mklink", "/J"]).arg(link).arg(target).status().unwrap().success());
    }

    /// An empty home folder of this test.
    fn purge_home(name: &str) -> PathBuf {
        let home = std::env::temp_dir().join(format!("ragon-purge-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        home
    }

    /// #2328: with `--purge` a `CODEX_HOME` elsewhere leaves `~/.ragon` standing, and both are named.
    #[test]
    fn a_ragon_folder_that_purge_keeps_is_named() {
        let home = purge_home("kept");
        let (own, other) = (home.join(".ragon"), home.join("elsewhere"));
        // Nothing is there: nothing is kept.
        assert_eq!(purge_choice(Some(&home), Some(&own), true), (None, vec![]));
        assert_eq!(purge_choice(Some(&home), None, true), (None, vec![]));
        for dir in [&own, &other] {
            std::fs::create_dir_all(dir).unwrap();
        }
        let (gone, lines) = purge_choice(Some(&home), Some(&other), true);
        assert_eq!((gone, lines.len()), (None, 2), "{lines:?}");
        for dir in [&own, &other] {
            assert!(lines.iter().any(|line| line.starts_with(&format!("Kept: {} (", dir.display()))), "{lines:?}");
        }
        assert_eq!(purge_choice(Some(&home), Some(&own), true), (Some(own.clone()), vec![]));
        let (gone, lines) = purge_choice(Some(&home), Some(&own), false);
        assert_eq!((gone, lines.len()), (None, 1), "{lines:?}");
        assert!(lines[0].ends_with("(sessions, settings; --purge removes it)."), "{lines:?}");
        let _ = std::fs::remove_dir_all(&home);
    }

    /// #2328: another spelling of `~/.ragon` is the same folder, and is not named beside it.
    #[test]
    fn another_spelling_of_the_ragon_folder_is_the_same_folder() {
        let home = purge_home("spelling");
        let own = home.join(".ragon");
        std::fs::create_dir_all(own.join("sessions")).unwrap();
        let text = own.to_str().unwrap();
        let mut spellings = vec![format!("{text}{}", std::path::MAIN_SEPARATOR), format!("{text}/sessions/..")];
        if cfg!(windows) {
            spellings.extend([text.replace('\\', "/"), home.join(".RAGON").to_str().unwrap().to_string(), format!(r"\\?\{text}"), format!(r"\\?\{text}\")]);
        }
        // The 8.3 short name of the folder, where the volume makes one.
        #[cfg(windows)]
        {
            use std::os::windows::ffi::OsStrExt;
            let long: Vec<u16> = own.as_os_str().encode_wide().chain([0]).collect();
            let mut short = vec![0u16; 1024];
            // SAFETY: `long` ends in a zero, and `short` holds the length that is passed.
            let length = unsafe { windows_sys::Win32::Storage::FileSystem::GetShortPathNameW(long.as_ptr(), short.as_mut_ptr(), short.len() as u32) } as usize;
            assert!(length > 0 && length < short.len(), "GetShortPathNameW: {}", std::io::Error::last_os_error());
            let short = String::from_utf16(&short[..length]).unwrap();
            if Path::new(&short).file_name().unwrap().eq_ignore_ascii_case(".ragon") {
                println!("SKIPPED: this volume makes no short names");
            } else {
                println!("short name: {short}");
                spellings.push(short);
            }
        }
        for spelling in spellings {
            assert_eq!(purge_choice(Some(&home), Some(Path::new(&spelling)), true), (Some(own.clone()), vec![]), "{spelling}");
            assert!(is_ragons_home(Some(&home), Path::new(&spelling)), "{spelling}");
        }
        let _ = std::fs::remove_dir_all(&home);
    }

    /// #2328: two folders whose names differ by case only are two where the system says so.
    #[test]
    fn two_folders_that_differ_by_case_are_two() {
        let home = purge_home("case");
        // Windows does this for one folder at a time, and not on every machine.
        #[cfg(windows)]
        if !std::process::Command::new("fsutil").args(["file", "setCaseSensitiveInfo"]).arg(&home).arg("enable").status().is_ok_and(|status| status.success()) {
            println!("SKIPPED: this Windows makes no case-sensitive folder");
            return;
        }
        let (own, shouted) = (home.join(".ragon"), home.join(".RAGON"));
        for dir in [&own, &shouted] {
            std::fs::create_dir_all(dir).unwrap();
        }
        if std::fs::read_dir(&home).unwrap().count() == 1 {
            assert!(cfg!(target_os = "macos"), "a Mac's disk may take both names for one folder");
            return;
        }
        assert!(!is_ragons_home(Some(&home), &shouted));
        let (gone, lines) = purge_choice(Some(&home), Some(&shouted), true);
        assert_eq!((gone, lines.len()), (None, 2), "{lines:?}");
        let _ = std::fs::remove_dir_all(&home);
    }

    /// #2328: the Kelvin sign is a `k` to a lower-cased string, and another letter to Windows.
    #[test]
    fn two_homes_that_only_lower_case_alike_are_two() {
        let base = purge_home("kelvin");
        let (home, other) = (base.join("k"), base.join("\u{212A}"));
        for dir in [&home, &other] {
            std::fs::create_dir_all(dir.join(".ragon")).unwrap();
        }
        assert_eq!(std::fs::read_dir(&base).unwrap().count(), if cfg!(target_os = "macos") { 1 } else { 2 });
        assert_eq!(is_ragons_home(Some(&home), &other.join(".ragon")), cfg!(target_os = "macos"));
        let _ = std::fs::remove_dir_all(&base);
    }

    /// Tracker #1722: `--purge` on Windows removed whatever folder `CODEX_HOME` named.
    #[test]
    fn only_the_ragon_folder_of_this_home_is_ragons_to_purge() {
        let home = purge_home("home");
        let own = home.join(".ragon");
        let others = [home.join(".codex"), home.clone(), own.join("sessions"), home.join("elsewhere").join(".ragon")];
        for dir in others.iter().chain([&own]) {
            std::fs::create_dir_all(dir).unwrap();
        }
        assert!(is_ragons_home(Some(&home), &own));
        for other in others.iter().map(PathBuf::as_path).chain([Path::new(".ragon")]) {
            assert!(!is_ragons_home(Some(&home), other), "{} is not Ragon's alone", other.display());
        }
        assert!(!is_ragons_home(None, &own), "without a home folder nothing shows whose it is");
        let _ = std::fs::remove_dir_all(&home);
    }

    /// #2568: a file of a person's in the install folder keeps the folder, not `bin` and its update lock,
    /// unless a node install remains on the machine.
    #[cfg(unix)]
    #[test]
    fn a_kept_file_in_the_install_folder_does_not_keep_bin_and_its_lock() {
        let (home, bin) = client_home("kept-file");
        let dir = bin.parent().unwrap().to_path_buf();
        std::fs::write(bin.join(crate::update::DESTINATION_LOCK_FILE), "").unwrap();
        std::fs::write(dir.join("notes.txt"), "a person's").unwrap();
        let options = Options { yes: true, ..Options::default() };
        assert_eq!(run_at(Some(&home), &options, &bin, Some(&home.join(".ragon"))), 0);
        assert!(dir.join("notes.txt").is_file(), "the person's file stays");
        assert!(!bin.exists(), "no lock and no empty bin: {:?}", tree(&dir));
        let _ = std::fs::remove_dir_all(&home);
    }

    /// `~/.ragon` that is a link to Codex's folder: what it leads to is not Ragon's.
    /// Also with a separator after it, where the system answers for the folder behind the link (#2723).
    #[test]
    fn a_ragon_folder_that_is_a_link_is_not_purged() {
        let home = purge_home("link");
        let (own, codex) = (home.join(".ragon"), home.join(".codex"));
        std::fs::create_dir_all(&codex).unwrap();
        link_folder(&codex, &own);
        let slashed = PathBuf::from(format!("{}{}", own.display(), std::path::MAIN_SEPARATOR));
        for named in [&own, &slashed, &codex] {
            assert!(!is_ragons_home(Some(&home), named), "{}: the link leads to Codex's folder", named.display());
            // One folder: one line, and it names the link.
            let (gone, lines) = purge_choice(Some(&home), Some(named), true);
            assert_eq!((gone, lines.len()), (None, 1), "{}: {lines:?}", named.display());
            assert!(lines[0].starts_with(&format!("Kept: {} (a link", own.display())), "{lines:?}");
        }
        let _ = std::fs::remove_dir_all(&home);
    }

    /// A `CODEX_HOME` that is itself a link to `~/.ragon` is somebody's own arrangement: it stays, named once.
    #[test]
    fn a_codex_home_that_is_a_link_to_the_ragon_folder_is_kept() {
        let home = purge_home("link-to");
        let (own, codex) = (home.join(".ragon"), home.join(".codex"));
        std::fs::create_dir_all(&own).unwrap();
        link_folder(&own, &codex);
        for named in [codex.clone(), PathBuf::from(format!("{}{}", codex.display(), std::path::MAIN_SEPARATOR))] {
            assert!(!is_ragons_home(Some(&home), &named), "{}", named.display());
            let (gone, lines) = purge_choice(Some(&home), Some(&named), true);
            assert_eq!((gone, lines.len()), (None, 1), "{lines:?}");
            assert!(lines[0].starts_with(&format!("Kept: {} (", own.display())), "{lines:?}");
        }
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn verbatim_paths_are_written_as_install_ps1_wrote_them() {
        assert_eq!(strip_verbatim(Path::new(r"\\?\C:\Users\Jane\ragon.exe")), PathBuf::from(r"C:\Users\Jane\ragon.exe"));
        assert_eq!(strip_verbatim(Path::new(r"\\?\UNC\server\share\ragon.exe")), PathBuf::from(r"\\?\UNC\server\share\ragon.exe"));
        assert_eq!(strip_verbatim(Path::new("/usr/bin/ragon")), PathBuf::from("/usr/bin/ragon"));
    }

    #[test]
    fn source_builds_odd_folders_and_nodes_are_refused() {
        let bin = Path::new("/home/jane/.local/share/dreamference/ragon/bin");
        assert!(refusal(None, bin, false, true).unwrap().contains("built from source"));
        assert!(refusal(Some(""), bin, false, true).unwrap().contains("built from source"));
        assert!(refusal(Some("0.9.0"), Path::new("/home/jane/tools"), false, true).unwrap().contains("not an installer's bin folder"));
        assert!(refusal(Some("0.9.0"), bin, true, true).unwrap().contains("node"));
        assert_eq!(refusal(Some("0.9.0"), bin, false, true), None);
        // On Windows no build from source installs into install.ps1's folder (CI's install.ps1
        // step installs a source build, and uninstalls it).
        assert_eq!(refusal(None, bin, false, false), None);
    }

    #[test]
    fn the_apps_record_goes_only_with_the_app() {
        let root = std::env::temp_dir().join(format!("ragon-uninstall-record-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let bin = root.join("ragon").join("bin");
        let app = root.join("App");
        std::fs::create_dir_all(&bin).unwrap();
        assert_eq!(app_record(&bin), None, "no record: the app, if any, was installed by hand");
        let record = root.join("ragon").join(crate::update::APP_RECORD);
        std::fs::write(&record, format!("\u{feff}path={}\r\nversion=v0.9.0\r\n", app.display())).unwrap();
        assert_eq!(app_record(&bin), Some((record.clone(), None)), "the app is gone: the record goes");
        std::fs::create_dir_all(&app).unwrap();
        assert_eq!(app_record(&bin), Some((record, Some(app))), "the app is there: both stay");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn windows_client_uninstall_refuses_node_launcher() {
        let temp = tempfile::tempdir().unwrap();
        let node_root = temp.path().join("Program Files/Ragon");
        let node_bin = node_root.join("current/bin");
        let client_bin = temp.path().join("client/bin");
        for bin in [&node_bin, &client_bin] {
            std::fs::create_dir_all(bin).unwrap();
            std::fs::write(bin.join("ragon.exe"), b"fixture").unwrap();
        }
        #[cfg(unix)]
        let node_bin = {
            let path_bin = temp.path().join("machine-bin");
            std::os::unix::fs::symlink(&node_bin, &path_bin).unwrap();
            path_bin
        };
        let node = node_bin.join("ragon.exe");
        let client = client_bin.join("ragon.exe");
        assert_eq!(windows_uninstall_refusal(false, &node, Some(&node_root)), Some(WINDOWS_NODE), "node launcher must be refused");
        assert_eq!(windows_uninstall_refusal(false, &client, Some(&node_root)), None);
        assert!(node.is_file() && client.is_file());
    }

    #[cfg(unix)]
    #[test]
    fn the_install_folder_is_where_the_link_leads() {
        let root = std::env::temp_dir().join(format!("ragon-uninstall-exe-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let bin = root.join("share/ragon/bin");
        let links = root.join("local/bin");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::create_dir_all(&links).unwrap();
        std::fs::write(bin.join("ragon"), b"").unwrap();
        std::os::unix::fs::symlink(bin.join("ragon"), links.join("ragon")).unwrap();
        let exe = resolved_exe(&links.join("ragon"));
        assert_eq!(exe.parent().unwrap(), bin.canonicalize().unwrap());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn only_links_into_the_install_folder_are_ours() {
        let root = std::env::temp_dir().join(format!("ragon-uninstall-links-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let bin = root.join("share/ragon/bin");
        let links = root.join("local-bin");
        let elsewhere = root.join("elsewhere");
        for dir in [&bin, &links, &elsewhere] {
            std::fs::create_dir_all(dir).unwrap();
        }
        for name in ["ragon", "ragon-search", "notes"] {
            std::fs::write(bin.join(name), b"").unwrap();
        }
        std::fs::write(elsewhere.join("ragon-fetch"), b"").unwrap();
        std::os::unix::fs::symlink(bin.join("ragon"), links.join("ragon")).unwrap();
        std::os::unix::fs::symlink("../share/ragon/bin/ragon-search", links.join("ragon-search")).unwrap();
        std::os::unix::fs::symlink(elsewhere.join("ragon-fetch"), links.join("ragon-fetch")).unwrap();
        std::fs::write(links.join("ragon-code"), b"a real file").unwrap();
        std::os::unix::fs::symlink(bin.join("ragon-docs"), links.join("ragon-docs")).unwrap(); // dangling, still ours
        std::os::unix::fs::symlink(bin.join("notes"), links.join("notes")).unwrap(); // not a release name
        let files = release_files("");
        let mut found = links_into(&links, &bin, &files);
        found.sort();
        let names: Vec<_> = found.iter().map(|path| path.file_name().unwrap().to_string_lossy().into_owned()).collect();
        assert_eq!(names, ["ragon", "ragon-docs", "ragon-search"]);
        assert_eq!(release_files_in(&bin, &files), ["ragon", "ragon-search"]);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// The files under `dir`, relative, sorted: what an uninstall left.
    #[cfg(unix)]
    fn tree(dir: &Path) -> Vec<String> {
        fn walk(dir: &Path, base: &Path, out: &mut Vec<String>) {
            for entry in std::fs::read_dir(dir).unwrap().flatten() {
                let path = entry.path();
                let meta = std::fs::symlink_metadata(&path).unwrap();
                if meta.is_dir() {
                    walk(&path, base, out);
                } else {
                    out.push(path.strip_prefix(base).unwrap().display().to_string());
                }
            }
        }
        let mut out = Vec::new();
        walk(dir, dir, &mut out);
        out.sort();
        out
    }

    /// What install.sh --role node leaves in a home, as far as `ragon uninstall --node` owns it: the
    /// client's `ragon` and its link, `ragon-admin` in its venv (a script that logs its arguments and
    /// fails `fail` until there is a file `repaired`) and its link, the node id; and what is kept: weights, `~/.ragon`.
    #[cfg(unix)]
    fn node_home(name: &str, fail: &str) -> (PathBuf, PathBuf) {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let home = std::env::temp_dir().join(format!("ragon-uninstall-node-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let bin = home.join(".local/share/dreamference/ragon/bin");
        let venv_bin = home.join(".local/share/dreamference/venv/bin");
        for dir in [&bin, &venv_bin, &home.join(".local/bin"), &home.join(".config/dreamference"), &home.join(".cache/dreamference/models"), &home.join(".ragon")] {
            std::fs::create_dir_all(dir).unwrap();
        }
        std::fs::write(bin.join("ragon"), "client").unwrap();
        std::fs::write(bin.join(crate::update::DESTINATION_LOCK_FILE), "").unwrap();
        let log_dir = home.join(".local/state/dreamference");
        std::fs::create_dir_all(&log_dir).unwrap();
        std::fs::write(log_dir.join("install-20261222-000000.log"), "").unwrap();
        std::fs::create_dir_all(log_dir.join("logs")).unwrap();
        std::fs::write(log_dir.join("log-salt"), "").unwrap();
        std::fs::write(log_dir.join("logs/admin.log"), "").unwrap();
        let install = bin.parent().unwrap();
        for file in [
            "lib/ragon-docs/libpdfium.so", "models/snowflake-arctic-embed-m-v2.0-int8/model.onnx",
            "models/rapidocr-3.9.2/tessdata/osd.traineddata", "indexers/node_modules/runtime",
        ] {
            let path = install.join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, "").unwrap();
        }
        std::fs::write(bin.parent().unwrap().join("VERSION"), "0.9.10\n").unwrap();
        symlink(bin.join("ragon"), home.join(".local/bin/ragon")).unwrap();
        let script = format!(
            "#!/bin/sh\necho \"$@\" >> '{log}'\nif [ \"$*\" = '{fail}' ] && [ ! -e '{repaired}' ]; then echo 'no container' >&2; exit 1; fi\n",
            log = home.join("admin.log").display(),
            repaired = home.join("repaired").display()
        );
        std::fs::write(venv_bin.join("ragon-admin"), script).unwrap();
        std::fs::set_permissions(venv_bin.join("ragon-admin"), std::fs::Permissions::from_mode(0o755)).unwrap();
        symlink(venv_bin.join("ragon-admin"), home.join(".local/bin/ragon-admin")).unwrap();
        // As `python3 -m venv` and pip leave them.
        let info = home.join(".local/share/dreamference/venv/lib/python3.12/site-packages/dreamference-0.9.10.dist-info");
        std::fs::create_dir_all(&info).unwrap();
        std::fs::write(home.join(".local/share/dreamference/venv/pyvenv.cfg"), "home = /usr/bin\n").unwrap();
        std::fs::write(info.join("METADATA"), "Name: dreamference\n").unwrap();
        let name = "dreamference-0.9.10.dist-info";
        std::fs::write(info.join("RECORD"), format!("../../../bin/ragon-admin,,\n{name}/METADATA,,\n{name}/RECORD,,\n")).unwrap();
        std::fs::write(home.join(".config/dreamference/node-id"), "node-1\n").unwrap();
        std::fs::write(home.join(".config/dreamference/joins-cluster"), "").unwrap();
        std::fs::write(home.join(".cache/dreamference/models/weights.bin"), "w").unwrap();
        std::fs::write(home.join(".ragon/config.toml"), "c").unwrap();
        (home, bin)
    }

    #[cfg(unix)]
    #[test]
    fn uninstall_node_takes_down_the_node_and_leaves_the_weights_and_settings() {
        let (home, bin) = node_home("clean", "no such command");
        let options = Options { node: true, yes: true, ..Options::default() };
        assert_eq!(run_at(Some(&home), &options, &bin, Some(&home.join(".ragon"))), 0);
        let log = std::fs::read_to_string(home.join("admin.log")).unwrap();
        assert_eq!(log, "node door --remove --yes\nnight disable\nnode disable\nserver stop\nserver remove\n");
        std::fs::remove_file(home.join("admin.log")).unwrap();
        assert_eq!(tree(&home), [".cache/dreamference/models/weights.bin", ".ragon/config.toml"]);
        let _ = std::fs::remove_dir_all(&home);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn uninstall_node_removes_recorded_advisor_binary_on_spark() {
        let (home, bin) = node_home("recorded-advisor", "no such command");
        let dir = bin.parent().unwrap();
        let advisor = crate::update::ADVISOR_COMMAND;
        let advisor_path = bin.join(advisor);
        std::fs::write(&advisor_path, "advisor").unwrap();
        let noted: String = ["bin/ragon", "VERSION", &format!("bin/{advisor}")]
            .iter()
            .map(|file| {
                let sum = crate::install_record::sha256(&dir.join(file)).unwrap();
                format!("file\t{sum}\t{file}\n")
            })
            .collect();
        let record = dir.join(crate::install_record::NAME);
        std::fs::write(&record, format!("{}\n{noted}", crate::install_record::HEADER)).unwrap();

        let options = Options { node: true, yes: true, ..Options::default() };
        let code = run_at(Some(&home), &options, &bin, Some(&home.join(".ragon")));
        let advisor_left = advisor_path.exists();
        let _ = std::fs::remove_dir_all(&home);
        assert_eq!(code, 0);
        assert!(!advisor_left, "the recorded advisor binary survived node uninstall");
    }

    /// #5006: the user units and containers of the node. What runs from this install goes, while its venv
    /// is still there; what someone set up apart from it, or whose origin cannot be told, stays and the
    /// run does not report a clean removal.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_node_uninstall_stops_every_service_the_install_started() {
        use std::os::unix::fs::PermissionsExt;
        for foreign in [false, true] {
            let (home, bin) = node_home(if foreign { "units-foreign" } else { "units" }, "no such command");
            let venv = home.join(".local/share/dreamference/venv");
            let units = home.join(".config/systemd/user");
            std::fs::create_dir_all(&units).unwrap();
            let unit = |name: &str, exec: Option<String>| {
                let exec = exec.map(|exec| format!("[Service]\nExecStart={exec}\n")).unwrap_or_default();
                std::fs::write(units.join(name), format!("[Unit]\nDescription=x\n{exec}")).unwrap();
            };
            // As the package writes them: by the link, by the venv's python, by the client; a timer
            // a path and a socket unit go with the service of their name.
            unit("ragon-forge.service", Some(format!("{} forge run", home.join(".local/bin/ragon-admin").display())));
            unit("ragon-accounts.service", Some(format!("{}/bin/python -m dreamference.accounts.accounts_service", venv.display())));
            unit("ragon-app-server.service", Some(format!("\"{}\" app-server", bin.join("ragon").display())));
            unit("ragon-forge-mirror.service", Some("%h/.local/bin/ragon-admin forge github-mirror --run".to_string()));
            unit("ragon-forge-mirror.path", None);
            unit("ragon-forge-tick.service", Some(format!("{}/bin/ragon-admin forge tick", venv.display())));
            unit("ragon-forge-tick.timer", None);
            unit("ragon-accounts.socket", None);
            let ours = ["ragon-accounts.service", "ragon-accounts.socket", "ragon-app-server.service", "ragon-forge-mirror.path", "ragon-forge-mirror.service", "ragon-forge-tick.service", "ragon-forge-tick.timer", "ragon-forge.service"];
            let theirs: &[&str] = if foreign { &["ragon-matrix-tls.service", "ragon-night.service", "ragon-night.timer"] } else { &[] };
            if foreign {
                unit("ragon-matrix-tls.service", Some("socat TCP-LISTEN:1 TCP:127.0.0.1:2".to_string()));
                unit("ragon-night.service", Some("/opt/other/venv/bin/ragon-admin night run".to_string()));
                unit("ragon-night.timer", None);
            }
            let program = |name: &str, body: String| {
                let path = home.join(name);
                std::fs::write(&path, format!("#!/bin/sh\n{body}")).unwrap();
                std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
                path
            };
            let log = home.join("host.log");
            let admin = venv.join("bin/ragon-admin");
            let systemctl = program("systemctl", format!(
                "[ -x '{}' ] || echo 'after the venv went' >> '{log}'\necho \"systemctl $*\" >> '{log}'\n",
                admin.display(), log = log.display()));
            let containers = if foreign { "mine\\t\\nother\\tnode-2\\nours\\tnode-1\\n" } else { "ours\\tnode-1\\n" };
            let docker = program("docker", format!(
                "echo \"docker $*\" >> '{log}'\nif [ \"$1\" = ps ]; then printf '{containers}'; fi\n", log = log.display()));
            let options = Options { node: true, yes: true, ..Options::default() };
            let code = run_with_host(&home, &options, &bin, systemctl, docker);
            let log = std::fs::read_to_string(&log).unwrap_or_default();
            let left: Vec<_> = ours.iter().filter(|name| units.join(name).exists()).collect();
            assert!(left.is_empty(), "units of this install are still there: {left:?}");
            for name in ours {
                assert!(log.contains(&format!("systemctl --user disable --now {name}\n")), "{name}: {log}");
            }
            for name in theirs {
                assert!(units.join(name).exists() && !log.contains(name), "{name} is not this install's: {log}");
            }
            assert!(!log.contains("after the venv went"), "{log}");
            assert!(log.contains("docker rm -f ours\n"), "{log}");
            assert!(!log.contains("rm -f mine") && !log.contains("rm -f other"), "{log}");
            assert_eq!(code, i32::from(foreign), "what stays is named, and the run says so: {log}");
            assert!(!venv.join("bin/ragon-admin").exists() && !bin.join("ragon").exists(), "what is not ours holds nothing up");
            let _ = std::fs::remove_dir_all(&home);
        }
    }

    /// The watchdog goes before the services that it would start again, through its own uninstall.
    #[cfg(unix)]
    #[test]
    fn the_primarys_watchdog_is_removed_first_and_one_that_stays_is_named() {
        use std::os::unix::fs::PermissionsExt;
        for (name, purge, code) in [("watched", false, 0), ("watched-purge", true, 0), ("watched-stays", false, 1)] {
            let (home, bin) = node_home(name, "no such command");
            let sudo = home.join("sudo");
            let log = home.join("admin.log");
            std::fs::write(&sudo, format!("#!/bin/sh\necho \"sudo $*\" >> '{}'\nexit {code}\n", log.display())).unwrap();
            std::fs::set_permissions(&sudo, std::fs::Permissions::from_mode(0o755)).unwrap();
            let options = Options { node: true, yes: true, purge, ..Options::default() };
            let watchdog = (sudo, PathBuf::from("/lib/watchdog"));
            assert_eq!(run_with_watchdog(&home, &options, &bin, watchdog.clone()), code, "{name}");
            let log = std::fs::read_to_string(log).unwrap();
            let first = if purge { "sudo -n /lib/watchdog uninstall --purge\n" } else { "sudo -n /lib/watchdog uninstall\n" };
            if code == 0 {
                assert!(log.starts_with(&format!("{first}node door --remove")), "{log}");
            } else {
                assert_eq!(log, first, "it would start again what is stopped after it");
                assert!(bin.join("ragon").exists() && home.join(".config/dreamference/node-id").exists(), "the next run needs both");
                std::fs::write(&watchdog.0, "#!/bin/sh\nexit 0\n").unwrap();
                assert_eq!(run_with_watchdog(&home, &options, &bin, watchdog), 0);
            }
            assert!(!bin.join("ragon").exists() && !home.join(".config/dreamference/node-id").exists());
            let _ = std::fs::remove_dir_all(&home);
        }
    }

    /// Without `--node` it may be another account's: only root can read whose node it watches (#1698).
    #[cfg(unix)]
    #[test]
    fn a_client_of_another_account_leaves_the_primarys_watchdog_alone() {
        use std::os::unix::fs::PermissionsExt;
        for purge in [false, true] {
            let (home, bin) = client_home(&format!("watchdog-{purge}"));
            let (sudo, log) = (home.join("sudo"), home.join("sudo.log"));
            std::fs::write(&sudo, format!("#!/bin/sh\necho \"sudo $*\" >> '{}'\n", log.display())).unwrap();
            std::fs::set_permissions(&sudo, std::fs::Permissions::from_mode(0o755)).unwrap();
            let options = Options { yes: true, purge, ..Options::default() };
            assert_eq!(run_with_watchdog(&home, &options, &bin, (sudo, PathBuf::from("/lib/watchdog"))), 0);
            assert_eq!(std::fs::read_to_string(&log).ok(), None, "sudo was asked, purge: {purge}");
            assert!(!bin.join("ragon").exists(), "the client goes all the same");
            let _ = std::fs::remove_dir_all(&home);
        }
    }

    /// #2541: what the next run needs stays while a service does, and that run finishes.
    #[cfg(unix)]
    #[test]
    fn a_node_uninstall_with_a_service_that_will_not_stop_can_be_run_again() {
        for step in ["node door --remove --yes", "night disable", "node disable", "server stop", "server remove"] {
            let (home, bin) = node_home("fails", step);
            let before = tree(&home);
            let options = Options { node: true, yes: true, ..Options::default() };
            let run = || run_at(Some(&home), &options, &bin, Some(&home.join(".ragon")));
            assert_eq!(run(), 1, "{step}: a service that would not go is not a clean exit");
            std::fs::remove_file(home.join("admin.log")).unwrap();
            assert_eq!(tree(&home), before, "{step}: the node, its id and this ragon stay");
            std::fs::write(home.join("repaired"), "").unwrap();
            assert_eq!(run(), 0, "{step}: the second run finishes");
            for file in ["repaired", "admin.log"] {
                std::fs::remove_file(home.join(file)).unwrap();
            }
            assert_eq!(tree(&home), [".cache/dreamference/models/weights.bin", ".ragon/config.toml"], "{step}");
            let _ = std::fs::remove_dir_all(&home);
        }
    }

    /// #2541: a file that will not go, of the venv or beside it. The services stopped, and `ragon-admin` may be
    /// half gone, so the second run does not ask it again.
    #[cfg(unix)]
    #[test]
    fn a_node_uninstall_with_a_file_that_will_not_go_can_be_run_again() {
        use std::os::unix::fs::PermissionsExt;
        for folder in [".local/share/dreamference/venv/lib/python3.12/site-packages/dreamference-0.9.10.dist-info", ".local/share/dreamference/ragon/lib/ragon-docs"] {
            let (home, bin) = node_home("stuck", "no such command");
            let mode = |mode| std::fs::set_permissions(home.join(folder), std::fs::Permissions::from_mode(mode)).unwrap();
            mode(0o555);
            if std::fs::write(home.join(folder).join("probe"), "").is_ok() {
                let _ = std::fs::remove_dir_all(&home);
                return; // root writes everywhere
            }
            let options = Options { node: true, yes: true, ..Options::default() };
            let run = || run_at(Some(&home), &options, &bin, Some(&home.join(".ragon")));
            let first = run();
            mode(0o755);
            assert_eq!(first, 1, "{folder}");
            assert!(bin.join("ragon").exists() && home.join(".local/bin/ragon").exists(), "{folder}: the next run needs this ragon");
            assert!(home.join(".config/dreamference/node-id").exists(), "{folder}: and the node id");
            assert_eq!(run(), 0, "{folder}: the second run finishes");
            std::fs::remove_file(home.join("admin.log")).unwrap();
            assert_eq!(tree(&home), [".cache/dreamference/models/weights.bin", ".ragon/config.toml"], "{folder}");
            let _ = std::fs::remove_dir_all(&home);
        }
    }

    /// #2540: files of others in the folders of the node.
    #[cfg(unix)]
    #[test]
    fn uninstall_node_keeps_what_others_put_in_its_folders() {
        let (home, bin) = node_home("foreign", "no such command");
        let share = ".local/share/dreamference";
        let mine = [
            format!("{share}/ragon/indexers/mine.txt"), format!("{share}/ragon/lib/ragon-docs/mine/one.txt"),
            format!("{share}/ragon/models/rapidocr-3.9.2/mine.onnx"), format!("{share}/venv/bin/mytool"),
            format!("{share}/venv/thesis/chapter.txt"),
        ];
        for file in &mine {
            std::fs::create_dir_all(home.join(file).parent().unwrap()).unwrap();
            std::fs::write(home.join(file), "mine").unwrap();
        }
        let options = Options { node: true, yes: true, ..Options::default() };
        assert_eq!(run_at(Some(&home), &options, &bin, Some(&home.join(".ragon"))), 0);
        std::fs::remove_file(home.join("admin.log")).unwrap();
        let mut stays = vec![".cache/dreamference/models/weights.bin".to_string()];
        stays.extend(mine);
        stays.push(".ragon/config.toml".to_string());
        assert_eq!(tree(&home), stays);
        let _ = std::fs::remove_dir_all(&home);
    }

    /// #2540: `RAGON_VENV` names a folder that is not the node's venv.
    #[cfg(unix)]
    #[test]
    fn uninstall_node_leaves_a_folder_that_only_the_variable_calls_its_venv() {
        let (home, bin) = node_home("variable", "no such command");
        let work = home.join("work");
        std::fs::create_dir_all(work.join("bin")).unwrap();
        std::fs::write(work.join("thesis.txt"), "mine").unwrap();
        let before = tree(&home);
        let options = Options { node: true, yes: true, ..Options::default() };
        // The node's own is elsewhere, so its services could not be stopped from here.
        assert_eq!(run_with_venv(&home, &options, &bin, work.clone()), 1);
        assert_eq!(tree(&home), before, "nothing goes");
        // One that has a program of the name, and nothing that shows whose it is.
        std::fs::copy(home.join(".local/share/dreamference/venv/bin/ragon-admin"), work.join("bin/ragon-admin")).unwrap();
        std::fs::remove_dir_all(home.join(".local/share/dreamference/venv")).unwrap();
        assert_eq!(run_with_venv(&home, &options, &bin, work), 0);
        std::fs::remove_file(home.join("admin.log")).unwrap();
        assert_eq!(tree(&home), [".cache/dreamference/models/weights.bin", ".local/bin/ragon-admin", ".ragon/config.toml", "work/bin/ragon-admin", "work/thesis.txt"]);
        let _ = std::fs::remove_dir_all(&home);
    }

    /// #2540: the folder of the logs is a link into a folder of others.
    #[cfg(unix)]
    #[test]
    fn uninstall_node_follows_no_link_to_other_logs() {
        let (home, bin) = node_home("linked-logs", "no such command");
        let logs = home.join(".local/state/dreamference");
        std::fs::rename(&logs, home.join("others")).unwrap();
        std::os::unix::fs::symlink(home.join("others"), &logs).unwrap();
        let options = Options { node: true, yes: true, ..Options::default() };
        assert_eq!(run_at(Some(&home), &options, &bin, Some(&home.join(".ragon"))), 0);
        assert!(home.join("others/logs/admin.log").is_file() && home.join("others/log-salt").is_file());
        let _ = std::fs::remove_dir_all(&home);
    }

    /// sudo refused: what is left names a command that needs nothing the uninstall removes.
    #[cfg(unix)]
    #[test]
    fn a_door_that_stays_is_named_with_a_command_that_works_without_ragon() {
        let (home, _) = node_home("door", "node door --remove");
        let left = stop_node(&home.join(".local/share/dreamference/venv/bin/ragon-admin"), false);
        let log = std::fs::read_to_string(home.join("admin.log")).unwrap();
        assert!(log.ends_with("server stop\nserver remove\n"), "the other services stop all the same: {log}");
        let _ = std::fs::remove_dir_all(&home);
        assert_eq!(left.len(), 1, "{left:?}");
        assert!(left[0].contains("port 443") && left[0].ends_with(DOOR_BY_HAND), "{left:?}");
        assert!(!DOOR_BY_HAND.contains("ragon-admin") && !DOOR_BY_HAND.contains("python"));
    }

    /// `--yes` asks nothing, so the door's removal is told not to wait for sudo's password.
    #[cfg(unix)]
    #[test]
    fn the_doors_removal_waits_for_a_password_only_without_yes() {
        let (home, _) = node_home("ask", "");
        let admin = home.join(".local/share/dreamference/venv/bin/ragon-admin");
        for (yes, asked) in [(false, "node door --remove\n"), (true, "node door --remove --yes\n")] {
            assert!(stop_node(&admin, yes).is_empty());
            let log = std::fs::read_to_string(home.join("admin.log")).unwrap();
            assert!(log.starts_with(asked), "yes: {yes}: {log}");
            std::fs::remove_file(home.join("admin.log")).unwrap();
        }
        let _ = std::fs::remove_dir_all(&home);
    }

    #[cfg(unix)]
    #[test]
    fn without_node_the_client_goes_and_the_node_stays() {
        let (home, bin) = node_home("client-only", "");
        let options = Options { yes: true, ..Options::default() };
        assert_eq!(run_at(Some(&home), &options, &bin, Some(&home.join(".ragon"))), 0);
        let left = tree(&home);
        assert!(left.contains(&".config/dreamference/node-id".to_string()), "{left:?}");
        assert!(left.contains(&".local/share/dreamference/venv/bin/ragon-admin".to_string()), "{left:?}");
        assert!(!left.iter().any(|f| f.ends_with("ragon/bin/ragon")), "{left:?}");
        assert!(bin.join(crate::update::DESTINATION_LOCK_FILE).is_file());
        assert!(home.join(".local/state/dreamference/install-20261222-000000.log").is_file());
        assert!(bin.parent().unwrap().join("lib/ragon-docs/libpdfium.so").is_file());
        assert!(home.join(".local/state/dreamference/logs/admin.log").is_file());
        assert!(!home.join("admin.log").exists(), "no service was touched");
        let _ = std::fs::remove_dir_all(&home);
    }

    /// A client as install.sh leaves it (tracker #700): the binary, `VERSION`, the plugin mirror (and
    /// one of a cut-off update, #1673), its link and `~/.ragon` with a session in it.
    #[cfg(unix)]
    fn client_home(name: &str) -> (PathBuf, PathBuf) {
        use std::os::unix::fs::symlink;
        let home = std::env::temp_dir().join(format!("ragon-uninstall-client-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let bin = home.join(".local/share/dreamference/ragon/bin");
        for dir in [&bin, &home.join(".local/bin"), &home.join(".ragon/sessions")] {
            std::fs::create_dir_all(dir).unwrap();
        }
        std::fs::write(bin.join("ragon"), "client").unwrap();
        std::fs::write(bin.parent().unwrap().join("VERSION"), "0.9.12\n").unwrap();
        for mirror in ["plugins-mirror.tar.zst", ".plugins-mirror.tar.zst.new", ".plugins-mirror.tar.zst.new.a1B2c3"] {
            std::fs::write(bin.parent().unwrap().join(mirror), "m").unwrap();
        }
        symlink(bin.join("ragon"), home.join(".local/bin/ragon")).unwrap();
        std::fs::write(home.join(".ragon/config.toml"), "c").unwrap();
        std::fs::write(home.join(".ragon/sessions/one.jsonl"), "{}").unwrap();
        (home, bin)
    }

    /// Uninstall also takes a primary's CA out of the real system store, with sudo: a test must
    /// not reach that on a machine that has one.
    #[cfg(unix)]
    fn this_machine_trusts_a_primary() -> bool {
        crate::remote_join::system_store().as_ref().and_then(crate::remote_join::untrust_lines).is_some()
    }

    #[cfg(unix)]
    #[test]
    fn purge_removes_the_ragon_home_and_without_it_the_home_stays() {
        if this_machine_trusts_a_primary() {
            return;
        }
        for purge in [false, true] {
            let (home, bin) = client_home(&format!("purge-{purge}"));
            let options = Options { purge, yes: true, ..Options::default() };
            assert_eq!(run_at(Some(&home), &options, &bin, Some(&home.join(".ragon"))), 0);
            assert!(!bin.join("ragon").exists(), "the client goes either way");
            assert!(std::fs::symlink_metadata(home.join(".local/bin/ragon")).is_err(), "so does its link");
            let kept: &[&str] = if purge { &[] } else { &[".ragon/config.toml", ".ragon/sessions/one.jsonl"] };
            assert_eq!(tree(&home), kept, "purge: {purge}");
            assert_eq!(home.join(".ragon").exists(), !purge);
            let _ = std::fs::remove_dir_all(&home);
        }
    }

    /// #2723: the whole uninstall leaves a linked `~/.ragon` and what is behind it, however it is written.
    #[cfg(unix)]
    #[test]
    fn purge_leaves_a_linked_ragon_home_and_what_it_leads_to() {
        if this_machine_trusts_a_primary() {
            return;
        }
        for (name, end) in [("plain", ""), ("separator", "/")] {
            let (home, bin) = client_home(&format!("purge-link-{name}"));
            let (own, codex) = (home.join(".ragon"), home.join(".codex"));
            std::fs::rename(&own, &codex).unwrap();
            link_folder(&codex, &own);
            let options = Options { purge: true, yes: true, ..Options::default() };
            let named = PathBuf::from(format!("{}{end}", own.display()));
            assert_eq!(run_at(Some(&home), &options, &bin, Some(&named)), 0, "{name}");
            assert!(!bin.join("ragon").exists(), "{name}: the client goes");
            assert_eq!(std::fs::read_to_string(codex.join("sessions/one.jsonl")).ok().as_deref(), Some("{}"), "{name}");
            assert!(own.is_symlink(), "{name}: the link stays");
            let _ = std::fs::remove_dir_all(&home);
        }
    }

    /// Review of #269, point 4: a `CODEX_HOME` that is Codex's own, or shared, is not Ragon's to purge.
    #[cfg(unix)]
    #[test]
    fn purge_keeps_a_home_that_only_the_variable_names() {
        if this_machine_trusts_a_primary() {
            return;
        }
        let (home, bin) = client_home("purge-elsewhere");
        let codex = home.join(".codex");
        std::fs::create_dir_all(&codex).unwrap();
        std::fs::write(codex.join("auth.json"), "codex").unwrap();
        let options = Options { purge: true, yes: true, ..Options::default() };
        assert_eq!(run_at(Some(&home), &options, &bin, Some(&codex)), 0);
        assert!(!bin.join("ragon").exists(), "the client goes");
        assert_eq!(std::fs::read_to_string(codex.join("auth.json")).unwrap(), "codex");
        let _ = std::fs::remove_dir_all(&home);
    }

    /// The same point: a `bin` of another installer holds a release's `ragon` too. What install.sh made has
    /// its `VERSION`, which stays as long as a file of the client does.
    #[cfg(unix)]
    #[test]
    fn a_bin_folder_without_install_shs_version_is_another_installers() {
        let (home, bin) = client_home("not-an-install");
        let version = bin.parent().unwrap().join("VERSION");
        assert_eq!(platform::not_an_install(&bin), None);
        let mut files = platform::client_files(Some(&home), &bin);
        files.sort();
        // What a Mac's uninstall of the node shows for this user's client, the plugin mirror (#1673) too.
        let beside = |name: &str| bin.with_file_name(name);
        let mirror = [".plugins-mirror.tar.zst.new", ".plugins-mirror.tar.zst.new.a1B2c3", "plugins-mirror.tar.zst"].map(beside);
        let [cut, cut_too, mirror] = mirror;
        assert_eq!(files, [home.join(".local/bin/ragon"), cut, cut_too, version.clone(), bin.join("ragon"), mirror]);
        for text in ["0.9.12", "v0.9.12\n", "bundle\n", "this-0.9.12\n"] {
            std::fs::write(&version, text).unwrap();
            assert_eq!(platform::not_an_install(&bin), None, "{text:?}");
        }
        for text in ["", "the notes of another package\n"] {
            std::fs::write(&version, text).unwrap();
            assert!(platform::not_an_install(&bin).unwrap().contains("was not made by install.sh"), "{text:?}");
        }
        std::fs::remove_file(&version).unwrap();
        assert!(platform::not_an_install(&bin).is_some());
        // A file that cannot be removed: here a folder of a release's name.
        if !this_machine_trusts_a_primary() {
            std::fs::write(&version, "v0.9.12\n").unwrap();
            std::fs::create_dir(bin.join("ragon-search")).unwrap();
            let options = Options { yes: true, ..Options::default() };
            assert_eq!(run_at(Some(&home), &options, &bin, None), 1);
            assert_eq!(platform::not_an_install(&bin), None, "the next run still knows the folder");
        }
        let _ = std::fs::remove_dir_all(&home);
    }

    /// The second review of #269, point 4: another package's prefix has a one-word `VERSION` too.
    #[cfg(unix)]
    #[test]
    fn a_shared_package_prefix_keeps_its_programs_and_its_version() {
        if this_machine_trusts_a_primary() {
            return;
        }
        let (home, _) = client_home("shared-prefix");
        let bin = home.join("opt/tools/bin");
        std::fs::create_dir_all(&bin).unwrap();
        for (file, text) in [("bin/ragon", "client"), ("bin/codex-code-mode-host", "another package's"), ("VERSION", "4.2.0\n")] {
            std::fs::write(home.join("opt/tools").join(file), text).unwrap();
        }
        assert!(platform::not_an_install(&bin).is_some(), "nothing shows that install.sh made it");
        let options = Options { yes: true, ..Options::default() };
        assert_eq!(run_at(Some(&home), &options, &bin, None), 1);
        assert_eq!(std::fs::read_to_string(bin.join("ragon")).unwrap(), "client");
        assert_eq!(std::fs::read_to_string(bin.join("codex-code-mode-host")).unwrap(), "another package's");
        assert_eq!(std::fs::read_to_string(home.join("opt/tools/VERSION")).unwrap(), "4.2.0\n");
        let _ = std::fs::remove_dir_all(&home);
    }

    /// With a record the folder can be anywhere, and only the noted content goes.
    #[cfg(unix)]
    #[test]
    fn a_client_with_a_record_loses_the_files_it_names() {
        use crate::install_record;
        use std::os::unix::fs::symlink;
        if this_machine_trusts_a_primary() {
            return;
        }
        let (home, _) = client_home("recorded");
        let dir = home.join("opt/tools");
        let bin = dir.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let files = [("bin/ragon", "client"), ("bin/ragon-search", "search"), ("bin/.ragon.update", "client"), ("bin/codex-code-mode-host", "another package's"), ("VERSION", "v0.9.12\n")];
        for (file, text) in files {
            std::fs::write(dir.join(file), text).unwrap();
        }
        let sum = |file: &str| install_record::sha256(&dir.join(file)).unwrap();
        let record = dir.join(install_record::NAME);
        let noted: String = ["bin/ragon", "bin/ragon-search", "VERSION"].iter().map(|file| format!("file\t{}\t{file}\n", sum(file))).collect();
        std::fs::write(&record, format!("{}\n{noted}", install_record::HEADER)).unwrap();
        std::fs::write(bin.join("ragon-search"), "built here").unwrap();
        std::fs::remove_file(home.join(".local/bin/ragon")).unwrap();
        for name in ["ragon", "ragon-search"] {
            symlink(bin.join(name), home.join(".local/bin").join(name)).unwrap();
        }
        assert_eq!(platform::not_an_install(&bin), None);
        let options = Options { yes: true, ..Options::default() };
        assert_eq!(run_at(Some(&home), &options, &bin, None), 0);
        assert_eq!(tree(&dir), ["bin/.install.lock", "bin/codex-code-mode-host", "bin/ragon-search"]);
        assert!(std::fs::symlink_metadata(home.join(".local/bin/ragon")).is_err());
        assert!(home.join(".local/bin/ragon-search").exists(), "what stays keeps its link");
        // One that cannot be read says nothing, so nothing goes.
        std::fs::write(&record, "ragon-install-record\t2\n").unwrap();
        assert!(platform::not_an_install(&bin).unwrap().contains("a newer Ragon wrote it"));
        let _ = std::fs::remove_dir_all(&home);
    }

    /// The record that an update began in an older install names the update's programs only: the others and
    /// `VERSION` go as they do without a record.
    #[cfg(unix)]
    #[test]
    fn an_older_client_whose_record_an_update_began_goes_whole() {
        use crate::install_record;
        if this_machine_trusts_a_primary() {
            return;
        }
        for changed in [false, true] {
            let (home, bin) = client_home("older-record");
            std::fs::write(bin.join("ragon-search"), "search").unwrap();
            let dir = bin.parent().unwrap();
            let sum = install_record::sha256(&bin.join("ragon")).unwrap();
            std::fs::write(dir.join(install_record::NAME), format!("{}\nolder\t-\tbin\nfile\t{sum}\tbin/ragon\n", install_record::HEADER)).unwrap();
            if changed {
                std::fs::write(bin.join("ragon"), "built here").unwrap();
            }
            let options = Options { yes: true, ..Options::default() };
            assert_eq!(run_at(Some(&home), &options, &bin, None), 0);
            if changed {
                assert_eq!(tree(dir), ["bin/.install.lock", "bin/ragon"]);
            } else {
                assert!(!dir.exists(), "the folder goes with the last of its files");
            }
            let _ = std::fs::remove_dir_all(&home);
        }
    }

    #[cfg(unix)]
    #[test]
    fn with_nobody_to_ask_and_no_yes_nothing_is_removed() {
        use std::io::IsTerminal;
        // Run by hand in a terminal this would prompt; CI and the build queue give it none.
        if std::io::stdin().is_terminal() || this_machine_trusts_a_primary() {
            return;
        }
        let (home, bin) = client_home("unasked");
        let before = tree(&home);
        let options = Options { purge: true, ..Options::default() };
        assert_eq!(run_at(Some(&home), &options, &bin, Some(&home.join(".ragon"))), 1);
        assert_eq!(tree(&home), before);
        assert!(std::fs::symlink_metadata(home.join(".local/bin/ragon")).is_ok(), "the link stays");
        let _ = std::fs::remove_dir_all(&home);
    }

    /// #2724: an update that holds `bin/.install.lock` is not under the uninstaller's feet: nothing goes, the lock
    /// stays, and the next run, with the lock free, finishes.
    #[cfg(unix)]
    #[test]
    fn an_uninstall_waits_for_nothing_and_removes_nothing_while_an_update_holds_the_lock() {
        use std::os::unix::io::AsRawFd;
        let (home, bin) = client_home("lock-held");
        let lock = bin.join(crate::update::DESTINATION_LOCK_FILE);
        std::fs::write(&lock, "").unwrap();
        let held = std::fs::File::open(&lock).unwrap();
        // SAFETY: `held` owns a live descriptor.
        assert_eq!(unsafe { libc::flock(held.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) }, 0);
        let before = tree(&home);
        let options = Options { yes: true, ..Options::default() };
        assert_eq!(run_at(Some(&home), &options, &bin, Some(&home.join(".ragon"))), 1, "an update is running");
        assert_eq!(tree(&home), before, "nothing was removed, and the locked file is where it was");
        drop(held);
        assert_eq!(run_at(Some(&home), &options, &bin, Some(&home.join(".ragon"))), 0, "the lock is free");
        assert!(!bin.exists());
        let _ = std::fs::remove_dir_all(&home);
    }

    /// #2724: an install that was never updated has no `bin/.install.lock` yet. The uninstaller makes it and holds
    /// it while it removes, so an update that starts meanwhile waits.
    #[cfg(target_os = "linux")]
    #[test]
    fn an_uninstall_holds_the_install_lock_where_no_update_ever_made_one() {
        use std::os::unix::fs::PermissionsExt;
        let (home, bin) = node_home("lock-new", "no such command");
        let lock = bin.join(crate::update::DESTINATION_LOCK_FILE);
        std::fs::remove_file(&lock).unwrap();
        // The node's services are stopped in the middle of the uninstall: what an update would find then.
        let script = format!(
            "#!/bin/sh\nif [ -f '{lock}' ] && ! flock -n '{lock}' true; then echo held; else echo free; fi >> '{log}'\n",
            lock = lock.display(),
            log = home.join("lock.log").display()
        );
        let admin = home.join(".local/share/dreamference/venv/bin/ragon-admin");
        std::fs::write(&admin, script).unwrap();
        std::fs::set_permissions(&admin, std::fs::Permissions::from_mode(0o755)).unwrap();
        let options = Options { node: true, yes: true, ..Options::default() };
        assert_eq!(run_at(Some(&home), &options, &bin, Some(&home.join(".ragon"))), 0);
        let seen = std::fs::read_to_string(home.join("lock.log")).unwrap();
        assert!(!seen.is_empty() && seen.lines().all(|line| line == "held"), "{seen}");
        assert!(!bin.exists(), "the lock that it made goes with the folder");
        let _ = std::fs::remove_dir_all(&home);
    }

    /// #2724: a node uninstall that stops half way leaves `ragon` in `bin`, and the lock's file with it: the lock is
    /// not unlinked before the rest of `bin` is gone.
    #[cfg(unix)]
    #[test]
    fn a_node_uninstall_that_stops_half_way_keeps_the_install_lock() {
        use std::os::unix::fs::PermissionsExt;
        let (home, bin) = node_home("lock-half", "no such command");
        // The venv cannot be emptied, which comes after the node's files.
        let folder = home.join(".local/share/dreamference/venv/bin");
        let mode = |mode| std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(mode)).unwrap();
        mode(0o555);
        let options = Options { node: true, yes: true, ..Options::default() };
        let code = run_at(Some(&home), &options, &bin, Some(&home.join(".ragon")));
        mode(0o755);
        assert_eq!(code, 1, "the venv stayed");
        assert!(bin.join("ragon").is_file(), "the client stays for the next run");
        assert!(bin.join(crate::update::DESTINATION_LOCK_FILE).is_file(), "so does its lock");
        assert_eq!(run_at(Some(&home), &options, &bin, Some(&home.join(".ragon"))), 0);
        assert!(!bin.exists());
        let _ = std::fs::remove_dir_all(&home);
    }

    /// #4533: the lock's file stays while something of the release does: a launcher that was changed since the
    /// install, or a file that could not be removed. So does a link of that name, whose lock was not taken.
    #[cfg(unix)]
    #[test]
    fn the_install_lock_stays_while_something_of_the_release_does() {
        use crate::install_record;
        if this_machine_trusts_a_primary() {
            return;
        }
        let mut gone = Vec::new();
        for case in ["node, changed launcher", "client, changed launcher", "client, stuck file", "client, link"] {
            let name = format!("lock-{}", case.replace([' ', ','], "-"));
            let node = case.starts_with("node");
            let (home, bin) = if node { node_home(&name, "no such command") } else { client_home(&name) };
            let lock = bin.join(crate::update::DESTINATION_LOCK_FILE);
            if case.ends_with("changed launcher") {
                let sum = |file: &str| install_record::sha256(&bin.parent().unwrap().join(file)).unwrap();
                let record = format!("{}\nfile\t{}\tbin/ragon\nfile\t{}\tVERSION\n", install_record::HEADER, sum("bin/ragon"), sum("VERSION"));
                std::fs::write(bin.with_file_name(install_record::NAME), record).unwrap();
                std::fs::write(bin.join("ragon"), "built here").unwrap();
            } else if case.ends_with("stuck file") {
                std::fs::create_dir(bin.join("ragon-search")).unwrap();
            } else {
                std::fs::write(home.join("elsewhere"), "").unwrap();
                std::os::unix::fs::symlink(home.join("elsewhere"), &lock).unwrap();
            }
            let options = Options { node, yes: true, ..Options::default() };
            let code = run_at(Some(&home), &options, &bin, Some(&home.join(".ragon")));
            assert_eq!(code, i32::from(case.ends_with("stuck file")), "{case}");
            assert_eq!(bin.join("ragon").exists(), case.ends_with("changed launcher"), "{case}");
            if std::fs::symlink_metadata(&lock).is_err() {
                gone.push(case);
            }
            let _ = std::fs::remove_dir_all(&home);
        }
        assert!(gone.is_empty(), "the lock went, the install did not: {gone:?}");
    }
}
