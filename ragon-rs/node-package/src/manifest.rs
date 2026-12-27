//! `ragon-sidecars.json`, the archive's manifest:
//! `{"schema": 1, "version": "0.9.11", "target": "windows-x86_64", "sidecars": ["search", ...],
//!   "files": [{"path": "bin/ragon-search-service.exe", "sha256": "<hex>", "size": 123}, ...]}`.
//! Every entry of the zip but the manifest is listed exactly once; a path is relative, uses `/`,
//! and starts with `bin/`, `models/` or `notices/`.

use serde_json::{Value, json};

/// The manifest's name at the archive's root.
pub const MANIFEST: &str = "ragon-sidecars.json";
/// The one schema this code reads.
pub const SCHEMA: u64 = 1;
/// The release host's limit for one asset (2 GiB); `pack` refuses a larger archive.
pub const MAX_ASSET_BYTES: u64 = 2 * 1024 * 1024 * 1024;
/// The descriptors' folder inside `bin/` (the supervisor's `sidecars` beside the program).
pub const DESCRIPTORS: &str = "bin/sidecars/";
/// The node policy beside the descriptors: rel11-w-shared's file, not a sidecar.
pub const POLICY: &str = "policy.json";

/// The release asset's name: `ragon-sidecars-<version>-<target>.zip` (a leading `v` dropped).
pub fn archive_name(version: &str, target: &str) -> String {
    format!("ragon-sidecars-{}-{target}.zip", version.trim_start_matches('v'))
}

/// Where a file goes on the node.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// Into the update's tree, `bin/...`.
    Bin,
    /// Into the model store, the path after `models/`.
    Model,
    /// Into the update's tree, `notices/...`.
    Notice,
}

/// One listed file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub path: String,
    pub sha256: String,
    pub size: u64,
}

impl Entry {
    pub fn kind(&self) -> Kind {
        kind_of(&self.path).expect("checked at parse")
    }
    /// The path below its kind's folder (`models/whisper/x.bin` -> `whisper/x.bin`).
    pub fn rel(&self) -> &str {
        match self.kind() {
            Kind::Model => &self.path["models/".len()..],
            _ => &self.path,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Manifest {
    pub version: String,
    pub target: String,
    /// The sidecar ids, one descriptor each in `bin/sidecars/<id>.json`.
    pub sidecars: Vec<String>,
    pub files: Vec<Entry>,
}

/// A path that stays inside its folder on every platform: relative, `/`-separated, no `..`, `.`,
/// empty part, part ending in `.` or a space, `\`, `:` or control character, and under `bin/`, `models/` or `notices/`.
pub fn kind_of(path: &str) -> Option<Kind> {
    if path.is_empty()
        || path.starts_with('/')
        || path.contains('\\')
        || path.contains(':')
        || path.chars().any(char::is_control)
        || path.split('/').any(|part| part.is_empty() || part == "." || part == "..")
        // Windows drops a trailing dot or space, so `bin/a.` and `bin/a` would be one file.
        || path.split('/').any(|part| part.ends_with(['.', ' ']))
        // Windows refuses these characters in a name, and a device name (`NUL`, `COM1`, with or
        // without an extension) opens the device, not a file: the archive would "install" nothing.
        || path.split('/').any(|part| part.contains(['*', '?', '"', '<', '>', '|']) || windows_device(part))
    {
        return None;
    }
    let (head, rest) = path.split_once('/')?;
    if rest.is_empty() {
        return None;
    }
    match head {
        "bin" => Some(Kind::Bin),
        "models" => Some(Kind::Model),
        "notices" => Some(Kind::Notice),
        _ => None,
    }
}

/// A name Windows treats as a device whatever its extension (`nul.txt`, `COM1`, `conout$`).
pub fn windows_device(part: &str) -> bool {
    let stem = part.split('.').next().unwrap_or("").trim_end().to_ascii_uppercase();
    matches!(stem.as_str(), "NUL" | "CON" | "PRN" | "AUX" | "CONOUT$" | "CONIN$")
        || (stem.len() == 4 && (stem.starts_with("COM") || stem.starts_with("LPT")) && stem.as_bytes()[3].is_ascii_digit())
}

/// A sidecar id as interface I1 allows it: lower-case letters, digits and hyphens.
pub fn id_ok(id: &str) -> bool {
    !id.is_empty() && id.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

fn hex_ok(text: &str) -> bool {
    text.len() == 64 && text.chars().all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c))
}

impl Manifest {
    pub fn parse(text: &str) -> Result<Manifest, String> {
        let v: Value = serde_json::from_str(text).map_err(|e| format!("{MANIFEST} is not JSON: {e}"))?;
        let schema = v.get("schema").and_then(Value::as_u64);
        if schema != Some(SCHEMA) {
            return Err(format!("{MANIFEST} has schema {schema:?}; this program reads schema {SCHEMA}"));
        }
        let text_field = |key: &str| -> Result<String, String> {
            v.get(key)
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .ok_or_else(|| format!("{MANIFEST} has no \"{key}\""))
        };
        let (version, target) = (text_field("version")?, text_field("target")?);
        let sidecars = v
            .get("sidecars")
            .and_then(Value::as_array)
            .ok_or_else(|| format!("{MANIFEST} has no \"sidecars\" list"))?
            .iter()
            .map(|id| match id.as_str() {
                Some(id) if id_ok(id) => Ok(id.to_string()),
                _ => Err(format!("{MANIFEST}: {id} is not a sidecar id")),
            })
            .collect::<Result<Vec<_>, _>>()?;
        let mut files = Vec::new();
        let mut seen = std::collections::BTreeSet::new();
        for f in v.get("files").and_then(Value::as_array).ok_or_else(|| format!("{MANIFEST} has no \"files\" list"))? {
            let path = f.get("path").and_then(Value::as_str).unwrap_or_default().to_string();
            if kind_of(&path).is_none() {
                return Err(format!("{MANIFEST}: {path:?} is not a path under bin/, models/ or notices/"));
            }
            let sha256 = f.get("sha256").and_then(Value::as_str).unwrap_or_default().to_string();
            if !hex_ok(&sha256) {
                return Err(format!("{MANIFEST}: {path} has no SHA-256"));
            }
            let size = f.get("size").and_then(Value::as_u64).ok_or_else(|| format!("{MANIFEST}: {path} has no size"))?;
            // Case-insensitively: on Windows two such names are one file.
            if !seen.insert(path.to_lowercase()) {
                return Err(format!("{MANIFEST} lists {path} twice"));
            }
            files.push(Entry { path, sha256, size });
        }
        Ok(Manifest { version, target, sidecars, files })
    }

    pub fn to_json(&self) -> String {
        let files: Vec<Value> =
            self.files.iter().map(|f| json!({"path": f.path, "sha256": f.sha256, "size": f.size})).collect();
        let v = json!({"schema": SCHEMA, "version": self.version, "target": self.target,
                       "sidecars": self.sidecars, "files": files});
        serde_json::to_string_pretty(&v).expect("a manifest serializes") + "\n"
    }

    pub fn entry(&self, path: &str) -> Option<&Entry> {
        self.files.iter().find(|f| f.path == path)
    }

    /// What a release's sidecar archive carries beyond agreeing with itself: at least one sidecar
    /// (an empty archive would install a node without them and pass every check), and the node
    /// policy the supervisor reads before any descriptor (without it no sidecar starts).
    pub fn complete(&self) -> Result<(), String> {
        if self.sidecars.is_empty() {
            return Err("the archive describes no sidecar (no bin/sidecars/<id>.json); a release's sidecar archive carries its sidecars".into());
        }
        let policy = format!("bin/sidecars/{POLICY}");
        if self.entry(&policy).is_none() {
            return Err(format!("the archive lacks {policy}, the node policy the supervisor reads with the descriptors"));
        }
        Ok(())
    }

    /// The descriptors' paths: `bin/sidecars/<id>.json` but the policy.
    pub fn descriptors(&self) -> impl Iterator<Item = &Entry> {
        self.files.iter().filter(|f| {
            f.path
                .strip_prefix(DESCRIPTORS)
                .is_some_and(|name| !name.contains('/') && name.ends_with(".json") && name != POLICY)
        })
    }
}

/// Whether `tree` still has what [`crate::archive::stage`] put there, by the list that it left; `None` for a
/// tree without one, staged before there was a list. The settings in `bin/sidecars` have to be there, every
/// other file has its size too. The models are in the store, not in the tree.
pub fn whole(tree: &std::path::Path) -> Result<Option<bool>, String> {
    let list = tree.join(MANIFEST);
    let text = match std::fs::read_to_string(&list) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        text => text.map_err(|e| format!("could not read {}: {e}", list.display()))?,
    };
    let manifest = Manifest::parse(&text)?;
    let mut files = manifest.files.iter().filter(|f| f.kind() != Kind::Model);
    Ok(Some(files.all(|f| {
        std::fs::metadata(tree.join(&f.path)).is_ok_and(|m| m.is_file() && (f.path.starts_with(DESCRIPTORS) || m.len() == f.size))
    })))
}

/// The parts of a descriptor (interface I1) the archive checks: its id and program.
#[derive(Debug, PartialEq, Eq)]
pub struct DescriptorRef {
    pub id: String,
    pub program: String,
    pub start_timeout_s: u64,
}

impl DescriptorRef {
    pub fn parse(text: &str, what: &str) -> Result<DescriptorRef, String> {
        let v: Value = serde_json::from_str(text).map_err(|e| format!("{what} is not JSON: {e}"))?;
        let id = v.get("id").and_then(Value::as_str).filter(|id| id_ok(id)).ok_or_else(|| format!("{what} has no valid \"id\""))?;
        let program = match (v.get("program").and_then(Value::as_str), v.get("binary").and_then(Value::as_str)) {
            (Some(p), None) | (None, Some(p)) if !p.is_empty() => p,
            _ => return Err(format!("{what} needs one of \"program\" or \"binary\"")),
        };
        // The supervisor's own default (I1: start_timeout_s 60).
        let start_timeout_s = v.get("start_timeout_s").and_then(Value::as_u64).unwrap_or(60);
        Ok(DescriptorRef { id: id.to_string(), program: program.replace('\\', "/"), start_timeout_s })
    }

    /// The archive path of a relative program (`ragon-voice.exe` -> `bin/ragon-voice.exe`);
    /// `None` for an absolute one (a system program the archive does not carry).
    pub fn program_path(&self) -> Option<String> {
        let p = &self.program;
        let absolute = p.starts_with('/') || p.as_bytes().get(1) == Some(&b':') || p.starts_with('{');
        (!absolute).then(|| format!("bin/{p}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SUM: &str = "0000000000000000000000000000000000000000000000000000000000000000";

    #[test]
    fn paths_stay_inside_their_folders() {
        assert_eq!(kind_of("bin/ragon-voice.exe"), Some(Kind::Bin));
        assert_eq!(kind_of("bin/voice/ggml.dll"), Some(Kind::Bin));
        assert_eq!(kind_of("models/whisper/ggml-small.bin"), Some(Kind::Model));
        assert_eq!(kind_of("notices/whisper.cpp.txt"), Some(Kind::Notice));
        for bad in ["", "/bin/x", "bin/../x", "bin/./x", "bin//x", "bin\\x", "C:/x", "bin/", "etc/x", "bin", "bin/a\nb"] {
            assert_eq!(kind_of(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn names_windows_cannot_create_are_refused() {
        for bad in ["bin/a?b.dll", "models/m*.bin", "bin/a<b", "bin/a>b", "bin/a|b", "notices/a\"b", "bin/NUL", "bin/nul.txt", "models/whisper/Con.bin", "bin/com1", "bin/LPT9.dll", "bin/CONOUT$", "bin/aux .x"] {
            assert_eq!(kind_of(bad), None, "{bad:?}");
        }
        for ok in ["bin/console.dll", "bin/com10.dll", "bin/comm.dll", "models/whisper/ggml-small.bin", "bin/.keep"] {
            assert!(kind_of(ok).is_some(), "{ok:?}");
        }
    }

    #[test]
    fn a_manifest_round_trips_and_refuses_what_it_cannot_place() {
        let m = Manifest {
            version: "0.9.11".into(),
            target: "windows-x86_64".into(),
            sidecars: vec!["voice".into()],
            files: vec![Entry { path: "models/whisper/a.bin".into(), sha256: SUM.into(), size: 3 }],
        };
        let back = Manifest::parse(&m.to_json()).unwrap();
        assert_eq!(back, m);
        assert_eq!(back.files[0].rel(), "whisper/a.bin");
        let wrong_schema = m.to_json().replace("\"schema\": 1", "\"schema\": 2");
        assert!(Manifest::parse(&wrong_schema).unwrap_err().contains("schema"));
        let escape = m.to_json().replace("models/whisper/a.bin", "models/../a.bin");
        assert!(Manifest::parse(&escape).is_err());
        let twice = r#"{"schema":1,"version":"1","target":"t","sidecars":[],"files":[
            {"path":"bin/A.exe","sha256":"SUM","size":1},{"path":"bin/a.exe","sha256":"SUM","size":1}]}"#
            .replace("SUM", SUM);
        assert!(Manifest::parse(&twice).unwrap_err().contains("twice"));
        assert!(Manifest::parse(&m.to_json().replace("\"voice\"", "\"Voice\"")).is_err());
    }

    #[test]
    fn a_descriptor_names_its_program_relative_to_bin() {
        let d = DescriptorRef::parse(r#"{"id":"voice","program":"voice\\ragon-voice.exe","start_timeout_s":90}"#, "voice.json").unwrap();
        assert_eq!(d.program_path().as_deref(), Some("bin/voice/ragon-voice.exe"));
        assert_eq!(d.start_timeout_s, 90);
        let d = DescriptorRef::parse(r#"{"id":"x","binary":"C:/Windows/x.exe"}"#, "x.json").unwrap();
        assert_eq!((d.program_path(), d.start_timeout_s), (None, 60));
        assert!(DescriptorRef::parse(r#"{"id":"x","program":"a","binary":"b"}"#, "x.json").is_err());
        assert!(DescriptorRef::parse(r#"{"id":"X","program":"a"}"#, "x.json").is_err());
    }

    #[test]
    fn the_asset_name_drops_the_tag_prefix() {
        assert_eq!(archive_name("v0.9.11", "windows-x86_64"), "ragon-sidecars-0.9.11-windows-x86_64.zip");
    }

    fn listed(paths: &[&str]) -> Manifest {
        Manifest {
            version: "1".into(),
            target: "t".into(),
            sidecars: vec!["voice".into()],
            files: paths
                .iter()
                .map(|p| Entry { path: (*p).into(), sha256: SUM.into(), size: 1 })
                .collect(),
        }
    }

    fn doc(extra: &str) -> String {
        format!(r#"{{"schema":1,"version":"1","target":"t","sidecars":["voice"],"files":[{extra}]}}"#)
    }

    #[test]
    fn a_path_part_that_windows_would_rewrite_is_refused() {
        for bad in ["bin/a.", "bin/a ", "bin/dir./x", "bin/dir /x", "models/m.bin.", "bin/x. "] {
            assert_eq!(kind_of(bad), None, "{bad:?}");
        }
        for good in ["bin/a.exe", "bin/.hidden", "bin/a b.dll", "bin/a..b", "notices/LICENSE"] {
            assert!(kind_of(good).is_some(), "{good:?}");
        }
    }

    #[test]
    fn rel_drops_only_the_models_folder() {
        let m = listed(&["bin/a.exe", "models/m/x.bin", "notices/n.txt", "models/models/y"]);
        let rel: Vec<_> = m.files.iter().map(|f| (f.kind(), f.rel())).collect();
        assert_eq!(
            rel,
            vec![
                (Kind::Bin, "bin/a.exe"),
                (Kind::Model, "m/x.bin"),
                (Kind::Notice, "notices/n.txt"),
                (Kind::Model, "models/y"),
            ]
        );
    }

    #[test]
    fn parse_refuses_a_malformed_list_entry_by_name() {
        let entry = |path: &str, sha: &str, size: &str| format!(r#"{{"path":"{path}","sha256":"{sha}","size":{size}}}"#);
        assert!(Manifest::parse(&doc(&entry("bin/a", SUM, "1"))).is_ok());
        let bad = [
            (entry("bin/a", &SUM[1..], "1"), "no SHA-256"),
            (entry("bin/a", &SUM.replace('0', "A"), "1"), "no SHA-256"),
            (entry("bin/a", &SUM.replace('0', "g"), "1"), "no SHA-256"),
            (entry("bin/a", SUM, "-1"), "no size"),
            (entry("bin/a", SUM, "1.5"), "no size"),
            (entry("bin/a", SUM, "\"1\""), "no size"),
            (entry("etc/passwd", SUM, "1"), "not a path"),
            (r#"{"sha256":"x","size":1}"#.into(), "not a path"),
            (r#"{"path":7}"#.into(), "not a path"),
        ];
        for (file, want) in bad {
            let err = Manifest::parse(&doc(&file)).unwrap_err();
            assert!(err.contains(want), "{file}: {err}");
        }
        let again = format!("{},{}", entry("bin/a", SUM, "1"), entry("BIN/A", SUM, "1"));
        assert!(Manifest::parse(&doc(&again)).is_err());
    }

    #[test]
    fn parse_refuses_a_malformed_header() {
        for (text, want) in [
            ("not json", "not JSON"),
            ("[]", "schema"),
            (r#"{"version":"1","target":"t","sidecars":[],"files":[]}"#, "schema"),
            (r#"{"schema":1,"target":"t","sidecars":[],"files":[]}"#, "\"version\""),
            (r#"{"schema":1,"version":"","target":"t","sidecars":[],"files":[]}"#, "\"version\""),
            (r#"{"schema":1,"version":"1","target":2,"sidecars":[],"files":[]}"#, "\"target\""),
            (r#"{"schema":1,"version":"1","target":"t","files":[]}"#, "sidecars"),
            (r#"{"schema":1,"version":"1","target":"t","sidecars":["a/b"],"files":[]}"#, "not a sidecar id"),
            (r#"{"schema":1,"version":"1","target":"t","sidecars":[7],"files":[]}"#, "not a sidecar id"),
            (r#"{"schema":1,"version":"1","target":"t","sidecars":[""],"files":[]}"#, "not a sidecar id"),
            (r#"{"schema":1,"version":"1","target":"t","sidecars":[]}"#, "files"),
        ] {
            let err = Manifest::parse(text).unwrap_err();
            assert!(err.contains(want), "{text}: {err}");
        }
    }

    #[test]
    fn a_complete_archive_has_a_sidecar_and_the_node_policy() {
        let full = listed(&["bin/sidecars/voice.json", "bin/sidecars/policy.json"]);
        assert!(full.complete().is_ok());
        assert!(listed(&["bin/sidecars/voice.json"]).complete().unwrap_err().contains("policy.json"));
        // The policy must sit in the descriptors' folder, not anywhere in bin/.
        assert!(listed(&["bin/policy.json"]).complete().is_err());
        let mut none = listed(&["bin/sidecars/policy.json"]);
        none.sidecars.clear();
        assert!(none.complete().unwrap_err().contains("no sidecar"));
    }

    #[test]
    fn descriptors_are_the_json_files_directly_in_the_sidecars_folder_but_the_policy() {
        let m = listed(&[
            "bin/sidecars/voice.json",
            "bin/sidecars/policy.json",
            "bin/sidecars/sub/deep.json",
            "bin/sidecars/readme.txt",
            "bin/other/x.json",
            "bin/sidecars.json",
            "bin/sidecars/image-search.json",
        ]);
        let names: Vec<_> = m.descriptors().map(|e| e.path.as_str()).collect();
        assert_eq!(names, vec!["bin/sidecars/voice.json", "bin/sidecars/image-search.json"]);
        assert!(m.entry("bin/sidecars/voice.json").is_some());
        assert!(m.entry("bin/Sidecars/voice.json").is_none());
    }

    #[test]
    fn id_ok_is_lower_case_letters_digits_and_hyphens() {
        for good in ["voice", "image-search", "a1", "7", "-"] {
            assert!(id_ok(good), "{good}");
        }
        for bad in ["", "Voice", "a_b", "a.b", "a b", "a/b", "é", "a\n"] {
            assert!(!id_ok(bad), "{bad:?}");
        }
    }

    #[test]
    fn a_descriptor_needs_exactly_one_program_and_resolves_absolute_ones_to_none() {
        let parse = |text: &str| DescriptorRef::parse(text, "d.json");
        for bad in [
            "not json",
            "{}",
            r#"{"id":"a"}"#,
            r#"{"id":"a","program":""}"#,
            r#"{"id":"a","program":7}"#,
            r#"{"id":"a","program":"x","binary":"y"}"#,
            r#"{"id":"A","program":"x"}"#,
            r#"{"program":"x"}"#,
        ] {
            assert!(parse(bad).is_err(), "{bad}");
        }
        for (program, want) in [
            ("ragon.exe", Some("bin/ragon.exe")),
            ("sub\\x.exe", Some("bin/sub/x.exe")),
            ("/usr/bin/x", None),
            ("C:\\x.exe", None),
            ("c:/x.exe", None),
            ("\\\\host\\share\\x", None),
            ("{ragon_home}/x", None),
        ] {
            let d = parse(&json!({"id": "a", "program": program}).to_string()).unwrap();
            assert_eq!(d.program_path().as_deref(), want, "{program}");
        }
        // A wrongly typed timeout falls back to the supervisor's default.
        assert_eq!(parse(r#"{"id":"a","program":"x","start_timeout_s":"90"}"#).unwrap().start_timeout_s, 60);
    }
}
