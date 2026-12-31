//! Checking and staging the sidecar archive. Nothing on the node changes here: `stage` writes only
//! into the update's staging tree and the model store's `.incoming` folder, and removes both again
//! when anything does not match.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use crate::manifest::{DescriptorRef, Kind, MANIFEST, Manifest};
use crate::models::INCOMING;

/// The largest manifest this reads (it lists files, not their bytes).
const MANIFEST_CAP: u64 = 16 << 20;
/// The largest descriptor this reads.
const DESCRIPTOR_CAP: u64 = 1 << 20;

/// `SHA256SUMS` lines (`<hex>  <name>`, or `<hex> *<name>`): name -> checksum.
pub fn parse_sums(text: &str) -> BTreeMap<String, String> {
    text.lines()
        .filter_map(|line| {
            let (sum, name) = line.trim_end().split_once(char::is_whitespace)?;
            let name = name.trim_start().trim_start_matches('*');
            (!name.is_empty()).then(|| (name.to_string(), sum.to_ascii_lowercase()))
        })
        .collect()
}

/// The archive's checksum against the release's `SHA256SUMS` (whose signature the caller has
/// checked: the launcher's `release_signature`, install.ps1's `ssh-keygen -Y verify`).
pub fn check_sums(archive: &Path, sums: &str, asset: &str) -> Result<(), String> {
    let expected = parse_sums(sums).remove(asset).ok_or_else(|| format!("SHA256SUMS has no checksum for {asset}; nothing was installed"))?;
    let actual = crate::sha256_file(archive).map_err(|e| format!("could not read {}: {e}", archive.display()))?;
    if actual != expected {
        return Err(format!("{asset} does not match its checksum in SHA256SUMS; nothing was installed"));
    }
    Ok(())
}

/// An archive whose listing matches its manifest.
pub struct Opened {
    pub zip: zip::ZipArchive<File>,
    pub manifest: Manifest,
    /// Each sidecar's descriptor, as the archive carries it.
    pub descriptors: Vec<DescriptorRef>,
}

fn read_capped(entry: impl Read, cap: u64, what: &str) -> Result<String, String> {
    let mut text = String::new();
    entry.take(cap + 1).read_to_string(&mut text).map_err(|e| format!("could not read {what}: {e}"))?;
    if text.len() as u64 > cap {
        return Err(format!("{what} is larger than {cap} bytes"));
    }
    Ok(text)
}

/// Opens the archive and checks its listing against the manifest: every entry listed once with its
/// size, every listed file present, a descriptor for each sidecar named, and each descriptor's
/// program in the archive. The contents are hashed as they are staged ([`stage`]) or by
/// [`verify_contents`].
pub fn open(path: &Path) -> Result<Opened, String> {
    let what = path.display();
    let file = File::open(path).map_err(|e| format!("could not open {what}: {e}"))?;
    let mut zip = zip::ZipArchive::new(file).map_err(|e| format!("{what} is not a readable zip: {e}"))?;
    let manifest = {
        let entry = zip.by_name(MANIFEST).map_err(|_| format!("{what} has no {MANIFEST}"))?;
        Manifest::parse(&read_capped(entry, MANIFEST_CAP, MANIFEST)?)?
    };
    let mut seen = BTreeSet::new();
    for i in 0..zip.len() {
        let entry = zip.by_index_raw(i).map_err(|e| format!("{what}: entry {i}: {e}"))?;
        let name = entry.name().to_string();
        if !seen.insert(name.to_lowercase()) {
            return Err(format!("{what} holds {name} twice"));
        }
        if entry.is_dir() || name == MANIFEST {
            continue;
        }
        match manifest.entry(&name) {
            None => return Err(format!("{what} holds {name}, which {MANIFEST} does not list")),
            Some(listed) if listed.size != entry.size() => {
                return Err(format!("{name} is {} bytes in the archive; {MANIFEST} says {}", entry.size(), listed.size));
            }
            Some(_) => {}
        }
    }
    if let Some(missing) = manifest.files.iter().find(|f| !seen.contains(&f.path.to_lowercase())) {
        return Err(format!("{what} lacks {}, which {MANIFEST} lists", missing.path));
    }
    let mut descriptors = Vec::new();
    for entry in manifest.descriptors() {
        let text = read_capped(zip.by_name(&entry.path).map_err(|e| format!("{}: {e}", entry.path))?, DESCRIPTOR_CAP, &entry.path)?;
        let d = DescriptorRef::parse(&text, &entry.path)?;
        let stem = entry.path.rsplit('/').next().unwrap_or_default().trim_end_matches(".json");
        if d.id != stem {
            return Err(format!("{} names the sidecar {:?}; its file name says {stem:?}", entry.path, d.id));
        }
        if let Some(program) = d.program_path() {
            if manifest.entry(&program).is_none() {
                return Err(format!("{} runs {}, which the archive does not carry", entry.path, d.program));
            }
        }
        descriptors.push(d);
    }
    let described: BTreeSet<&str> = descriptors.iter().map(|d| d.id.as_str()).collect();
    let named: BTreeSet<&str> = manifest.sidecars.iter().map(String::as_str).collect();
    if described != named {
        return Err(format!("{MANIFEST} names the sidecars {named:?}; the archive describes {described:?}"));
    }
    manifest.complete()?;
    Ok(Opened { zip, manifest, descriptors })
}

/// Hashes every file in the archive against the manifest, writing nothing.
pub fn verify_contents(path: &Path) -> Result<Manifest, String> {
    let mut opened = open(path)?;
    for f in &opened.manifest.files {
        let entry = opened.zip.by_name(&f.path).map_err(|e| format!("{}: {e}", f.path))?;
        let (sum, size) = crate::sha256_reader(entry).map_err(|e| format!("could not read {}: {e}", f.path))?;
        if sum != f.sha256 || size != f.size {
            return Err(format!("{} does not match its checksum in {MANIFEST}", f.path));
        }
    }
    Ok(opened.manifest)
}

/// What [`stage`] did.
#[derive(Debug, PartialEq, Eq)]
pub struct Staged {
    pub manifest: Manifest,
    /// Model paths (below the store) waiting in `.incoming` for [`crate::models::apply`].
    pub incoming: Vec<String>,
    /// Model paths already in the store with the same bytes: left as they are.
    pub unchanged: Vec<String>,
}

fn join(root: &Path, rel: &str) -> PathBuf {
    rel.split('/').fold(root.to_path_buf(), |p, part| p.join(part))
}

/// What a call of [`stage`] made, and takes away again when it fails.
#[derive(Default)]
struct Made {
    files: Vec<PathBuf>,
    /// Each after the folder it lies in.
    folders: Vec<PathBuf>,
}

impl Made {
    /// Opens `dest` as a new file, with the folders above it that are not there.
    fn file(&mut self, dest: &Path) -> Result<File, String> {
        if let Some(parent) = dest.parent() {
            let absent: Vec<_> = parent.ancestors().take_while(|dir| !dir.as_os_str().is_empty() && !dir.exists()).collect();
            self.folders.extend(absent.into_iter().rev().map(Path::to_path_buf));
            std::fs::create_dir_all(parent).map_err(|e| format!("could not create {}: {e}", parent.display()))?;
        }
        let out = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(dest)
            .map_err(|e| format!("could not write {}: {e}", dest.display()))?;
        self.files.push(dest.to_path_buf());
        Ok(out)
    }

    /// A folder that holds something else by now stays.
    fn remove(&self) {
        self.files.iter().rev().for_each(|path| drop(std::fs::remove_file(path)));
        self.folders.iter().rev().for_each(|path| drop(std::fs::remove_dir(path)));
    }
}

/// Writes `entry` to the new file `out`, at `dest`, and checks its bytes against the manifest.
fn extract(entry: impl Read, out: File, dest: &Path, want: &crate::manifest::Entry) -> Result<(), String> {
    struct Tee<R, W>(R, W);
    impl<R: Read, W: Write> Read for Tee<R, W> {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            let n = self.0.read(buf)?;
            self.1.write_all(&buf[..n])?;
            Ok(n)
        }
    }
    let mut tee = Tee(entry, std::io::BufWriter::with_capacity(1 << 20, out));
    let (sum, size) = crate::sha256_reader(&mut tee).map_err(|e| format!("could not unpack {}: {e}", want.path))?;
    tee.1.into_inner().map_err(|e| format!("could not write {}: {e}", dest.display()))?.sync_all().ok();
    if sum != want.sha256 || size != want.size {
        return Err(format!("{} does not match its checksum in {MANIFEST}; nothing was installed", want.path));
    }
    Ok(())
}

/// Unpacks a checked archive: `bin/` and `notices/` into `tree` (the update's staging tree, which
/// may already hold the release's own binaries: the archive must not replace any of them), models
/// into `<models>/.incoming` unless the store already holds the same bytes. The archive's list goes into
/// `tree` last, for [`crate::manifest::whole`]. On any mismatch the
/// files and folders this call made are removed again and nothing else has changed.
pub fn stage(archive: &Path, tree: &Path, models: &Path) -> Result<Staged, String> {
    stage_with_manifest_sync(archive, tree, models, File::sync_all)
}

fn stage_with_manifest_sync(
    archive: &Path,
    tree: &Path,
    models: &Path,
    sync_manifest: impl FnOnce(&File) -> std::io::Result<()>,
) -> Result<Staged, String> {
    let mut opened = open(archive)?;
    let incoming_root = models.join(INCOMING);
    let mut made = Made::default();
    let result = (|| -> Result<Staged, String> {
        if incoming_root.exists() {
            std::fs::remove_dir_all(&incoming_root).map_err(|e| format!("could not clear {}: {e}", incoming_root.display()))?;
        }
        let (mut incoming, mut unchanged) = (Vec::new(), Vec::new());
        for f in opened.manifest.files.clone() {
            let dest = match f.kind() {
                Kind::Bin | Kind::Notice => {
                    let dest = join(tree, &f.path);
                    if dest.exists() {
                        return Err(format!("the archive's {} would replace a file of the release itself; nothing was installed", f.path));
                    }
                    dest
                }
                Kind::Model => {
                    let live = join(models, f.rel());
                    let same = std::fs::metadata(&live).is_ok_and(|m| m.is_file() && m.len() == f.size)
                        && crate::sha256_file(&live).is_ok_and(|sum| sum == f.sha256);
                    if same {
                        unchanged.push(f.rel().to_string());
                        continue;
                    }
                    incoming.push(f.rel().to_string());
                    join(&incoming_root, f.rel())
                }
            };
            let entry = opened.zip.by_name(&f.path).map_err(|e| format!("{}: {e}", f.path))?;
            extract(entry, made.file(&dest)?, &dest, &f)?;
        }
        let list = tree.join(MANIFEST);
        // A new file only: what lies at the name, a link too, is not written into.
        let mut file = made.file(&list)?;
        file.write_all(opened.manifest.to_json().as_bytes())
            .and_then(|()| sync_manifest(&file))
            .map_err(|e| format!("could not write {}: {e}", list.display()))?;
        Ok(Staged { manifest: opened.manifest.clone(), incoming, unchanged })
    })();
    if result.is_err() {
        let _ = std::fs::remove_dir_all(&incoming_root);
        made.remove();
    }
    result
}

#[cfg(test)]
pub(crate) mod testing {
    use std::io::Write;
    use std::path::Path;

    use zip::write::SimpleFileOptions;

    use crate::manifest::{Entry, MANIFEST, Manifest};

    /// A zip with these entries, the manifest written from `manifest` (or derived when `None`).
    pub fn write_zip(path: &Path, files: &[(&str, &[u8])], manifest: Option<String>) {
        let mut zip = zip::ZipWriter::new(std::fs::File::create(path).unwrap());
        let derived = Manifest {
            version: "0.9.11".into(),
            target: "windows-x86_64".into(),
            sidecars: files
                .iter()
                .filter_map(|(p, _)| p.strip_prefix("bin/sidecars/").and_then(|n| n.strip_suffix(".json")))
                .filter(|n| *n != "policy")
                .map(str::to_string)
                .collect(),
            files: files
                .iter()
                .map(|(p, b)| Entry { path: p.to_string(), sha256: crate::hex_sha256(b), size: b.len() as u64 })
                .collect(),
        };
        let opts = SimpleFileOptions::default();
        zip.start_file(MANIFEST, opts).unwrap();
        zip.write_all(manifest.unwrap_or_else(|| derived.to_json()).as_bytes()).unwrap();
        for (p, b) in files {
            zip.start_file(*p, opts).unwrap();
            zip.write_all(b).unwrap();
        }
        zip.finish().unwrap();
    }

    pub const VOICE_JSON: &[u8] = br#"{"schema":1,"id":"voice","label":"Voice","program":"voice/ragon-voice.exe","start_timeout_s":30}"#;

    /// The archive of one sidecar: its descriptor, program, a DLL, a model, a notice.
    pub fn voice_files() -> Vec<(&'static str, &'static [u8])> {
        vec![
            ("bin/sidecars/voice.json", VOICE_JSON),
            ("bin/sidecars/policy.json", b"{}"),
            ("bin/voice/ragon-voice.exe", b"MZ voice"),
            ("bin/voice/ggml.dll", b"MZ ggml"),
            ("models/whisper/ggml-small.bin", b"model v2"),
            ("notices/whisper.cpp.txt", b"MIT"),
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::testing::*;
    use super::*;

    fn tmp() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ragon-node-package-{}-{}", std::process::id(), rand_suffix()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn rand_suffix() -> u128 {
        crate::unique_suffix()
    }

    #[test]
    fn read_capped_accepts_exactly_the_cap_and_refuses_one_byte_more_or_bad_utf8() {
        assert_eq!(read_capped(&b"abcd"[..], 4, "x").unwrap(), "abcd");
        assert!(read_capped(&b"abcde"[..], 4, "x").unwrap_err().contains("larger than 4"));
        assert!(read_capped(&[0xff, 0xfe][..], 4, "x").unwrap_err().contains("could not read x"));
    }

    #[test]
    fn parse_sums_skips_lines_without_a_name_and_keeps_names_with_spaces() {
        let sums = parse_sums("ABCD  one.zip

lonely
ef01 *two.zip
1234   spaced name.zip  
5678  
");
        assert_eq!(sums.get("one.zip").map(String::as_str), Some("abcd"));
        assert_eq!(sums.get("two.zip").map(String::as_str), Some("ef01"));
        assert_eq!(sums.get("spaced name.zip").map(String::as_str), Some("1234"));
        assert_eq!(sums.len(), 3, "{sums:?}");
    }

    #[test]
    fn the_signed_sums_must_name_the_archive_with_its_checksum() {
        let dir = tmp();
        let zip = dir.join("a.zip");
        write_zip(&zip, &voice_files(), None);
        let sum = crate::sha256_file(&zip).unwrap();
        let name = "ragon-sidecars-0.9.11-windows-x86_64.zip";
        check_sums(&zip, &format!("{sum}  {name}\nffff  other.zip\n"), name).unwrap();
        check_sums(&zip, &format!("{} *{name}\n", sum.to_uppercase()), name).unwrap();
        assert!(check_sums(&zip, "ffff  other.zip\n", name).unwrap_err().contains("no checksum"));
        let wrong = format!("{}  {name}\n", "0".repeat(64));
        assert!(check_sums(&zip, &wrong, name).unwrap_err().contains("does not match"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_good_archive_stages_binaries_into_the_tree_and_models_into_incoming() {
        let dir = tmp();
        let (zip, tree, models) = (dir.join("a.zip"), dir.join("staging"), dir.join("models"));
        write_zip(&zip, &voice_files(), None);
        std::fs::create_dir_all(tree.join("bin")).unwrap();
        std::fs::write(tree.join("bin/ragon.exe"), b"release").unwrap();
        let staged = stage(&zip, &tree, &models).unwrap();
        assert_eq!(staged.manifest.sidecars, vec!["voice".to_string()]);
        assert_eq!(std::fs::read(tree.join("bin/voice/ragon-voice.exe")).unwrap(), b"MZ voice");
        assert_eq!(std::fs::read(tree.join("bin/sidecars/voice.json")).unwrap(), VOICE_JSON);
        assert!(tree.join("notices/whisper.cpp.txt").is_file());
        assert_eq!(staged.incoming, vec!["whisper/ggml-small.bin".to_string()]);
        assert_eq!(std::fs::read(models.join(".incoming/whisper/ggml-small.bin")).unwrap(), b"model v2");
        assert!(!models.join("whisper").exists(), "the live store is untouched by staging");
        assert_eq!(verify_contents(&zip).unwrap().files.len(), 6);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_model_already_in_the_store_is_not_unpacked_again() {
        let dir = tmp();
        let (zip, models) = (dir.join("a.zip"), dir.join("models"));
        write_zip(&zip, &voice_files(), None);
        std::fs::create_dir_all(models.join("whisper")).unwrap();
        std::fs::write(models.join("whisper/ggml-small.bin"), b"model v2").unwrap();
        let staged = stage(&zip, &dir.join("staging"), &models).unwrap();
        assert_eq!((staged.incoming.len(), staged.unchanged), (0, vec!["whisper/ggml-small.bin".to_string()]));
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Tracker #3731: the tree keeps the archive's list, so that a sidecar that is gone later is missed. A staging
    /// that fails leaves none, and one that is there already is not another archive's to replace.
    #[test]
    fn the_tree_keeps_the_archives_own_list() {
        let dir = tmp();
        let (zip, tree, models) = (dir.join("a.zip"), dir.join("staging"), dir.join("models"));
        write_zip(&zip, &voice_files(), None);
        let staged = stage(&zip, &tree, &models).unwrap();
        let list = tree.join(MANIFEST);
        let kept = std::fs::read_to_string(&list).expect("the list is in the tree");
        assert_eq!(Manifest::parse(&kept).unwrap(), staged.manifest);

        let mut files = voice_files();
        files[4].1 = b"model v3";
        write_zip(&zip, &files, Some(staged.manifest.to_json()));
        let other = dir.join("other");
        stage(&zip, &other, &models).unwrap_err();
        assert!(!other.join(MANIFEST).exists());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_changed_byte_is_refused_and_what_was_written_is_removed() {
        let dir = tmp();
        let (zip, tree, models) = (dir.join("a.zip"), dir.join("staging"), dir.join("models"));
        let good = Manifest::parse(&{
            write_zip(&zip, &voice_files(), None);
            open(&zip).unwrap().manifest.to_json()
        })
        .unwrap();
        // Same sizes, one byte of the model changed: the listing passes, the contents do not.
        let mut files = voice_files();
        files[4].1 = b"model v3";
        write_zip(&zip, &files, Some(good.to_json()));
        assert!(open(&zip).is_ok());
        let err = stage(&zip, &tree, &models).unwrap_err();
        assert!(err.contains("models/whisper/ggml-small.bin does not match"), "{err}");
        assert!(!tree.join("bin/voice/ragon-voice.exe").exists());
        assert!(!models.join(INCOMING).exists());
        assert!(verify_contents(&zip).is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn the_listing_must_match_the_manifest_both_ways() {
        let dir = tmp();
        let zip = dir.join("a.zip");
        write_zip(&zip, &voice_files(), None);
        let manifest = open(&zip).unwrap().manifest;
        // An extra entry the manifest does not list.
        let mut extra = voice_files();
        extra.push(("bin/extra.dll", b"x"));
        write_zip(&zip, &extra, Some(manifest.to_json()));
        assert!(open(&zip).err().unwrap().contains("does not list"));
        // A listed model left out (a download cut short, a model withheld).
        let lacking: Vec<_> = voice_files().into_iter().filter(|(p, _)| !p.starts_with("models/")).collect();
        write_zip(&zip, &lacking, Some(manifest.to_json()));
        assert!(open(&zip).err().unwrap().contains("lacks models/whisper/ggml-small.bin"));
        // A size that differs from the manifest.
        let mut longer = voice_files();
        longer[3].1 = b"MZ ggml!";
        write_zip(&zip, &longer, Some(manifest.to_json()));
        assert!(open(&zip).err().unwrap().contains("bytes in the archive"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_file_that_is_not_a_zip_or_has_no_manifest_is_refused() {
        let dir = tmp();
        let zip = dir.join("a.zip");
        assert!(open(&dir.join("missing.zip")).err().unwrap().contains("could not open"));
        std::fs::write(&zip, b"this is not a zip").unwrap();
        assert!(open(&zip).err().unwrap().contains("not a readable zip"));
        // A valid zip without the manifest entry.
        use zip::write::SimpleFileOptions;
        let mut writer = zip::ZipWriter::new(std::fs::File::create(&zip).unwrap());
        writer.start_file("bin/x.dll", SimpleFileOptions::default()).unwrap();
        writer.write_all(b"x").unwrap();
        writer.finish().unwrap();
        assert!(open(&zip).err().unwrap().contains(&format!("has no {MANIFEST}")));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn an_oversized_descriptor_is_refused_before_it_is_parsed() {
        let dir = tmp();
        let zip = dir.join("a.zip");
        let mut files = voice_files();
        // Use valid JSON so a missing size check cannot be masked by a parse error.
        let mut padded = VOICE_JSON.to_vec();
        padded.resize(DESCRIPTOR_CAP as usize + 1, b' ');
        files[0].1 = &padded;
        write_zip(&zip, &files, None);
        assert!(open(&zip).err().unwrap().contains("is larger than"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_sidecar_the_manifest_names_but_the_archive_does_not_describe_is_refused() {
        let dir = tmp();
        let zip = dir.join("a.zip");
        let manifest = {
            write_zip(&zip, &voice_files(), None);
            let mut m = open(&zip).unwrap().manifest;
            m.sidecars.push("ghost".into());
            m.to_json()
        };
        write_zip(&zip, &voice_files(), Some(manifest));
        assert!(open(&zip).err().unwrap().contains("describes"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn an_entry_that_differs_only_in_case_counts_as_a_duplicate() {
        let dir = tmp();
        let zip = dir.join("a.zip");
        write_zip(&zip, &voice_files(), None);
        let manifest = open(&zip).unwrap().manifest.to_json();
        // The manifest lists the program once; the zip carries a second copy that Windows would merge.
        let mut files = voice_files();
        files.push(("BIN/VOICE/RAGON-VOICE.EXE", b"MZ other"));
        write_zip(&zip, &files, Some(manifest));
        assert!(open(&zip).err().unwrap().contains("twice"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn each_descriptor_needs_its_program_and_its_own_name() {
        let dir = tmp();
        let zip = dir.join("a.zip");
        let no_program: Vec<_> = voice_files().into_iter().filter(|(p, _)| *p != "bin/voice/ragon-voice.exe").collect();
        write_zip(&zip, &no_program, None);
        assert!(open(&zip).err().unwrap().contains("does not carry"));
        let mut misnamed = voice_files();
        misnamed[0].0 = "bin/sidecars/speech.json";
        write_zip(&zip, &misnamed, None);
        assert!(open(&zip).err().unwrap().contains("file name says"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn an_archive_without_sidecars_or_without_the_policy_is_refused_and_stages_nothing() {
        // Review rv4: both agree with their own manifest and would pass every other check.
        let dir = tmp();
        let (zip, tree) = (dir.join("a.zip"), dir.join("staging"));
        write_zip(&zip, &[], None);
        assert!(open(&zip).err().unwrap().contains("describes no sidecar"));
        assert!(verify_contents(&zip).unwrap_err().contains("describes no sidecar"));
        let only_models: Vec<_> = voice_files().into_iter().filter(|(p, _)| !p.starts_with("bin/")).collect();
        write_zip(&zip, &only_models, None);
        assert!(stage(&zip, &tree, &dir.join("models")).unwrap_err().contains("describes no sidecar"));
        assert!(!tree.exists() && !dir.join("models").exists(), "nothing was written");
        let no_policy: Vec<_> = voice_files().into_iter().filter(|(p, _)| *p != "bin/sidecars/policy.json").collect();
        write_zip(&zip, &no_policy, None);
        assert!(open(&zip).err().unwrap().contains("lacks bin/sidecars/policy.json"));
        assert!(stage(&zip, &tree, &dir.join("models")).unwrap_err().contains("lacks bin/sidecars/policy.json"));
        assert!(!tree.exists() && !dir.join("models").exists(), "nothing was written");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn an_archive_may_not_replace_the_releases_own_binaries() {
        let dir = tmp();
        let (zip, tree) = (dir.join("a.zip"), dir.join("staging"));
        let mut files = voice_files();
        files.push(("bin/ragon.exe", b"not ours"));
        write_zip(&zip, &files, None);
        std::fs::create_dir_all(tree.join("bin")).unwrap();
        std::fs::write(tree.join("bin/ragon.exe"), b"release").unwrap();
        let err = stage(&zip, &tree, &dir.join("models")).unwrap_err();
        assert!(err.contains("would replace a file of the release"), "{err}");
        assert_eq!(std::fs::read(tree.join("bin/ragon.exe")).unwrap(), b"release");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn join_splits_a_manifest_path_into_native_components() {
        let root = Path::new("root");
        assert_eq!(join(root, "bin/voice/a.dll"), root.join("bin").join("voice").join("a.dll"));
        assert_eq!(join(root, "bin"), root.join("bin"));
    }

    /// Every entry below `dir`, folders too.
    fn entries(dir: &Path) -> Vec<PathBuf> {
        let mut found = Vec::new();
        for entry in std::fs::read_dir(dir).unwrap() {
            let entry = entry.unwrap();
            if entry.file_type().unwrap().is_dir() {
                found.extend(entries(&entry.path()));
            }
            found.push(entry.path());
        }
        found.sort();
        found
    }

    #[test]
    fn stage_syncs_manifest_before_returning() {
        let dir = tmp();
        let (zip, tree, models) = (dir.join("a.zip"), dir.join("staging"), dir.join("models"));
        write_zip(&zip, &voice_files(), None);
        std::fs::create_dir_all(&tree).unwrap();
        let existing = tree.join("already-installed");
        std::fs::write(&existing, b"keep").unwrap();

        let outcome = stage_with_manifest_sync(&zip, &tree, &models, |_| {
            let text = std::fs::read_to_string(tree.join(MANIFEST)).unwrap();
            assert_eq!(Manifest::parse(&text).unwrap(), open(&zip).unwrap().manifest);
            assert!(tree.join("bin/sidecars/voice.json").is_file());
            Err(std::io::Error::other("fixture manifest sync failure"))
        });
        let remaining = entries(&tree);
        let incoming_remains = models.join(INCOMING).exists();
        std::fs::remove_dir_all(dir).unwrap();

        let error = outcome.expect_err("the manifest sync failure must reach the caller");
        assert!(error.contains(MANIFEST) && error.contains("fixture manifest sync failure"), "{error}");
        assert_eq!(remaining, [existing]);
        assert!(!incoming_remains);
    }

    #[test]
    fn a_bad_last_member_leaves_the_tree_as_it_was_with_its_own_folders() {
        let dir = tmp();
        let (zip, tree, models) = (dir.join("a.zip"), dir.join("staging"), dir.join("models"));
        write_zip(&zip, &voice_files(), None);
        let wrong = open(&zip).unwrap().manifest.to_json().replace(&crate::hex_sha256(b"MIT"), &"0".repeat(64));
        write_zip(&zip, &voice_files(), Some(wrong));
        std::fs::create_dir_all(tree.join("bin/sidecars")).unwrap();
        std::fs::write(tree.join("bin/ragon.exe"), b"release").unwrap();
        let before = entries(&tree);
        assert!(stage(&zip, &tree, &models).unwrap_err().contains("does not match its checksum"));
        assert_eq!(entries(&tree), before);
        assert!(!models.exists(), "made by this call, so gone with it");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn what_lies_at_a_name_of_the_archive_is_neither_written_through_nor_removed() {
        for name in [MANIFEST, "bin/voice/ggml.dll"] {
            let dir = tmp();
            let (zip, tree, models) = (dir.join("a.zip"), dir.join("staging"), dir.join("models"));
            write_zip(&zip, &voice_files(), None);
            std::fs::create_dir_all(tree.join("bin/voice")).unwrap();
            std::os::unix::fs::symlink(dir.join("elsewhere"), tree.join(name)).unwrap();
            let before = entries(&tree);
            assert!(stage(&zip, &tree, &models).is_err(), "{name}");
            assert!(!dir.join("elsewhere").exists(), "{name}: written through the link");
            assert_eq!(entries(&tree), before, "{name}");
            std::fs::remove_dir_all(dir).unwrap();
        }
    }
}

#[cfg(test)]
mod gap_tests {
    use super::*;

    #[test]
    fn sums_lines_accept_both_marks_and_skip_lines_without_a_name() {
        let text = "ABC123  a.zip\r\ndef456 *b.zip\n\nlonelyword\n789abc   \n  0f  c d.zip\nFEDC \t*d.zip  \n";
        let sums = parse_sums(text);
        assert_eq!(sums.get("a.zip").map(String::as_str), Some("abc123"), "checksums are lower-cased, CRLF trimmed");
        assert_eq!(sums.get("b.zip").map(String::as_str), Some("def456"), "the binary-mode star is dropped");
        assert!(!sums.contains_key("lonelyword") && !sums.contains_key(""), "{sums:?}");
        assert_eq!(sums.get("d.zip").map(String::as_str), Some("fedc"));
        assert_eq!(sums.len(), 4, "{sums:?}");
    }

    #[test]
    fn an_empty_sums_text_names_nothing_and_check_sums_refuses_it() {
        assert!(parse_sums("").is_empty());
        let dir = std::env::temp_dir().join(format!("ragon-np-gap-{}-{}", std::process::id(), crate::unique_suffix()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("a.zip");
        std::fs::write(&file, b"x").unwrap();
        let err = check_sums(&file, "", "a.zip").unwrap_err();
        assert!(err.contains("no checksum for a.zip"), "{err}");
        let err = check_sums(&dir.join("missing.zip"), &format!("{}  missing.zip\n", "0".repeat(64)), "missing.zip").unwrap_err();
        assert!(err.contains("could not read"), "{err}");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn read_capped_accepts_exactly_the_cap_and_refuses_one_byte_more() {
        assert_eq!(read_capped(&b"abcd"[..], 4, "x").unwrap(), "abcd");
        let err = read_capped(&b"abcde"[..], 4, "x").unwrap_err();
        assert_eq!(err, "x is larger than 4 bytes");
    }

    #[test]
    fn read_capped_refuses_text_that_is_not_utf8() {
        let err = read_capped(&[0xff, 0xfe, 0x00][..], 16, "ragon-sidecars.json").unwrap_err();
        assert!(err.starts_with("could not read ragon-sidecars.json"), "{err}");
    }

    #[test]
    fn open_refuses_a_file_that_is_missing_or_not_a_zip() {
        let dir = std::env::temp_dir().join(format!("ragon-np-gap-{}-{}", std::process::id(), crate::unique_suffix()));
        std::fs::create_dir_all(&dir).unwrap();
        let err = open(&dir.join("none.zip")).err().unwrap();
        assert!(err.contains("could not open"), "{err}");
        let junk = dir.join("junk.zip");
        std::fs::write(&junk, b"this is not a zip archive").unwrap();
        let err = open(&junk).err().unwrap();
        assert!(err.contains("not a readable zip"), "{err}");
        assert!(verify_contents(&junk).is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn open_refuses_an_archive_without_a_manifest() {
        use std::io::Write;
        let dir = std::env::temp_dir().join(format!("ragon-np-gap-{}-{}", std::process::id(), crate::unique_suffix()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("a.zip");
        let mut zip = zip::ZipWriter::new(File::create(&path).unwrap());
        zip.start_file("bin/x.exe", zip::write::SimpleFileOptions::default()).unwrap();
        zip.write_all(b"MZ").unwrap();
        zip.finish().unwrap();
        let err = open(&path).err().unwrap();
        assert!(err.contains(&format!("has no {MANIFEST}")), "{err}");
        let err = verify_contents(&path).err().unwrap();
        assert!(err.contains(&format!("has no {MANIFEST}")), "{err}");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn verify_contents_names_the_file_whose_bytes_changed_and_accepts_a_good_archive() {
        use super::testing::*;
        let dir = std::env::temp_dir().join(format!("ragon-np-gap-{}-{}", std::process::id(), crate::unique_suffix()));
        std::fs::create_dir_all(&dir).unwrap();
        let zip = dir.join("a.zip");
        write_zip(&zip, &voice_files(), None);
        let manifest = verify_contents(&zip).unwrap();
        assert_eq!(manifest.sidecars, vec!["voice".to_string()]);
        let mut files = voice_files();
        files[3].1 = b"MZ ggmX"; // same length as the listed DLL
        write_zip(&zip, &files, Some(manifest.to_json()));
        let err = verify_contents(&zip).unwrap_err();
        assert!(err.contains("bin/voice/ggml.dll does not match"), "{err}");
        std::fs::remove_dir_all(dir).unwrap();
    }
}
