//! The fleet additions file (specs/DREAMFERENCE_FLEET_MONITORING.md §9, row FM-09): reader, strict
//! check, defaults and the last good copy. Nothing here runs a command or opens a connection: values
//! are data, and a path is only ever handed to `statvfs` or a directory read by later rows (§9 "Values
//! never reach a shell"). The Python `ragon-admin monitor fleet check` reads the same fixtures
//! (`tests/fixtures/fleet/`) and must agree on every verdict and line number.
//!
//! The feature switch of every fleet row is `[monitor.fleet] enabled = false` (default off) in
//! `~/.config/dreamference/config.toml`; `fleet_enabled` reads it from that file's text.

use std::collections::BTreeMap;
use std::path::Path;

/// One refusal, with the 1-based line it points at.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConfigError {
    pub line: usize,
    pub message: String,
}

/// Who exists, for the name checks. `None` skips that check (an offline check).
#[derive(Clone, Copy, Default)]
pub struct Context<'a> {
    pub nodes: Option<&'a [String]>,
    pub clients: Option<&'a [String]>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Defaults {
    pub daily_hour: String,
    pub quiet_hours: String,
}

impl Default for Defaults {
    fn default() -> Self {
        Defaults { daily_hour: "08:00".into(), quiet_hours: "23:00-07:00".into() }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Backup {
    pub node: String,
    pub path: String,
    pub mount: bool,
    pub every_secs: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MountRule {
    pub node: String,
    pub path: String,
    pub min_free_bytes: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NodeExtra {
    pub may_be_off: bool,
    pub on_hours: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClientExtra {
    pub always_on: bool,
    pub window_secs: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FleetConfig {
    pub defaults: Defaults,
    pub backups: Vec<Backup>,
    pub mounts: Vec<MountRule>,
    pub nodes: BTreeMap<String, NodeExtra>,
    pub clients: BTreeMap<String, ClientExtra>,
    /// `"node/component"` to its class.
    pub components: BTreeMap<String, String>,
}

#[derive(Clone, Debug, PartialEq)]
enum Value {
    Str(String),
    Bool(bool),
    Int,
}

struct Section {
    path: Vec<String>,
    array: bool,
    line: usize,
    entries: Vec<(String, Value, usize)>,
}

fn err(line: usize, message: impl Into<String>) -> ConfigError {
    ConfigError { line, message: message.into() }
}

fn strip_comment(line: &str) -> &str {
    let mut quoted = false;
    let mut escaped = false;
    for (i, c) in line.char_indices() {
        if escaped {
            escaped = false;
        } else if quoted && c == '\\' {
            escaped = true;
        } else if c == '"' {
            quoted = !quoted;
        } else if c == '#' && !quoted {
            return &line[..i];
        }
    }
    line
}

fn parse_string(raw: &str) -> Result<(String, &str), String> {
    let mut out = String::new();
    let mut chars = raw.char_indices().skip(1);
    while let Some((i, c)) = chars.next() {
        match c {
            '"' => return Ok((out, &raw[i + 1..])),
            '\\' => match chars.next().map(|(_, e)| e) {
                Some('n') => out.push('\n'),
                Some('t') => out.push('\t'),
                Some('\\') => out.push('\\'),
                Some('"') => out.push('"'),
                _ => return Err("unknown escape in string".into()),
            },
            c => out.push(c),
        }
    }
    Err("unterminated string".into())
}

fn parse_value(raw: &str) -> Result<Value, String> {
    let raw = raw.trim();
    if raw.starts_with('"') {
        let (s, rest) = parse_string(raw)?;
        return if rest.trim().is_empty() { Ok(Value::Str(s)) } else { Err("text after the string".into()) };
    }
    match raw {
        "true" => Ok(Value::Bool(true)),
        "false" => Ok(Value::Bool(false)),
        _ if !raw.is_empty() && raw.bytes().all(|b| b.is_ascii_digit()) => Ok(Value::Int),
        _ => Err("a value is a quoted string, true or false".into()),
    }
}

fn parse_header(text: &str) -> Result<Vec<String>, String> {
    let mut parts = Vec::new();
    let mut rest = text.trim();
    loop {
        if rest.starts_with('"') {
            let (s, after) = parse_string(rest)?;
            parts.push(s);
            rest = after.trim_start();
        } else {
            let end = rest.find('.').unwrap_or(rest.len());
            let key = rest[..end].trim();
            if key.is_empty() || !key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-') {
                return Err("bad table name".into());
            }
            parts.push(key.to_string());
            rest = rest[end..].trim_start();
        }
        if rest.is_empty() {
            return Ok(parts);
        }
        rest = rest.strip_prefix('.').ok_or("bad table name")?.trim_start();
    }
}

fn read_sections(text: &str, errors: &mut Vec<ConfigError>) -> Vec<Section> {
    let mut sections: Vec<Section> = Vec::new();
    for (index, full) in text.lines().enumerate() {
        let line = index + 1;
        let body = strip_comment(full).trim();
        if body.is_empty() {
            continue;
        }
        if let Some(inner) = body.strip_prefix("[[").and_then(|b| b.strip_suffix("]]")) {
            match parse_header(inner) {
                Ok(path) => sections.push(Section { path, array: true, line, entries: vec![] }),
                Err(m) => errors.push(err(line, m)),
            }
        } else if let Some(inner) = body.strip_prefix('[').and_then(|b| b.strip_suffix(']')) {
            match parse_header(inner) {
                Ok(path) => sections.push(Section { path, array: false, line, entries: vec![] }),
                Err(m) => errors.push(err(line, m)),
            }
        } else if let Some((key, value)) = body.split_once('=') {
            let key = key.trim();
            let Some(section) = sections.last_mut() else {
                errors.push(err(line, "a key before any table"));
                continue;
            };
            if section.entries.iter().any(|(k, _, _)| k == key) {
                errors.push(err(line, format!("duplicate key `{key}`")));
                continue;
            }
            match parse_value(value) {
                Ok(v) => section.entries.push((key.to_string(), v, line)),
                Err(m) => errors.push(err(line, m)),
            }
        } else {
            errors.push(err(line, "expected `key = value` or a table header"));
        }
    }
    sections
}

/// `HH:MM`, 00:00 to 23:59.
pub fn valid_hour(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 5
        && b[2] == b':'
        && [0, 1, 3, 4].iter().all(|&i| b[i].is_ascii_digit())
        && s[..2].parse::<u8>().is_ok_and(|h| h < 24)
        && s[3..].parse::<u8>().is_ok_and(|m| m < 60)
}

/// `HH:MM-HH:MM`.
pub fn valid_range(s: &str) -> bool {
    s.split_once('-').is_some_and(|(a, b)| valid_hour(a) && valid_hour(b))
}

/// `30s`, `5m`, `2h` or `1d`, above zero; the value in seconds.
pub fn parse_duration(s: &str) -> Option<u64> {
    let unit = match s.chars().last()? {
        's' => 1,
        'm' => 60,
        'h' => 3600,
        'd' => 86400,
        _ => return None,
    };
    let digits = &s[..s.len() - 1];
    if !plain_number(digits, 12) {
        return None;
    }
    digits.parse::<u64>().ok().filter(|&n| n > 0)?.checked_mul(unit)
}

/// `500M`, `50G`, `2T` (also `K`), above zero; the value in bytes.
pub fn parse_size(s: &str) -> Option<u64> {
    let unit: u64 = match s.chars().last()? {
        'K' => 1 << 10,
        'M' => 1 << 20,
        'G' => 1 << 30,
        'T' => 1 << 40,
        _ => return None,
    };
    let digits = &s[..s.len() - 1];
    if !plain_number(digits, 7) {
        return None;
    }
    digits.parse::<u64>().ok().filter(|&n| n > 0)?.checked_mul(unit)
}

/// ASCII digits, no leading zero, at most `most` of them (the Python checker's forms).
fn plain_number(digits: &str, most: usize) -> bool {
    !digits.starts_with('0') && digits.len() <= most && digits.bytes().all(|b| b.is_ascii_digit()) && !digits.is_empty()
}

fn valid_path(s: &str) -> Result<(), &'static str> {
    if !s.starts_with('/') {
        Err("the path must be absolute")
    } else if s.split('/').any(|part| part == "..") {
        Err("the path must not contain `..`")
    } else {
        Ok(())
    }
}

struct Checker<'a> {
    ctx: Context<'a>,
    errors: Vec<ConfigError>,
}

impl Checker<'_> {
    fn paired(&mut self, name: &str, line: usize) {
        if self.ctx.nodes.is_some_and(|n| !n.iter().any(|x| x == name)) {
            self.errors.push(err(line, format!("`{name}` is not a paired node")));
        }
    }

    /// Each entry's value, by key; unknown keys, wrong types and bad forms are refused here.
    fn entries<'s>(
        &mut self,
        section: &'s Section,
        known: &[(&str, &str)],
    ) -> BTreeMap<&'s str, (&'s Value, usize)> {
        let mut out = BTreeMap::new();
        for (key, value, line) in &section.entries {
            let Some((_, kind)) = known.iter().find(|(k, _)| k == key) else {
                self.errors.push(err(*line, format!("unknown key `{key}`")));
                continue;
            };
            if let Some(problem) = self.form(kind, value) {
                self.errors.push(err(*line, format!("`{key}`: {problem}")));
                continue;
            }
            out.insert(key.as_str(), (value, *line));
        }
        out
    }

    fn form(&self, kind: &str, value: &Value) -> Option<String> {
        let text = match (kind, value) {
            ("bool", Value::Bool(_)) => return None,
            ("bool", _) => return Some("must be true or false".into()),
            (_, Value::Str(s)) => s.as_str(),
            _ => return Some("must be a quoted string".into()),
        };
        if text.chars().any(|c| c.is_control()) {
            return Some("must not hold control characters".into());
        }
        let ok = match kind {
            "hour" => valid_hour(text),
            "range" => valid_range(text),
            "duration" => parse_duration(text).is_some(),
            "size" => parse_size(text).is_some(),
            "class" => matches!(text, "critical" | "notice"),
            "path" => return valid_path(text).err().map(String::from),
            _ => !text.is_empty(),
        };
        (!ok).then(|| match kind {
            "hour" => "must be HH:MM".into(),
            "range" => "must be HH:MM-HH:MM".into(),
            "duration" => "must be a number and one of s, m, h, d".into(),
            "size" => "must be a number and one of K, M, G, T".into(),
            "class" => "must be \"critical\" or \"notice\"".into(),
            _ => "must not be empty".into(),
        })
    }
}

fn text_of(map: &BTreeMap<&str, (&Value, usize)>, key: &str) -> Option<String> {
    match map.get(key) {
        Some((Value::Str(s), _)) => Some(s.clone()),
        _ => None,
    }
}

fn flag_of(map: &BTreeMap<&str, (&Value, usize)>, key: &str) -> bool {
    matches!(map.get(key), Some((Value::Bool(true), _)))
}

/// Checks `text` strictly. Every refusal carries its line; the list is in file order.
pub fn parse(text: &str, ctx: Context<'_>) -> Result<FleetConfig, Vec<ConfigError>> {
    let mut checker = Checker { ctx, errors: Vec::new() };
    let mut parse_errors = Vec::new();
    let sections = read_sections(text, &mut parse_errors);
    checker.errors = parse_errors;
    let mut config = FleetConfig::default();
    let mut seen_tables: Vec<Vec<String>> = Vec::new();
    for s in &sections {
        let path: Vec<&str> = s.path.iter().map(String::as_str).collect();
        let single = matches!(path.as_slice(), ["defaults"] | ["node", _] | ["client", _] | ["component", _]);
        if single {
            if s.array {
                checker.errors.push(err(s.line, "this table is not an array"));
                continue;
            }
            if seen_tables.contains(&s.path) {
                checker.errors.push(err(s.line, "table given twice"));
                continue;
            }
            seen_tables.push(s.path.clone());
        } else if matches!(path.as_slice(), ["backup"] | ["mount"]) && !s.array {
            checker.errors.push(err(s.line, "this table is an array: use [[...]]"));
            continue;
        }
        match path.as_slice() {
            ["defaults"] => {
                let m = checker.entries(s, &[("daily_hour", "hour"), ("quiet_hours", "range")]);
                if let Some(v) = text_of(&m, "daily_hour") {
                    config.defaults.daily_hour = v;
                }
                if let Some(v) = text_of(&m, "quiet_hours") {
                    config.defaults.quiet_hours = v;
                }
            }
            ["backup"] => {
                let m = checker.entries(
                    s,
                    &[("node", "name"), ("path", "path"), ("mount", "bool"), ("every", "duration")],
                );
                let (Some(node), Some(path)) = (text_of(&m, "node"), text_of(&m, "path")) else {
                    required(&mut checker, s, &m);
                    continue;
                };
                checker.paired(&node, m["node"].1);
                let every_secs = text_of(&m, "every").and_then(|d| parse_duration(&d)).unwrap_or(3600);
                config.backups.push(Backup { node, path, mount: flag_of(&m, "mount"), every_secs });
            }
            ["mount"] => {
                let m = checker.entries(s, &[("node", "name"), ("path", "path"), ("min_free", "size")]);
                let (Some(node), Some(path)) = (text_of(&m, "node"), text_of(&m, "path")) else {
                    required(&mut checker, s, &m);
                    continue;
                };
                checker.paired(&node, m["node"].1);
                let min_free_bytes = text_of(&m, "min_free").and_then(|d| parse_size(&d)).unwrap_or(0);
                config.mounts.push(MountRule { node, path, min_free_bytes });
            }
            ["node", name] => {
                checker.paired(name, s.line);
                let m = checker.entries(s, &[("may_be_off", "bool"), ("on_hours", "range")]);
                config.nodes.insert(
                    name.to_string(),
                    NodeExtra { may_be_off: flag_of(&m, "may_be_off"), on_hours: text_of(&m, "on_hours") },
                );
            }
            ["client", name] => {
                if checker.ctx.clients.is_some_and(|c| !c.iter().any(|x| x == name)) {
                    checker.errors.push(err(s.line, format!("`{name}` is not a client the accounts service knows")));
                }
                let m = checker.entries(s, &[("always_on", "bool"), ("window", "duration")]);
                let window_secs = text_of(&m, "window").and_then(|d| parse_duration(&d)).unwrap_or(7200);
                config.clients.insert(name.to_string(), ClientExtra { always_on: flag_of(&m, "always_on"), window_secs });
            }
            ["component", name] => {
                match name.split_once('/') {
                    Some((node, item)) if !node.is_empty() && !item.is_empty() && !item.contains('/') => {
                        checker.paired(node, s.line);
                    }
                    _ => checker.errors.push(err(s.line, "a component is named `node/component`")),
                }
                let m = checker.entries(s, &[("class", "class")]);
                if let Some(class) = text_of(&m, "class") {
                    config.components.insert(name.to_string(), class);
                }
            }
            _ => checker.errors.push(err(s.line, "unknown table")),
        }
    }
    if checker.errors.is_empty() {
        Ok(config)
    } else {
        checker.errors.sort_by_key(|e| e.line);
        Err(checker.errors)
    }
}

fn required(checker: &mut Checker<'_>, s: &Section, m: &BTreeMap<&str, (&Value, usize)>) {
    for key in ["node", "path"] {
        if !m.contains_key(key) && !s.entries.iter().any(|(k, _, _)| k == key) {
            checker.errors.push(err(s.line, format!("missing key `{key}`")));
        }
    }
}

/// The additions file is a few lines; a bigger one, or one that is not a plain file, is refused.
pub const MAX_FILE_BYTES: u64 = 1 << 20;

/// Where the config in force came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    /// No file (or nothing usable): the built-in defaults.
    Defaults,
    File,
    /// The file failed the check; the last good copy is in force.
    LastGood,
}

pub struct Loaded {
    pub config: FleetConfig,
    pub source: Source,
    pub errors: Vec<ConfigError>,
}

impl Loaded {
    /// The primary's "configuration" component is amber while the file fails its check (§9).
    pub fn configuration_amber(&self) -> bool {
        !self.errors.is_empty()
    }
}

/// Reads `path`. A good file is checked and copied to `last_good`; a bad one keeps the last good
/// copy in force (or the defaults when there is none). A missing file is the defaults, no error.
pub fn load(path: &Path, last_good: &Path, ctx: Context<'_>) -> Loaded {
    let read = match std::fs::metadata(path) {
        Ok(m) if !m.is_file() || m.len() > MAX_FILE_BYTES => {
            Err(std::io::Error::other("not a plain file, or too large"))
        }
        _ => std::fs::read_to_string(path),
    };
    if read.as_ref().is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound) {
        return Loaded { config: FleetConfig::default(), source: Source::Defaults, errors: vec![] };
    }
    let parsed = match &read {
        Ok(text) => parse(text, ctx),
        Err(_) => Err(vec![err(1, "the file cannot be read as UTF-8 text")]),
    };
    let text = read.unwrap_or_default();
    match parsed {
        Ok(config) => {
            if std::fs::read_to_string(last_good).ok().as_deref() != Some(text.as_str()) {
                let tmp = last_good.with_extension("tmp");
                if std::fs::write(&tmp, &text).is_ok() {
                    let _ = std::fs::rename(&tmp, last_good);
                }
            }
            Loaded { config, source: Source::File, errors: vec![] }
        }
        Err(errors) => {
            let kept = std::fs::read_to_string(last_good).ok().and_then(|t| parse(&t, ctx).ok());
            match kept {
                Some(config) => Loaded { config, source: Source::LastGood, errors },
                None => Loaded { config: FleetConfig::default(), source: Source::Defaults, errors },
            }
        }
    }
}

/// The feature switch: `[monitor.fleet] enabled = true` in the text of `config.toml`. Off when the
/// table or key is absent or anything else stands there.
pub fn fleet_enabled(config_toml: &str) -> bool {
    let mut inside = false;
    for full in config_toml.lines() {
        let body = strip_comment(full).trim();
        if let Some(inner) = body.strip_prefix('[').and_then(|b| b.strip_suffix(']')) {
            inside = !inner.starts_with('[') && inner.trim() == "monitor.fleet";
        } else if inside {
            if let Some((key, value)) = body.split_once('=') {
                if key.trim() == "enabled" {
                    return value.trim() == "true";
                }
            }
        }
    }
    false
}

/// The switch of the health snapshot and its pull: `[features] node_health` in `config.toml`. On
/// after an install or update (owner ruling 4, tracker #163): off when it is set to anything but
/// `true`, or when the file is not TOML.
pub fn node_health_enabled(config_toml: &str) -> bool {
    let Ok(config) = config_toml.parse::<toml::Table>() else {
        return false;
    };
    let set = config.get("features").and_then(|features| features.get("node_health"));
    set.is_none_or(|value| value.as_bool() == Some(true))
}

#[cfg(test)]
mod tests {
    use super::*;

    const NODES: [&str; 3] = ["node-a", "node-b", "node-c"];

    fn ctx<'a>(nodes: &'a [String], clients: &'a [String]) -> Context<'a> {
        Context { nodes: Some(nodes), clients: Some(clients) }
    }

    fn names() -> (Vec<String>, Vec<String>) {
        (NODES.iter().map(|s| s.to_string()).collect(), vec!["desk-1".to_string()])
    }

    fn fixtures(kind: &str) -> Vec<(String, String)> {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/fleet").join(kind);
        let mut out: Vec<_> = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().path())
            .map(|p| (p.file_name().unwrap().to_string_lossy().into_owned(), std::fs::read_to_string(p).unwrap()))
            .collect();
        out.sort();
        assert!(!out.is_empty());
        out
    }

    fn fixture(name: &str) -> String {
        fixtures("good").into_iter().find(|(k, _)| k == name).unwrap().1
    }

    #[test]
    fn good_fixtures_pass() {
        let (n, c) = names();
        for (name, text) in fixtures("good") {
            assert!(text.starts_with("# expect: ok"), "{name}");
            if let Err(e) = parse(&text, ctx(&n, &c)) {
                panic!("{name} refused: {e:?}");
            }
        }
    }

    #[test]
    fn bad_fixtures_are_refused_with_the_line() {
        let (n, c) = names();
        for (name, text) in fixtures("bad") {
            let want: usize = text.lines().next().unwrap().strip_prefix("# expect: line ").unwrap().parse().unwrap();
            let errors = parse(&text, ctx(&n, &c)).expect_err(&name);
            assert_eq!(errors[0].line, want, "{name}: {errors:?}");
        }
    }

    #[test]
    fn full_file_reads_into_the_structure() {
        let (n, c) = names();
        let text = &fixture("full.toml");
        let cfg = parse(text, ctx(&n, &c)).unwrap();
        assert_eq!(cfg.defaults.quiet_hours, "23:00-07:00");
        assert_eq!(cfg.backups[0].every_secs, 3600);
        assert!(cfg.backups[0].mount);
        assert_eq!(cfg.mounts[0].min_free_bytes, 50 << 30);
        assert!(cfg.nodes["node-c"].may_be_off);
        assert_eq!(cfg.clients["desk-1"].window_secs, 7200);
        assert_eq!(cfg.components["node-b/power"], "critical");
    }

    #[test]
    fn shell_characters_stay_data() {
        let (n, c) = names();
        let text = &fixture("shell_chars.toml");
        let cfg = parse(text, ctx(&n, &c)).unwrap();
        assert_eq!(cfg.mounts[0].path, "/mnt/x; rm -rf $(id) `id` | cat");
        // The module has no way to run a command: it never names the process API.
        let source = include_str!("fleet_config.rs");
        let banned = ["std::", "process"].concat();
        assert!(!source.split("#[cfg(test)]").next().unwrap().contains(&banned));
    }

    #[test]
    fn without_names_the_name_checks_are_skipped() {
        let text = "[[backup]]\nnode = \"anything\"\npath = \"/b\"\n[client.x]\nalways_on = true\n";
        assert!(parse(text, Context::default()).is_ok());
    }

    #[test]
    fn last_good_copy_stays_in_force() {
        let dir = std::env::temp_dir().join(format!("fleet-cfg-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (file, good) = (dir.join("fleet.toml"), dir.join("fleet.last-good.toml"));
        let (n, c) = names();
        let none = load(&file, &good, ctx(&n, &c));
        assert_eq!((none.source, none.configuration_amber()), (Source::Defaults, false));
        std::fs::write(&file, "[defaults]\ndaily_hour = \"09:30\"\n").unwrap();
        let ok = load(&file, &good, ctx(&n, &c));
        assert_eq!((ok.source, ok.config.defaults.daily_hour.as_str()), (Source::File, "09:30"));
        std::fs::write(&file, "[defaults]\ndaily_hour = \"09:30\"\ncolour = 1\n").unwrap();
        let bad = load(&file, &good, ctx(&n, &c));
        assert_eq!(bad.source, Source::LastGood);
        assert_eq!(bad.config.defaults.daily_hour, "09:30");
        assert!(bad.configuration_amber());
        assert_eq!(bad.errors[0].line, 3);
        std::fs::remove_file(&good).unwrap();
        let none = load(&file, &good, ctx(&n, &c));
        assert_eq!((none.source, none.config.defaults.daily_hour.as_str()), (Source::Defaults, "08:00"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_switch_is_off_unless_set() {
        assert!(!fleet_enabled(""));
        assert!(!fleet_enabled("[monitor.fleet]\nenabled = false\n"));
        assert!(!fleet_enabled("[monitor.node]\nenabled = true\n"));
        assert!(fleet_enabled("[monitor]\nx = 1\n[monitor.fleet]\nenabled = true # on\n"));
    }

    #[test]
    fn node_health_is_on_unless_set_off_and_apart_from_the_fleet_switch() {
        for off in [
            "[features]\nnode_health = false\n",
            "[features]\nnode_health = \"true\"\n",
            "[features]\nnode_health = true\n[broken",
        ] {
            assert!(!node_health_enabled(off), "{off}");
        }
        for on in ["", "[monitor.fleet]\nenabled = true\n", "node_health = false\n"] {
            assert!(node_health_enabled(on), "{on}");
        }
        assert!(node_health_enabled("[features]\nnode_health = true # on\n"));
        assert!(!fleet_enabled("[features]\nnode_health = true\n"));
    }

    #[test]
    fn forms() {
        assert_eq!(parse_duration("2h"), Some(7200));
        assert_eq!(parse_duration("0h"), None);
        assert_eq!(parse_size("1K"), Some(1024));
        assert_eq!(parse_size("5"), None);
        assert_eq!(parse_duration("05m"), None);
        assert_eq!(parse_size("050G"), None);
        assert_eq!(parse_duration("99999999999999d"), None);
        assert!(valid_hour("00:00") && !valid_hour("24:00") && !valid_hour("7:00"));
    }
}
