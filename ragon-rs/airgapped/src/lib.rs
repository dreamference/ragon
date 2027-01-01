//! How much of the internet a `ragon` session may use (specs/DREAMFERENCE_RAGON_AIRGAPPED.md).
//!
//! Two levels: `off` (everything, the default) and `on` (no network for anything the agent runs,
//! enforced by the command sandbox). A third, `duckduckgo` (search through DuckDuckGo only), was
//! removed: DuckDuckGo answered SearXNG with a CAPTCHA, so the level searched nothing.
//! A stored `duckduckgo` is now an invalid value, named and passed over like any other. Resolved
//! before every command, first match wins:
//!
//! 1. the session's file, `$CODEX_HOME/airgapped/<id>`, written by `/airgapped <level>`;
//! 2. `DREAMFERENCE_RAGON_AIRGAPPED`;
//! 3. `ragon_airgapped` in the configuration files, **strictest wins**: the repository's file
//!    can be written by the agent, so it may tighten the user-level file's level, never loosen it;
//! 4. `off`.
//!
//! A session seen at `on` is also **held** there by a seal: a file under the user's runtime
//! directory (`$XDG_RUNTIME_DIR/ragon-airgapped/<id>`), which the command sandbox mounts
//! read-only. The files of tiers 1 and 3 are not always out of a command's reach: `ragon` started
//! in the home directory makes `~/.ragon` and `~/.config` writable, so a command could rewrite its
//! own level. While a seal exists the level is `on` whatever those files say; only `/airgapped`
//! typed by the user, or a restart of `ragon`, removes it.
//!
//! Standard library only: this file is compiled into Codex's sandbox helper, the launcher and the
//! web commands.

use std::net::IpAddr;
use std::path::Path;
use std::path::PathBuf;

/// The level when nothing is configured. Mirrored by `DEFAULT_RAGON_AIRGAPPED` in Dreamference's
/// Python config, which a test compares with this line.
pub const DEFAULT_RAGON_AIRGAPPED: &str = "off";

/// The environment variable that overrides the configuration files.
pub const ENV_VAR: &str = "DREAMFERENCE_RAGON_AIRGAPPED";

/// The TOML key `/airgapped default` writes.
pub const TOML_KEY: &str = "ragon_airgapped";

/// The folder under `$CODEX_HOME` that holds one file per session.
pub const SESSION_DIR: &str = "airgapped";

/// The folder under the user's runtime directory that holds one seal per session held at `on`.
pub const SEAL_DIR: &str = "ragon-airgapped";

/// Set by Codex for a command it runs without a network.
pub const SANDBOX_NETWORK_DISABLED_ENV_VAR: &str = "CODEX_SANDBOX_NETWORK_DISABLED";

/// `off` keeps the read-only sandbox's commands off the network at `off` too ([`read_only_network`]).
/// The launcher sets it in `ragon`'s own environment when the user chose
/// `sandbox_workspace_write.network_access = false`, in `config.toml` or with `-c`.
pub const READ_ONLY_NETWORK_ENV_VAR: &str = "DREAMFERENCE_RAGON_READ_ONLY_NETWORK";

/// A level, ordered by strictness: `Off < On`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    Off,
    On,
}

impl Level {
    pub const ALL: [Level; 2] = [Level::Off, Level::On];

    /// Parses a level name, ignoring case and surrounding space.
    pub fn parse(name: &str) -> Option<Level> {
        match name.trim().to_ascii_lowercase().as_str() {
            "off" => Some(Level::Off),
            "on" => Some(Level::On),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Level::Off => "off",
            Level::On => "on",
        }
    }
}

/// Where the level in force came from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Source {
    Session,
    /// A seal holds the session at `on`, whatever the files say now.
    Sealed,
    Environment,
    ConfigFile(PathBuf),
    Default,
}

impl Source {
    pub fn label(&self) -> String {
        match self {
            Source::Session => "this session".to_string(),
            Source::Sealed => {
                "this session, held until /airgapped lifts it or ragon restarts".to_string()
            }
            Source::Environment => ENV_VAR.to_string(),
            Source::ConfigFile(path) => format!("{TOML_KEY} in {}", path.display()),
            Source::Default => "default".to_string(),
        }
    }

    /// The tier's name in `ragon airgapped --json`: `session`, `sealed`, `environment`, `config`
    /// or `default`.
    pub fn tier(&self) -> &'static str {
        match self {
            Source::Session => "session",
            Source::Sealed => "sealed",
            Source::Environment => "environment",
            Source::ConfigFile(_) => "config",
            Source::Default => "default",
        }
    }
}

/// A file as read: its text, or why it exists and could not be read.
pub type FileRead = Result<String, String>;

/// The level in force, where it came from, and any invalid values passed over on the way.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Resolved {
    pub level: Level,
    pub source: Source,
    pub invalid: Vec<String>,
}

/// The configuration file's value of the key, as [`resolve_read`] takes it: `Some(None)` when the top
/// level does not set it, `None` when the text is not TOML the resolver can follow up to the key or
/// the first table header (AIRGAPPED §6.5: it then counts as `on`). [`toml_value`] reads such text
/// line by line instead.
pub fn config_value(text: &str) -> Option<Option<String>> {
    top_level_value(text.trim_start_matches('\u{feff}'))
}

/// The value of the top-level `ragon_airgapped` key in TOML text, before the first table
/// header, as a TOML parser reads it: the key bare or quoted, the value a string of any of the
/// four kinds with its escapes read, or a boolean, read as Python's configuration reads it (`true`
/// is `on`). What comes before the key is followed as TOML, so a string or an array spanning
/// lines neither hides the key nor lends it a line of its own. Text this cannot follow is not
/// TOML, and a plain `ragon_airgapped = <value>` line is then still read. This keeps a TOML
/// parser out of the sandbox helper. A leading byte order mark is skipped: Windows PowerShell's
/// `-Encoding UTF8` writes one, and the key must not be missed behind it.
pub fn toml_value(text: &str) -> Option<String> {
    let text = text.trim_start_matches('\u{feff}');
    top_level_value(text).unwrap_or_else(|| line_value(text))
}

/// The key's value, `Some(None)` when the top level does not set it, `None` when the text is not
/// TOML this follows.
fn top_level_value(text: &str) -> Option<Option<String>> {
    let mut rest = text;
    loop {
        rest = skip_blank(rest);
        if rest.is_empty() || rest.starts_with('[') {
            return Some(None);
        }
        let (key, after) = toml_key(rest)?;
        let after = skip_space(skip_space(after).strip_prefix('=')?);
        if key == [TOML_KEY] {
            return Some(Some(match toml_string(after) {
                Some((value, _)) => value,
                None => bare_value(after),
            }));
        }
        rest = end_of_statement(skip_value(after)?)?;
    }
}

/// The first line `ragon_airgapped = <value>` before a line starting with `[`, for text that
/// is not TOML.
fn line_value(text: &str) -> Option<String> {
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            return None;
        }
        let Some(rest) = line.strip_prefix(TOML_KEY) else {
            continue;
        };
        let Some(value) = rest.trim_start().strip_prefix('=') else {
            continue;
        };
        return Some(bare_value(value));
    }
    None
}

/// A value that is not a string, read up to its comment, quotes trimmed; a boolean as a level.
fn bare_value(value: &str) -> String {
    let value = value
        .lines()
        .next()
        .unwrap_or("")
        .split('#')
        .next()
        .unwrap_or("")
        .trim();
    let value = value.trim_matches(|quote| quote == '"' || quote == '\'');
    match value {
        "true" => Level::On.name().to_string(),
        "false" => Level::Off.name().to_string(),
        _ => value.to_string(),
    }
}

fn skip_space(text: &str) -> &str {
    text.trim_start_matches([' ', '\t'])
}

/// Past whitespace, line ends and comments.
fn skip_blank(mut text: &str) -> &str {
    loop {
        text = text.trim_start_matches([' ', '\t', '\r', '\n']);
        match text.strip_prefix('#') {
            Some(comment) => text = comment.find('\n').map_or("", |end| &comment[end..]),
            None => return text,
        }
    }
}

/// Past the end of a key-value line: spaces, a comment, the line end.
fn end_of_statement(text: &str) -> Option<&str> {
    let text = skip_space(text);
    let text = match text.strip_prefix('#') {
        Some(comment) => comment.find('\n').map_or("", |end| &comment[end..]),
        None => text,
    };
    if text.is_empty() {
        return Some(text);
    }
    text.strip_prefix('\n')
        .or_else(|| text.strip_prefix("\r\n"))
}

/// A key, dotted or not, its parts bare or quoted, and the text after it.
fn toml_key(mut text: &str) -> Option<(Vec<String>, &str)> {
    let mut parts = Vec::new();
    loop {
        let (part, after) = if text.starts_with("\"\"\"") || text.starts_with("'''") {
            return None;
        } else if text.starts_with(['"', '\'']) {
            toml_string(text)?
        } else {
            let end = text
                .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '-'))
                .unwrap_or(text.len());
            if end == 0 {
                return None;
            }
            (text[..end].to_string(), &text[end..])
        };
        parts.push(part);
        match skip_space(after).strip_prefix('.') {
            Some(next) => text = skip_space(next),
            None => return Some((parts, after)),
        }
    }
}

/// A string of any of the four kinds, read, and the text after it.
fn toml_string(text: &str) -> Option<(String, &str)> {
    if let Some(body) = text.strip_prefix("\"\"\"") {
        basic_string(first_line_end(body), true)
    } else if let Some(body) = text.strip_prefix("'''") {
        let body = first_line_end(body);
        let end = body.find("'''")?;
        // Up to two more quotes end the string's content, not the string.
        let extra = body[end + 3..]
            .chars()
            .take_while(|&c| c == '\'')
            .count()
            .min(2);
        Some((body[..end + extra].to_string(), &body[end + 3 + extra..]))
    } else if let Some(body) = text.strip_prefix('"') {
        basic_string(body, false)
    } else {
        let body = text.strip_prefix('\'')?;
        let end = body.find(['\'', '\n'])?;
        body[end..]
            .starts_with('\'')
            .then(|| (body[..end].to_string(), &body[end + 1..]))
    }
}

/// A multi-line string's content: a line end right after the opening quotes is not part of it.
fn first_line_end(body: &str) -> &str {
    body.strip_prefix('\n')
        .or_else(|| body.strip_prefix("\r\n"))
        .unwrap_or(body)
}

/// A basic string's content after its opening quotes, read up to its closing ones.
fn basic_string(body: &str, multi_line: bool) -> Option<(String, &str)> {
    let mut out = String::new();
    let mut at = 0;
    while let Some(c) = body[at..].chars().next() {
        let next = at + c.len_utf8();
        match c {
            '"' if !multi_line => return Some((out, &body[next..])),
            '"' if body[at..].starts_with("\"\"\"") => {
                let extra = body[at + 3..]
                    .chars()
                    .take_while(|&c| c == '"')
                    .count()
                    .min(2);
                out.extend(std::iter::repeat_n('"', extra));
                return Some((out, &body[at + 3 + extra..]));
            }
            '\n' if !multi_line => return None,
            '\\' => {
                let escape = body[next..].chars().next()?;
                at = next + escape.len_utf8();
                match escape {
                    'b' => out.push('\u{8}'),
                    't' => out.push('\t'),
                    'n' => out.push('\n'),
                    'f' => out.push('\u{c}'),
                    'r' => out.push('\r'),
                    '"' => out.push('"'),
                    '\\' => out.push('\\'),
                    'u' | 'U' => {
                        let digits = if escape == 'u' { 4 } else { 8 };
                        let hex = body.get(at..at + digits)?;
                        if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
                            return None;
                        }
                        out.push(char::from_u32(u32::from_str_radix(hex, 16).ok()?)?);
                        at += digits;
                    }
                    // A backslash ending a line drops the line end and the whitespace after it.
                    ' ' | '\t' | '\r' | '\n' if multi_line => {
                        let tail = &body[next..];
                        let kept = tail.trim_start_matches([' ', '\t', '\r', '\n']);
                        if !tail[..tail.len() - kept.len()].contains('\n') {
                            return None;
                        }
                        at = body.len() - kept.len();
                    }
                    _ => return None,
                }
                continue;
            }
            c => out.push(c),
        }
        at = next;
    }
    None
}

/// Past a value: a string, an array or an inline table, nested, or a number, boolean or date.
fn skip_value(text: &str) -> Option<&str> {
    if text.starts_with(['"', '\'']) {
        return toml_string(text).map(|(_, rest)| rest);
    }
    if let Some(mut rest) = text.strip_prefix('[') {
        loop {
            rest = skip_blank(rest);
            if let Some(after) = rest.strip_prefix(']') {
                return Some(after);
            }
            rest = skip_blank(skip_value(rest)?);
            match rest.strip_prefix(',') {
                Some(after) => rest = after,
                None => return rest.strip_prefix(']'),
            }
        }
    }
    if let Some(mut rest) = text.strip_prefix('{') {
        loop {
            rest = skip_blank(rest);
            if let Some(after) = rest.strip_prefix('}') {
                return Some(after);
            }
            let (_, after) = toml_key(rest)?;
            rest = skip_blank(skip_value(skip_space(
                skip_space(after).strip_prefix('=')?,
            ))?);
            match rest.strip_prefix(',') {
                Some(after) => rest = after,
                None => return rest.strip_prefix('}'),
            }
        }
    }
    let scalar = |text: &str| {
        text.find(|c: char| !(c.is_ascii_alphanumeric() || "_+-.:".contains(c)))
            .unwrap_or(text.len())
    };
    let end = scalar(text);
    if end == 0 {
        return None;
    }
    let (token, rest) = text.split_at(end);
    // A date and a time may be parted by a space: `1979-05-27 07:32:00`.
    let bytes = token.as_bytes();
    if bytes.len() == 10
        && bytes[4] == b'-'
        && bytes[7] == b'-'
        && let Some(time) = rest.strip_prefix(' ')
        && time.starts_with(|c: char| c.is_ascii_digit())
    {
        return Some(&time[scalar(time)..]);
    }
    Some(rest)
}

/// Resolves the level from already-read tiers; [`resolve`] supplies the real ones. `configs` are
/// the configuration files that exist, as (path, text); the strictest level among them wins.
pub fn resolve_from(
    session: Option<&str>,
    environment: Option<&str>,
    configs: &[(PathBuf, String)],
) -> Resolved {
    let session = session.map(|text| Ok(text.to_string()));
    let configs: Vec<(PathBuf, FileRead)> = configs
        .iter()
        .map(|(path, text)| (path.clone(), Ok(text.clone())))
        .collect();
    resolve_read(session.as_ref(), environment, &configs)
}

/// [`resolve_from`] with files that may have failed to read. First match wins, and what cannot be
/// read counts as `on`, named in `invalid` (AIRGAPPED §6.5): a value that is not a level, an empty
/// session file or value, a file that exists and could not be read, and a configuration file that
/// is not TOML the resolver can follow. An empty environment variable is not a tier, and the files
/// of a tier that is not reached are not judged.
pub fn resolve_read(
    session: Option<&FileRead>,
    environment: Option<&str>,
    configs: &[(PathBuf, FileRead)],
) -> Resolved {
    fn level_of(value: &str, source: Source, invalid: &mut Vec<String>) -> (Level, Source) {
        let value = value.trim();
        match Level::parse(value) {
            Some(level) => (level, source),
            None => {
                invalid.push(format!(
                    "\"{value}\" from {} is not a level: taken as on",
                    source.label()
                ));
                (Level::On, source)
            }
        }
    }
    let mut invalid = Vec::new();
    let mut found = match session {
        Some(Ok(text)) => Some(level_of(text, Source::Session, &mut invalid)),
        Some(Err(why)) => {
            invalid.push(format!(
                "could not read this session's level file ({why}): taken as on"
            ));
            Some((Level::On, Source::Session))
        }
        None => None,
    };
    if found.is_none()
        && let Some(value) = environment.filter(|value| !value.trim().is_empty())
    {
        found = Some(level_of(value, Source::Environment, &mut invalid));
    }
    if found.is_none() {
        for (path, text) in configs {
            let source = Source::ConfigFile(path.clone());
            let level = match text.as_deref().map(config_value) {
                Ok(Some(None)) => continue,
                Ok(Some(Some(value))) => level_of(&value, source, &mut invalid),
                Ok(None) => {
                    invalid.push(format!(
                        "could not read {} as TOML up to {TOML_KEY}: taken as on",
                        path.display()
                    ));
                    (Level::On, source)
                }
                Err(why) => {
                    invalid.push(format!(
                        "could not read {} ({why}): taken as on",
                        path.display()
                    ));
                    (Level::On, source)
                }
            };
            if found
                .as_ref()
                .is_none_or(|(strictest, _)| level.0 > *strictest)
            {
                found = Some(level);
            }
        }
    }
    let (level, source) = found.unwrap_or((Level::Off, Source::Default));
    Resolved {
        level,
        source,
        invalid,
    }
}

/// The user's home folder: `HOME`; on Windows `USERPROFILE`, else `HOME`.
/// The same rule as the node locator's, so the copies cannot disagree.
pub fn home_dir() -> Option<PathBuf> {
    home_of(&|name| std::env::var_os(name))
}

/// [`home_dir`] in the environment that `var` reads.
pub fn home_of(var: &dyn Fn(&str) -> Option<std::ffi::OsString>) -> Option<PathBuf> {
    let (home, profile) = (var("HOME"), var("USERPROFILE"));
    if cfg!(windows) {
        home_from(profile, home)
    } else {
        home_from(home, profile)
    }
}

/// The first of the two values that is set and not empty, in the order [`home_dir`] gives them.
pub fn home_from(
    home: Option<std::ffi::OsString>,
    userprofile: Option<std::ffi::OsString>,
) -> Option<PathBuf> {
    home.filter(|home| !home.is_empty())
        .or_else(|| userprofile.filter(|home| !home.is_empty()))
        .map(PathBuf::from)
}

/// On Windows the folder that `HOME` names beside another `USERPROFILE`. Ragon kept its files there
/// before it went by the profile folder. They stay there: a level or a refusal set in them still
/// holds (the strictest of both places), and nothing is written, moved or deleted there.
pub fn old_home_dir() -> Option<PathBuf> {
    let old = old_home_from(
        std::env::var_os("HOME"),
        std::env::var_os("USERPROFILE"),
        cfg!(windows),
    )?;
    let real = |path: &Path| std::fs::canonicalize(path).ok();
    let same = real(&old).is_some_and(|old| home_dir().and_then(|home| real(&home)) == Some(old));
    (!same).then_some(old)
}

/// [`old_home_dir`] on given values: none where both name one folder, however it is spelled.
pub fn old_home_from(
    home: Option<std::ffi::OsString>,
    userprofile: Option<std::ffi::OsString>,
    windows: bool,
) -> Option<PathBuf> {
    let home = home.filter(|home| windows && !home.is_empty())?;
    let profile = userprofile.filter(|profile| !profile.is_empty())?;
    let spelled = |path: &std::ffi::OsStr| {
        let path = path.to_string_lossy().replace('/', "\\");
        path.trim_end_matches('\\').to_lowercase()
    };
    (spelled(&home) != spelled(&profile)).then(|| PathBuf::from(home))
}

/// `$CODEX_HOME`, or `~/.ragon` when a shell-environment policy stripped the variable.
pub fn codex_home() -> Option<PathBuf> {
    match std::env::var_os("CODEX_HOME") {
        Some(home) if !home.is_empty() => Some(PathBuf::from(home)),
        _ => Some(home_dir()?.join(".ragon")),
    }
}

/// A session's level file. Ids are UUIDs; anything else is refused rather than joined to a path.
pub fn session_file(id: &str) -> Option<PathBuf> {
    if id.is_empty() || !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
        return None;
    }
    Some(codex_home()?.join(SESSION_DIR).join(id))
}

/// The user-level configuration file, the one `/airgapped default` writes.
pub fn user_config_file() -> Option<PathBuf> {
    Some(user_config_in(&home_dir()?))
}

/// Beside the user-level configuration file: whoever changes that file holds it, Ragon's Python too
/// (`USER_LOCK_FILE` in dreamference/config/config_file_storage_manager.py).
const USER_LOCK_FILE: &str = ".config.lock";

/// Waits until nobody else is changing `file`, a user-level configuration file, and keeps it so
/// until the answer is dropped: taken before the file is read, no change made meanwhile is lost or
/// put back over this one. None for any other file. None too when the lock cannot be had in ten
/// seconds: `/airgapped default on` has to be saved also then.
pub fn hold_user_config(file: &Path) -> Option<std::fs::File> {
    try_hold_user_config(file).ok().flatten()
}

/// [`hold_user_config`] for a change that must not be made without the lock: `Err` when it cannot be had.
pub fn try_hold_user_config(file: &Path) -> Result<Option<std::fs::File>, String> {
    if !file.ends_with(".config/dreamference/config.toml") {
        return Ok(None);
    }
    let Some(folder) = file.parent() else { return Ok(None) };
    let failed = |err: std::io::Error| format!("could not lock {}: {err}; nothing was changed", file.display());
    std::fs::create_dir_all(folder).map_err(failed)?;
    let mut options = std::fs::OpenOptions::new();
    options.read(true).append(true).create(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let lock = options.open(folder.join(USER_LOCK_FILE)).map_err(failed)?;
    #[cfg(unix)]
    if let Ok(owner) = std::fs::metadata(folder) {
        // Made by root in another account's folder, it must not shut that account out.
        use std::os::unix::fs::MetadataExt;
        let _ = std::os::unix::fs::fchown(&lock, Some(owner.uid()), Some(owner.gid()));
    }
    for _ in 0..200 {
        match lock.try_lock() {
            Ok(()) => return Ok(Some(lock)),
            Err(std::fs::TryLockError::WouldBlock) => std::thread::sleep(std::time::Duration::from_millis(50)),
            Err(std::fs::TryLockError::Error(err)) => return Err(failed(err)),
        }
    }
    Err(format!("another program is changing {}; nothing was changed, try again", file.display()))
}

/// The user-level configuration file of the user whose home folder is `home`.
fn user_config_in(home: &Path) -> PathBuf {
    home.join(".config").join("dreamference").join("config.toml")
}

/// `file` and, where it is this user's own [`user_config_file`], the one in [`old_home_dir`] after
/// it: whoever reads the air gap from the user-level file reads both, and the strictest counts.
pub fn with_old_home(file: &Path) -> Vec<PathBuf> {
    with_old_home_in(file, home_dir().as_deref(), old_home_dir().as_deref())
}

/// [`with_old_home`] for given home folders.
pub fn with_old_home_in(file: &Path, home: Option<&Path>, old: Option<&Path>) -> Vec<PathBuf> {
    let own = home.is_some_and(|home| user_config_in(home) == file);
    let old = old.filter(|_| own).map(user_config_in);
    std::iter::once(file.to_path_buf()).chain(old).collect()
}

/// The configuration files to read, in the order they are named when two agree: the one
/// `DREAMFERENCE_CONFIG_PATH` names or `./dreamference.toml`, then the user-level file, then the one
/// in [`old_home_dir`].
pub fn config_files(cwd: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    match std::env::var_os("DREAMFERENCE_CONFIG_PATH") {
        Some(path) if !path.is_empty() => files.push(PathBuf::from(path)),
        _ => files.push(cwd.join("dreamference.toml")),
    }
    for user in user_config_file().iter().flat_map(|user| with_old_home(user)) {
        if !files.contains(&user) {
            files.push(user);
        }
    }
    files
}

/// The folders a sandboxed command can write under the workspace-write sandbox: the working
/// directory, `/tmp` (not on Windows) and the temporary folder `tmpdir`. (Folders the user adds as
/// `writable_roots` are not known here.)
pub fn writable_roots(cwd: &Path, tmpdir: Option<&Path>) -> Vec<PathBuf> {
    let mut roots = vec![cwd.to_path_buf()];
    if !cfg!(windows) {
        roots.push(PathBuf::from("/tmp"));
    }
    if let Some(tmpdir) = tmpdir
        && !tmpdir.as_os_str().is_empty()
    {
        roots.push(tmpdir.to_path_buf());
    }
    roots
}

/// The variables naming the temporary folders a command can write: `TMPDIR`, or on Windows `TEMP`
/// and `TMP`.
pub const TEMP_VARS: &[&str] = if cfg!(windows) {
    &["TEMP", "TMP"]
} else {
    &["TMPDIR"]
};

/// Whether `path` lies in (or is) one of `roots`, comparing real paths where they exist.
pub fn within(path: &Path, roots: &[PathBuf]) -> bool {
    let path = real_path(path);
    roots.iter().any(|root| path.starts_with(real_path(root)))
}

/// `path` with its deepest existing ancestor resolved, links followed, and the rest appended as
/// written: a file not created yet still compares with the folder it would be created in. On
/// Windows, `canonicalize` gives the resolved part the verbatim prefix (`\\?\C:\…`) and nothing else
/// has it, so it is removed.
pub fn real_path(path: &Path) -> PathBuf {
    let mut rest = Vec::new();
    let mut existing = path;
    loop {
        if let Ok(resolved) = std::fs::canonicalize(existing) {
            let mut real = without_verbatim_prefix(resolved);
            for part in rest.iter().rev() {
                real.push(part);
            }
            return real;
        }
        match (existing.parent(), existing.file_name()) {
            (Some(parent), Some(name)) => {
                rest.push(name.to_os_string());
                existing = parent;
            }
            _ => return path.to_path_buf(),
        }
    }
}

/// `C:\…` for `\\?\C:\…`; any other path, a verbatim UNC one included, as it is.
fn without_verbatim_prefix(path: PathBuf) -> PathBuf {
    match path.to_str().and_then(|text| text.strip_prefix(r"\\?\")) {
        Some(rest) if !rest.starts_with(r"UNC\") => PathBuf::from(rest),
        _ => path,
    }
}

/// [`writable_roots`] for this process: its working directory and its temporary folders.
fn writable_roots_here() -> Vec<PathBuf> {
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let mut roots = writable_roots(&cwd, None);
    for var in TEMP_VARS {
        if let Some(dir) = std::env::var_os(var)
            .filter(|dir| !dir.is_empty())
            .map(PathBuf::from)
            && !roots.contains(&dir)
        {
            roots.push(dir);
        }
    }
    roots
}

/// Whether a sandboxed command started here could rewrite the files the level is read from:
/// `$CODEX_HOME` (the session's file) or the user-level configuration file lies in a folder
/// commands can write. True for `ragon` started in the home directory.
pub fn level_files_exposed() -> bool {
    let roots = writable_roots_here();
    codex_home().is_some_and(|home| within(&home, &roots))
        || user_config_file().is_some_and(|file| {
            with_old_home(&file).iter().any(|file| within(file, &roots))
        })
}

/// The user's runtime directory: `$XDG_RUNTIME_DIR`, or `/run/user/<uid>` when a shell-environment
/// policy stripped the variable. systemd creates it per login, owned by the user, and the command
/// sandbox mounts it read-only (measured: a sandboxed `touch` there fails with
/// "Read-only file system", from the home directory too). On Windows, `%LOCALAPPDATA%\Ragon`:
/// the sandbox runs commands as its own local accounts, which cannot write the user's profile
/// (specs/DREAMFERENCE_RAGON_WINDOWS_ARM.md §7.3).
#[cfg(windows)]
fn runtime_dir() -> Option<PathBuf> {
    let dir = windows_runtime_dir_from(std::env::var_os("LOCALAPPDATA"))?;
    std::fs::create_dir_all(&dir).ok()?;
    Some(dir)
}

/// The Windows runtime directory for a given `LOCALAPPDATA`: `<it>\Ragon`, none when it is unset
/// or empty. Apart from [`runtime_dir`] so that any machine's tests check it.
#[cfg_attr(not(windows), allow(dead_code))]
fn windows_runtime_dir_from(local_app_data: Option<std::ffi::OsString>) -> Option<PathBuf> {
    let base = PathBuf::from(local_app_data.filter(|dir| !dir.is_empty())?);
    Some(base.join("Ragon"))
}

#[cfg(not(windows))]
fn runtime_dir() -> Option<PathBuf> {
    configured_runtime_dir()
        .filter(|dir| dir.is_dir())
        .or_else(|| login_runtime_dir().flatten().filter(|dir| dir.is_dir()))
}

/// The folders where seals may be, from one look at each: the one the environment names, and on Linux
/// also the login's own (`/run/user/<uid>`). The login's sockets stay where they are when
/// `XDG_RUNTIME_DIR` changes, and so do the seals written before it did (tracker #3561).
#[derive(Debug, Default)]
struct RuntimeDirs {
    there: Vec<PathBuf>,
    /// Nothing is there, or no folder.
    absent: Vec<PathBuf>,
    /// The system does not say what is there.
    unknown: Vec<PathBuf>,
    /// The session's own place for seals, the first of them, is there; or none is named here at all.
    first_is_known: bool,
}

impl RuntimeDirs {
    /// Where a socket or a seal can be. One that cannot be looked at may hold one.
    fn possible(&self) -> impl Iterator<Item = &PathBuf> {
        self.there.iter().chain(&self.unknown)
    }
}

#[cfg(not(windows))]
fn runtime_dirs() -> RuntimeDirs {
    let mut dirs = RuntimeDirs::default();
    let login = login_runtime_dir();
    let mut named: Vec<PathBuf> = configured_runtime_dir().into_iter().chain(login.iter().flatten().cloned()).collect();
    named.dedup();
    for (place, dir) in named.into_iter().enumerate() {
        let found = std::fs::metadata(&dir);
        let is_there = found.as_ref().is_ok_and(std::fs::Metadata::is_dir);
        dirs.first_is_known |= place == 0 && is_there;
        match found {
            _ if is_there => dirs.there.push(dir),
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => dirs.unknown.push(dir),
            _ => dirs.absent.push(dir),
        }
    }
    // Only Linux has a place that is there without being named.
    let none = dirs.there.is_empty() && dirs.absent.is_empty() && dirs.unknown.is_empty();
    dirs.first_is_known |= none && !cfg!(target_os = "linux");
    // A login whose folder cannot be told may hold a seal.
    dirs.first_is_known &= login.is_some();
    dirs
}

/// Every account has `LOCALAPPDATA`; where it was taken away, the seals are somewhere else.
#[cfg(windows)]
fn runtime_dirs() -> RuntimeDirs {
    let there: Vec<PathBuf> = runtime_dir().into_iter().collect();
    RuntimeDirs { first_is_known: !there.is_empty(), there, ..RuntimeDirs::default() }
}

/// The folder that the environment names.
#[cfg(not(windows))]
fn configured_runtime_dir() -> Option<PathBuf> {
    std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).filter(|dir| dir.is_absolute())
}

/// The folder that a login makes: `Some(None)` on a system without one, `None` when the user's number is
/// not known.
#[cfg(not(windows))]
#[cfg_attr(not(target_os = "linux"), allow(clippy::unnecessary_wraps))]
fn login_runtime_dir() -> Option<Option<PathBuf>> {
    #[cfg(target_os = "linux")]
    {
        #[cfg(test)]
        if let Some(path) = tests::LOGIN_RUNTIME.with(|value| value.borrow().clone()) {
            return Some(path);
        }
        use std::os::unix::fs::MetadataExt;
        let uid = std::fs::metadata("/proc/self").ok()?.uid();
        Some(Some(PathBuf::from(format!("/run/user/{uid}"))))
    }
    #[cfg(not(target_os = "linux"))]
    Some(None)
}

/// Where seals are kept, if there is a place for them a sandboxed command cannot write: the
/// runtime directory, unless it lies in a writable folder itself (`ragon` started in `/`).
pub fn seal_dir() -> Option<PathBuf> {
    let dir = runtime_dir()?;
    (!within(&dir, &writable_roots_here())).then(|| dir.join(SEAL_DIR))
}

/// A session's seal. Ids are checked as for [`session_file`].
pub fn seal_file(id: &str) -> Option<PathBuf> {
    if id.is_empty() || !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
        return None;
    }
    Some(seal_dir()?.join(id))
}

/// Whether any of `ids` is held at `on` by a seal. Seals are read in every runtime directory
/// ([`runtime_dirs`]), wherever this process works: [`seal_dir`] judges by the working directory where seals may be
/// written, and Codex's sandbox helper runs in each command's own folder, which the model
/// chooses, so a command started in `/` would not have seen the seal `ragon` wrote. A seal only
/// ever tightens the level, so one is honoured wherever it could have come from, and one that cannot
/// be read counts too.
pub fn sealed(ids: &[&str]) -> bool {
    let folders = runtime_dirs();
    ids.iter()
        .filter(|id| seal_file_name(id))
        .any(|id| folders.possible().any(|dir| read_file(&dir.join(SEAL_DIR).join(id)).is_some()))
}

/// Whether a seal written by process `pid` holds a session at `on`. A seal's content is its
/// writer's pid (the launcher's airgapped module), so the process that runs a session, and an MCP
/// server whose parent is that process, can find it without knowing the thread id. Read wherever
/// seals may be, as [`sealed`] reads them.
pub fn sealed_by(pid: u32) -> bool {
    runtime_dirs().possible().any(|dir| sealed_in(&dir.join(SEAL_DIR), pid))
}

/// [`sealed_by`] for the seals in `dir`.
pub fn sealed_in(dir: &Path, pid: u32) -> bool {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return false;
    };
    let own = pid.to_string();
    entries
        .flatten()
        .any(|entry| std::fs::read_to_string(entry.path()).is_ok_and(|text| text.trim() == own))
}

/// The `config` entry with which `ragon web` tells the shared app-server that a thread belongs to a
/// phone bridge and may have the browser tools (BROWSER_USE §15.2 BR-8).
pub const PHONE_BROWSER_CONFIG: &str = "ragon_phone_browser";

/// The start of the name of a bridge mark: `<this>-<thread>`, beside the seals.
const BRIDGE_MARK: &str = "ragon-bridge-thread";

/// Where the phone bridge marks the threads whose turn it is running: the runtime directory, which
/// a sandboxed command cannot write; where there is none (macOS), the Ragon home.
pub fn bridge_marks_dir(codex_home: &Path) -> PathBuf {
    runtime_dir().unwrap_or_else(|| codex_home.to_path_buf())
}

fn bridge_mark(dir: &Path, thread: &str) -> Option<PathBuf> {
    let named = !thread.is_empty()
        && thread.len() <= 64
        && thread.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
    named.then(|| dir.join(format!("{BRIDGE_MARK}-{thread}")))
}

/// Marks `thread` in `dir` as one whose running turn came from a phone. `proof` is a fresh secret:
/// the browser takes an approval only with it, so only the bridge that wrote the mark can approve.
pub fn mark_bridge_thread(dir: &Path, thread: &str, proof: &str) -> std::io::Result<()> {
    use std::io::Write;
    let path = bridge_mark(dir, thread)
        .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidInput, "not a thread id"))?;
    // A mark left by a bridge that was stopped mid-turn holds a proof nobody has any more.
    match std::fs::remove_file(&path) {
        Err(err) if err.kind() != std::io::ErrorKind::NotFound => return Err(err),
        _ => {}
    }
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(&path)?.write_all(proof.as_bytes())
}

/// Removes the mark when the bridge's turn is over.
pub fn unmark_bridge_thread(dir: &Path, thread: &str) {
    if let Some(path) = bridge_mark(dir, thread) {
        let _ = std::fs::remove_file(path);
    }
}

/// The proof in `thread`'s mark; None when no phone turn runs in it or the mark cannot be read.
pub fn bridge_proof(dir: &Path, thread: &str) -> Option<String> {
    let path = bridge_mark(dir, thread)?;
    if !std::fs::symlink_metadata(&path).ok()?.is_file() {
        return None;
    }
    std::fs::read_to_string(path).ok().filter(|proof| proof.len() >= 32)
}

/// Whether `id` may name a seal: ids are UUIDs, as for [`session_file`].
fn seal_file_name(id: &str) -> bool {
    !id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
}

/// What the files say, corrected for what a command could have done to them. `sealed`: a seal
/// holds the session at `on`. `exposed`: with no seal and no place to keep one, a session file a
/// command could have rewritten may tighten the configured level, never loosen it (spec §5.3).
pub fn resolve_guarded(
    session: Option<&str>,
    environment: Option<&str>,
    configs: &[(PathBuf, String)],
    sealed: bool,
    exposed: bool,
) -> Resolved {
    let session = session.map(|text| Ok(text.to_string()));
    let configs: Vec<(PathBuf, FileRead)> = configs
        .iter()
        .map(|(path, text)| (path.clone(), Ok(text.clone())))
        .collect();
    resolve_guarded_read(session.as_ref(), environment, &configs, sealed, exposed)
}

/// [`resolve_guarded`] with files that may have failed to read, as [`resolve_read`] takes them.
pub fn resolve_guarded_read(
    session: Option<&FileRead>,
    environment: Option<&str>,
    configs: &[(PathBuf, FileRead)],
    sealed: bool,
    exposed: bool,
) -> Resolved {
    let mut resolved = resolve_read(session, environment, configs);
    if sealed {
        if resolved.level != Level::On {
            resolved.invalid.push(format!(
                "ignored \"{}\" from {}: the session is held at on",
                resolved.level.name(),
                resolved.source.label()
            ));
        }
        resolved.level = Level::On;
        resolved.source = Source::Sealed;
    } else if exposed && resolved.source == Source::Session {
        let configured = resolve_read(None, environment, configs);
        if resolved.level < configured.level {
            let note = format!(
                "ignored \"{}\" from this session: commands can write the level file here, so it may not loosen {}",
                resolved.level.name(),
                configured.source.label()
            );
            resolved = configured;
            resolved.invalid.push(note);
        }
    }
    resolved
}

/// Reads a tier's file: `None` when it does not exist, its text, or why it could not be read.
/// A link that leads to nothing, in the file's place or on the way to it, is not a missing file:
/// somebody put a setting there, and it cannot be read.
pub fn read_file(path: &Path) -> Option<FileRead> {
    file_tier(path, std::fs::read_to_string(path))
}

fn file_tier(path: &Path, result: std::io::Result<String>) -> Option<FileRead> {
    match result {
        Ok(text) => Some(Ok(text)),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => (!is_missing(path))
            .then(|| Err("something on the way to it is no folder, or a link to nothing".into())),
        Err(err) => Some(Err(err.to_string())),
    }
}

/// Whether nothing is at `path`: the nearest thing on the way to it is a folder. Windows says "not
/// found" also where a file is in a folder's place.
fn is_missing(path: &Path) -> bool {
    for (above, part) in path.ancestors().enumerate() {
        match part.symlink_metadata() {
            Ok(_) => return above > 0 && part.is_dir(),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => return false,
        }
    }
    true
}

/// Maximum bytes read from any one automation configuration tier.
#[cfg(feature = "automation-reader")]
pub const AUTOMATION_CONFIG_LIMIT: usize = 256 * 1024;

/// Reads one tier without blocking on a pipe or device. A link is followed, as every other reader
/// of these files does.
#[cfg(feature = "automation-reader")]
fn read_automation_file(path: &Path) -> Option<FileRead> {
    use std::io::{Error, Read};
    let read = || {
        let mut options = std::fs::OpenOptions::new();
        options.read(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.custom_flags(libc::O_NONBLOCK);
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            options.security_qos_flags(0); // SECURITY_ANONYMOUS
        }
        let file = options.open(path)?;
        let metadata = file.metadata()?;
        if !metadata.is_file() {
            return Err(Error::other(
                "automation configuration is not a regular file",
            ));
        }
        let mut text = String::new();
        file.take(AUTOMATION_CONFIG_LIMIT as u64 + 1)
            .read_to_string(&mut text)?;
        if text.len() > AUTOMATION_CONFIG_LIMIT {
            return Err(Error::other(
                "automation configuration exceeds the size limit",
            ));
        }
        Ok(text)
    };
    file_tier(path, read())
}

/// A scheduled run has no interactive session tier. An invalid environment value and an
/// unreadable configuration at the selected tier both resolve to On before the runner starts.
#[cfg(feature = "automation-reader")]
pub fn resolve_automation_in(cwd: &Path) -> Resolved {
    match std::env::var(ENV_VAR) {
        Err(std::env::VarError::NotPresent) => {}
        Ok(value) if value.len() <= 256 => {
            if !value.trim().is_empty() {
                return resolve_read(None, Some(&value), &[]);
            }
        }
        _ => {
            return Resolved {
                level: Level::On,
                source: Source::Environment,
                invalid: vec!["invalid automation air-gap environment value".into()],
            };
        }
    }
    resolve_in_with(&[], None, cwd, read_automation_file)
}

/// [`resolve_automation_in`] for a scheduled turn inside an existing chat: the chat's own level is
/// the first tier, read by the same bounded reader. An invalid environment value counts as On.
#[cfg(feature = "automation-reader")]
pub fn resolve_automation_thread_in(thread: &str, cwd: &Path) -> Resolved {
    let environment = match std::env::var(ENV_VAR) {
        Err(std::env::VarError::NotPresent) => None,
        Ok(value) if value.len() <= 256 => Some(value),
        _ => Some("invalid".to_string()),
    };
    resolve_in_with(&[thread], environment, cwd, read_automation_file)
}

/// Resolves the level for the first of `ids` that has a session file, reading every tier and the
/// seals.
pub fn resolve(ids: &[&str]) -> Resolved {
    resolve_with(ids, std::env::var(ENV_VAR).ok())
}

/// [`resolve`] with the environment tier's value given, for a command whose environment is not
/// this process's.
pub fn resolve_with(ids: &[&str], environment: Option<String>) -> Resolved {
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    resolve_in(ids, environment, &cwd)
}

/// [`resolve_with`] for a session that works in `cwd`, not in this process's folder: the
/// repository's configuration file is `cwd`'s. The app's policy layer judges a thread this way,
/// from the folder the thread works in, as the sandbox helper judges its commands.
pub fn resolve_in(ids: &[&str], environment: Option<String>, cwd: &Path) -> Resolved {
    resolve_in_with(ids, environment, cwd, read_file)
}

fn resolve_in_with(
    ids: &[&str],
    environment: Option<String>,
    cwd: &Path,
    read: fn(&Path) -> Option<FileRead>,
) -> Resolved {
    let session = ids
        .iter()
        .filter_map(|id| session_file(id))
        .find_map(|path| read(&path));
    let configs: Vec<(PathBuf, FileRead)> = config_files(cwd)
        .into_iter()
        .filter_map(|path| read(&path).map(|text| (path, text)))
        .collect();
    let exposed = seal_dir().is_none() && level_files_exposed();
    resolve_guarded_read(
        session.as_ref(),
        environment.as_deref(),
        &configs,
        sealed(ids),
        exposed,
    )
}

/// Whether a node is air-gapped: its programs share this one answer. `on` wins over `off` wherever it
/// is said: in the environment, in the files of the account that asks, and in the file that Admin
/// writes under `admins_home`, where that is another folder than the account's own. A file that cannot
/// be read counts as `on`.
pub fn node_airgapped(admins_home: Option<&Path>) -> bool {
    let environment = std::env::var_os(ENV_VAR).map(|value| value.to_string_lossy().into_owned());
    let admins = admins_home.map(user_config_in);
    let on = |file: &Path| {
        read_file(file).is_some_and(|text| resolve_read(None, None, &[(file.to_path_buf(), text)]).level == Level::On)
    };
    [environment, None].into_iter().any(|said| resolve_with(&[], said).level == Level::On)
        || admins.is_some_and(|file| on(&file))
}

/// Whether a session that works in `cwd` must have no network.
pub fn sealed_at(ids: &[&str], cwd: &Path) -> bool {
    resolve_in(ids, std::env::var(ENV_VAR).ok(), cwd).level == Level::On
}

/// What tells a file or a folder from another one and from itself after a change.
#[derive(Clone, Debug, PartialEq, Eq)]
struct FileState {
    written: std::time::SystemTime,
    /// The system's own time of the last change, a rename and a new `written` included, since the
    /// Unix epoch. No program can set it back.
    changed: std::time::Duration,
    len: u64,
    /// The disk and the number there; `None` on a file system without one.
    id: Option<(u64, u128)>,
}

impl FileState {
    /// `Ok(None)` for a file that is not there.
    fn of(path: &Path) -> std::io::Result<Option<FileState>> {
        match Self::read(path) {
            Ok(state) => Ok(Some(state)),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(err) => Err(err),
        }
    }

    #[cfg(not(windows))]
    fn read(path: &Path) -> std::io::Result<Self> {
        let meta = std::fs::metadata(path)?;
        let (changed, id) = changed_and_id(path, &meta)?;
        let state = FileState {
            written: std::time::UNIX_EPOCH
                + step(
                    meta.modified()?
                        .duration_since(std::time::UNIX_EPOCH)
                        .unwrap_or_default(),
                ),
            changed: step(changed),
            len: meta.len(),
            id,
        };
        #[cfg(test)]
        let state = tests::seen_as(path, state);
        Ok(state)
    }

    /// Whether a folder above a watched one is the one it was and was not moved meanwhile. What comes
    /// and goes in it says nothing about the policy, and changes both times at once; a rename of the
    /// folder changes `changed` alone, and shows unless something came or went in it afterwards.
    fn stayed(&self, before: &FileState) -> bool {
        let entries_changed = || {
            self.written != before.written
                && self
                    .written
                    .duration_since(std::time::UNIX_EPOCH)
                    .is_ok_and(|written| written == self.changed)
        };
        self.id == before.id && (self.changed == before.changed || entries_changed())
    }
}

/// How long [`Open::now`] waits for a file system's clock to go on. No proof of anything: a clock that
/// has not moved by then leaves the session not open.
const CLOCK_WAIT: std::time::Duration = std::time::Duration::from_millis(50);

/// A time as the file system keeps it. Only a test makes its steps longer, as some disks have them.
fn step(time: std::time::Duration) -> std::time::Duration {
    #[cfg(test)]
    if let Some(step) = tests::CLOCK_STEP.with(std::cell::Cell::get) {
        return std::time::Duration::from_secs(time.as_secs() / step * step);
    }
    time
}

/// The time that a change in the disk `disk` gets now, as that disk keeps it: of a file made for the
/// question. On Linux it is one without a name in one of `folders`, which leaves nothing behind; else
/// a named sample in an unwatched directory on that disk. If the usual scratch directories and
/// volume root are unavailable, a writable workspace can host a dedicated observation directory.
/// Creating that directory precedes the baseline. Subsequent samples change only its contents.
fn clock_of(
    disk: u64,
    folders: &[(PathBuf, u64)],
    watched: &[Option<(u64, u128)>],
    sessions: &[PathBuf],
) -> Option<std::time::Duration> {
    #[cfg(all(test, target_os = "linux"))]
    if tests::SILENT_DISK.get() == Some(disk) {
        return None;
    }
    let on_disk = folders.iter().filter(|(_, of)| *of == disk);
    if let Some(now) = on_disk.into_iter().find_map(|(folder, _)| nameless(folder, disk)) {
        return Some(now);
    }
    static COUNT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let is_a_root = |folder: &&PathBuf| FileState::of(folder).ok().flatten().is_some_and(|state| is_root(folder, &state));
    let roots = folders.iter().filter(|(_, of)| *of == disk).map(|(folder, _)| folder).filter(is_a_root).cloned();
    let workspaces = sessions.iter().filter_map(|workspace| {
        if FileState::of(workspace).ok()??.id?.0 != disk {
            return None;
        }
        let folder = workspace.join(".ragon-clock");
        match std::fs::create_dir(&folder) {
            Ok(()) => (),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => (),
            Err(_) => return None,
        }
        // A pre-existing file or redirect is not our observation directory.
        let meta = std::fs::symlink_metadata(&folder).ok()?;
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            if meta.file_attributes() & 0x400 != 0 { // FILE_ATTRIBUTE_REPARSE_POINT
                return None;
            }
        }
        meta.is_dir().then_some(folder)
    });
    clock_folders(sessions).into_iter().chain(roots).chain(workspaces).find_map(|folder| {
        let id = FileState::of(&folder).ok()??.id?;
        if id.0 != disk || watched.contains(&Some(id)) {
            return None;
        }
        let count = COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let path = folder.join(format!(".ragon-clock-{}-{count}", std::process::id()));
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            options.read(true).custom_flags(0x0400_0000); // FILE_FLAG_DELETE_ON_CLOSE
        }
        let file = options.open(&path).ok()?;
        #[cfg(not(windows))]
        std::fs::remove_file(&path).ok()?;
        // Read the file we created, even if a directory entry changes meanwhile.
        #[cfg(windows)]
        let FileState { changed, id, .. } = windows_state(&file).ok()?;
        #[cfg(not(windows))]
        let (changed, id) = changed_and_id(&path, &file.metadata().ok()?).ok()?;
        (id?.0 == disk).then(|| step(changed))
    })
}

/// Gives a tmpfs that takes no file from this user the time of one that does: the kernel keeps the
/// times of all of them with one clock. `/run` is root's, and every login's runtime folder, a tmpfs of
/// its own, lies below it. No other file system is asked for another one's time.
#[cfg(target_os = "linux")]
fn share_tmpfs_clock(disks: &std::collections::BTreeSet<u64>, clocks: &mut Vec<(u64, std::time::Duration)>) {
    let silent: Vec<u64> = disks.iter().copied().filter(|disk| clocks.iter().all(|(of, _)| of != disk)).collect();
    if silent.is_empty() {
        return;
    }
    let Some(mounts) = mount_table() else {
        return;
    };
    let shared = clocks.iter().filter(|(disk, _)| is_tmpfs(&mounts, *disk)).map(|(_, now)| *now).max();
    // Without a login none of them may be this user's; every user can write this one.
    let of_all = || {
        let folder = Path::new("/dev/shm");
        let disk = FileState::of(folder).ok()??.id?.0;
        is_tmpfs(&mounts, disk).then(|| nameless(folder, disk))?
    };
    if let Some(now) = shared.or_else(of_all) {
        clocks.extend(silent.into_iter().filter(|disk| is_tmpfs(&mounts, *disk)).map(|disk| (disk, now)));
    }
}

#[cfg(not(target_os = "linux"))]
fn share_tmpfs_clock(_: &std::collections::BTreeSet<u64>, _: &mut Vec<(u64, std::time::Duration)>) {}

/// What is mounted where, in the words of proc_pid_mountinfo(5). A name there is bytes, not always UTF-8: read
/// as text, two names could become one.
#[cfg(target_os = "linux")]
fn mount_table() -> Option<Vec<u8>> {
    #[cfg(test)]
    let said = tests::MOUNT_TABLE.with(|table| table.borrow().clone());
    #[cfg(not(test))]
    let said: Option<Vec<u8>> = None;
    said.or_else(|| std::fs::read("/proc/self/mountinfo").ok())
}

/// The numbers of `disk` in the table, as makedev(3) packs them.
#[cfg(target_os = "linux")]
fn disk_numbers(disk: u64) -> String {
    let major = ((disk >> 8) & 0xfff) | ((disk >> 32) & 0xffff_f000);
    let minor = (disk & 0xff) | ((disk >> 12) & 0xffff_ff00);
    format!("{major}:{minor}")
}

/// Whether every mount of `disk` in `mounts`, and there is one, is a tmpfs.
#[cfg(target_os = "linux")]
fn is_tmpfs(mounts: &[u8], disk: u64) -> bool {
    let of_disk = disk_numbers(disk);
    let mut types = mounts
        .split(|byte| *byte == b'\n')
        .filter(|line| line.split(|byte| *byte == b' ').nth(2) == Some(of_disk.as_bytes()))
        .map(|line| line.split(|byte| *byte == b' ').skip_while(|word| *word != b"-").nth(1))
        .peekable();
    types.peek().is_some() && types.all(|kind| kind == Some(b"tmpfs".as_slice()))
}

/// The folder of [`clock_of`] in this program's own ones, for nothing else: those are above the levels
/// and the seals, so what comes and goes right in them is a change of what is looked at.
const CLOCK_DIR: &str = "airgapped-time";

/// Folders where a file may come and go: this program's, those for passing files, and what git keeps
/// of the repositories that the session works in.
fn clock_folders(sessions: &[PathBuf]) -> Vec<PathBuf> {
    let own = runtime_dir().into_iter().chain(codex_home()).map(|folder| folder.join(CLOCK_DIR));
    let mut folders: Vec<PathBuf> = own.filter(|folder| std::fs::create_dir_all(folder).is_ok()).collect();
    folders.push(std::env::temp_dir());
    if cfg!(unix) {
        folders.push(PathBuf::from("/var/tmp"));
    }
    let above = sessions.iter().flat_map(|folder| folder.ancestors());
    folders.extend(above.map(|folder| folder.join(".git")).filter(|git| git.is_dir()));
    folders.iter().filter_map(|folder| std::fs::canonicalize(folder).ok()).collect()
}

/// The time of a new file without a name in `folder`.
#[cfg(target_os = "linux")]
fn nameless(folder: &Path, disk: u64) -> Option<std::time::Duration> {
    // As the systems and disks that have none.
    #[cfg(test)]
    if tests::NAMED_ONLY.with(std::cell::Cell::get) || tests::SILENT_DISK.get() == Some(disk) {
        return None;
    }
    use std::os::unix::fs::OpenOptionsExt;
    const O_DIRECTORY: i32 = if cfg!(any(target_arch = "aarch64", target_arch = "arm")) {
        0o40_000
    } else {
        0o200_000
    };
    const O_TMPFILE: i32 = 0o20_000_000 | O_DIRECTORY;
    let file = std::fs::OpenOptions::new()
        .write(true)
        .mode(0o600)
        .custom_flags(O_TMPFILE)
        .open(folder)
        .ok()?;
    let (changed, id) = changed_and_id(folder, &file.metadata().ok()?).ok()?;
    (id?.0 == disk).then_some(step(changed))
}

#[cfg(not(target_os = "linux"))]
fn nameless(_: &Path, _: u64) -> Option<std::time::Duration> {
    None
}

#[cfg(unix)]
#[allow(clippy::unnecessary_wraps)]
fn changed_and_id(
    _: &Path,
    meta: &std::fs::Metadata,
) -> std::io::Result<(std::time::Duration, Option<(u64, u128)>)> {
    use std::os::unix::fs::MetadataExt;
    let seconds = std::time::Duration::from_secs(meta.ctime().try_into().unwrap_or(0));
    let changed =
        seconds + std::time::Duration::from_nanos(meta.ctime_nsec().try_into().unwrap_or(0));
    Ok((changed, Some((meta.dev(), meta.ino().into()))))
}

/// Read the Windows file identity and both timestamps through an open handle.
#[cfg(windows)]
impl FileState {
    fn read(path: &Path) -> std::io::Result<Self> {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_READ_ATTRIBUTES: u32 = 0x80;
        const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
        let file = std::fs::OpenOptions::new()
            .access_mode(FILE_READ_ATTRIBUTES)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
            .open(path)?;
        let state = windows_state(&file)?;
        #[cfg(test)]
        let state = tests::seen_as(path, state);
        Ok(state)
    }
}

#[cfg(windows)]
fn windows_state(file: &std::fs::File) -> std::io::Result<FileState> {
    use std::os::windows::io::AsRawHandle;
    #[repr(C)]
    #[derive(Default)]
    struct BasicInfo {
        created: i64,
        accessed: i64,
        written: i64,
        changed: i64,
        attributes: u32,
    }
    #[repr(C)]
    #[derive(Default)]
    struct IdInfo {
        disk: u64,
        id: [u8; 16],
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetFileInformationByHandleEx(
            file: *mut std::ffi::c_void,
            class: i32,
            info: *mut std::ffi::c_void,
            size: u32,
        ) -> i32;
    }
    const FILE_BASIC_INFO: i32 = 0;
    const FILE_ID_INFO: i32 = 18;
    /// 100 ns steps between 1601 and the Unix epoch.
    const EPOCH: i64 = 116_444_736_000_000_000;
    let mut basic = BasicInfo::default();
    // SAFETY: the handle is open, and the structure is the one of this class, with its size.
    let read = unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            FILE_BASIC_INFO,
            (&raw mut basic).cast(),
            size_of::<BasicInfo>() as u32,
        )
    };
    if read == 0 {
        return Err(std::io::Error::last_os_error());
    }
    let mut id = IdInfo::default();
    // SAFETY: as above.
    let known = unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            FILE_ID_INFO,
            (&raw mut id).cast(),
            size_of::<IdInfo>() as u32,
        )
    } != 0;
    // A sibling may come or go between pathname and handle queries. Compare the
    // write and change times from the same FILE_BASIC_INFO observation.
    let since_epoch = |ticks: i64| {
        let steps = u64::try_from(ticks.saturating_sub(EPOCH)).unwrap_or(0);
        step(std::time::Duration::from_secs(steps / 10_000_000)
            + std::time::Duration::from_nanos(steps % 10_000_000 * 100))
    };
    Ok(FileState {
        written: std::time::UNIX_EPOCH + since_epoch(basic.written),
        changed: since_epoch(basic.changed),
        len: file.metadata()?.len(),
        id: known.then(|| (id.disk, u128::from_le_bytes(id.id))),
    })
}

#[cfg(not(any(unix, windows)))]
fn changed_and_id(
    _: &Path,
    _: &std::fs::Metadata,
) -> std::io::Result<(std::time::Duration, Option<(u64, u128)>)> {
    Err(std::io::ErrorKind::Unsupported.into())
}

/// The folders in which a change can make `file` another file or none: the one that holds it, or the
/// nearest one above that is there, and the one that holds each link on the way, of a folder or of the
/// file. The way is followed name by name, as the system does, so `..` is the folder above the one that
/// a link led to. `None` when it does not lead to an end: a loop, a folder that may not be read, a link
/// to a folder that is not there.
fn watched(file: &Path) -> Option<Vec<PathBuf>> {
    // The names of `path` last first. A trailing slash, which `components` drops, is an empty name
    // at the bottom: what comes before it must be a folder.
    let parts = |path: &Path| -> Vec<std::ffi::OsString> {
        let slash = path.as_os_str().as_encoded_bytes().ends_with(b"/") && path.file_name().is_some();
        let mut parts: Vec<std::ffi::OsString> = path
            .components()
            .rev()
            .map(|part| part.as_os_str().to_owned())
            .collect();
        if slash {
            parts.insert(0, std::ffi::OsString::new());
        }
        parts
    };
    let mut rest = parts(&std::path::absolute(file).ok()?);
    // How many of `rest` are names of `file` itself and not of what a link stands for.
    let mut own = rest.len();
    let (mut folder, mut folders, mut links) = (PathBuf::new(), Vec::new(), 0);
    while let Some(name) = rest.pop() {
        // A slash after this name: it must lead to a folder. A link's own and its target's can meet.
        let mut folder_wanted = false;
        while rest.last().is_some_and(|next| next.is_empty()) {
            rest.pop();
            folder_wanted = true;
        }
        let of_a_link = rest.len() >= own;
        own = own.min(rest.len());
        if name == ".." {
            folder.pop();
            continue;
        }
        let path = folder.join(&name);
        if Path::new(&name).file_name().is_none() {
            folder = path;
            continue;
        }
        match std::fs::symlink_metadata(&path) {
            Ok(meta) if meta.is_symlink() => {
                links += 1;
                // No system follows more than 40.
                if links > 40 {
                    return None;
                }
                folders.push(folder.clone());
                if folder_wanted {
                    rest.push(std::ffi::OsString::new());
                }
                rest.extend(parts(&std::fs::read_link(&path).ok()?));
            }
            // What is walked through, or ends in a slash, must be a folder; `..` of a file is no way.
            Ok(meta) if (folder_wanted || !rest.is_empty()) && !meta.is_dir() => return None,
            Ok(_) if !rest.is_empty() => folder = path,
            Ok(_) => folders.push(folder.clone()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                if of_a_link && (folder_wanted || !rest.is_empty()) {
                    return None;
                }
                folders.push(folder);
                break;
            }
            Err(_) => return None,
        }
    }
    Some(folders)
}

/// A session whose level was `off`, with nothing unclear about it. [`Open::still`] says whether that
/// held ever since: a file that was changed and changed back counts as `on`.
#[derive(Clone, Debug)]
pub struct Open {
    ids: Vec<String>,
    folders: Vec<PathBuf>,
    seen: Seen,
}

/// The files of the level and what is around them, at one moment.
#[derive(Clone, Debug, Default)]
struct Seen {
    /// Of the files themselves; `None` for one that is not there.
    files: Vec<Option<FileState>>,
    /// Of the folders in which a file of the level can come and go.
    around: Vec<FileState>,
    /// Of the folders above those.
    above: Vec<FileState>,
}

/// The folders of a [`Seen`], in its order.
#[derive(Debug, Default)]
struct Places {
    around: Vec<PathBuf>,
    /// With whether it cannot be moved ([`cannot_move`]).
    above: Vec<(PathBuf, bool)>,
}

impl Seen {
    /// `places` are those of this look. The times of a folder that cannot be moved say nothing: a look may
    /// fall between the system's writing of one and of the other. Another disk there has another id. That
    /// something else was mounted over it for a while does not show, here or in any folder's times.
    fn stayed(&self, before: &Seen, places: &Places) -> bool {
        let mut above = std::iter::zip(std::iter::zip(&self.above, &before.above), &places.above);
        self.files == before.files
            && self.around == before.around
            && self.above.len() == before.above.len()
            && above.all(|((now, then), (_, fixed))| now.stayed(then) || *fixed && now.id == then.id)
    }

    /// Whether every change from now on shows in the times: each of them is older than what its own
    /// disk's clock said, in `clocks`, before this look. Not of a folder above that cannot be moved.
    fn is_settled(&self, places: &Places, clocks: &[(u64, std::time::Duration)]) -> bool {
        let older = |state: &FileState| {
            let clock = |disk: u64| clocks.iter().find(|(of, _)| *of == disk);
            let clock = state.id.and_then(|(disk, _)| clock(disk));
            clock.is_some_and(|(_, now)| state.changed < *now)
        };
        let mut above = std::iter::zip(&self.above, &places.above);
        self.files.iter().flatten().chain(&self.around).all(older)
            && above.all(|(state, (_, fixed))| older(state) || *fixed)
    }
}

/// Whether no rename can put another folder in the place of `folder`, whose state is `state`: it has no name
/// in any folder, or the system says in `mounts` that a whole disk is mounted there. That the folder above
/// is on another disk is no proof: a plain folder of another disk can be mounted there, and a btrfs
/// subvolume has a disk of its own. Such a one is compared by its times, as any other folder. macOS mounts
/// no plain folders, and the top of its disks has the number 2, which a firmlink's folder has not.
fn cannot_move(folder: &Path, state: &FileState, mounts: Option<&[u8]>) -> bool {
    if folder.parent().is_none() {
        return true;
    }
    #[cfg(target_os = "linux")]
    if let (Some((disk, _)), Some(mounts)) = (state.id, mounts) {
        let folder = std::os::unix::ffi::OsStrExt::as_bytes(folder.as_os_str());
        let of_disk = disk_numbers(disk);
        let mut parts = mounts.split(|byte| *byte == b'\n').filter_map(|line| {
            let mut words = line.split(|byte| *byte == b' ').skip(2);
            let (numbers, part, place) = (words.next()?, words.next()?, words.next()?);
            (numbers == of_disk.as_bytes() && unescaped(place) == folder).then_some(part)
        });
        return parts.next() == Some(b"/".as_slice()) && parts.all(|part| part == b"/");
    }
    #[cfg(target_os = "macos")]
    if is_root(folder, state) && state.id.is_some_and(|(_, number)| number == 2) {
        return true;
    }
    let _ = (state, mounts);
    false
}

/// A name in the table of mounts as it is: a space, a tab, a line's end and a backslash are three octal
/// digits there.
#[cfg(target_os = "linux")]
fn unescaped(name: &[u8]) -> Vec<u8> {
    let mut parts = name.split(|byte| *byte == b'\\');
    let mut plain = parts.next().unwrap_or_default().to_vec();
    for part in parts {
        let digits = part.get(..3).and_then(|digits| std::str::from_utf8(digits).ok());
        match digits.and_then(|digits| u8::from_str_radix(digits, 8).ok()) {
            Some(byte) if byte.is_ascii() => {
                plain.push(byte);
                plain.extend_from_slice(&part[3..]);
            }
            _ => {
                plain.push(b'\\');
                plain.extend_from_slice(part);
            }
        }
    }
    plain
}

/// Whether `folder`, whose state is `state`, is on another disk than the folder above it: where files may
/// come and go for [`clock_of`]. No proof that it stays where it is ([`cannot_move`]).
fn is_root(folder: &Path, state: &FileState) -> bool {
    let Some(parent) = folder.parent() else {
        return true;
    };
    let above = FileState::of(parent).ok().flatten().and_then(|parent| parent.id);
    matches!((above, state.id), (Some((above, _)), Some((own, _))) if above != own)
}

impl Open {
    /// `None` unless the level is `off` for the first of `ids` that has one, in this process's folder
    /// and in each of `folders`, where the session works.
    pub fn now(ids: &[&str], folders: &[&Path]) -> Option<Open> {
        Self::now_within(ids, folders, CLOCK_WAIT)
    }

    /// [`Open::now`] for a caller that can spare `wait`: on a busy machine something comes and goes all
    /// the time in a folder above, and the look that finds everything settled takes longer to come.
    pub fn now_within(ids: &[&str], folders: &[&Path], wait: std::time::Duration) -> Option<Open> {
        let here = std::env::current_dir().ok()?;
        let mut open = Open {
            ids: ids.iter().map(ToString::to_string).collect(),
            folders: folders.iter().map(|folder| folder.to_path_buf()).chain([here]).collect(),
            seen: Seen::default(),
        };
        // The folders that are made when they are first needed: one that is there from now on shows
        // what came and went in it, and that it was away itself.
        for (file, made_on_demand) in open.files()? {
            if made_on_demand {
                std::fs::create_dir_all(file.parent()?).ok()?;
            }
        }
        // Before the level is read, so that a change in between shows at the next look.
        open.seen = open.settled(wait)?;
        open.is_off().then_some(open)
    }

    /// A look whose times are all in the past of their disks' clocks. `None` when a disk does not say
    /// its time, or its clock stands still.
    fn settled(&self, wait: std::time::Duration) -> Option<Seen> {
        let until = std::time::Instant::now() + wait;
        let (mut seen, mut places) = self.look()?;
        let mut last = false;
        loop {
            let around = std::iter::zip(&places.around, &seen.around);
            let folders: Vec<(PathBuf, u64)> = around
                .chain(std::iter::zip(places.above.iter().map(|(folder, _)| folder), &seen.above))
                .filter_map(|(folder, state)| Some((folder.clone(), state.id?.0)))
                .collect();
            let disks: std::collections::BTreeSet<u64> = folders.iter().map(|(_, disk)| *disk).collect();
            // A folder above has to be older than the clock too, unless it cannot be moved.
            let above = std::iter::zip(&seen.above, &places.above).filter(|(_, (_, fixed))| !fixed);
            let watched: Vec<_> = seen.around.iter().chain(above.map(|(state, _)| state)).map(|state| state.id).collect();
            let clock = |disk| Some((disk, clock_of(disk, &folders, &watched, &self.folders)?));
            let mut clocks: Vec<_> = disks.iter().copied().filter_map(clock).collect();
            share_tmpfs_clock(&disks, &mut clocks);
            #[cfg(test)]
            tests::BETWEEN_LOOKS.with_borrow_mut(|between| between.as_mut().map(|run| run()));
            (seen, places) = self.look()?;
            if seen.is_settled(&places, &clocks) {
                return Some(seen);
            }
            if last {
                return None;
            }
            // A machine that is busy can hold one look up for the whole wait: one more is made after it.
            last = std::time::Instant::now() >= until;
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    }

    pub fn still(&self) -> bool {
        self.look().is_some_and(|(seen, places)| seen.stayed(&self.seen, &places)) && self.is_off()
    }

    /// `None` when something cannot be looked at.
    fn look(&self) -> Option<(Seen, Places)> {
        let (mut seen, mut places) = (Seen::default(), Places::default());
        let mut above = std::collections::BTreeSet::new();
        for (file, _) in self.files()? {
            seen.files.push(FileState::of(&file).ok()?);
            for folder in watched(&file)? {
                seen.around.push(FileState::of(&folder).ok()??);
                above.extend(folder.ancestors().skip(1).map(Path::to_path_buf));
                places.around.push(folder);
            }
        }
        #[cfg(target_os = "linux")]
        let mounts = mount_table();
        #[cfg(not(target_os = "linux"))]
        let mounts: Option<Vec<u8>> = None;
        for folder in above {
            let state = FileState::of(&folder).ok()??;
            let fixed = cannot_move(&folder, &state, mounts.as_deref());
            seen.above.push(state);
            places.above.push((folder, fixed));
        }
        Some((seen, places))
    }

    /// The files of the level, and whether the folder of each is made when it is first needed. `None`
    /// when it is not known where one of them would be. A login's folder that is missing while the one
    /// that the environment names is there is not made, but watched: the nearest folder above it that is
    /// there shows that it came, and that it went again.
    fn files(&self) -> Option<Vec<(PathBuf, bool)>> {
        let sessions = self.ids.iter().filter_map(|id| session_file(id)).map(|file| (file, true));
        let runtime = runtime_dirs();
        if !runtime.first_is_known || !runtime.unknown.is_empty() {
            return None;
        }
        let folders: Vec<(&PathBuf, bool)> =
            runtime.there.iter().map(|dir| (dir, true)).chain(runtime.absent.iter().map(|dir| (dir, false))).collect();
        let seals = self
            .ids
            .iter()
            .filter(|id| seal_file_name(id))
            .flat_map(|id| folders.iter().map(move |(dir, there)| (dir.join(SEAL_DIR).join(id), *there)));
        let configs = self.folders.iter().flat_map(|folder| config_files(folder));
        Some(sessions.chain(seals).chain(configs.map(|file| (file, false))).collect())
    }

    fn is_off(&self) -> bool {
        let ids: Vec<&str> = self.ids.iter().map(String::as_str).collect();
        self.folders.iter().all(|folder| {
            let resolved = resolve_in(&ids, std::env::var(ENV_VAR).ok(), folder);
            resolved.level == Level::Off && resolved.invalid.is_empty()
        })
    }
}

/// Resolves the level for a command the agent runs, from the ids Codex puts in its environment:
/// the thread's own, then the root session's, so a subagent without a file of its own takes its
/// parent's.
pub fn resolve_for_command() -> Resolved {
    let thread = std::env::var("CODEX_THREAD_ID").unwrap_or_default();
    let session = std::env::var("CODEX_SESSION_ID").unwrap_or_default();
    resolve(&[thread.as_str(), session.as_str()])
}

/// Whether the command being started must have no network. Asked by Codex's sandbox helper, in
/// the command's own environment, once per command.
pub fn sealed_for_command() -> bool {
    resolve_for_command().level == Level::On
}

/// [`sealed_for_command`] for a command whose environment is in hand rather than inherited. Codex's
/// Windows sandbox resolves a command's permissions in its own process before the command starts,
/// with the command's environment as a map (patch 0024; specs/DREAMFERENCE_RAGON_WINDOWS_ARM.md
/// §7.3). `get` looks a variable up in that map; the level variable falls back to this process's,
/// which the command inherits.
pub fn sealed_for_env(get: impl Fn(&str) -> Option<String>) -> bool {
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    sealed_for_env_in(get, &cwd)
}

/// Resolves the command's air-gap level before spawn, relative to its sandbox policy directory.
pub fn sealed_for_env_in(get: impl Fn(&str) -> Option<String>, cwd: &Path) -> bool {
    let thread = get("CODEX_THREAD_ID").unwrap_or_default();
    let session = get("CODEX_SESSION_ID").unwrap_or_default();
    let environment = get(ENV_VAR).or_else(|| std::env::var(ENV_VAR).ok());
    resolve_in(&[thread.as_str(), session.as_str()], environment, cwd).level == Level::On
}

/// Whether a command Codex would run in its read-only sandbox gets the network. Sandboxed commands
/// have the network whenever `/airgapped` is off (owner decision), and Codex's read-only
/// sandbox has no network setting of its own, so it is widened here: asked by Codex's sandbox
/// manager for every command whose permissions are exactly the read-only ones (patch 0031), with
/// the command's environment as `get`, as [`sealed_for_env`] takes it. Not at `on`, and not when the
/// user said no network ([`READ_ONLY_NETWORK_ENV_VAR`] in this process's environment).
pub fn read_only_network(get: impl Fn(&str) -> Option<String>) -> bool {
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    read_only_network_in(get, &cwd)
}

/// [`read_only_network`] for a command whose sandbox policy directory is `cwd`.
pub fn read_only_network_in(get: impl Fn(&str) -> Option<String>, cwd: &Path) -> bool {
    read_only_network_allowed(std::env::var(READ_ONLY_NETWORK_ENV_VAR).ok().as_deref())
        && !sealed_for_env_in(get, cwd)
}

/// Whether [`READ_ONLY_NETWORK_ENV_VAR`]'s value leaves the read-only sandbox its network: anything
/// but `off`, `false`, `0` or `no`.
pub fn read_only_network_allowed(setting: Option<&str>) -> bool {
    !setting.is_some_and(|value| {
        matches!(
            value.trim().to_ascii_lowercase().as_str(),
            "off" | "false" | "0" | "no"
        )
    })
}

/// What Codex is told when it may not take a permission profile: the allowed set of its error.
pub const FULL_ACCESS_ALLOWED: &str = "[read-only, workspace-write]: airgapped is on, and Full Access runs commands with no sandbox, which is what takes their network away";
pub const SEAL_ROOT_ALLOWED: &str = "[folders that do not hold the air-gap seals]: a command that could write there could lift them";

/// Why Codex may not take a permission profile, if it may not, as the `(field, candidate, allowed)`
/// of the error it reports (specs/DREAMFERENCE_RAGON_DESKTOP.md §8.2). Asked by Codex's config
/// every time a profile is set (patch 0023), so it binds every client of the app server, not only
/// the TUI's pickers and the launcher's argument check. The level here is the configured one: the
/// config is resolved before a thread has an id, so a thread's own `/airgapped on` is not seen.
pub fn permission_refusal(
    full_access: bool,
    writable_roots: &[PathBuf],
) -> Option<(&'static str, String, String)> {
    let seals = seal_dir();
    let any_sealed = seals
        .as_deref()
        .and_then(|dir| std::fs::read_dir(dir).ok())
        .is_some_and(|mut entries| entries.next().is_some());
    refusal(
        full_access,
        writable_roots,
        resolve(&[]).level == Level::On,
        seals.as_deref(),
        any_sealed,
    )
}

/// [`permission_refusal`] on given facts. Full Access is refused at a configured `on`. A writable
/// root holding the seals is refused while the level is `on` or any session is sealed; Full Access
/// is not judged by that rule, since it has no roots and another session's choice is its own.
pub fn refusal(
    full_access: bool,
    writable_roots: &[PathBuf],
    configured_on: bool,
    seals: Option<&Path>,
    any_sealed: bool,
) -> Option<(&'static str, String, String)> {
    if full_access {
        return configured_on.then(|| {
            (
                "sandbox_mode",
                "danger-full-access".to_string(),
                FULL_ACCESS_ALLOWED.to_string(),
            )
        });
    }
    let seals = seals.filter(|_| configured_on || any_sealed)?;
    writable_roots
        .iter()
        .find(|root| within(seals, std::slice::from_ref(*root)))
        .map(|root| {
            (
                "writable_roots",
                root.display().to_string(),
                SEAL_ROOT_ALLOWED.to_string(),
            )
        })
}

/// The host's control sockets that a sandboxed command at `on` must not reach, under `/`: talking
/// to one is acting on the host outside the sandbox. A command ran `docker restart` on the host
/// from `ragon exec`'s workspace-write sandbox: the user is in the `docker` group,
/// and a read-only bind mount does not stop a `connect()`. At `off` they stay reachable, as in
/// Codex (owner's decision,; [`host_sockets_at`]). Docker and containerd (root and
/// rootless), Podman, the D-Bus system and session buses (systemd's API, which starts units),
/// the systemd user manager's own sockets, snapd, and Ragon's runtime folder (`ragon web`'s
/// app-server socket, which starts threads with any permissions), and the model gate's runtime
/// folder (its relays to that socket and to `ragon web`'s), NetBird's daemon (it changes the host's
/// network), and the sockets of the Ragon home ([`HOST_SOCKETS_IN_CODEX_HOME`]). Whatever exists and this user
/// can reach is returned, canonical; Codex's sandbox helper denies each one (patch 0019), so
/// bubblewrap masks it. The air-gap seals' folder is not one of them: commands read the seals.
pub const HOST_SOCKETS: [&str; 9] = [
    "run/docker.sock",
    "run/containerd/containerd.sock",
    "run/podman",
    "run/dbus/system_bus_socket",
    "var/run/dbus/system_bus_socket",
    "run/snapd.socket",
    "run/snapd-snap.socket",
    "run/netbird.sock",
    "var/run/netbird.sock",
];

/// The same, under the user's runtime folders (`$XDG_RUNTIME_DIR` and `/run/user/<uid>`).
pub const HOST_SOCKETS_IN_RUNTIME_DIR: [&str; 7] = [
    "bus",
    "systemd",
    "docker.sock",
    "docker",
    "podman",
    "containerd",
    "ragon",
];

/// The same, under the user's home folder: the model gate's runtime folder
/// (`dreamference/vllm_server/model_gate.py`, `GATE_DIR` and `RUNTIME_DIR`) and the front door's
/// folder with its web socket (`dreamference/node/cluster_door.py`, `WEB_SOCKET`; tracker #2409).
pub const HOST_SOCKETS_IN_HOME: [&str; 2] = [".local/state/dreamference/model-gate/runtime", ".local/state/dreamference/door"];

/// The same, under the Ragon home (`$CODEX_HOME`): the folder of the browser's link to its extension,
/// the job supervisor's socket (it starts jobs outside a command's sandbox), the app-server's own
/// control socket and the one `ragon web` starts when it finds no other place. Of the last three only
/// the socket: the jobs' logs beside it stay readable. A socket made after a command started is not
/// masked for that command (tracker #3563).
pub const HOST_SOCKETS_IN_CODEX_HOME: [&str; 4] = [
    "browser/ext",
    "jobs/supervisor.sock",
    "app-server-control/app-server-control.sock",
    "web/run/app-server.sock",
];

/// The variable that moves the job supervisor's folder (`ragon-rs/supervisor`).
#[cfg(not(windows))]
const JOBS_DIR_VAR: &str = "RAGON_JOBS_DIR";

/// All of the lists above that exist here, in every runtime directory there is.
#[cfg(not(windows))]
pub fn host_sockets() -> Vec<PathBuf> {
    let home = home_dir();
    let mut found = host_sockets_in(Path::new("/"), None, home.as_deref());
    for dir in runtime_dirs().possible() {
        found.extend(reachable(HOST_SOCKETS_IN_RUNTIME_DIR.iter().map(|name| dir.join(name))));
    }
    if let Some(home) = codex_home() {
        found.extend(reachable(HOST_SOCKETS_IN_CODEX_HOME.iter().map(|path| home.join(path))));
    }
    let jobs = std::env::var_os(JOBS_DIR_VAR).filter(|dir| !dir.is_empty());
    found.extend(reachable(jobs.map(|dir| Path::new(&dir).join("supervisor.sock"))));
    found.sort();
    found.dedup();
    found
}

/// The control sockets Codex's sandbox helper denies to one command (patch 0019): every one of
/// [`host_sockets`] when the command's level is `on`, none at `off`. At `off` the workspace-write
/// sandbox is Codex's own and lets a command use Docker, which is root on the host; at `on` the
/// sockets are masked, so nothing reaches the network or the host through a daemon.
#[cfg(not(windows))]
pub fn host_sockets_at(on: bool) -> Vec<PathBuf> {
    if on { host_sockets() } else { Vec::new() }
}

/// [`host_sockets`] under another root, runtime folder and home, for tests.
pub fn host_sockets_in(root: &Path, runtime: Option<&Path>, home: Option<&Path>) -> Vec<PathBuf> {
    let paths = HOST_SOCKETS
        .iter()
        .map(|path| root.join(path))
        .chain(runtime.into_iter().flat_map(|dir| {
            HOST_SOCKETS_IN_RUNTIME_DIR
                .iter()
                .map(move |name| dir.join(name))
        }))
        .chain(
            home.into_iter()
                .flat_map(|dir| HOST_SOCKETS_IN_HOME.iter().map(move |path| dir.join(path))),
        );
    let mut found = reachable(paths);
    found.sort();
    found.dedup();
    found
}

/// Those of `paths` that exist and that this user can reach, canonical. A folder this user cannot
/// open (root's /run/containerd) holds nothing it can reach.
fn reachable(paths: impl IntoIterator<Item = PathBuf>) -> Vec<PathBuf> {
    paths
        .into_iter()
        .filter(|path| path.exists() && (!path.is_dir() || std::fs::read_dir(path).is_ok()))
        .filter_map(|path| std::fs::canonicalize(path).ok())
        .collect()
}

const CLOUD_URL_ERR: &str = "CODEX_CLOUD_TASKS_BASE_URL must name a non-vendor HTTPS primary origin (or loopback HTTP), without user information, a query, or a fragment";

/// Normalizes a primary cloud-task base URL: trims trailing slashes and appends `/backend-api`
/// when the URL names an origin root with no path.
pub fn normalize_cloud_tasks_base_url(input: &str) -> String {
    let mut base = input.trim_end_matches('/').to_string();
    if let Some((_, rest)) = base.split_once("://")
        && !rest.contains('/')
    {
        base.push_str("/backend-api");
    }
    base
}

fn is_vendor_cloud_host(host: &str) -> bool {
    // A fully qualified name may end in dots (`chatgpt.com.`): it is the same host.
    let host = host.trim_end_matches('.');
    ["chatgpt.com", "openai.com", "chatgpt-staging.com"]
        .iter()
        .any(|domain| host == *domain || host.ends_with(&format!(".{domain}")))
}

fn parse_cloud_authority(authority: &str) -> Option<(String, bool)> {
    if authority.is_empty() || authority.contains('@') {
        return None;
    }
    if authority.starts_with('[') {
        let end = authority.find(']')?;
        let raw_v6 = &authority[1..end];
        let addr = raw_v6.parse::< std::net::Ipv6Addr >().ok()?;
        let after = &authority[end + 1..];
        if !after.is_empty() {
            let port = after.strip_prefix(':')?;
            if !port.bytes().all(|b| b.is_ascii_digit()) || port.parse::<u16>().ok()? == 0 {
                return None;
            }
        }
        return Some((raw_v6.to_ascii_lowercase(), addr.is_loopback()));
    }
    if authority.matches(':').count() > 1 {
        return None;
    }
    let (raw_host, port_opt) = match authority.split_once(':') {
        Some((h, p)) => (h, Some(p)),
        None => (authority, None),
    };
    if let Some(port) = port_opt
        && (port.is_empty()
            || !port.bytes().all(|b| b.is_ascii_digit())
            || port.parse::<u16>().ok()? == 0)
    {
        return None;
    }
    if raw_host.is_empty()
        || raw_host.starts_with('-')
        || raw_host.ends_with('-')
        || !raw_host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-'))
    {
        return None;
    }
    let host = raw_host.to_ascii_lowercase();
    let loopback = host == "localhost"
        || host
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback());
    Some((host, loopback))
}

/// Validates `CODEX_CLOUD_TASKS_BASE_URL` for `ragon cloud`: allows the user's primary gate over
/// HTTPS (any valid port) or loopback HTTP, and refuses vendor hosts and remote plain HTTP.
pub fn validate_cloud_tasks_base_url(input: &str) -> Result<String, &'static str> {
    if input.is_empty()
        || input.trim() != input
        || input.contains('?')
        || input.contains('#')
        || input.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return Err(CLOUD_URL_ERR);
    }
    let Some((raw_scheme, rest)) = input.split_once("://") else {
        return Err(CLOUD_URL_ERR);
    };
    let scheme = raw_scheme.to_ascii_lowercase();
    let (authority, path) = match rest.find('/') {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, ""),
    };
    if path.split('/').any(|seg| seg == "..") {
        return Err(CLOUD_URL_ERR);
    }
    let Some((host, loopback)) = parse_cloud_authority(authority) else {
        return Err(CLOUD_URL_ERR);
    };
    if is_vendor_cloud_host(&host) {
        return Err(CLOUD_URL_ERR);
    }
    let allowed = match scheme.as_str() {
        "https" => true,
        "http" => loopback,
        _ => false,
    };
    if !allowed {
        return Err(CLOUD_URL_ERR);
    }
    let clean_path = if path == "/" { "" } else { path };
    Ok(normalize_cloud_tasks_base_url(&format!(
        "{scheme}://{}{clean_path}",
        authority.to_ascii_lowercase()
    )))
}

/// Whether an address is the user's own network: loopback, a private range, link-local, the
/// overlay's carrier-grade range (100.64/10) or an IPv6 unique-local one.
pub fn private_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let [a, b, ..] = v4.octets();
            v4.is_loopback() || v4.is_private() || v4.is_link_local() || (a == 100 && (b & 0xc0) == 64)
        }
        IpAddr::V6(v6) => {
            let first = v6.segments()[0];
            v6.is_loopback() || (first & 0xfe00) == 0xfc00 || (first & 0xffc0) == 0xfe80 || v6.to_ipv4_mapped().is_some_and(|v4| private_ip(IpAddr::V4(v4)))
        }
    }
}

#[cfg(test)]
#[path = "../tests/support/quiet_folder.rs"]
mod quiet_folder;

#[cfg(test)]
mod tests {
    use super::*;
    use quiet_folder::beside_a_busy_program;

    thread_local! {
        /// How many seconds a step of the disks' clocks has in this test (`step`).
        pub(super) static CLOCK_STEP: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) };
        /// Whether this test does without files that have no name (`nameless`).
        pub(super) static NAMED_ONLY: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
        /// What happens in this test between a disk's word for its time and the look after it (`Open::settled`).
        pub(super) static BETWEEN_LOOKS: std::cell::RefCell<Option<Box<dyn FnMut()>>> = const { std::cell::RefCell::new(None) };
        #[cfg(target_os = "linux")]
        pub(super) static LOGIN_RUNTIME: std::cell::RefCell<Option<Option<PathBuf>>> =
            const { std::cell::RefCell::new(None) };
        /// The disk that takes no file in this test (`clock_of`), as root's `/run` takes none.
        #[cfg(target_os = "linux")]
        pub(super) static SILENT_DISK: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) };
        /// What this test says is mounted (`mount_table`).
        #[cfg(target_os = "linux")]
        pub(super) static MOUNT_TABLE: std::cell::RefCell<Option<Vec<u8>>> =
            const { std::cell::RefCell::new(None) };
        /// The folder that this test mounts, with a disk beside it, in the home it makes (`in_a_home_of_its_own`).
        #[cfg(target_os = "linux")]
        static MOUNTED: std::cell::RefCell<Option<PathBuf>> = const { std::cell::RefCell::new(None) };
        /// Folders, and what a look at each finds in this test instead of what is there (`FileState::read`);
        /// the last one of a name counts.
        static SEEN_AS: std::cell::RefCell<Vec<(PathBuf, FileState)>> = const { std::cell::RefCell::new(Vec::new()) };
    }

    pub(super) fn seen_as(path: &Path, state: FileState) -> FileState {
        SEEN_AS.with_borrow(|seen| match seen.iter().rev().find(|(folder, _)| folder == path) {
            Some((_, other)) => other.clone(),
            None => state,
        })
    }

    /// What other programs do in the folders above `folder` is not seen in this test: a look would stay
    /// unsettled for as long as they do it (#5092). `folder` and all in it are looked at as they are.
    fn others_leave_alone(folder: &Path) {
        for folder in [folder.to_path_buf(), std::fs::canonicalize(folder).unwrap()] {
            for above in folder.ancestors().skip(1) {
                let state = FileState::read(above).unwrap();
                SEEN_AS.with_borrow_mut(|seen| seen.push((above.to_path_buf(), state)));
            }
        }
    }

    #[test]
    fn a_folder_that_was_air_gapped_in_between_is_not_open_any_more() {
        let dir = std::env::temp_dir().join(format!("ragon-open-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        others_leave_alone(&dir);
        let file = dir.join("dreamference.toml");
        let level = |text: &str| {
            std::fs::write(dir.join("new"), text).unwrap();
            std::fs::rename(dir.join("new"), &file).unwrap();
        };
        let now = || Open::now(&["thread-of-no-session"], &[&dir]);
        level("ragon_airgapped = \"on\"\n");
        assert!(now().is_none());
        level("ragon_airgapped = \"of\"\n");
        assert!(now().is_none(), "a value nobody can read");
        level("ragon_airgapped = \"off\"\n");
        // The machine that runs the test may be air-gapped itself.
        if let Some(open) = now() {
            assert!(open.still());
            level("ragon_airgapped = \"on\"\n");
            assert!(!open.still());
            std::thread::sleep(std::time::Duration::from_millis(20));
            level("ragon_airgapped = \"off\"\n");
            assert!(!open.still(), "it was on in between");
            assert!(now().is_some());
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// #1561: neither snapshot sees the file that was there in between.
    #[test]
    fn a_policy_file_that_came_and_went_in_between_ends_open() {
        let dir = std::env::temp_dir().join(format!("ragon-open-gone-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("here")).unwrap();
        others_leave_alone(&dir);
        let tick = || std::thread::sleep(std::time::Duration::from_millis(20));
        let now = |folder: &str| Open::now(&["thread-of-no-session"], &[&dir.join(folder)]);
        // The machine that runs the test may be air-gapped itself.
        if let Some(open) = now("here") {
            assert!(open.still());
            tick();
            let file = dir.join("here/dreamference.toml");
            std::fs::write(&file, "ragon_airgapped = \"on\"\n").unwrap();
            assert!(!open.still());
            std::fs::remove_file(&file).unwrap();
            assert!(!open.still(), "it was on in between");
            assert!(now("here").is_some());
        }
        // The folder itself may come and go with the file: the nearest one above it tells.
        if let Some(open) = now("later") {
            assert!(open.still());
            tick();
            std::fs::create_dir(dir.join("later")).unwrap();
            std::fs::remove_dir(dir.join("later")).unwrap();
            assert!(!open.still(), "a folder with a policy may have been there");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Run by [`a_user_policy_file_that_came_and_went_in_between_ends_open`] in a child process, whose
    /// home folder it sets; does nothing in a normal run.
    #[test]
    fn user_policy_probe() {
        let Some(home) = std::env::var_os("RAGON_AIRGAPPED_USER_PROBE").map(PathBuf::from) else {
            return;
        };
        let file = user_config_file().unwrap();
        assert!(file.starts_with(&home), "never the caller's own settings");
        // The login's own folder is not looked at either.
        #[cfg(target_os = "linux")]
        LOGIN_RUNTIME.set(Some(None));
        others_leave_alone(&home);
        let tick = || std::thread::sleep(std::time::Duration::from_millis(20));
        let now = || {
            tick();
            let open = Open::now(&["thread-of-no-session"], &[&home.join("work")]);
            let open = open.expect("nothing here is air-gapped");
            assert!(open.still());
            tick();
            open
        };
        let on = "ragon_airgapped = \"on\"\n";
        let folder = file.parent().unwrap();

        // The folder comes and goes with the file.
        let open = now();
        std::fs::create_dir_all(folder).unwrap();
        std::fs::write(&file, on).unwrap();
        assert!(!open.still());
        std::fs::remove_dir_all(folder).unwrap();
        assert!(!open.still(), "it was on in between, in a new folder");

        // The file alone.
        std::fs::create_dir_all(folder).unwrap();
        let open = now();
        std::fs::write(&file, on).unwrap();
        assert!(!open.still());
        std::fs::remove_file(&file).unwrap();
        assert!(!open.still(), "it was on in between");

        // Another file takes its place for a while.
        let aside = folder.join("aside");
        std::fs::write(&file, "ragon_airgapped = \"off\"\n").unwrap();
        let open = now();
        std::fs::rename(&file, &aside).unwrap();
        std::fs::write(&file, on).unwrap();
        assert!(!open.still());
        std::fs::rename(&aside, &file).unwrap();
        assert!(!open.still(), "it was on before the old file came back");

        // The file is a link: what it names changes in a folder of its own.
        #[cfg(unix)]
        {
            let kept = home.join("kept/policy.toml");
            std::fs::create_dir_all(kept.parent().unwrap()).unwrap();
            std::fs::rename(&file, &kept).unwrap();
            std::os::unix::fs::symlink("../../kept/policy.toml", &file).unwrap();
            let open = now();
            std::fs::rename(&kept, &aside).unwrap();
            std::fs::write(&kept, on).unwrap();
            assert!(!open.still());
            std::fs::remove_file(&kept).unwrap();
            assert!(!open.still(), "it is gone, and the link leads to nothing");
            tick();
            let look = Open::now(&["thread-of-no-session"], &[&home.join("work")]);
            assert!(look.is_none(), "what it says cannot be read");
            std::fs::rename(&aside, &kept).unwrap();
            assert!(!open.still(), "it was on in between, behind the link");
        }
        now();
        println!("user policy probe done");
    }

    /// #1693: the user-level file was only compared with itself, and it was away at both looks.
    #[test]
    fn a_user_policy_file_that_came_and_went_in_between_ends_open() {
        in_a_home_of_its_own("user_policy_probe", "");
    }

    /// Whether `run` unwinds promptly. A normal return or a hang fails the test.
    fn ends(run: impl FnOnce() + Send + 'static) -> bool {
        let (over, wait) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(run)).is_err();
            let _ = over.send(panicked);
        });
        wait.recv_timeout(std::time::Duration::from_secs(10)) == Ok(true)
    }

    /// #5092: the test waited for ever for a program that had failed before its first folder.
    #[test]
    fn a_busy_program_that_cannot_work_ends_the_test() {
        let missing = std::env::temp_dir().join(format!("ragon-open-missing-{}", std::process::id()));
        assert!(ends(move || beside_a_busy_program(&missing, || ())));
    }

    /// #5092: a test that failed beside the other program waited for ever for its end.
    #[test]
    fn a_test_that_fails_beside_a_busy_program_ends() {
        let folder = std::env::temp_dir().join(format!("ragon-open-fails-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let beside = folder.clone();
        let entered = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let in_worker = entered.clone();
        let panicked = ends(move || {
            beside_a_busy_program(&beside, || {
                in_worker.store(true, std::sync::atomic::Ordering::SeqCst);
                panic!("the test fails");
            });
        });
        assert!(panicked && entered.load(std::sync::atomic::Ordering::SeqCst));
        std::fs::remove_dir_all(&folder).unwrap();
    }

    /// #5092: the probes look once each, and no look settles while something comes and goes above it. They
    /// run here in a temporary folder that is never at rest.
    #[cfg(unix)]
    #[test]
    fn a_busy_temporary_folder_keeps_no_probe_from_its_look() {
        let mut probes = vec![
            "a_user_policy_file_that_came_and_went_in_between_ends_open",
            "a_plain_policy_folder_that_moved_and_returned_ends_open",
            "a_folder_above_the_policy_that_moved_and_returned_ends_open",
            "a_session_level_that_came_and_went_in_between_ends_open",
            "an_ordinary_session_is_open_and_does_not_wait_long",
            "an_ordinary_session_is_open_where_every_file_has_a_name",
            "a_change_beside_the_policy_folders_leaves_open",
            "a_look_that_was_held_up_is_made_once_more",
            "a_policy_behind_a_linked_folder_and_a_relative_link_ends_open",
        ];
        if cfg!(target_os = "linux") {
            probes.extend([
                "a_session_without_a_login_is_open",
                "a_folder_on_a_second_disk_is_open_and_a_policy_that_came_and_went_there_ends_it",
                "a_session_is_open_where_a_tmpfs_above_takes_no_file",
                "a_disk_root_that_is_looked_at_during_a_change_leaves_open",
            ]);
        }
        let folder = std::env::temp_dir().join(format!("ragon-open-busy-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let output = beside_a_busy_program(&folder, || {
            std::process::Command::new(std::env::current_exe().unwrap())
                .args(probes.iter().map(|probe| format!("tests::{probe}")))
                .args(["--exact", "--test-threads=1"])
                .env("TMPDIR", &folder)
                .output()
                .unwrap()
        });
        std::fs::remove_dir_all(&folder).unwrap();
        let said = String::from_utf8_lossy(&output.stdout);
        // A name that matches no test passes too: each of them has to have run.
        assert!(said.contains(&format!("test result: ok. {} passed; 0 failed", probes.len())), "{said}");
    }

    /// Runs the test `probe` in a child process with a new home folder; `case` is for the probe to read.
    fn in_a_home_of_its_own(probe: &str, case: &str) {
        let name = format!("ragon-open-user-{}-{case}", std::process::id());
        let home = std::env::temp_dir().join(name);
        let _ = std::fs::remove_dir_all(&home);
        for folder in [".config", "work", "run"] {
            std::fs::create_dir_all(home.join(folder)).unwrap();
        }
        let test = module_path!()
            .split_once("::")
            .map_or(probe.to_string(), |(_, path)| format!("{path}::{probe}"));
        let program = std::env::current_exe().unwrap();
        let mut command = std::process::Command::new(&program);
        #[cfg(target_os = "linux")]
        if let Some(source) = MOUNTED.take() {
            let at = ["folder", "disk"].map(|name| home.join(name));
            at.iter().for_each(|folder| std::fs::create_dir_all(folder).unwrap());
            command = std::process::Command::new("bwrap");
            command.args(["--dev-bind", "/", "/", "--die-with-parent", "--bind"]).arg(source).arg(&at[0]);
            command.arg("--tmpfs").arg(&at[1]).arg("--").arg(&program);
        }
        let output = command
            .args([test.as_str(), "--exact", "--nocapture", "--test-threads=1"])
            .current_dir(home.join("work"))
            .env("HOME", &home)
            .env("USERPROFILE", &home)
            .env("XDG_RUNTIME_DIR", home.join("run"))
            .env("LOCALAPPDATA", home.join("run"))
            .env("RAGON_AIRGAPPED_USER_PROBE", &home)
            .env("RAGON_AIRGAPPED_PROBE_CASE", case)
            .env_remove("CODEX_HOME")
            .env_remove("DREAMFERENCE_CONFIG_PATH")
            .env_remove(ENV_VAR)
            .output()
            .unwrap();
        let _ = std::fs::remove_dir_all(&home);
        let said = String::from_utf8_lossy(&output.stdout);
        println!("{said}");
        assert!(
            output.status.success() && said.contains("user policy probe done"),
            "{said}{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    /// Run by the tests below in a child process, as [`user_policy_probe`] is: a policy that was there
    /// for a while and left no trace in the times that a program may set.
    #[test]
    fn hidden_change_probe() {
        use std::fs::{create_dir_all, remove_file, rename, write};
        let Some(home) = std::env::var_os("RAGON_AIRGAPPED_USER_PROBE").map(PathBuf::from) else {
            return;
        };
        // The login's own folder is never looked at; a case that needs one makes it.
        #[cfg(target_os = "linux")]
        LOGIN_RUNTIME.set(Some(None));
        let file = user_config_file().unwrap();
        assert!(file.starts_with(&home), "never the caller's own settings");
        let case = std::env::var("RAGON_AIRGAPPED_PROBE_CASE").unwrap();
        // These two bring a folder to rest themselves.
        if !case.starts_with("at-once") {
            others_leave_alone(&home);
        }
        let folder = file.parent().unwrap();
        let tick = || std::thread::sleep(std::time::Duration::from_millis(20));
        let id = "thread-of-this-probe";
        let now = || {
            tick();
            let open = Open::now(&[id], &[&home.join("work")]);
            let open = open.expect("nothing here is air-gapped");
            assert!(open.still());
            tick();
            open
        };
        let on = "ragon_airgapped = \"on\"\n";
        create_dir_all(folder).unwrap();
        // `place` is away for a while, and a folder with a policy is there.
        let moved = |place: &Path, policy: &Path| {
            let (aside, other) = (home.join("aside"), home.join("other"));
            let inside = other.join(policy);
            create_dir_all(inside.parent().unwrap()).unwrap();
            write(&inside, on).unwrap();
            let open = now();
            rename(place, &aside).unwrap();
            rename(&other, place).unwrap();
            assert!(!open.still());
            rename(place, &other).unwrap();
            rename(&aside, place).unwrap();
            assert!(
                !open.still(),
                "it was on in between, in another plain folder"
            );
        };
        // A file that is there for a while, in a folder that is there before and after.
        let came_and_went = |file: &Path, text: &str| {
            create_dir_all(file.parent().unwrap()).unwrap();
            let open = now();
            write(file, text).unwrap();
            assert!(!open.still());
            remove_file(file).unwrap();
            assert!(!open.still(), "it was on in between");
        };
        match case.as_str() {
            "folder" => moved(folder, Path::new("config.toml")),
            "above" => {
                let above = folder.parent().unwrap();
                moved(above, file.strip_prefix(above).unwrap());
            }
            "session" => came_and_went(&session_file(id).unwrap(), "on"),
            "seal" => came_and_went(&runtime_dir().unwrap().join(SEAL_DIR).join(id), "1"),
            "first" => {
                // The first level of any session makes the folder too, and nothing takes it away.
                let session = session_file(id).unwrap();
                let open = now();
                create_dir_all(session.parent().unwrap()).unwrap();
                write(&session, "on").unwrap();
                assert!(!open.still());
                remove_file(&session).unwrap();
                assert!(!open.still(), "it was on in between, in a new folder");
            }
            "lifetime" => {
                // The whole life of the folder of the levels, from none to none.
                let session = session_file(id).unwrap();
                let folder = session.parent().unwrap();
                assert!(!folder.exists());
                let open = now();
                create_dir_all(folder).unwrap();
                write(&session, "on").unwrap();
                std::fs::remove_dir_all(folder).unwrap();
                assert!(!open.still(), "it was on in between, and nothing is left of it");
                create_dir_all(folder).unwrap();
                assert!(!open.still(), "an empty folder is no proof");
            }
            "no-folder" => {
                // Where the folder of the levels cannot be made, nothing shows what came and went.
                write(codex_home().unwrap(), "").unwrap();
                assert!(Open::now(&[id], &[&home.join("work")]).is_none());
            }
            #[cfg(target_os = "linux")]
            "login-runtime" => {
                // This child runs only this probe. Keep the system login directory untouched.
                unsafe { std::env::remove_var("XDG_RUNTIME_DIR") };
                let login = home.join("login");
                LOGIN_RUNTIME.set(Some(Some(login.clone())));
                let look = || Open::now(&[id], &[&home.join("work")]);
                assert!(look().is_none(), "absent login directory");
                create_dir_all(&login).unwrap();
                let ordinary = look().expect("ordinary login");
                assert!(ordinary.still());
                std::fs::remove_dir_all(&login).unwrap();
                assert!(!ordinary.still());
                LOGIN_RUNTIME.set(Some(None));
                assert!(look().is_none(), "unknown login directory");
            }
            #[cfg(target_os = "linux")]
            "login-unreadable" => {
                // It is there and cannot be looked at, for any user: whether a seal is in it is not known.
                let login = home.join("login");
                std::os::unix::fs::symlink(&login, &login).unwrap();
                LOGIN_RUNTIME.set(Some(Some(login.clone())));
                let look = || Open::now(&[id], &[&home.join("work")]);
                assert!(look().is_none(), "a login's folder that cannot be looked at");
                assert!(sealed(&[id]), "a seal there may hold the session");
                remove_file(&login).unwrap();
                assert!(look().is_some(), "now it is known that there is none");
            }
            #[cfg(target_os = "linux")]
            "login-comes" => {
                // There at neither look, while the environment names another folder that is.
                let logins = home.join("logins");
                let login = logins.join("login");
                create_dir_all(&logins).unwrap();
                LOGIN_RUNTIME.set(Some(Some(login.clone())));
                let open = now();
                tick();
                assert!(open.still(), "nothing happened");
                let seals = login.join(SEAL_DIR);
                create_dir_all(&seals).unwrap();
                write(seals.join(id), "1").unwrap();
                assert!(!open.still(), "sealed since");
                std::fs::remove_dir_all(&login).unwrap();
                assert!(!open.still(), "it was sealed in between, and nothing is left of it");
            }
            #[cfg(target_os = "linux")]
            "no-login" => {
                // No user has this number: the folder of the logins is root's, on a disk that takes no file.
                LOGIN_RUNTIME.set(Some(Some(PathBuf::from("/run/user/4294967294"))));
                assert!(Open::now(&[id], &[&home.join("work")]).is_some(), "a session without a login");
            }
            #[cfg(target_os = "linux")]
            "both-runtimes" => {
                // A command's environment names a folder of its own; the login's one still counts (#3561).
                let configured = runtime_dir().unwrap();
                assert!(configured.starts_with(&home), "never the caller's own");
                let login = home.join("login");
                create_dir_all(login.join(SEAL_DIR)).unwrap();
                LOGIN_RUNTIME.set(Some(Some(login.clone())));
                write(configured.join("bus"), "").unwrap();
                let bus = std::os::unix::net::UnixListener::bind(login.join("bus")).unwrap();
                let masked = host_sockets_at(true);
                assert!(masked.contains(&std::fs::canonicalize(configured.join("bus")).unwrap()));
                assert!(
                    masked.contains(&std::fs::canonicalize(login.join("bus")).unwrap()),
                    "the login's bus stays in reach: {masked:?}"
                );
                drop(bus);

                assert!(!sealed(&[id]) && !sealed_by(4_194_305));
                let open = now();
                let seal = login.join(SEAL_DIR).join(id);
                write(&seal, "4194305\n").unwrap();
                assert!(sealed(&[id]), "the seal of the login's folder");
                assert!(sealed_by(4_194_305), "the seal of the login's folder, by its writer");
                assert!(!open.still(), "sealed since");
                remove_file(&seal).unwrap();
                assert!(!open.still(), "it was sealed in between");
                assert!(!sealed(&[id]));
                write(configured.join(SEAL_DIR).join(id), "1").unwrap();
                assert!(sealed(&[id]), "the seal of the named folder");
            }
            #[cfg(not(windows))]
            "runtime" => {
                // The folder of the seals itself is away at both looks.
                let runtime = runtime_dir().unwrap();
                assert!(runtime.starts_with(&home), "never the caller's own");
                assert!(now().still(), "an ordinary session");
                std::fs::remove_dir_all(&runtime).unwrap();
                let open = Open::now(&[id], &[&home.join("work")]);
                let seals = runtime.join(SEAL_DIR);
                create_dir_all(&seals).unwrap();
                write(seals.join(id), "1").unwrap();
                std::fs::remove_dir_all(&runtime).unwrap();
                assert!(!open.is_some_and(|open| open.still()), "it was on in between, and nothing is left of it");
                // Something else in its place, and the same between two looks.
                write(&runtime, "").unwrap();
                assert!(Open::now(&[id], &[&home.join("work")]).is_none());
                remove_file(&runtime).unwrap();
                create_dir_all(&runtime).unwrap();
                let open = now();
                std::fs::remove_dir_all(&runtime).unwrap();
                assert!(!open.still());
            }
            #[cfg(windows)]
            "runtime" => {
                assert!(now().still(), "an ordinary session");
                let runtime = runtime_dir().unwrap();
                assert!(runtime.starts_with(&home), "never the caller's own");
                std::fs::remove_dir_all(&runtime).unwrap();
                write(&runtime, "").unwrap();
                assert!(Open::now(&[id], &[&home.join("work")]).is_none(), "it cannot be made");
            }
            case @ ("second-disk" | "protected-root") => {
                NAMED_ONLY.set(true);
                let second = second_disk();
                let work = second.join(format!("ragon-second-{}", std::process::id()));
                let disk = |at: &Path| FileState::of(at).unwrap().unwrap().id.unwrap().0;
                assert_ne!(disk(&second), disk(&home), "{} is no second disk", second.display());
                if case == "protected-root" {
                    let root = second.ancestors().find(|p| {
                        is_root(p, &FileState::of(p).unwrap().unwrap())
                    }).unwrap();
                    let probe = root.join(format!(".ragon-write-test-{}", std::process::id()));
                    match std::fs::File::create_new(&probe) {
                        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => (),
                        Ok(file) => {
                            drop(file);
                            remove_file(probe).unwrap();
                            panic!("fixture requires a volume root protected from writes");
                        }
                        Err(e) => panic!("checking volume permissions: {e}"),
                    }
                }
                let policy = work.join("dreamference.toml");
                create_dir_all(&work).unwrap();
                let look = || Open::now(&[id], &[&work]);
                let names = || std::fs::read_dir(&second).unwrap().flatten().map(|e| e.file_name()).collect::<Vec<_>>();
                // The folder is new, and so is every time in it.
                let opened = look();
                // A second session there does not end the first.
                let both = look().is_some() && opened.as_ref().is_some_and(Open::still);
                write(&policy, on).unwrap();
                remove_file(&policy).unwrap();
                let still = opened.as_ref().is_some_and(Open::still);
                let left = names().iter().any(|name| name.to_string_lossy().contains("ragon-clock"));
                let scratch = work.join(".ragon-clock");
                if scratch.exists() {
                    assert!(std::fs::read_dir(scratch).unwrap().next().is_none(), "clock file left in workspace");
                }
                std::fs::remove_dir_all(&work).unwrap();
                assert!(opened.is_some(), "an ordinary folder on a second disk");
                assert!(both);
                assert!(!still, "it was on in between");
                assert!(!left, "a file was left in {}", second.display());
            }
            "coarse" => {
                // A disk whose clock goes in long steps: a change after the look gets the time that
                // is there already.
                CLOCK_STEP.set(Some(1 << 40));
                let open = Open::now(&[id], &[&home.join("work")]);
                write(&file, on).unwrap();
                remove_file(&file).unwrap();
                assert!(
                    !open.is_some_and(|open| open.still()),
                    "it was on in between, in the same step of the clock"
                );
                CLOCK_STEP.set(None);
                assert!(Open::now(&[id], &[&home.join("work")]).is_some());
            }
            "ordinary" | "ordinary-named" => {
                NAMED_ONLY.set(case == "ordinary-named");
                // What a turn of an ordinary node waits for it, and that it is open right after
                // something changed in each of these folders.
                let mut took = Vec::new();
                for round in 0..200 {
                    write(folder.join("note"), format!("{round}")).unwrap();
                    write(home.join("work").join("note"), "").unwrap();
                    let mut look = || {
                        let from = std::time::Instant::now();
                        let open = Open::now(&[id], &[&home.join("work")]);
                        took.push(from.elapsed());
                        open
                    };
                    if round == 0 {
                        // #5092: a look while the folder above is busy may stay unsettled, the next one not.
                        beside_a_busy_program(&home, &mut look);
                    }
                    assert!(look().expect("nothing is air-gapped").still());
                }
                took.sort();
                println!("right after a change: median {:?}, longest {:?}", took[took.len() / 2], took[took.len() - 1]);
                tick();
                let from = std::time::Instant::now();
                for _ in 0..200 {
                    assert!(Open::now(&[id], &[&home.join("work")]).expect("nothing is air-gapped").still());
                }
                println!("else: mean {:?}", from.elapsed() / 200);
                let left = |at: &Path| {
                    let names = std::fs::read_dir(at).unwrap().flatten().map(|e| e.file_name());
                    names.filter(|name| name.to_string_lossy().contains("clock")).count()
                };
                for at in [home.join("work"), codex_home().unwrap(), runtime_dir().unwrap()] {
                    assert_eq!(left(&at), 0, "{}", at.display());
                }
            }
            "busy" => {
                // What else happens beside these folders does not keep a turn on this machine.
                let open = now();
                write(home.join("note"), "").unwrap();
                write(folder.parent().unwrap().join("note"), "").unwrap();
                create_dir_all(codex_home().unwrap().join("sessions")).unwrap();
                write(runtime_dir().unwrap().join("socket"), "").unwrap();
                assert!(open.still(), "no policy changed");
            }
            "stalled" => {
                // The machine holds this program up for the whole wait, and meanwhile something comes and
                // goes in a folder above, as in the temporary folder of a busy machine.
                let held_up = |times: usize| {
                    let (note, mut left) = (home.join("unrelated"), times);
                    BETWEEN_LOOKS.set(Some(Box::new(move || {
                        if left > 0 {
                            left -= 1;
                            write(&note, "").unwrap();
                            remove_file(&note).unwrap();
                            std::thread::sleep(CLOCK_WAIT);
                        }
                    })));
                    tick();
                    let from = std::time::Instant::now();
                    (Open::now(&[id], &[&home.join("work")]), from.elapsed())
                };
                let (always, took) = held_up(usize::MAX);
                assert!(always.is_none(), "no look was older than the clock");
                assert!(took < CLOCK_WAIT * 20, "it gave up only after {took:?}");
                let (once, _) = held_up(1);
                assert!(once.expect("one more look finds everything settled").still());
            }
            #[cfg(windows)]
            "busy-ancestor" => {
                let open = now();
                let note = home.join("unrelated");
                let worker = std::thread::spawn(move || {
                    for _ in 0..2000 {
                        write(&note, "").unwrap();
                        remove_file(&note).unwrap();
                    }
                });
                let mut stayed = true;
                while !worker.is_finished() {
                    stayed &= open.still();
                }
                worker.join().unwrap();
                assert!(stayed && open.still(), "only a sibling entry changed");
            }
            "file-times" => {
                write(&file, "ragon_airgapped = \"off\"\n").unwrap();
                let open = now();
                let before = std::fs::metadata(&file).unwrap().modified().unwrap();
                for level in ["ragon_airgapped = \"on\" \n", "ragon_airgapped = \"off\"\n"] {
                    write(&file, level).unwrap();
                }
                let writer = std::fs::File::options().write(true).open(&file).unwrap();
                writer.set_modified(before).unwrap();
                assert!(
                    !open.still(),
                    "it was on in between, and its time was set back"
                );
            }
            #[cfg(unix)]
            "folder-times" => {
                let open = now();
                let before = std::fs::metadata(folder).unwrap().modified().unwrap();
                write(&file, on).unwrap();
                remove_file(&file).unwrap();
                let writer = std::fs::File::open(folder).unwrap();
                writer.set_modified(before).unwrap();
                assert!(
                    !open.still(),
                    "it was on in between, and its time was set back"
                );
            }
            case @ ("at-once" | "at-once-busy") => {
                // Without a pause: the look and the change may fall into one tick of the clock that
                // the times are taken from.
                for round in 0..200 {
                    // A busy machine can leave the initial look unsettled. Start the test only
                    // once there is a known-open baseline, then change the policy without waiting.
                    let open = (0..4)
                        .find_map(|attempt| {
                            write(folder.join("note"), "").unwrap();
                            if case == "at-once-busy" && round == 0 && attempt == 0 {
                                CLOCK_STEP.set(Some(u64::MAX));
                            }
                            let open = Open::now(&[id], &[&home.join("work")]);
                            CLOCK_STEP.set(None);
                            open
                        })
                        .expect("starting policy view did not settle");
                    write(&file, on).unwrap();
                    remove_file(&file).unwrap();
                    assert!(!open.still(), "it was on in between, round {round}");
                }
            }
            case => panic!("{case}"),
        }
        println!("user policy probe done");
    }

    /// #2599: a folder that was moved keeps the time of its last change.
    #[test]
    fn a_plain_policy_folder_that_moved_and_returned_ends_open() {
        in_a_home_of_its_own("hidden_change_probe", "folder");
    }

    #[test]
    fn a_folder_above_the_policy_that_moved_and_returned_ends_open() {
        in_a_home_of_its_own("hidden_change_probe", "above");
    }

    /// #2620: only the folders of the configuration files were watched.
    #[test]
    fn a_session_level_that_came_and_went_in_between_ends_open() {
        in_a_home_of_its_own("hidden_change_probe", "session");
    }

    #[test]
    fn a_seal_that_came_and_went_in_between_ends_open() {
        in_a_home_of_its_own("hidden_change_probe", "seal");
    }

    #[test]
    fn the_first_session_level_that_came_and_went_in_between_ends_open() {
        in_a_home_of_its_own("hidden_change_probe", "first");
    }

    #[test]
    fn a_folder_of_levels_that_came_and_went_in_between_ends_open() {
        in_a_home_of_its_own("hidden_change_probe", "lifetime");
    }

    #[test]
    fn without_a_folder_for_the_levels_it_is_never_open() {
        in_a_home_of_its_own("hidden_change_probe", "no-folder");
    }

    /// A folder on another disk than the home folder's, with no repository in it: memory on Linux,
    /// elsewhere the one that `RAGON_TEST_SECOND_DISK` names.
    fn second_disk() -> PathBuf {
        let named = std::env::var_os("RAGON_TEST_SECOND_DISK").map(PathBuf::from);
        let named = named.or_else(|| cfg!(target_os = "linux").then(|| PathBuf::from("/dev/shm")));
        std::fs::canonicalize(named.expect("RAGON_TEST_SECOND_DISK names the folder")).unwrap()
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn login_runtime_must_be_observable() {
        in_a_home_of_its_own("hidden_change_probe", "login-runtime");
    }

    /// #3561: with `XDG_RUNTIME_DIR` set to another folder, the login's sockets stayed in reach and
    /// its seals were not read.
    #[cfg(target_os = "linux")]
    #[test]
    fn the_logins_runtime_folder_counts_beside_the_one_the_environment_names() {
        in_a_home_of_its_own("hidden_change_probe", "both-runtimes");
    }

    /// #4942: a login's folder that could not be looked at was taken for one that is not there.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_login_folder_that_cannot_be_looked_at_is_never_open() {
        in_a_home_of_its_own("hidden_change_probe", "login-unreadable");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_login_folder_that_came_and_went_in_between_ends_open() {
        in_a_home_of_its_own("hidden_change_probe", "login-comes");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_session_without_a_login_is_open() {
        in_a_home_of_its_own("hidden_change_probe", "no-login");
    }

    #[test]
    #[ignore = "set RAGON_TEST_SECOND_DISK to a writable directory on a second volume with a protected root"]
    fn writable_workspace_on_a_volume_with_a_protected_root() {
        in_a_home_of_its_own("hidden_change_probe", "protected-root");
    }

    /// #2620: where the seals are is named, and it is not there.
    #[test]
    fn a_runtime_folder_that_is_not_there_is_never_open() {
        in_a_home_of_its_own("hidden_change_probe", "runtime");
    }

    /// #2622: without files that have no name, the root of the disk tells the disk's time.
    #[test]
    #[cfg_attr(not(target_os = "linux"), ignore = "needs a second disk: RAGON_TEST_SECOND_DISK")]
    fn a_folder_on_a_second_disk_is_open_and_a_policy_that_came_and_went_there_ends_it() {
        in_a_home_of_its_own("hidden_change_probe", "second-disk");
    }

    /// #3657: the one answer of a node's programs, in a process of its own.
    #[test]
    fn node_probe() {
        let Some(home) = std::env::var_os("RAGON_AIRGAPPED_USER_PROBE").map(PathBuf::from) else {
            return;
        };
        let (own, admin) = (user_config_file().unwrap(), user_config_in(&home.join("admin")));
        assert!(own.starts_with(&home), "never the caller's own settings");
        // SAFETY: this process runs this one test.
        let environment = |level: Option<&str>| unsafe {
            match level {
                Some(level) => std::env::set_var(ENV_VAR, level),
                None => std::env::remove_var(ENV_VAR),
            }
        };
        let levels = [None, Some("off"), Some("on")];
        for n in 0..27 {
            let (said, mine, admins) = (levels[n / 9], levels[n / 3 % 3], levels[n % 3]);
            environment(said);
            for (file, level) in [(&own, mine), (&admin, admins)] {
                let _ = std::fs::remove_file(file);
                std::fs::create_dir_all(file.parent().unwrap()).unwrap();
                if let Some(level) = level {
                    std::fs::write(file, format!("ragon_airgapped = \"{level}\"\n")).unwrap();
                }
            }
            let on = [said, mine, admins].contains(&Some("on"));
            assert_eq!(node_airgapped(Some(&home.join("admin"))), on, "{said:?} {mine:?} {admins:?}");
            assert_eq!(node_airgapped(None), [said, mine].contains(&Some("on")), "{said:?} {mine:?}");
        }
        environment(Some("off"));
        std::fs::remove_file(&own).unwrap();
        std::fs::write(&admin, "ragon_airgapped = \"\n").unwrap();
        assert!(node_airgapped(Some(&home.join("admin"))), "not TOML");
        std::fs::remove_file(&admin).unwrap();
        std::fs::create_dir(&admin).unwrap();
        assert!(node_airgapped(Some(&home.join("admin"))), "not a file");
        println!("user policy probe done");
    }

    #[test]
    fn on_wins_over_off_wherever_a_node_is_told_its_level() {
        in_a_home_of_its_own("node_probe", "node");
    }

    /// #2622: how long the steps of a disk's clock are is asked of the disk.
    #[test]
    fn a_policy_that_came_and_went_in_one_step_of_the_clock_ends_open() {
        in_a_home_of_its_own("hidden_change_probe", "coarse");
    }

    #[test]
    fn an_ordinary_session_is_open_and_does_not_wait_long() {
        in_a_home_of_its_own("hidden_change_probe", "ordinary");
    }

    /// The numbers of `disk` in the table of mounts.
    #[cfg(target_os = "linux")]
    fn numbers(disk: u64) -> String {
        let major = ((disk >> 8) & 0xfff) | ((disk >> 32) & 0xffff_f000);
        let minor = (disk & 0xff) | ((disk >> 12) & 0xffff_ff00);
        format!("{major}:{minor}")
    }

    /// What is mounted on this machine, without `disks`: a test says that itself.
    #[cfg(target_os = "linux")]
    fn mounts_without(disks: &[u64]) -> String {
        let table = std::fs::read_to_string("/proc/self/mountinfo").unwrap();
        let of_these = |line: &str| disks.iter().any(|disk| line.split(' ').nth(2) == Some(numbers(*disk).as_str()));
        table.lines().filter(|line| !of_these(line)).map(|line| format!("{line}\n")).collect()
    }

    /// Run by the test below in a child process, as [`user_policy_probe`] is: the session works on a
    /// disk where no file can be made, and what is mounted is said for the test.
    #[cfg(target_os = "linux")]
    #[test]
    fn silent_disk_probe() {
        use std::os::unix::fs::MetadataExt;
        let Some(home) = std::env::var_os("RAGON_AIRGAPPED_USER_PROBE").map(PathBuf::from) else {
            return;
        };
        // The disks of a login on this machine are not in the test's table of mounts.
        LOGIN_RUNTIME.set(Some(None));
        let top = Path::new("/dev/shm").join(format!("ragon-silent-disk-{}", std::process::id()));
        let work = top.join("work");
        std::fs::create_dir_all(&work).unwrap();
        others_leave_alone(&home);
        others_leave_alone(&top);
        let disk = |path: &Path| std::fs::metadata(path).unwrap().dev();
        let (silent, own) = (disk(&work), disk(&home));
        assert_ne!(silent, own, "the test needs a second disk");
        let line = |disk: u64, kind: &str| {
            format!("36 35 {} / /a\\040place rw,nosuid shared:5 - {kind} name rw\n", numbers(disk))
        };
        let others = mounts_without(&[silent, own]);
        let look = |mounts: String| {
            MOUNT_TABLE.set(Some((mounts + &others).into_bytes()));
            std::thread::sleep(std::time::Duration::from_millis(20));
            Open::now(&["thread-of-no-session"], &[&work])
        };
        assert!(look(String::new()).is_some(), "each disk says its own time");
        SILENT_DISK.set(Some(silent));
        let both = line(own, "tmpfs") + &line(silent, "tmpfs");
        let open = look(both.clone()).expect("one tmpfs says the time of the other");
        assert!(open.still());
        std::thread::sleep(std::time::Duration::from_millis(20));
        let policy = work.join("dreamference.toml");
        std::fs::write(&policy, "ragon_airgapped = \"on\"\n").unwrap();
        std::fs::remove_file(&policy).unwrap();
        assert!(!open.still(), "it was on in between");
        for (mounts, why) in [
            (line(own, "ext4") + &line(silent, "ext4"), "two disks of another kind"),
            (line(own, "ext4") + &line(silent, "tmpfs"), "the other one is no tmpfs"),
            (line(own, "tmpfs") + &line(silent, "nfs4"), "it is no tmpfs itself"),
            (both + &line(silent, "overlay"), "nobody can say which it is"),
            (line(own, "tmpfs"), "it is not in the table"),
            (String::new(), "nothing is in the table"),
        ] {
            assert!(look(mounts).is_none(), "{why}");
        }
        std::fs::remove_dir_all(&top).unwrap();
        println!("user policy probe done");
    }

    /// #5089: a login's runtime folder lies below root's `/run`, a tmpfs where the user makes no file.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_session_is_open_where_a_tmpfs_above_takes_no_file() {
        in_a_home_of_its_own("silent_disk_probe", "tmpfs");
    }

    /// Run by the test below in a child process, as [`user_policy_probe`] is: the session works right
    /// below the root of a disk.
    #[cfg(target_os = "linux")]
    #[test]
    fn disk_root_probe() {
        let Some(home) = std::env::var_os("RAGON_AIRGAPPED_USER_PROBE").map(PathBuf::from) else {
            return;
        };
        LOGIN_RUNTIME.set(Some(None));
        let root = Path::new("/dev/shm");
        // U+FFFD is a letter as any other in a name, and the sign that stands for a byte which is no UTF-8.
        let top = root.join(format!("ragon disk-root-{}\u{fffd}", std::process::id()));
        let work = top.join("work");
        std::fs::create_dir_all(&work).unwrap();
        // Others use this disk too: what the test finds at its root is the same at each look.
        others_leave_alone(&home);
        others_leave_alone(&top);
        let others_left = SEEN_AS.with_borrow(Vec::clone);
        let found = |folder: &Path, state: &FileState| {
            SEEN_AS.set([&others_left[..], &[(folder.to_path_buf(), state.clone())]].concat());
        };
        let numbered = |state: &FileState, disk: u64, number: u128| FileState { id: Some((disk, number)), ..state.clone() };
        // The system writes the two times of a folder one after the other: a look in between.
        let between = |state: &FileState| FileState {
            changed: state.changed + std::time::Duration::from_nanos(1),
            ..state.clone()
        };
        if std::env::var("RAGON_AIRGAPPED_PROBE_CASE").unwrap() == "mounted" {
            // Real mounts (the test below): a folder of this disk, and a disk of its own.
            std::fs::remove_dir_all(&top).unwrap();
            for (name, stays) in [("folder", false), ("disk", true)] {
                let mount = home.join(name);
                let work = mount.join("work");
                std::fs::create_dir_all(&work).unwrap();
                let state = FileState::of(&mount).unwrap().unwrap();
                assert_ne!(state.id.unwrap().0, FileState::of(&home).unwrap().unwrap().id.unwrap().0);
                found(&mount, &state);
                std::thread::sleep(std::time::Duration::from_millis(20));
                let open = Open::now(&["thread-of-no-session"], &[&work]).expect("nothing here is air-gapped");
                found(&mount, &between(&state));
                assert_eq!(open.still(), stays, "{name}");
            }
            println!("user policy probe done");
            return;
        }
        // Whether a session stays open for which `folder` was `before` and is `now`.
        let stayed = |folder: &Path, before: &FileState, now: &FileState| {
            found(folder, before);
            std::thread::sleep(std::time::Duration::from_millis(20));
            let open = Open::now(&["thread-of-no-session"], &[&work]).expect("nothing here is air-gapped");
            assert!(open.still());
            found(folder, now);
            open.still()
        };
        let [at_root, at_top] = [root, &top].map(|folder| FileState::of(folder).unwrap().unwrap());
        let (disk, number) = at_root.id.unwrap();
        let root_stayed = stayed(root, &at_root, &between(&at_root));
        let other_disk = stayed(root, &at_root, &numbered(&at_root, disk + 1, number));
        let other_folder = stayed(root, &at_root, &numbered(&at_root, disk, number + 1));
        let folder_stayed = stayed(&top, &at_top, &between(&at_top));
        // What the system says is mounted at a folder: `part` of a disk, "/" for all of it.
        let mounted = |part: &str, folder: &str| {
            format!("36 35 {} {part} {folder} rw,nosuid shared:5 - tmpfs name rw\n", numbers(disk))
        };
        // The same line with a byte that is no UTF-8 for U+FFFD.
        let odd = |line: String| -> Vec<u8> {
            let bytes = line.replace('\u{fffd}', "\u{1}").into_bytes();
            bytes.into_iter().map(|byte| if byte == 1 { 0xff } else { byte }).collect()
        };
        let others = mounts_without(&[disk]).into_bytes();
        let at = root.to_str().unwrap();
        let top_name = top.to_str().unwrap().replace(' ', "\\040");
        // Another disk than the one above is no proof: a plain folder can be mounted, and the root of a
        // btrfs subvolume has a disk of its own and can be renamed.
        let plain = mounted("/a/folder", at);
        let another = odd(mounted("/", &top_name));
        let beside = [mounted("/", at).into_bytes(), another.clone()].concat();
        let over_it = [mounted("/", at).into_bytes(), odd(mounted("/\u{fffd}", at))].concat();
        let tables = [
            ("a plain folder is mounted there", plain.clone().into_bytes(), root, &at_root, false),
            ("a subvolume is mounted there", mounted("/@home", at).into_bytes(), root, &at_root, false),
            ("nothing is mounted there", Vec::new(), root, &at_root, false),
            ("nobody can say which it is", (mounted("/", at) + &plain).into_bytes(), root, &at_root, false),
            ("a whole disk is mounted there", mounted("/", at).into_bytes(), root, &at_root, true),
            ("the same, with a space in its name", mounted("/", &top_name).into_bytes(), top.as_path(), &at_top, true),
            ("another name is mounted there", another, top.as_path(), &at_top, false),
            ("the same, beside a name that is no UTF-8", beside, root, &at_root, true),
            ("a folder whose name is no UTF-8 is mounted over it", over_it, root, &at_root, false),
        ];
        let mut wrong = Vec::new();
        for (what, table, folder, state, stays) in tables {
            MOUNT_TABLE.set(Some([table, others.clone()].concat()));
            if stayed(folder, state, &between(state)) != stays {
                wrong.push(format!("{what}: still"));
            }
            // The first look: a change that is not older than the clock may have a second one behind it.
            let later = state.changed + std::time::Duration::from_secs(86_400);
            found(folder, &FileState { changed: later, ..state.clone() });
            if Open::now(&["thread-of-no-session"], &[&work]).is_some() != stays {
                wrong.push(format!("{what}: now"));
            }
        }

        SEEN_AS.set(Vec::new());
        std::fs::remove_dir_all(&top).unwrap();
        assert!(!other_disk, "another disk is mounted there");
        assert!(!other_folder, "another folder is there");
        assert!(!folder_stayed, "a plain folder was moved");
        assert!(root_stayed, "no system moves the root of a disk");
        assert!(wrong.is_empty(), "{wrong:?}");
        println!("user policy probe done");
    }

    /// #4942: a login's runtime folder is the root of a disk and changes all the time.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_disk_root_that_is_looked_at_during_a_change_leaves_open() {
        in_a_home_of_its_own("disk_root_probe", "disk-root");
    }

    /// #4942: the same with real mounts, which `bwrap` makes: a plain folder of another disk can be renamed
    /// where it comes from.
    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "needs bwrap, and a system that lets it mount"]
    fn a_plain_folder_mounted_from_another_disk_is_no_root() {
        let source = Path::new("/dev/shm").join(format!("ragon-mounted-{}", std::process::id()));
        std::fs::create_dir_all(&source).unwrap();
        MOUNTED.set(Some(source.clone()));
        let done = std::panic::catch_unwind(|| in_a_home_of_its_own("disk_root_probe", "mounted"));
        std::fs::remove_dir_all(&source).unwrap();
        done.unwrap();
    }

    /// #2622: the same where every file has a name, as on macOS and Windows.
    #[test]
    fn an_ordinary_session_is_open_where_every_file_has_a_name() {
        in_a_home_of_its_own("hidden_change_probe", "ordinary-named");
    }

    #[test]
    fn a_change_beside_the_policy_folders_leaves_open() {
        in_a_home_of_its_own("hidden_change_probe", "busy");
    }

    /// #4942: one look that the machine held up for longer than the whole wait was the last one.
    #[test]
    fn a_look_that_was_held_up_is_made_once_more() {
        in_a_home_of_its_own("hidden_change_probe", "stalled");
    }

    #[cfg(windows)]
    #[test]
    fn unrelated_entries_changing_in_an_ancestor_leave_the_turn_open() {
        in_a_home_of_its_own("hidden_change_probe", "busy-ancestor");
    }

    /// #2622: a program may set the time of the last write, not that of the last change.
    #[test]
    fn a_policy_file_whose_time_was_set_back_ends_open() {
        in_a_home_of_its_own("hidden_change_probe", "file-times");
    }

    #[cfg(unix)]
    #[test]
    fn a_policy_folder_whose_time_was_set_back_ends_open() {
        in_a_home_of_its_own("hidden_change_probe", "folder-times");
    }

    #[test]
    fn a_policy_that_came_and_went_right_after_the_look_ends_open() {
        in_a_home_of_its_own("hidden_change_probe", "at-once");
    }

    #[test]
    fn a_policy_probe_starts_after_a_temporarily_unsettled_look() {
        in_a_home_of_its_own("hidden_change_probe", "at-once-busy");
    }

    /// Run by the tests below in a child process, as [`user_policy_probe`] is: the folder of the
    /// user-level file is a link.
    #[cfg(unix)]
    #[test]
    fn linked_folder_probe() {
        use std::fs::{create_dir_all, remove_file, write};
        use std::os::unix::fs::symlink;
        let Some(home) = std::env::var_os("RAGON_AIRGAPPED_USER_PROBE").map(PathBuf::from) else {
            return;
        };
        let file = user_config_file().unwrap();
        assert!(file.starts_with(&home), "never the caller's own settings");
        // The login's own folder is not looked at either.
        #[cfg(target_os = "linux")]
        LOGIN_RUNTIME.set(Some(None));
        others_leave_alone(&home);
        let folder = file.parent().unwrap();
        let tick = || std::thread::sleep(std::time::Duration::from_millis(20));
        let look = || {
            tick();
            Open::now(&["thread-of-no-session"], &[&home.join("work")])
        };
        let now = || {
            let open = look().expect("nothing here is air-gapped");
            assert!(open.still());
            tick();
            open
        };
        let on = "ragon_airgapped = \"on\"\n";
        for name in ["one", "two", "links", "deep/sub", "deep/kept"] {
            create_dir_all(home.join(name)).unwrap();
        }
        write(home.join("two/config.toml"), on).unwrap();
        // `link` names a folder with a policy for a while.
        let moves_and_returns = |link: &Path, to: &str, back: &str| {
            let open = now();
            remove_file(link).unwrap();
            symlink(to, link).unwrap();
            assert!(!open.still());
            remove_file(link).unwrap();
            symlink(back, link).unwrap();
            assert!(!open.still(), "it was on in between, in another folder");
        };
        match std::env::var("RAGON_AIRGAPPED_PROBE_CASE")
            .unwrap()
            .as_str()
        {
            "relative" => {
                symlink("../deep/sub", folder).unwrap();
                symlink("../kept/policy.toml", &file).unwrap();
                let policy = home.join("deep/kept/policy.toml");
                assert!(look().is_none(), "the file it names is not there");
                write(&policy, "ragon_airgapped = \"off\"\n").unwrap();
                let open = now();
                write(&policy, on).unwrap();
                assert!(!open.still());
                write(&policy, "ragon_airgapped = \"off\"\n").unwrap();
                assert!(!open.still(), "it was on in between, behind both links");
            }
            "moves" => {
                symlink("../one", folder).unwrap();
                moves_and_returns(folder, "../two", "../one");
            }
            "chain" => {
                symlink("../links/first", folder).unwrap();
                symlink("../one", home.join("links/first")).unwrap();
                moves_and_returns(&home.join("links/first"), "../two", "../one");
                moves_and_returns(folder, "../two", "../links/first");
            }
            "loop" => {
                symlink("../links/first", folder).unwrap();
                symlink("../.config/dreamference", home.join("links/first")).unwrap();
                assert!(look().is_none(), "nobody can say what the file is");
            }
            "missing" => {
                symlink("../links/gone", folder).unwrap();
                assert!(look().is_none(), "the folder it names is not there");
            }
            case => panic!("{case}"),
        }
        println!("user policy probe done");
    }

    #[cfg(unix)]
    #[test]
    fn a_policy_behind_a_linked_folder_and_a_relative_link_ends_open() {
        in_a_home_of_its_own("linked_folder_probe", "relative");
    }

    /// #2499: only the file's own links were followed, not those of the folders on the way to it.
    #[cfg(unix)]
    #[test]
    fn a_policy_folder_link_that_moved_and_returned_ends_open() {
        in_a_home_of_its_own("linked_folder_probe", "moves");
    }

    #[cfg(unix)]
    #[test]
    fn a_link_in_a_chain_that_moved_and_returned_ends_open() {
        in_a_home_of_its_own("linked_folder_probe", "chain");
    }

    #[cfg(unix)]
    #[test]
    fn a_policy_folder_that_links_in_a_loop_is_never_open() {
        in_a_home_of_its_own("linked_folder_probe", "loop");
    }

    #[cfg(unix)]
    #[test]
    fn a_policy_folder_that_links_to_nothing_is_never_open() {
        in_a_home_of_its_own("linked_folder_probe", "missing");
    }

    #[cfg(unix)]
    #[test]
    fn the_folders_to_watch_are_the_one_of_the_file_and_the_one_of_each_link() {
        use std::os::unix::fs::symlink;
        let name = format!("ragon-watched-{}", std::process::id());
        // The temporary folder is itself behind a link on some systems.
        let home = std::fs::canonicalize(std::env::temp_dir())
            .unwrap()
            .join(name);
        let _ = std::fs::remove_dir_all(&home);
        for folder in ["plain/dreamference", "bare", "dots/deep/sub", "dots/kept"] {
            std::fs::create_dir_all(home.join(folder)).unwrap();
        }
        let folders = |file: &str, expected: &[&str]| {
            let expected = expected.iter().map(|name| home.join(name)).collect();
            assert_eq!(watched(&home.join(file)), Some(expected), "{file}");
        };
        // Without links: the folder that holds the file, or the nearest one above that is there.
        folders("plain/dreamference/config.toml", &["plain/dreamference"]);
        std::fs::write(home.join("plain/dreamference/config.toml"), "").unwrap();
        folders("plain/dreamference/config.toml", &["plain/dreamference"]);
        folders("bare/dreamference/config.toml", &["bare"]);
        folders(
            "bare/../plain/dreamference/config.toml",
            &["plain/dreamference"],
        );
        // The same behind a link, and the folder of the link.
        std::fs::create_dir(home.join("user")).unwrap();
        symlink("../bare", home.join("user/config")).unwrap();
        folders("user/config/dreamference/config.toml", &["user", "bare"]);
        // `..` of the file's link is the folder above the linked one, not above the name of its link.
        symlink("../dots/deep/sub", home.join("user/deep")).unwrap();
        symlink(
            "../../kept/config.toml",
            home.join("dots/deep/sub/config.toml"),
        )
        .unwrap();
        folders(
            "user/deep/config.toml",
            &["user", "dots/deep/sub", "dots/kept"],
        );
        symlink(home.join("dots/kept"), home.join("user/whole")).unwrap();
        folders("user/whole/config.toml", &["user", "dots/kept"]);
        // No end to come to.
        symlink("loop", home.join("user/loop")).unwrap();
        symlink("../gone", home.join("user/gone")).unwrap();
        for file in [
            "user/loop/config.toml",
            "user/loop",
            "user/gone/config.toml",
        ] {
            assert_eq!(watched(&home.join(file)), None, "{file}");
        }
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_way_through_a_plain_file_or_a_slash_after_one_leads_nowhere() {
        use std::os::unix::fs::symlink;
        let name = format!("ragon-watched-notdir-{}", std::process::id());
        let home = std::fs::canonicalize(std::env::temp_dir())
            .unwrap()
            .join(name);
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(home.join("plain")).unwrap();
        std::fs::write(home.join("plain/regular"), "").unwrap();
        symlink("regular/", home.join("plain/slashed")).unwrap();
        symlink("../gone/", home.join("plain/missing")).unwrap();
        // The system fails each of these: ENOTDIR, or a folder that is not there.
        for file in [
            "plain/regular/../config.toml",
            "plain/regular/",
            "plain/slashed",
            "plain/missing",
        ] {
            assert_eq!(watched(&home.join(file)), None, "{file}");
        }
        // A trailing slash after a folder, and a way through a folder, still lead to it.
        std::fs::create_dir(home.join("plain/folder")).unwrap();
        symlink("folder/", home.join("plain/kept")).unwrap();
        assert!(watched(&home.join("plain/folder/")).is_some());
        assert!(watched(&home.join("plain/folder/../regular")).is_some());
        assert!(watched(&home.join("plain/kept")).is_some());
        // A slash on the link and one on its target ask for the same folder; its parent is watched.
        for (file, parents) in [
            ("plain/folder/", 1),
            ("plain/kept", 2),
            ("plain/kept/", 2),
        ] {
            let expected = vec![home.join("plain"); parents];
            assert_eq!(watched(&home.join(file)), Some(expected), "{file}");
        }
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn a_bridge_mark_holds_its_proof_until_the_turn_ends() {
        let dir = std::env::temp_dir().join(format!("ragon-bridge-marks-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (first, second) = ("a".repeat(64), "b".repeat(64));
        assert_eq!(bridge_proof(&dir, "th-1"), None);
        mark_bridge_thread(&dir, "th-1", &first).unwrap();
        assert_eq!(bridge_proof(&dir, "th-1"), Some(first));
        assert_eq!(bridge_proof(&dir, "th-2"), None);
        // The next turn's mark replaces the last one's proof.
        mark_bridge_thread(&dir, "th-1", &second).unwrap();
        assert_eq!(bridge_proof(&dir, "th-1"), Some(second.clone()));
        unmark_bridge_thread(&dir, "th-1");
        assert_eq!(bridge_proof(&dir, "th-1"), None);
        for odd in ["", "../x", "a/b", "a b", &"x".repeat(65)] {
            assert!(mark_bridge_thread(&dir, odd, &second).is_err(), "{odd:?}");
        }
        // A mark without a real proof lets nothing through.
        mark_bridge_thread(&dir, "th-3", "").unwrap();
        assert_eq!(bridge_proof(&dir, "th-3"), None);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            mark_bridge_thread(&dir, "th-4", &second).unwrap();
            let mark = bridge_mark(&dir, "th-4").unwrap();
            assert_eq!(std::fs::metadata(&mark).unwrap().permissions().mode() & 0o777, 0o600);
            // A link is not a mark, and marking replaces the link, not what it points at.
            let linked = bridge_mark(&dir, "th-5").unwrap();
            std::os::unix::fs::symlink(&mark, &linked).unwrap();
            assert_eq!(bridge_proof(&dir, "th-5"), None);
            mark_bridge_thread(&dir, "th-5", &"c".repeat(64)).unwrap();
            assert_eq!(bridge_proof(&dir, "th-4"), Some(second));
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    fn config(path: &str, text: &str) -> (PathBuf, String) {
        (PathBuf::from(path), text.to_string())
    }

    #[test]
    fn a_session_is_judged_by_the_repository_it_works_in() {
        if std::env::var_os("DREAMFERENCE_CONFIG_PATH").is_some() {
            return; // That file replaces the repository's.
        }
        let repo = std::env::temp_dir().join(format!("ragon-airgapped-repo-{}", std::process::id()));
        std::fs::create_dir_all(&repo).unwrap();
        std::fs::write(
            repo.join("dreamference.toml"),
            "ragon_airgapped = \"on\"\n",
        )
        .unwrap();
        let resolved = resolve_in(&[], None, &repo);
        let _ = std::fs::remove_dir_all(&repo);
        assert_eq!(resolved.level, Level::On);
        assert_eq!(
            resolved.source,
            Source::ConfigFile(repo.join("dreamference.toml"))
        );
    }

    #[cfg(unix)]
    #[test]
    fn the_host_control_sockets_are_masked_only_at_on() {
        assert_eq!(host_sockets_at(true), host_sockets());
        assert!(host_sockets_at(false).is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn the_host_control_sockets_that_exist_are_found_canonical() {
        let root =
            std::env::temp_dir().join(format!("ragon-airgapped-sockets-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let runtime = root.join("run/user/1000");
        for dir in [
            "run/dbus",
            "run/user/1000/systemd",
            "run/user/1000/ragon-airgapped",
            "var",
        ] {
            std::fs::create_dir_all(root.join(dir)).unwrap();
        }
        // A listening socket stands in for docker's; files for the rest.
        let docker = std::os::unix::net::UnixListener::bind(root.join("run/docker.sock")).unwrap();
        for file in [
            "run/dbus/system_bus_socket",
            "run/user/1000/bus",
            "run/user/1000/systemd/private",
        ] {
            std::fs::write(root.join(file), "").unwrap();
        }
        // /var/run is a link to /run on most systems: one entry, at its canonical path.
        std::os::unix::fs::symlink(root.join("run"), root.join("var/run")).unwrap();
        let found = host_sockets_in(&root, Some(&runtime), None);
        let canonical = |path: &str| std::fs::canonicalize(root.join(path)).unwrap();
        assert_eq!(
            found,
            vec![
                canonical("run/dbus/system_bus_socket"),
                canonical("run/docker.sock"),
                canonical("run/user/1000/bus"),
                canonical("run/user/1000/systemd"),
            ]
        );
        // The seals' folder stays visible: commands read the seals.
        assert!(!found.iter().any(|path| path.ends_with("ragon-airgapped")));
        assert!(host_sockets_in(&root.join("none"), None, None).is_empty());
        drop(docker);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn levels_parse_with_the_alias_and_reject_unknown_names() {
        assert_eq!(Level::parse(" ON "), Some(Level::On));
        assert_eq!(Level::parse("off"), Some(Level::Off));
        assert_eq!(Level::parse("airgapped"), None);
        // The removed level, and its alias, are unknown names now.
        assert_eq!(Level::parse("duckduckgo"), None);
        assert_eq!(Level::parse("ddg"), None);
        assert!(Level::Off < Level::On);
        assert_eq!(Level::parse(DEFAULT_RAGON_AIRGAPPED), Some(Level::Off));
    }

    #[test]
    fn the_key_is_read_only_at_the_top_level() {
        assert_eq!(
            toml_value("ragon_airgapped = \"on\"\n").as_deref(),
            Some("on")
        );
        assert_eq!(
            toml_value("model = \"x\"\nragon_airgapped='on' # no network\n").as_deref(),
            Some("on")
        );
        assert_eq!(toml_value("[night]\nragon_airgapped = \"on\"\n"), None);
        assert_eq!(toml_value("ragon_airgapped_other = \"on\"\n"), None);
        assert_eq!(toml_value(""), None);
        // Windows line ends, tabs, a commented-out line and a comment holding another value.
        assert_eq!(
            toml_value("model = \"x\"\r\nragon_airgapped = \"on\"\r\n").as_deref(),
            Some("on")
        );
        assert_eq!(
            toml_value("ragon_airgapped\t=\t\"on\"\n").as_deref(),
            Some("on")
        );
        assert_eq!(
            toml_value("# ragon_airgapped = \"off\"\nragon_airgapped = \"on\"\n")
                .as_deref(),
            Some("on")
        );
        assert_eq!(
            toml_value("ragon_airgapped = \"on\" # was \"off\"\n").as_deref(),
            Some("on")
        );
        assert_eq!(
            toml_value("  [ night ]\nragon_airgapped = \"on\"\n"),
            None
        );
    }

    #[test]
    fn what_comes_before_the_key_is_read_as_toml_not_as_lines() {
        // Each of these is `on` to a TOML parser, and was missed or read as something else.
        for text in [
            // A string or an array spanning lines, with a line that looks like a header.
            "note = \"\"\"\n[draft]\n\"\"\"\nragon_airgapped = \"on\"\n",
            "note = '''\n[x]\n'''\nragon_airgapped = 'on'\n",
            "x = [\n  [1, 2],\n]\nragon_airgapped = \"on\"\n",
            // A string spanning lines, with a line that looks like the key.
            "note = \"\"\"\nragon_airgapped = \"off\"\n\"\"\"\nragon_airgapped = \"on\"\n",
            // The key quoted, and the value escaped or spanning lines.
            "\"ragon_airgapped\" = \"on\"\n",
            "'ragon_airgapped' = \"on\"\n",
            "ragon_airgapped = \"\\u006fn\"\n",
            "ragon_airgapped = \"\"\"\non\"\"\"\n",
        ] {
            assert_eq!(toml_value(text).as_deref(), Some("on"), "{text:?}");
        }
        // Under another key, or after a header, it is still not the top-level key.
        for text in [
            "night.ragon_airgapped = \"on\"\n",
            "t = { ragon_airgapped = \"on\" }\n",
            "\"ragon_airgapped \" = \"on\"\n",
            "x = [\n  1,\n]\n[night]\nragon_airgapped = \"on\"\n",
        ] {
            assert_eq!(toml_value(text), None, "{text:?}");
        }
    }

    #[test]
    fn text_that_is_not_toml_is_still_read_line_by_line() {
        assert_eq!(
            toml_value("ragon_airgapped = on\n").as_deref(),
            Some("on")
        );
        assert_eq!(
            toml_value("x = [\nragon_airgapped = \"on\"\n").as_deref(),
            Some("on")
        );
        assert_eq!(
            toml_value("ragon_airgapped = \"on\n").as_deref(),
            Some("on")
        );
    }

    #[test]
    fn a_boolean_is_read_as_pythons_configuration_reads_it() {
        // Python takes `true` for `on`; the launcher took it for no level and stayed off.
        assert_eq!(
            toml_value("ragon_airgapped = true\n").as_deref(),
            Some("on")
        );
        assert_eq!(
            toml_value("ragon_airgapped = false # x\n").as_deref(),
            Some("off")
        );
        let resolved = resolve_from(
            None,
            None,
            &[config(
                "/repo/dreamference.toml",
                "ragon_airgapped = true\n",
            )],
        );
        assert_eq!(resolved.level, Level::On);
    }

    #[test]
    fn a_byte_order_mark_does_not_hide_the_key() {
        // Windows PowerShell 5's `Out-File -Encoding UTF8` starts the file with one.
        let bom = "\u{feff}ragon_airgapped = \"on\"\r\n";
        assert_eq!(toml_value(bom).as_deref(), Some("on"));
        assert_eq!(
            toml_value("\u{feff}[night]\nragon_airgapped = \"on\"\n"),
            None
        );
        // The user's `on`, so written, still beats the repository's `off`.
        let user_on = config("/home/u/.config/dreamference/config.toml", bom);
        let repo_off = config("/repo/dreamference.toml", "ragon_airgapped = \"off\"\n");
        let resolved = resolve_from(None, None, &[repo_off, user_on.clone()]);
        assert_eq!(
            (resolved.level, resolved.source),
            (Level::On, Source::ConfigFile(user_on.0))
        );
    }

    #[test]
    fn two_files_at_the_same_level_name_the_first() {
        let repo_on = config("/repo/dreamference.toml", "ragon_airgapped = \"on\"\n");
        let user_on = config(
            "/home/u/.config/dreamference/config.toml",
            "ragon_airgapped = \"ON\"\n",
        );
        let resolved = resolve_from(None, None, &[repo_on.clone(), user_on]);
        assert_eq!(
            (resolved.level, resolved.source),
            (Level::On, Source::ConfigFile(repo_on.0))
        );
    }

    #[test]
    fn an_invalid_value_in_one_file_counts_as_on() {
        let user_off = config(
            "/home/u/.config/dreamference/config.toml",
            "ragon_airgapped = \"off\"\n",
        );
        // The agent writes a value no level has into the repository's file: it cannot loosen.
        let repo_bad = config(
            "/repo/dreamference.toml",
            "ragon_airgapped = \"none\"\n",
        );
        let resolved = resolve_from(None, None, &[repo_bad.clone(), user_off]);
        assert_eq!(
            (resolved.level, resolved.source),
            (Level::On, Source::ConfigFile(repo_bad.0))
        );
        assert_eq!(
            resolved.invalid,
            vec![
                "\"none\" from ragon_airgapped in /repo/dreamference.toml is not a level: taken as on"
                    .to_string()
            ]
        );
    }

    #[test]
    fn an_exposed_session_file_cannot_loosen_a_sealed_or_configured_on_from_any_tier() {
        let user_on = [config(
            "/home/u/.config/dreamference/config.toml",
            "ragon_airgapped = \"on\"\n",
        )];
        // An invalid session value falls through to the configured level, exposed or not.
        let resolved = resolve_guarded(Some("of"), None, &user_on, false, true);
        assert_eq!(resolved.level, Level::On);
        // The environment is ragon's own, not a file a command could write: it decides as usual.
        let resolved = resolve_guarded(None, Some("off"), &user_on, false, true);
        assert_eq!(
            (resolved.level, resolved.source),
            (Level::Off, Source::Environment)
        );
        // A seal wins over everything, including an exposed session file saying `off`.
        let resolved = resolve_guarded(Some("off"), Some("off"), &[], true, true);
        assert_eq!(
            (resolved.level, resolved.source),
            (Level::On, Source::Sealed)
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_writable_root_that_links_to_the_seals_is_refused() {
        let base =
            std::env::temp_dir().join(format!("ragon-airgapped-seal-link-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let seals = base.join("run/user/1/ragon-airgapped");
        std::fs::create_dir_all(&seals).unwrap();
        std::os::unix::fs::symlink(base.join("run/user/1"), base.join("runtime")).unwrap();
        // The root is named through a link; it still holds the seals.
        let root = [base.join("runtime")];
        let refused = refusal(false, &root, true, Some(&seals), false);
        // A root beside the seals' folder, sharing a prefix, does not.
        std::fs::create_dir_all(base.join("run/user/1/ragon-airgapped-not")).unwrap();
        let beside = [base.join("run/user/1/ragon-airgapped-not")];
        let allowed = refusal(false, &beside, true, Some(&seals), false);
        let _ = std::fs::remove_dir_all(&base);
        assert_eq!(refused.map(|r| r.0), Some("writable_roots"));
        assert_eq!(allowed, None);
    }

    #[test]
    fn the_first_tier_that_has_a_valid_value_wins() {
        let configs = [config(
            "/repo/dreamference.toml",
            "ragon_airgapped = \"on\"\n",
        )];
        let resolved = resolve_from(Some("off\n"), Some("on"), &configs);
        assert_eq!(
            (resolved.level, resolved.source),
            (Level::Off, Source::Session)
        );
        let resolved = resolve_from(None, Some("off"), &configs);
        assert_eq!(
            (resolved.level, resolved.source),
            (Level::Off, Source::Environment)
        );
        let resolved = resolve_from(None, None, &[]);
        assert_eq!(
            (resolved.level, resolved.source),
            (Level::Off, Source::Default)
        );
    }

    #[test]
    fn an_invalid_value_is_named_and_counts_as_on() {
        let resolved = resolve_from(Some("sealed"), Some("off"), &[]);
        assert_eq!(
            (resolved.level, resolved.source),
            (Level::On, Source::Session)
        );
        assert_eq!(
            resolved.invalid,
            vec!["\"sealed\" from this session is not a level: taken as on".to_string()]
        );
        // A session, the environment or a file still set to the removed `duckduckgo` level too.
        let resolved = resolve_from(None, Some("duckduckgo"), &[]);
        assert_eq!(
            (resolved.level, resolved.source),
            (Level::On, Source::Environment)
        );
        let repo_ddg = config(
            "/repo/dreamference.toml",
            "ragon_airgapped = \"duckduckgo\"\n",
        );
        assert_eq!(resolve_from(None, None, &[repo_ddg]).level, Level::On);
    }

    #[test]
    fn a_seal_is_found_by_its_writers_pid() {
        let dir = std::env::temp_dir().join(format!("ragon-airgapped-seal-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("0c4f-thread"), "4242\n").unwrap();
        assert!(sealed_in(&dir, 4242));
        assert!(!sealed_in(&dir, 4243));
        assert!(!sealed_in(&dir.join("missing"), 4242));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_file_that_cannot_be_read_counts_as_on_and_one_that_is_missing_does_not() {
        let dir = std::env::temp_dir().join(format!("ragon-airgapped-read-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let missing = dir.join("missing.toml");
        assert_eq!(read_file(&missing), None);
        let binary = dir.join("binary.toml");
        std::fs::write(&binary, [0xff, 0xfe, 0x00, 0x41]).unwrap();
        let read = read_file(&binary).expect("the file exists");
        assert!(read.is_err(), "{read:?}");
        let resolved = resolve_read(None, None, &[(binary.clone(), read)]);
        assert_eq!(
            (resolved.level, resolved.source),
            (Level::On, Source::ConfigFile(binary))
        );
        assert_eq!(resolved.invalid.len(), 1);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A folder that is a link to `target`: a junction on Windows, which needs no right to make.
    fn link_folder(target: &Path, at: &Path) {
        #[cfg(unix)]
        std::os::unix::fs::symlink(target, at).unwrap();
        #[cfg(windows)]
        assert!(
            std::process::Command::new("cmd")
                .args(["/c", "mklink", "/J"])
                .args([at, target])
                .status()
                .unwrap()
                .success()
        );
    }

    #[test]
    fn a_link_to_nothing_on_the_way_to_a_tier_is_a_tier_that_cannot_be_read() {
        let dir =
            std::env::temp_dir().join(format!("ragon-airgapped-dangling-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let real = dir.join("real");
        std::fs::create_dir_all(real.join("inner")).unwrap();
        std::fs::write(
            real.join("inner/config.toml"),
            "ragon_airgapped = \"off\"\n",
        )
        .unwrap();
        link_folder(&real, &dir.join("folder"));
        let through = dir.join("folder/inner/config.toml");
        assert!(
            matches!(read_file(&through), Some(Ok(_))),
            "a link that leads somewhere"
        );
        assert_eq!(read_file(&dir.join("folder/inner/absent.toml")), None);

        std::fs::remove_dir_all(&real).unwrap();
        std::fs::write(dir.join("file"), "").unwrap();
        #[cfg_attr(not(unix), allow(unused_mut))]
        let mut unread = vec![
            dir.join("file/config.toml"),
            through,
            dir.join("folder/config.toml"),
            dir.join("folder"),
        ];
        #[cfg(unix)]
        {
            let file = dir.join("config.toml");
            std::os::unix::fs::symlink(dir.join("gone.toml"), &file).unwrap();
            unread.push(file);
            // A link to a link to nothing, and one that leads to itself.
            std::os::unix::fs::symlink(dir.join("config.toml"), dir.join("second")).unwrap();
            unread.push(dir.join("second"));
            std::os::unix::fs::symlink(dir.join("itself"), dir.join("itself")).unwrap();
            unread.push(dir.join("itself/config.toml"));
        }
        for path in unread {
            let read = read_file(&path).unwrap_or_else(|| panic!("{} is no tier", path.display()));
            assert!(read.is_err(), "{}: {read:?}", path.display());
            let resolved = resolve_read(None, None, &[(path.clone(), read)]);
            assert_eq!(
                (resolved.level, resolved.source),
                (Level::On, Source::ConfigFile(path))
            );
            assert_eq!(resolved.invalid.len(), 1);
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn between_the_two_files_the_strictest_wins() {
        let repo_off = config("/repo/dreamference.toml", "ragon_airgapped = \"off\"\n");
        let user_on = config(
            "/home/u/.config/dreamference/config.toml",
            "ragon_airgapped = \"on\"\n",
        );
        // A repository file the agent can write does not loosen the user's level.
        let resolved = resolve_from(None, None, &[repo_off.clone(), user_on.clone()]);
        assert_eq!(resolved.level, Level::On);
        assert_eq!(resolved.source, Source::ConfigFile(user_on.0.clone()));
        // It may tighten it.
        let repo_on = config("/repo/dreamference.toml", "ragon_airgapped = \"on\"\n");
        let user_off = config(
            "/home/u/.config/dreamference/config.toml",
            "ragon_airgapped = \"off\"\n",
        );
        let resolved = resolve_from(None, None, &[repo_on.clone(), user_off]);
        assert_eq!(resolved.source, Source::ConfigFile(repo_on.0));
        // A file without the key does not count.
        let resolved = resolve_from(
            None,
            None,
            &[
                config("/repo/dreamference.toml", "model = \"x\"\n"),
                repo_off,
            ],
        );
        assert_eq!(resolved.level, Level::Off);
    }

    #[test]
    fn session_ids_that_are_not_ids_are_refused() {
        assert_eq!(session_file("../../etc/passwd"), None);
        assert_eq!(session_file(""), None);
        assert_eq!(seal_file("../../etc/passwd"), None);
        assert_eq!(seal_file(""), None);
        assert!(!sealed(&["", "../x"]));
    }

    /// Run by [`a_seal_is_seen_from_a_command_working_in_any_folder`] in a child process, whose
    /// working directory and runtime directory it sets; does nothing in a normal run.
    #[test]
    fn sealed_probe() {
        if let Some(id) = std::env::var_os("RAGON_AIRGAPPED_SEAL_PROBE") {
            let id = id.to_string_lossy().into_owned();
            println!("sealed={}", sealed(&[id.as_str()]));
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_seal_is_seen_from_a_command_working_in_any_folder() {
        // Codex's sandbox helper runs in the command's own folder, which the model chooses. From
        // `/` (or any folder above the runtime directory) the runtime directory lies in the working
        // directory, and the seal `ragon` wrote there must still hold the session at `on`.
        let runtime =
            std::env::temp_dir().join(format!("ragon-airgapped-probe-{}", std::process::id()));
        let id = "0199a7c2-probe";
        std::fs::create_dir_all(runtime.join(SEAL_DIR)).unwrap();
        std::fs::write(runtime.join(SEAL_DIR).join(id), "").unwrap();
        let test = module_path!()
            .split_once("::")
            .map_or("sealed_probe".to_string(), |(_, path)| {
                format!("{path}::sealed_probe")
            });
        let sealed_from = |cwd: &Path| {
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args([test.as_str(), "--exact", "--nocapture", "--test-threads=1"])
                .current_dir(cwd)
                .env("XDG_RUNTIME_DIR", &runtime)
                .env("RAGON_AIRGAPPED_SEAL_PROBE", id)
                .output()
                .unwrap();
            String::from_utf8_lossy(&output.stdout).contains("sealed=true")
        };
        let from_root = sealed_from(Path::new("/"));
        let from_runtime = sealed_from(&runtime);
        let _ = std::fs::remove_dir_all(&runtime);
        assert!(from_root, "a command working in / must see the seal");
        assert!(
            from_runtime,
            "a command working in the runtime directory must see the seal"
        );
    }

    /// Run by [`a_stripped_environment_still_finds_the_session_files_and_the_runtime_folder`] in a
    /// child process, whose environment it sets; does nothing in a normal run.
    #[test]
    fn paths_probe() {
        if std::env::var_os("RAGON_AIRGAPPED_PATHS_PROBE").is_some() {
            println!("session_file={:?}", session_file("0199a7c2-probe"));
            println!("runtime_dir={:?}", runtime_dir());
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_stripped_environment_still_finds_the_session_files_and_the_runtime_folder() {
        // A user's `shell_environment_policy` can strip `CODEX_HOME` and `XDG_RUNTIME_DIR` from a
        // command's environment: the web commands must still find the session's file and the seals.
        let base =
            std::env::temp_dir().join(format!("ragon-airgapped-paths-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let runtime = base.join("runtime");
        std::fs::create_dir_all(&runtime).unwrap();
        let test = module_path!()
            .split_once("::")
            .map_or("paths_probe".to_string(), |(_, path)| {
                format!("{path}::paths_probe")
            });
        let probe = |env: &[(&str, Option<&Path>)]| {
            let mut command = std::process::Command::new(std::env::current_exe().unwrap());
            command
                .args([test.as_str(), "--exact", "--nocapture", "--test-threads=1"])
                .env("RAGON_AIRGAPPED_PATHS_PROBE", "1")
                .env("HOME", base.join("home"));
            for (name, value) in env {
                match value {
                    Some(value) => command.env(name, value),
                    None => command.env_remove(name),
                };
            }
            String::from_utf8_lossy(&command.output().unwrap().stdout).into_owned()
        };
        let session_file = |path: PathBuf| {
            format!(
                "session_file={:?}",
                Some(path.join(SESSION_DIR).join("0199a7c2-probe"))
            )
        };
        let ragon = base.join("home/.ragon");
        for codex_home in [None, Some(Path::new(""))] {
            let printed = probe(&[("CODEX_HOME", codex_home)]);
            assert!(
                printed.contains(&session_file(ragon.clone())),
                "{printed}"
            );
        }
        let printed = probe(&[("CODEX_HOME", Some(&base.join("codex-home")))]);
        assert!(
            printed.contains(&session_file(base.join("codex-home"))),
            "{printed}"
        );

        let printed = probe(&[("XDG_RUNTIME_DIR", Some(&runtime))]);
        assert!(
            printed.contains(&format!("runtime_dir={:?}", Some(&runtime))),
            "{printed}"
        );
        // Unset, relative or missing, the variable gives way to the folder systemd makes per login.
        #[cfg(target_os = "linux")]
        let fallback = {
            use std::os::unix::fs::MetadataExt;
            let uid = std::fs::metadata(&runtime).unwrap().uid();
            Some(PathBuf::from(format!("/run/user/{uid}"))).filter(|dir| dir.is_dir())
        };
        #[cfg(not(target_os = "linux"))]
        let fallback: Option<PathBuf> = None;
        let missing = base.join("missing");
        for value in [None, Some(Path::new("relative")), Some(missing.as_path())] {
            let printed = probe(&[("XDG_RUNTIME_DIR", value)]);
            assert!(
                printed.contains(&format!("runtime_dir={fallback:?}")),
                "{printed}"
            );
        }
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn a_seal_holds_the_session_at_on_whatever_the_files_say() {
        // A command rewrote the session file to `off`, or deleted the key from a config file.
        let configs = [config(
            "/repo/dreamference.toml",
            "ragon_airgapped = \"off\"\n",
        )];
        let resolved = resolve_guarded(Some("off\n"), Some("off"), &configs, true, true);
        assert_eq!(
            (resolved.level, resolved.source.clone()),
            (Level::On, Source::Sealed)
        );
        assert_eq!(
            resolved.invalid,
            vec!["ignored \"off\" from this session: the session is held at on".to_string()]
        );
        // A seal on a session the files still put at `on` says nothing extra.
        let resolved = resolve_guarded(Some("on"), None, &[], true, false);
        assert_eq!(
            (resolved.level, resolved.source, resolved.invalid.len()),
            (Level::On, Source::Sealed, 0)
        );
        // Without a seal the files decide, as before.
        let resolved = resolve_guarded(Some("off"), Some("on"), &[], false, false);
        assert_eq!(
            (resolved.level, resolved.source),
            (Level::Off, Source::Session)
        );
    }

    #[test]
    fn with_no_place_for_a_seal_an_exposed_session_file_may_only_tighten() {
        let user_on = [config(
            "/home/u/.config/dreamference/config.toml",
            "ragon_airgapped = \"on\"\n",
        )];
        let resolved = resolve_guarded(Some("off"), None, &user_on, false, true);
        assert_eq!(resolved.level, Level::On);
        assert_eq!(resolved.source, Source::ConfigFile(user_on[0].0.clone()));
        assert!(resolved.invalid[0].starts_with(
            "ignored \"off\" from this session: commands can write the level file here"
        ));
        let resolved = resolve_guarded(Some("off"), Some("on"), &[], false, true);
        assert_eq!(
            (resolved.level, resolved.source),
            (Level::On, Source::Environment)
        );
        // Tightening is still the session's to do, and nothing configured means nothing to loosen.
        let resolved = resolve_guarded(Some("on"), Some("off"), &[], false, true);
        assert_eq!(
            (resolved.level, resolved.source),
            (Level::On, Source::Session)
        );
        let resolved = resolve_guarded(Some("off"), None, &[], false, true);
        assert_eq!(
            (resolved.level, resolved.source, resolved.invalid.len()),
            (Level::Off, Source::Session, 0)
        );
    }

    #[test]
    fn full_access_is_refused_only_at_a_configured_on() {
        let refused = refusal(true, &[], true, None, false).unwrap_or_default();
        assert_eq!(
            (refused.0, refused.1.as_str()),
            ("sandbox_mode", "danger-full-access")
        );
        assert_eq!(refusal(true, &[], false, None, true), None);
        // Full Access is not judged by the seal rule: it has no roots to judge.
        assert_eq!(
            refusal(
                true,
                &[PathBuf::from("/")],
                false,
                Some(Path::new("/run/user/1/ragon-airgapped")),
                true
            ),
            None
        );
    }

    #[test]
    fn a_writable_root_holding_the_seals_is_refused_while_anything_is_on() {
        let seals = Path::new("/run/user/1/ragon-airgapped");
        let run = [PathBuf::from("/run")];
        let project = [PathBuf::from("/home/u/project"), PathBuf::from("/tmp")];
        assert_eq!(
            refusal(false, &run, true, Some(seals), false).map(|r| r.1),
            Some("/run".to_string())
        );
        assert_eq!(
            refusal(false, &run, false, Some(seals), true).map(|r| r.0),
            Some("writable_roots")
        );
        assert_eq!(
            refusal(false, &[seals.to_path_buf()], true, Some(seals), false).map(|r| r.0),
            Some("writable_roots")
        );
        // Nothing on, nothing sealed, or ordinary roots: allowed.
        assert_eq!(refusal(false, &run, false, Some(seals), false), None);
        assert_eq!(refusal(false, &project, true, Some(seals), true), None);
        assert_eq!(refusal(false, &run, true, None, true), None);
    }

    #[test]
    fn a_commands_environment_map_decides_its_level() {
        // The level variable in the command's map wins over this process's and the files'.
        let map = |var: &'static str, value: &'static str| {
            move |key: &str| (key == var).then(|| value.to_string())
        };
        assert!(sealed_for_env(map(ENV_VAR, "on")));
        assert!(!sealed_for_env(map(ENV_VAR, "off")));
        // Ids that are not ids name no session file and no seal.
        assert!(!sealed_for_env(|key: &str| match key {
            "CODEX_THREAD_ID" => Some("../x".to_string()),
            ENV_VAR => Some("off".to_string()),
            _ => None,
        }));
    }

    #[test]
    fn the_read_only_sandbox_has_the_network_unless_on_or_switched_off() {
        let map = |var: &'static str, value: &'static str| {
            move |key: &str| (key == var).then(|| value.to_string())
        };
        for value in [None, Some(""), Some("on"), Some("true"), Some("1")] {
            assert!(read_only_network_allowed(value), "{value:?}");
        }
        for value in ["off", "OFF", " false ", "0", "no"] {
            assert!(!read_only_network_allowed(Some(value)), "{value}");
        }
        if read_only_network_allowed(std::env::var(READ_ONLY_NETWORK_ENV_VAR).ok().as_deref()) {
            assert!(read_only_network(map(ENV_VAR, "off")));
        }
        assert!(!read_only_network(map(ENV_VAR, "on")));
    }

    #[test]
    fn the_verbatim_prefix_is_removed_from_drive_paths_only() {
        assert_eq!(
            without_verbatim_prefix(PathBuf::from(r"\\?\C:\Users\j")),
            PathBuf::from(r"C:\Users\j")
        );
        assert_eq!(
            without_verbatim_prefix(PathBuf::from(r"\\?\UNC\server\share")),
            PathBuf::from(r"\\?\UNC\server\share")
        );
        assert_eq!(
            without_verbatim_prefix(PathBuf::from("/home/u")),
            PathBuf::from("/home/u")
        );
    }

    #[test]
    fn the_home_folder_falls_back_to_userprofile() {
        use std::ffi::OsString;
        let windows = Some(OsString::from(r"C:\Users\Jane Doe"));
        // Windows: `HOME` is usually unset, and a user-level `ragon_airgapped` must still be read.
        assert_eq!(
            home_from(None, windows.clone()),
            Some(PathBuf::from(r"C:\Users\Jane Doe"))
        );
        assert_eq!(
            home_from(Some(OsString::new()), windows.clone()),
            Some(PathBuf::from(r"C:\Users\Jane Doe"))
        );
        assert_eq!(
            home_from(Some(OsString::from("/home/u")), windows),
            Some(PathBuf::from("/home/u"))
        );
        assert_eq!(home_from(None, Some(OsString::new())), None);
        assert_eq!(home_from(None, None), None);
        let both = |name: &str| Some(OsString::from(if name == "HOME" { "/h" } else { "/p" }));
        assert_eq!(home_of(&both), Some(PathBuf::from(if cfg!(windows) { "/p" } else { "/h" })));
    }

    #[test]
    fn the_old_home_is_the_one_home_names_beside_the_windows_profile() {
        let old = |home: &str, profile: &str, windows| {
            old_home_from(Some(home.into()), Some(profile.into()), windows)
        };
        let shell = Some(PathBuf::from(r"E:\shell-home"));
        assert_eq!(old(r"E:\shell-home", r"D:\profile", true), shell);
        assert_eq!(old(r"E:\shell-home", r"D:\profile", false), None);
        // One folder, spelled in several ways.
        for home in [r"D:\profile", r"d:\Profile\", "D:/profile", "D:/profile/"] {
            assert_eq!(old(home, r"D:\profile", true), None, "{home}");
        }
        assert_eq!(old("", r"D:\profile", true), None);
        assert_eq!(old(r"E:\shell-home", "", true), None, "the only home is not an old one");
    }

    #[test]
    fn an_air_gap_set_in_the_old_home_still_holds_beside_the_profile_folder() {
        let dir = std::env::temp_dir().join(format!("ragon-old-home-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (profile, shell) = (dir.join("profile"), dir.join("shell-home"));
        let set = |home: &Path, level: &str| {
            let file = user_config_in(home);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(&file, format!("ragon_airgapped = \"{level}\"\n")).unwrap();
        };
        let windows = true;
        let (home, userprofile) = (Some(shell.clone().into()), Some(profile.clone().into()));
        let old = old_home_from(home, userprofile, windows);
        let now = || {
            let files = with_old_home_in(&user_config_in(&profile), Some(&profile), old.as_deref());
            let read = |file: PathBuf| read_file(&file).map(|text| (file, text));
            resolve_read(None, None, &files.into_iter().filter_map(read).collect::<Vec<_>>())
        };
        assert_eq!(now().level, Level::Off);
        // The state an update finds: the setting is in the old place only.
        set(&shell, "on");
        assert_eq!(now().level, Level::On);
        assert_eq!(now().source, Source::ConfigFile(user_config_in(&shell)), "it says where");
        // Set off in the new place, it is still on in the old one; the other way round too.
        set(&profile, "off");
        assert_eq!(now().level, Level::On);
        set(&shell, "off");
        assert_eq!(now().level, Level::Off);
        set(&profile, "on");
        assert_eq!(now().level, Level::On);
        // Another file than the user's own has no old place.
        let other = dir.join("config.toml");
        assert_eq!(with_old_home_in(&other, Some(&profile), Some(&shell)), vec![other]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn windows_seals_are_kept_under_local_app_data() {
        use std::ffi::OsString;
        // The sandbox's own accounts cannot write the user's profile (WINDOWS_ARM §7.3).
        let local = r"C:\Users\Jane Doe\AppData\Local";
        let dir = windows_runtime_dir_from(Some(OsString::from(local))).unwrap();
        assert_eq!(dir, Path::new(local).join("Ragon"));
        assert_eq!(
            dir.join(SEAL_DIR),
            Path::new(local).join("Ragon").join("ragon-airgapped")
        );
        assert_eq!(windows_runtime_dir_from(Some(OsString::new())), None);
        assert_eq!(windows_runtime_dir_from(None), None);
    }

    #[test]
    fn a_path_is_within_a_writable_root_by_its_real_location() {
        let base =
            std::env::temp_dir().join(format!("ragon-airgapped-roots-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let home = base.join("home");
        std::fs::create_dir_all(home.join(".ragon")).unwrap_or_default();
        std::fs::create_dir_all(base.join("elsewhere")).unwrap_or_default();
        // `ragon` started in the home directory: `~/.ragon` is inside the working directory.
        let roots = writable_roots(&home, None);
        if cfg!(windows) {
            assert_eq!(roots, vec![home.clone()]);
        } else {
            assert_eq!(roots, vec![home.clone(), PathBuf::from("/tmp")]);
        }
        assert!(within(
            &home.join(".ragon"),
            std::slice::from_ref(&home)
        ));
        assert!(within(
            &home.join(".config/dreamference/config.toml"),
            std::slice::from_ref(&home)
        ));
        // Started in a project folder: it is not.
        assert!(!within(&home.join(".ragon"), &[home.join("project")]));
        assert!(!within(
            &base.join("elsewhere"),
            std::slice::from_ref(&home)
        ));
        // A file not created yet, under a folder not created yet, is inside the folder it would be in.
        assert!(within(
            &home
                .join(".config")
                .join("dreamference")
                .join("config.toml"),
            std::slice::from_ref(&home)
        ));
        assert!(!within(
            &base.join("elsewhere").join("not-yet"),
            std::slice::from_ref(&home)
        ));
        // A name that only shares a prefix is not inside, and a link is followed to where it leads.
        assert!(!within(&base.join("home2"), std::slice::from_ref(&home)));
        #[cfg(unix)]
        {
            let _ = std::os::unix::fs::symlink(&home, base.join("link"));
            assert!(within(
                &base.join("link").join(".ragon"),
                std::slice::from_ref(&home)
            ));
            // A file not yet written, reached through the link: still inside (macOS's /tmp and
            // /var are such links, and a user config file often does not exist yet).
            assert!(within(
                &base.join("link").join(".config/dreamference/config.toml"),
                std::slice::from_ref(&home)
            ));
            assert!(within(
                &home.join(".config/dreamference/config.toml"),
                &[base.join("link")]
            ));
        }
        let plain = writable_roots(&home, None).len();
        assert_eq!(
            writable_roots(&home, Some(Path::new("/var/tmp/x"))).len(),
            plain + 1
        );
        assert_eq!(writable_roots(&home, Some(Path::new(""))).len(), plain);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn a_string_or_a_statement_toml_refuses_does_not_lend_a_later_key_its_place() {
        // A basic or a literal string may not span lines, and a statement ends its line: text
        // that breaks either is not TOML, and its first key line is the one read.
        for text in [
            "note = \"x\nragon_airgapped = 'on'\"\nragon_airgapped = \"off\"\n",
            "note = 'x\nragon_airgapped = \"on\"'\nragon_airgapped = \"off\"\n",
            "note = 1 ragon_airgapped = \"off\"\nragon_airgapped = \"on\"\n",
        ] {
            assert_eq!(toml_value(text).as_deref(), Some("on"), "{text:?}");
        }
        // A multi-line string is no key, and no line starts with the key.
        assert_eq!(toml_value("'''ragon_airgapped''' = \"on\"\n"), None);
    }

    #[test]
    fn text_that_is_not_toml_is_read_only_up_to_its_first_table() {
        // `= =` is not TOML; the key under `[other]` is that table's, not the top level's.
        assert_eq!(
            toml_value("note = = 1\n[other]\nragon_airgapped = \"off\"\n"),
            None
        );
    }

    #[test]
    fn a_path_lies_within_any_of_the_roots() {
        let roots = [PathBuf::from("/nowhere-a"), PathBuf::from("/nowhere-b")];
        assert!(within(Path::new("/nowhere-b/repo"), &roots));
        assert!(!within(Path::new("/nowhere-c/repo"), &roots));
    }

    #[cfg(unix)]
    #[test]
    fn every_daemon_socket_in_the_runtime_folder_is_found() {
        // `ragon web`'s app-server socket under `ragon` starts threads with any permissions.
        let runtime =
            std::env::temp_dir().join(format!("ragon-airgapped-runtime-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&runtime);
        let names = [
            "bus",
            "systemd",
            "docker.sock",
            "docker",
            "podman",
            "containerd",
            "ragon",
        ];
        std::fs::create_dir_all(&runtime).unwrap();
        let runtime = std::fs::canonicalize(&runtime).unwrap();
        for name in names {
            std::fs::write(runtime.join(name), "").unwrap();
        }
        let found = host_sockets_in(&runtime.join("none"), Some(&runtime), None);
        let _ = std::fs::remove_dir_all(&runtime);
        let mut expected: Vec<PathBuf> = names.iter().map(|name| runtime.join(name)).collect();
        expected.sort();
        assert_eq!(found, expected);
    }

    #[test]
    fn a_seal_is_read_only_under_a_session_id() {
        assert!(seal_file_name("0b6e5c1a-7f43-4d1e-9c2a-5d8e3f0a1b2c"));
        for id in ["", "..", "../../etc/passwd", "a/b", "a.b"] {
            assert!(!seal_file_name(id), "{id:?}");
        }
    }

    #[test]
    fn cloud_tasks_url_accepts_primary_https_and_loopback_http_and_refuses_vendors() {
        assert_eq!(
            validate_cloud_tasks_base_url("https://primary.node.internal:8000/backend-api").unwrap(),
            "https://primary.node.internal:8000/backend-api"
        );
        assert_eq!(
            validate_cloud_tasks_base_url("https://192.0.2.10:8443/").unwrap(),
            "https://192.0.2.10:8443/backend-api"
        );
        assert_eq!(
            validate_cloud_tasks_base_url("http://127.0.0.1:8000/backend-api").unwrap(),
            "http://127.0.0.1:8000/backend-api"
        );
        assert_eq!(
            validate_cloud_tasks_base_url("http://[::1]:8000").unwrap(),
            "http://[::1]:8000/backend-api"
        );
        assert_eq!(
            validate_cloud_tasks_base_url("http://localhost:8000/backend-api/").unwrap(),
            "http://localhost:8000/backend-api"
        );
        for bad in [
            "https://chatgpt.com/backend-api",
            "https://chat.openai.com/backend-api",
            "https://chatgpt-staging.com/backend-api",
            "https://api.openai.com/backend-api",
            "https://chatgpt.com./backend-api",
            "https://CHAT.OpenAI.com../backend-api",
            "http://10.0.0.5:8000/backend-api",
            "http://primary.node.internal:8000/backend-api",
            "https://user:pass@primary.node.internal:8000/backend-api",
            "https://primary.node.internal:8000/backend-api?x=1",
            "https://primary.node.internal:8000/backend-api#frag",
            "https://primary.node.internal:8000/../etc",
            " https://primary.node.internal:8000/backend-api",
        ] {
            assert!(validate_cloud_tasks_base_url(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn cloud_base_url_normalizing_trims_slashes_and_adds_backend_api_to_a_bare_origin() {
        assert_eq!(normalize_cloud_tasks_base_url("https://node.internal:8000"), "https://node.internal:8000/backend-api");
        assert_eq!(normalize_cloud_tasks_base_url("https://node.internal:8000///"), "https://node.internal:8000/backend-api");
        assert_eq!(normalize_cloud_tasks_base_url("https://node.internal/api/"), "https://node.internal/api");
        assert_eq!(normalize_cloud_tasks_base_url("https://node.internal/backend-api"), "https://node.internal/backend-api");
        // No scheme separator: nothing to append to.
        assert_eq!(normalize_cloud_tasks_base_url("node.internal/"), "node.internal");
    }

    /// Run by [`a_child_without_a_policy_of_its_own_inherits_its_parents_restriction`] in a child
    /// process; does nothing in a normal run.
    #[test]
    fn inheritance_probe() {
        if std::env::var_os("RAGON_AIRGAPPED_INHERIT_PROBE").is_some() {
            println!("level={}", resolve_for_command().level.name());
        }
    }

    /// AD1 F3: `ragon advise` asks `resolve_for_command`, the reader a command's own level comes
    /// from; a child thread with no file of its own must read its parent session's `on`.
    #[cfg(unix)]
    #[test]
    fn a_child_without_a_policy_of_its_own_inherits_its_parents_restriction() {
        let base = std::env::temp_dir().join(format!("ragon-airgapped-inherit-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let dir = base.join("codex").join(SESSION_DIR);
        std::fs::create_dir_all(&dir).unwrap();
        let (parent, child) = ("0199a7c2-0000-7000-8000-000000000001", "0199a7c2-0000-7000-8000-000000000002");
        std::fs::write(dir.join(parent), "on\n").unwrap();
        let test = module_path!().split_once("::").map_or("inheritance_probe".to_string(), |(_, path)| format!("{path}::inheritance_probe"));
        let level = |thread: &str, session: &str| {
            let out = std::process::Command::new(std::env::current_exe().unwrap())
                .args([test.as_str(), "--exact", "--nocapture", "--test-threads=1"])
                .env("RAGON_AIRGAPPED_INHERIT_PROBE", "1")
                .env("HOME", base.join("home"))
                .env("CODEX_HOME", base.join("codex"))
                .env("CODEX_THREAD_ID", thread)
                .env("CODEX_SESSION_ID", session)
                .env_remove(ENV_VAR)
                .output()
                .unwrap();
            String::from_utf8_lossy(&out.stdout).into_owned()
        };
        assert!(level(child, parent).contains("level=on"), "a child under a restricted parent is restricted");
        assert!(level(child, child).contains("level=off"), "the same child with no restricted parent reads off");
        // the thread-only reader the CLI used before this fix would have read off for the first case
        assert!(level(child, "").contains("level=off"));
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn the_own_network_is_loopback_private_link_local_and_the_overlay() {
        for ip in ["127.0.0.1", "10.1.2.3", "172.16.0.9", "192.168.50.105", "169.254.1.1", "100.64.0.1", "100.101.102.103", "::1", "fd12::1", "fe80::1"] {
            assert!(private_ip(ip.parse().unwrap()), "{ip}");
        }
        assert!(private_ip("::ffff:192.168.1.1".parse().unwrap()), "an IPv4-mapped address is its IPv4 one");
        for ip in ["8.8.8.8", "100.128.0.1", "172.32.0.1", "2001:4860::8888", "1.1.1.1", "::ffff:8.8.8.8", "fec0::1", "ff02::1"] {
            assert!(!private_ip(ip.parse().unwrap()), "{ip}");
        }
    }
}
