//! Packing the archive (the release build): the staged sidecar programs and descriptors (`bin/`),
//! the models (`models/`) and the notices (`notices/`), each hashed into the manifest. Programs and
//! descriptors are deflated, models stored as they are; every entry carries the same fixed time, so
//! the same inputs give the same archive. The result is checked with [`crate::archive::open`] and
//! [`crate::archive::verify_contents`] before it is reported, and refused above the release
//! host's per-asset limit.

use std::io::Write;
use std::path::{Path, PathBuf};

use zip::CompressionMethod;
use zip::write::SimpleFileOptions;

use crate::manifest::{DescriptorRef, Entry, Kind, MANIFEST, MAX_ASSET_BYTES, Manifest};

/// What goes in.
pub struct Inputs<'a> {
    pub version: &'a str,
    pub target: &'a str,
    /// Becomes `bin/`: programs, their DLLs and `sidecars/<id>.json`.
    pub bin: &'a Path,
    /// Becomes `models/`.
    pub models: Option<&'a Path>,
    /// Becomes `notices/`.
    pub notices: Option<&'a Path>,
    /// The size limit (`MAX_ASSET_BYTES` unless a test sets a smaller one).
    pub max_bytes: u64,
}

impl<'a> Inputs<'a> {
    pub fn new(version: &'a str, target: &'a str, bin: &'a Path) -> Inputs<'a> {
        Inputs { version, target, bin, models: None, notices: None, max_bytes: MAX_ASSET_BYTES }
    }
}

/// Every regular file under `root`, as `/`-separated relative paths, sorted. A link is refused:
/// the archive carries bytes, never a pointer to somewhere else.
pub(crate) fn walk(root: &Path) -> Result<Vec<(String, PathBuf)>, String> {
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let entries = std::fs::read_dir(&dir).map_err(|e| format!("could not list {}: {e}", dir.display()))?;
        for entry in entries {
            let entry = entry.map_err(|e| format!("could not list {}: {e}", dir.display()))?;
            let (path, kind) = (entry.path(), entry.file_type().map_err(|e| e.to_string())?);
            if kind.is_symlink() {
                return Err(format!("{} is a link; pack the file itself", path.display()));
            } else if kind.is_dir() {
                stack.push(path);
            } else {
                let rel = path.strip_prefix(root).expect("below the root");
                let rel: Vec<String> = rel.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect();
                out.push((rel.join("/"), path));
            }
        }
    }
    out.sort();
    Ok(out)
}

/// Packs the archive into `out` and returns its manifest.
pub fn pack(inputs: &Inputs, out: &Path) -> Result<Manifest, String> {
    let mut sources: Vec<(String, PathBuf)> = Vec::new();
    for (prefix, dir) in [("bin", Some(inputs.bin)), ("models", inputs.models), ("notices", inputs.notices)] {
        let Some(dir) = dir else { continue };
        for (rel, path) in walk(dir)? {
            sources.push((format!("{prefix}/{rel}"), path));
        }
    }
    let mut files = Vec::new();
    let mut sidecars = Vec::new();
    for (path, source) in &sources {
        if crate::manifest::kind_of(path).is_none() {
            return Err(format!("{path} cannot be placed on a node (a name with a character or device name Windows refuses)"));
        }
        let (sha256, size) = crate::sha256_reader(std::fs::File::open(source).map_err(|e| format!("{}: {e}", source.display()))?)
            .map_err(|e| format!("could not read {}: {e}", source.display()))?;
        files.push(Entry { path: path.clone(), sha256, size });
    }
    let manifest = {
        let mut m = Manifest { version: inputs.version.trim_start_matches('v').into(), target: inputs.target.into(), sidecars: Vec::new(), files };
        for d in m.descriptors() {
            let source = &sources.iter().find(|(p, _)| *p == d.path).expect("listed").1;
            let text = std::fs::read_to_string(source).map_err(|e| format!("{}: {e}", source.display()))?;
            sidecars.push(DescriptorRef::parse(&text, &d.path)?.id);
        }
        m.sidecars = sidecars;
        m
    };
    // A release payload: at least one sidecar, and the node policy (checked again by `open`).
    manifest.complete()?;
    let write = || -> Result<(), String> {
        let file = std::fs::File::create(out).map_err(|e| format!("could not create {}: {e}", out.display()))?;
        let mut zip = zip::ZipWriter::new(std::io::BufWriter::with_capacity(1 << 20, file));
        let at = SimpleFileOptions::default().last_modified_time(zip::DateTime::default());
        zip.start_file(MANIFEST, at.compression_method(CompressionMethod::Deflated)).map_err(|e| e.to_string())?;
        zip.write_all(manifest.to_json().as_bytes()).map_err(|e| e.to_string())?;
        for (entry, (_, source)) in manifest.files.iter().zip(&sources) {
            let opts = match entry.kind() {
                Kind::Model => at.compression_method(CompressionMethod::Stored).unix_permissions(0o644),
                Kind::Bin => at.compression_method(CompressionMethod::Deflated).unix_permissions(0o755),
                Kind::Notice => at.compression_method(CompressionMethod::Deflated).unix_permissions(0o644),
            }
            .large_file(entry.size >= u64::from(u32::MAX));
            zip.start_file(entry.path.as_str(), opts).map_err(|e| e.to_string())?;
            let mut input = std::fs::File::open(source).map_err(|e| format!("{}: {e}", source.display()))?;
            std::io::copy(&mut input, &mut zip).map_err(|e| format!("could not pack {}: {e}", entry.path))?;
        }
        zip.finish().map_err(|e| e.to_string())?.flush().map_err(|e| e.to_string())
    };
    let checked = write().and_then(|()| {
        let size = std::fs::metadata(out).map_err(|e| e.to_string())?.len();
        if size > inputs.max_bytes {
            return Err(format!(
                "the archive is {size} bytes, over the release host's limit of {} for one asset",
                inputs.max_bytes
            ));
        }
        crate::archive::verify_contents(out).map(|_| ())
    });
    if let Err(e) = checked {
        let _ = std::fs::remove_file(out);
        return Err(e);
    }
    Ok(manifest)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp() -> PathBuf {
        let nanos = crate::unique_suffix();
        let dir = std::env::temp_dir().join(format!("ragon-pack-{}-{nanos}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn inputs(dir: &Path) {
        for (rel, bytes) in [
            ("bin/sidecars/voice.json", crate::archive::testing::VOICE_JSON),
            ("bin/sidecars/policy.json", b"{}" as &[u8]),
            ("bin/voice/ragon-voice.exe", b"MZ voice"),
            ("models/whisper/ggml-small.bin", b"model"),
            ("notices/whisper.cpp.txt", b"MIT"),
        ] {
            let path = dir.join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, bytes).unwrap();
        }
    }

    #[test]
    fn a_packed_archive_opens_stages_and_is_the_same_bytes_twice() {
        let dir = tmp();
        inputs(&dir);
        let (bin, models, notices) = (dir.join("bin"), dir.join("models"), dir.join("notices"));
        let mut i = Inputs::new("v0.9.11", "windows-x86_64", &bin);
        i.models = Some(&models);
        i.notices = Some(&notices);
        let manifest = pack(&i, &dir.join("a.zip")).unwrap();
        assert_eq!(manifest.version, "0.9.11");
        assert_eq!(manifest.sidecars, vec!["voice".to_string()]);
        assert_eq!(manifest.files.len(), 5);
        pack(&i, &dir.join("b.zip")).unwrap();
        assert_eq!(std::fs::read(dir.join("a.zip")).unwrap(), std::fs::read(dir.join("b.zip")).unwrap());
        let staged = crate::archive::stage(&dir.join("a.zip"), &dir.join("tree"), &dir.join("store")).unwrap();
        assert_eq!(staged.incoming, vec!["whisper/ggml-small.bin".to_string()]);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn an_empty_or_policy_less_payload_is_not_packed() {
        // Review rv4: the packer took whatever folder it was given.
        let dir = tmp();
        let bin = dir.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let out = dir.join("a.zip");
        let err = pack(&Inputs::new("0.9.11", "windows-x86_64", &bin), &out).unwrap_err();
        assert!(err.contains("describes no sidecar"), "{err}");
        assert!(!out.exists());
        inputs(&dir);
        std::fs::remove_file(bin.join("sidecars/policy.json")).unwrap();
        let err = pack(&Inputs::new("0.9.11", "windows-x86_64", &bin), &out).unwrap_err();
        assert!(err.contains("lacks bin/sidecars/policy.json"), "{err}");
        assert!(!out.exists());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn an_archive_over_the_limit_or_with_a_missing_program_is_not_left_behind() {
        let dir = tmp();
        inputs(&dir);
        let bin = dir.join("bin");
        let mut i = Inputs::new("0.9.11", "windows-x86_64", &bin);
        i.max_bytes = 100;
        assert!(pack(&i, &dir.join("a.zip")).unwrap_err().contains("over the release host's limit"));
        assert!(!dir.join("a.zip").exists());
        std::fs::remove_file(dir.join("bin/voice/ragon-voice.exe")).unwrap();
        let i = Inputs::new("0.9.11", "windows-x86_64", &bin);
        assert!(pack(&i, &dir.join("a.zip")).unwrap_err().contains("does not carry"));
        assert!(!dir.join("a.zip").exists());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_linked_file_is_refused_and_no_archive_is_left() {
        let dir = tmp();
        inputs(&dir);
        std::os::unix::fs::symlink(dir.join("notices/whisper.cpp.txt"), dir.join("notices/link.txt")).unwrap();
        let (bin, models, notices) = (dir.join("bin"), dir.join("models"), dir.join("notices"));
        let mut i = Inputs::new("0.9.11", "windows-x86_64", &bin);
        i.models = Some(&models);
        i.notices = Some(&notices);
        let err = pack(&i, &dir.join("a.zip")).unwrap_err();
        assert!(err.contains("is a link"), "{err}");
        assert!(!dir.join("a.zip").exists());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn walk_lists_nested_files_sorted_with_slash_separated_paths() {
        let dir = tmp();
        for rel in ["b/z.txt", "a/deep/y.txt", "a/x.txt", "top.txt"] {
            let path = dir.join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, b"x").unwrap();
        }
        let listed: Vec<String> = walk(&dir).unwrap().into_iter().map(|(rel, _)| rel).collect();
        assert_eq!(listed, ["a/deep/y.txt", "a/x.txt", "b/z.txt", "top.txt"]);
        assert!(walk(&dir.join("missing")).unwrap_err().contains("could not list"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_file_name_windows_refuses_is_not_packed() {
        let dir = tmp();
        inputs(&dir);
        std::fs::write(dir.join("notices/nul.txt"), b"x").unwrap();
        let (bin, models, notices) = (dir.join("bin"), dir.join("models"), dir.join("notices"));
        let mut i = Inputs::new("0.9.11", "windows-x86_64", &bin);
        i.models = Some(&models);
        i.notices = Some(&notices);
        let err = pack(&i, &dir.join("a.zip")).unwrap_err();
        assert!(err.contains("cannot be placed on a node"), "{err}");
        assert!(!dir.join("a.zip").exists());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
