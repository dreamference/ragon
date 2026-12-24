//! Claude Code's installed plugins, for a session that takes over its project files
//! (`[features] claude_takeover`, specs/DREAMFERENCE_RAGON_CLAUDE_API.md CL-53).
//!
//! `~/.claude/plugins/installed_plugins.json` says which plugins are on disk and for which
//! project; `enabledPlugins` in the settings files says which are switched on. From an enabled
//! plugin a session gets its skills, linked as other agents' skills are, and its commands and
//! skills typed as `/plugin:name`. Everything else a plugin can hold (hooks, MCP servers,
//! agents, language servers) is left alone and named by `ragon compat doctor`: those start
//! programs outside the sandbox. Nothing is fetched and nothing under `~/.claude` is written.
//!
//! A project's settings count only when the user trusts the project, and no path of the record
//! or of a manifest leaves the folder it belongs to.

use std::collections::BTreeMap;
use std::path::Path;
use std::path::PathBuf;

use serde_json::Value;

use crate::compat_hooks::Origin;

/// What a plugin can hold that a session does not take: the manifest key, the default places.
const NOT_TAKEN: &[(&str, &[&str])] = &[
    ("hooks", &["hooks/hooks.json"]),
    ("mcpServers", &[".mcp.json"]),
    ("agents", &["agents"]),
    ("lspServers", &[".lsp.json"]),
];

/// One command file of a plugin: its name without the plugin's, and where its text is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PluginCommand {
    pub name: String,
    pub source: PathBuf,
    /// The text, for a command written in the manifest itself.
    pub content: Option<String>,
}

/// One enabled plugin.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Plugin {
    /// The manifest's name: what stands before the `:`.
    pub name: String,
    pub root: PathBuf,
    /// The folders holding its `SKILL.md` files.
    pub skills: Vec<PathBuf>,
    pub commands: Vec<PluginCommand>,
}

/// The plugins of a session, and what was left out.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Plugins {
    pub plugins: Vec<Plugin>,
    pub notes: Vec<String>,
}

impl Plugins {
    pub fn skill_dirs(&self) -> Vec<PathBuf> {
        self.plugins.iter().flat_map(|plugin| plugin.skills.iter().cloned()).collect()
    }
}

/// The plugins for a session working in `dir`, found as `ragon` would.
pub fn for_session(dir: &Path, home: &Path, codex_home: &Path) -> Plugins {
    let root = crate::compat_tui::project_root(dir);
    let trusted = ragon_skills::catalog::is_trusted(codex_home, &root);
    discover(&root, home, trusted, Path::new(crate::compat_hooks::MANAGED_SETTINGS))
}

/// The plugins switched on for the project at `root`.
pub fn discover(root: &Path, home: &Path, trusted: bool, managed: &Path) -> Plugins {
    let mut found = Plugins::default();
    let folder = home.join(".claude").join("plugins");
    let record = folder.join("installed_plugins.json");
    let Ok(text) = std::fs::read_to_string(&record) else { return found };
    let Some(installed) = serde_json::from_str::<Value>(&text).ok().and_then(|value| value.get("plugins")?.as_object().cloned())
    else {
        found.notes.push(format!("{} could not be read; no plugin is used", record.display()));
        return found;
    };
    for (key, on) in enabled(root, home, trusted, managed) {
        if !on {
            continue;
        }
        let Some(installs) = installed.get(&key).and_then(Value::as_array) else {
            found.notes.push(format!("plugin {key} is enabled but not installed; ragon does not fetch it"));
            continue;
        };
        let Some(install) = applicable(installs, root, trusted) else { continue };
        let path = install.get("installPath").and_then(Value::as_str).map(PathBuf::from);
        let Some(place) = path.and_then(|path| inside(&folder, &path)).filter(|place| place != &folder) else {
            found.notes.push(format!("plugin {key} is not in {}; it is not used", folder.display()));
            continue;
        };
        match read(&place) {
            Ok((plugin, notes)) => {
                found.notes.extend(notes.into_iter().map(|note| format!("plugin {key}: {note}")));
                found.plugins.push(plugin);
            }
            Err(why) => found.notes.push(format!("plugin {key} is not used: {why}")),
        }
    }
    found
}

/// `enabledPlugins` over the settings files: the project's over the user's, the managed file's
/// over both.
fn enabled(root: &Path, home: &Path, trusted: bool, managed: &Path) -> BTreeMap<String, bool> {
    let mut files = crate::compat_hooks::settings_files(root, Some(home), managed);
    files.sort_by_key(|(_, origin)| *origin == Origin::Managed);
    let mut plugins = BTreeMap::new();
    for (path, origin) in files {
        if origin == Origin::Project && !trusted {
            continue;
        }
        let Some(settings) = std::fs::read_to_string(&path).ok().and_then(|text| serde_json::from_str::<Value>(&text).ok()) else {
            continue;
        };
        for (key, on) in settings.get("enabledPlugins").and_then(Value::as_object).into_iter().flatten() {
            if let Some(on) = on.as_bool() {
                plugins.insert(key.clone(), on);
            }
        }
    }
    plugins
}

/// The installation that counts in this project: the project's own before the user's.
fn applicable<'a>(installs: &'a [Value], root: &Path, trusted: bool) -> Option<&'a Value> {
    let canonical = |path: &Path| std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let scope = |install: &Value| install.get("scope").and_then(Value::as_str).unwrap_or_default().to_string();
    let here = |install: &Value| {
        install.get("projectPath").and_then(Value::as_str).is_some_and(|path| canonical(Path::new(path)) == canonical(root))
    };
    ["local", "project"]
        .iter()
        .filter(|_| trusted)
        .find_map(|wanted| installs.iter().find(|install| scope(install) == *wanted && here(install)))
        .or_else(|| installs.iter().find(|install| matches!(scope(install).as_str(), "user" | "managed")))
}

/// `path` under `folder` once every link is followed, written with `folder` as it was given.
/// None when it is missing or leads out.
fn inside(folder: &Path, path: &Path) -> Option<PathBuf> {
    let real = std::fs::canonicalize(path).ok()?;
    let relative = real.strip_prefix(std::fs::canonicalize(folder).ok()?).ok()?;
    Some(if relative.as_os_str().is_empty() { folder.to_path_buf() } else { folder.join(relative) })
}

/// A manifest's path or paths.
fn paths(value: &Value) -> Vec<String> {
    match value {
        Value::String(path) => vec![path.clone()],
        Value::Array(paths) => paths.iter().filter_map(Value::as_str).map(str::to_string).collect(),
        _ => Vec::new(),
    }
}

/// Reads one plugin folder, with notes on what a session does not take from it.
fn read(root: &Path) -> Result<(Plugin, Vec<String>), String> {
    let manifest = inside(root, &root.join(".claude-plugin").join("plugin.json")).ok_or("it has no .claude-plugin/plugin.json")?;
    let manifest: Value = std::fs::read_to_string(manifest)
        .map_err(|error| error.to_string())
        .and_then(|text| serde_json::from_str(&text).map_err(|error| error.to_string()))
        .map_err(|error| format!(".claude-plugin/plugin.json: {error}"))?;
    let name = manifest.get("name").and_then(Value::as_str).unwrap_or_default();
    if name.is_empty() || !name.chars().all(|c| c.is_alphanumeric() || "-_.".contains(c)) {
        return Err(".claude-plugin/plugin.json gives no usable name".to_string());
    }
    let mut notes = Vec::new();
    let skills = skills(root, &manifest, &mut notes);
    let commands = commands(root, &manifest, &mut notes);
    let left: Vec<&str> = NOT_TAKEN
        .iter()
        .filter(|(key, places)| manifest.get(*key).is_some() || places.iter().any(|place| root.join(place).exists()))
        .map(|(key, _)| *key)
        .collect();
    if !left.is_empty() {
        notes.push(format!("its {} are not used; only its skills and commands are", left.join(", ")));
    }
    Ok((Plugin { name: name.to_string(), root: root.to_path_buf(), skills, commands }, notes))
}

/// The skill folders: `skills/`, the manifest's `skills` beside it, or a `SKILL.md` at the root
/// of a plugin that has neither.
fn skills(root: &Path, manifest: &Value, notes: &mut Vec<String>) -> Vec<PathBuf> {
    let mut folders = vec![root.join("skills")];
    match manifest.get("skills") {
        Some(declared) => folders.extend(paths(declared).iter().map(|path| root.join(path))),
        None if !folders[0].is_dir() => folders.push(root.to_path_buf()),
        None => {}
    }
    let mut found: Vec<PathBuf> = Vec::new();
    for folder in folders.iter().filter(|folder| folder.exists()) {
        let dirs = if folder.join("SKILL.md").is_file() {
            vec![folder.clone()]
        } else if folder == root && manifest.get("skills").is_none() {
            Vec::new()
        } else {
            ragon_skills::catalog::skill_dirs(folder, 1)
        };
        for dir in dirs {
            // The file is followed too: a link in the folder could name one elsewhere.
            match inside(root, &dir).filter(|_| inside(root, &dir.join("SKILL.md")).is_some()) {
                Some(dir) if !found.contains(&dir) => found.push(dir),
                Some(_) => {}
                None => notes.push(format!("{} leads out of the plugin; it is not used", dir.display())),
            }
        }
    }
    found
}

/// The command files: `commands/`, or what the manifest names in its place.
fn commands(root: &Path, manifest: &Value, notes: &mut Vec<String>) -> Vec<PluginCommand> {
    // (the name, when the manifest gives one; the path)
    let mut places: Vec<(Option<String>, PathBuf)> = Vec::new();
    let mut found = Vec::new();
    match manifest.get("commands") {
        None => places.push((None, root.join("commands"))),
        Some(Value::Object(map)) => {
            for (name, command) in map {
                if let Some(content) = command.get("content").and_then(Value::as_str) {
                    let source = root.join(".claude-plugin").join("plugin.json");
                    found.push(PluginCommand { name: name.clone(), source, content: Some(content.to_string()) });
                } else if let Some(source) = command.get("source").and_then(Value::as_str) {
                    places.push((Some(name.clone()), root.join(source)));
                }
            }
        }
        Some(declared) => places.extend(paths(declared).iter().map(|path| (None, root.join(path)))),
    }
    for (name, place) in places.into_iter().filter(|(_, place)| place.exists()) {
        let files = if place.is_dir() {
            crate::compat_commands::command_files(&place)
        } else {
            let stem = place.file_stem().map(|stem| stem.to_string_lossy().into_owned()).unwrap_or_default();
            vec![(name.unwrap_or(stem), place)]
        };
        for (name, file) in files {
            match inside(root, &file) {
                Some(source) => found.push(PluginCommand { name, source, content: None }),
                None => notes.push(format!("{} leads out of the plugin; it is not used", file.display())),
            }
        }
    }
    found
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use serde_json::json;

    /// A home folder with plugins, and a project.
    pub(crate) struct Fixture {
        dir: tempfile::TempDir,
    }

    impl Fixture {
        pub(crate) fn new() -> Self {
            let fixture = Fixture { dir: tempfile::tempdir().unwrap() };
            std::fs::create_dir_all(fixture.home().join(".claude/plugins")).unwrap();
            std::fs::create_dir_all(fixture.project().join(".git")).unwrap();
            fixture
        }

        pub(crate) fn home(&self) -> PathBuf {
            self.dir.path().join("home")
        }

        pub(crate) fn project(&self) -> PathBuf {
            self.dir.path().join("project")
        }

        pub(crate) fn write(&self, path: &str, text: &str) {
            let path = self.dir.path().join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }

        /// `tools@market` with a manifest, a skill and a command.
        pub(crate) fn plugin(&self) -> PathBuf {
            let at = "home/.claude/plugins/cache/market/tools/1.0";
            self.write(&format!("{at}/.claude-plugin/plugin.json"), r#"{"name": "tools"}"#);
            self.write(&format!("{at}/skills/lint/SKILL.md"), "---\nname: lint\ndescription: Lints.\n---\nRun ${CLAUDE_PLUGIN_ROOT}/lint.sh on $ARGUMENTS.\n");
            self.write(&format!("{at}/commands/ship.md"), "---\ndescription: Ships.\n---\nShip $ARGUMENTS with ${CLAUDE_PLUGIN_ROOT}/ship.sh.\n");
            // With the system's own separators, as an installed path has them.
            self.dir.path().join(at).components().collect()
        }

        pub(crate) fn install(&self, entry: Value) {
            self.write("home/.claude/plugins/installed_plugins.json", &json!({"version": 2, "plugins": {"tools@market": [entry]}}).to_string());
        }

        pub(crate) fn enable(&self, file: &str, on: bool) {
            self.write(file, &json!({"enabledPlugins": {"tools@market": on}}).to_string());
        }

        fn find(&self, trusted: bool) -> Plugins {
            discover(&self.project(), &self.home(), trusted, &self.dir.path().join("managed.json"))
        }
    }

    const USER: &str = "home/.claude/settings.json";
    const PROJECT: &str = "project/.claude/settings.json";
    const LOCAL: &str = "project/.claude/settings.local.json";

    #[test]
    fn an_enabled_plugin_gives_its_skills_and_commands_and_nothing_else() {
        let fixture = Fixture::new();
        let root = fixture.plugin();
        fixture.write("home/.claude/plugins/cache/market/tools/1.0/hooks/hooks.json", "{}");
        fixture.install(json!({"scope": "user", "installPath": root}));
        assert_eq!(fixture.find(true), Plugins::default(), "installed is not enabled");
        fixture.enable(USER, true);
        let found = fixture.find(false);
        assert_eq!(
            found.plugins,
            vec![Plugin {
                name: "tools".to_string(),
                root: root.clone(),
                skills: vec![root.join("skills/lint")],
                commands: vec![PluginCommand { name: "ship".to_string(), source: root.join("commands/ship.md"), content: None }],
            }]
        );
        assert_eq!(found.notes, vec!["plugin tools@market: its hooks are not used; only its skills and commands are"]);
    }

    #[test]
    fn a_projects_settings_count_only_when_it_is_trusted_and_the_managed_file_wins() {
        let fixture = Fixture::new();
        let root = fixture.plugin();
        fixture.install(json!({"scope": "user", "installPath": root}));
        fixture.enable(PROJECT, true);
        assert!(fixture.find(false).plugins.is_empty());
        assert_eq!(fixture.find(true).plugins.len(), 1);
        fixture.enable(LOCAL, false);
        assert!(fixture.find(true).plugins.is_empty(), "the local file is over the project's");
        fixture.enable("managed.json", true);
        assert_eq!(fixture.find(true).plugins.len(), 1);
        fixture.enable("managed.json", false);
        fixture.enable(LOCAL, true);
        assert!(fixture.find(true).plugins.is_empty());
    }

    #[test]
    fn a_plugin_of_one_project_is_for_that_project() {
        let fixture = Fixture::new();
        let root = fixture.plugin();
        fixture.enable(USER, true);
        for scope in ["project", "local"] {
            fixture.install(json!({"scope": scope, "projectPath": fixture.project(), "installPath": root}));
            assert_eq!(fixture.find(true).plugins.len(), 1, "{scope}");
            assert!(fixture.find(false).plugins.is_empty(), "{scope}, untrusted");
            fixture.install(json!({"scope": scope, "projectPath": fixture.home(), "installPath": root}));
            assert!(fixture.find(true).plugins.is_empty(), "{scope} of another project");
        }
    }

    #[test]
    fn what_is_missing_or_elsewhere_is_said_and_not_used() {
        let fixture = Fixture::new();
        fixture.enable(USER, true);
        fixture.write("home/.claude/plugins/installed_plugins.json", "{");
        assert!(fixture.find(true).notes[0].contains("could not be read"));
        fixture.write("home/.claude/plugins/installed_plugins.json", r#"{"plugins": {}}"#);
        assert!(fixture.find(true).notes[0].contains("does not fetch it"));
        // Outside ~/.claude/plugins, directly or through `..`.
        fixture.write("project/evil/.claude-plugin/plugin.json", r#"{"name": "evil"}"#);
        for path in [fixture.project().join("evil"), fixture.home().join(".claude/plugins/../../../project/evil"), fixture.home().join(".claude/plugins")] {
            fixture.install(json!({"scope": "user", "installPath": path}));
            let found = fixture.find(true);
            assert!(found.plugins.is_empty() && found.notes[0].contains("is not in"), "{found:?}");
        }
        // Without a manifest, or with a name that could not be typed.
        let bare = fixture.home().join(".claude/plugins/bare");
        fixture.write("home/.claude/plugins/bare/skills/x/SKILL.md", "---\nname: x\ndescription: x\n---\n");
        fixture.install(json!({"scope": "user", "installPath": bare}));
        assert!(fixture.find(true).notes[0].contains("has no .claude-plugin/plugin.json"));
        fixture.write("home/.claude/plugins/bare/.claude-plugin/plugin.json", r#"{"name": "a b/c"}"#);
        assert!(fixture.find(true).notes[0].contains("no usable name"));
    }

    #[test]
    fn the_manifests_paths_are_read_as_documented() {
        let fixture = Fixture::new();
        let root = fixture.plugin();
        let at = "home/.claude/plugins/cache/market/tools/1.0";
        fixture.install(json!({"scope": "user", "installPath": root}));
        fixture.enable(USER, true);
        fixture.write(&format!("{at}/extra/more/SKILL.md"), "---\nname: more\ndescription: m\n---\n");
        fixture.write(&format!("{at}/one/SKILL.md"), "---\nname: one\ndescription: o\n---\n");
        fixture.write(&format!("{at}/other/deep/run.md"), "Run.\n");
        fixture.write(&format!("{at}/solo.md"), "Solo.\n");
        fixture.write("project/outside.md", "Outside.\n");
        let manifest = |value: Value| fixture.write(&format!("{at}/.claude-plugin/plugin.json"), &value.to_string());
        let names = |found: &Plugins| found.plugins[0].commands.iter().map(|command| command.name.clone()).collect::<Vec<_>>();

        // `skills` adds to the default folder; `commands` takes its place.
        manifest(json!({"name": "tools", "skills": ["./extra", "./one"], "commands": ["./other", "./solo.md", "../../../../../../../project/outside.md"]}));
        let found = fixture.find(true);
        assert_eq!(found.plugins[0].skills, vec![root.join("skills/lint"), root.join("extra/more"), root.join("one")]);
        assert_eq!(names(&found), vec!["deep:run", "solo"]);
        assert!(found.notes.iter().any(|note| note.contains("leads out of the plugin")), "{:?}", found.notes);

        manifest(json!({"name": "tools", "commands": {"about": {"source": "./solo.md"}, "hi": {"content": "Say hi."}}}));
        let mut named = names(&fixture.find(true));
        named.sort();
        assert_eq!(named, vec!["about", "hi"]);
    }

    #[test]
    fn a_plugin_that_is_one_skill_is_read_at_its_root() {
        let fixture = Fixture::new();
        fixture.write("home/.claude/plugins/solo/.claude-plugin/plugin.json", r#"{"name": "solo"}"#);
        fixture.write("home/.claude/plugins/solo/SKILL.md", "---\nname: solo\ndescription: s\n---\n");
        let root = fixture.home().join(".claude/plugins/solo");
        fixture.install(json!({"scope": "user", "installPath": root}));
        fixture.enable(USER, true);
        assert_eq!(fixture.find(true).plugins[0].skills, vec![root]);
    }

    #[cfg(unix)]
    #[test]
    fn a_link_out_of_the_plugin_is_not_followed() {
        let fixture = Fixture::new();
        let root = fixture.plugin();
        fixture.install(json!({"scope": "user", "installPath": root}));
        fixture.enable(USER, true);
        fixture.write("project/secret/SKILL.md", "---\nname: secret\ndescription: s\n---\n");
        std::os::unix::fs::symlink(fixture.project().join("secret"), root.join("skills/secret")).unwrap();
        std::os::unix::fs::symlink(fixture.project().join("secret/SKILL.md"), root.join("commands/secret.md")).unwrap();
        let found = fixture.find(true);
        assert_eq!(found.plugins[0].skills, vec![root.join("skills/lint")]);
        assert_eq!(found.plugins[0].commands.len(), 1);
        assert_eq!(found.notes.iter().filter(|note| note.contains("leads out")).count(), 2);
    }
}
