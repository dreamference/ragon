//! The sidecar archive's commands, for `ragon-node-package` and for the launcher's `ragon sidecars`
//! (install.ps1 stages an offline install through the latter).
//!   pack --version V --target T --bin DIR [--models DIR] [--notices DIR] --out ZIP
//!   verify --archive ZIP [--sums SHA256SUMS --asset NAME]
//!   stage --archive ZIP --tree DIR --models DIR [--sums SHA256SUMS --asset NAME]
//!   apply-models|commit-models|rollback-models --models DIR
//!   health --state-dir DIR --ragon EXE (--ids a,b | --bin DIR) [--limit-s N] [--since-s N]
//!     (--bin: the sidecars DIR\sidecars describes, and the wait their starts allow)
//! `--sums` names a SHA256SUMS whose signature the caller has already checked.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::{archive, health, models, pack};

fn options(args: &[String]) -> Result<BTreeMap<String, String>, String> {
    let mut out = BTreeMap::new();
    let mut it = args.iter();
    while let Some(flag) = it.next() {
        let key = flag.strip_prefix("--").ok_or_else(|| format!("unexpected argument {flag}"))?;
        let value = it.next().ok_or_else(|| format!("{flag} needs a value"))?;
        out.insert(key.to_string(), value.clone());
    }
    Ok(out)
}

fn run(args: &[String]) -> Result<(), String> {
    let (verb, rest) = args.split_first().ok_or_else(|| format!("usage: {USAGE}"))?;
    let o = options(rest)?;
    let need = |k: &str| o.get(k).map(String::as_str).ok_or_else(|| format!("{verb} needs --{k}"));
    let path = |k: &str| need(k).map(PathBuf::from);
    let check_sums = |zip: &Path| -> Result<(), String> {
        match (o.get("sums"), o.get("asset")) {
            (Some(sums), Some(asset)) => {
                let text = std::fs::read_to_string(sums).map_err(|e| format!("could not read {sums}: {e}"))?;
                archive::check_sums(zip, &text, asset)
            }
            (None, None) => Ok(()),
            _ => Err("--sums and --asset go together".into()),
        }
    };
    match verb.as_str() {
        "pack" => {
            let (bin, models, notices) = (path("bin")?, o.get("models").map(PathBuf::from), o.get("notices").map(PathBuf::from));
            let mut inputs = pack::Inputs::new(need("version")?, need("target")?, &bin);
            inputs.models = models.as_deref();
            inputs.notices = notices.as_deref();
            let out = path("out")?;
            let m = pack::pack(&inputs, &out)?;
            println!("{}: {} files, sidecars {}", out.display(), m.files.len(), m.sidecars.join(", "));
        }
        "verify" => {
            let zip = path("archive")?;
            check_sums(&zip)?;
            let m = archive::verify_contents(&zip)?;
            println!("{}: {} {} ok, {} files, sidecars {}", zip.display(), m.version, m.target, m.files.len(), m.sidecars.join(", "));
        }
        "stage" => {
            let zip = path("archive")?;
            check_sums(&zip)?;
            let s = archive::stage(&zip, &path("tree")?, &path("models")?)?;
            println!("staged {} {}: {} model(s) to apply, {} unchanged", s.manifest.version, s.manifest.sidecars.join(", "), s.incoming.len(), s.unchanged.len());
        }
        "apply-models" => {
            let store = path("models")?;
            models::apply(&store, &models::staged(&store)?)?;
        }
        "commit-models" => models::commit(&path("models")?)?,
        "rollback-models" => println!("{} model(s) put back", models::rollback(&path("models")?)?),
        "health" => {
            let (ids, allowed) = match o.get("bin") {
                Some(bin) => described(Path::new(bin))?,
                None => (need("ids")?.split(',').filter(|s| !s.is_empty()).map(str::to_string).collect(), 90),
            };
            let limit = o.get("limit-s").and_then(|s| s.parse().ok()).unwrap_or(allowed);
            let probe = health::NodeProbe::new(&path("state-dir")?, &path("ragon")?);
            // Only a state file written from now on counts (the service was just started).
            let since = std::time::SystemTime::now() - std::time::Duration::from_secs(o.get("since-s").and_then(|s| s.parse().ok()).unwrap_or(0));
            health::wait_healthy(&probe, &ids, since, std::time::Duration::from_secs(limit))?;
            println!("every sidecar is healthy: {}", ids.join(", "));
        }
        other => return Err(format!("unknown command {other}")),
    }
    Ok(())
}

/// The sidecars `bin\sidecars\<id>.json` describes (the node policy aside) and the seconds their
/// starts allow. No folder: none. A folder that cannot be read is an error, never "none".
fn described(bin: &Path) -> Result<(Vec<String>, u64), String> {
    let dir = bin.join("sidecars");
    let entries = match std::fs::read_dir(&dir) {
        Ok(entries) => Some(entries),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(format!("could not read the sidecar descriptors in {}: {e}", dir.display())),
    };
    let mut found = Vec::new();
    for entry in entries.into_iter().flatten() {
        let entry = entry.map_err(|e| format!("could not read the sidecar descriptors in {}: {e}", dir.display()))?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if !name.ends_with(".json") || name == crate::manifest::POLICY {
            continue;
        }
        let text = std::fs::read_to_string(entry.path()).map_err(|e| format!("could not read {}: {e}", entry.path().display()))?;
        found.push(crate::manifest::DescriptorRef::parse(&text, &name)?);
    }
    found.sort_by(|a, b| a.id.cmp(&b.id));
    let limit = health::limit_for(&found).as_secs();
    Ok((found.into_iter().map(|d| d.id).collect(), limit))
}

const USAGE: &str = "<pack|verify|stage|apply-models|commit-models|rollback-models|health> --flag value ...";

/// Runs one command; `program` names the caller in error lines. Returns the process exit code.
pub fn main(program: &str, args: &[String]) -> i32 {
    if matches!(args.first().map(String::as_str), Some("-h" | "--help")) {
        println!("usage: {program} {USAGE}");
        return 0;
    }
    match run(args) {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("{program}: {e}");
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;


    const VOICE_JSON: &[u8] = br#"{"schema":1,"id":"voice","label":"Voice","program":"voice/ragon-voice.exe","start_timeout_s":30}"#;

    /// An archive not made by the packer: these entries and a manifest that agrees with them.
    fn raw_zip(path: &Path, files: &[(&str, &[u8])]) {
        use crate::manifest::{Entry, MANIFEST, Manifest};
        use std::io::Write;
        let manifest = Manifest {
            version: "0.9.11".into(),
            target: "windows-x86_64".into(),
            sidecars: files
                .iter()
                .filter_map(|(p, _)| p.strip_prefix("bin/sidecars/").and_then(|n| n.strip_suffix(".json")))
                .filter(|n| *n != "policy")
                .map(str::to_string)
                .collect(),
            files: files.iter().map(|(p, b)| Entry { path: p.to_string(), sha256: crate::hex_sha256(b), size: b.len() as u64 }).collect(),
        };
        let mut zip = zip::ZipWriter::new(std::fs::File::create(path).unwrap());
        let opts = zip::write::SimpleFileOptions::default();
        zip.start_file(MANIFEST, opts).unwrap();
        zip.write_all(manifest.to_json().as_bytes()).unwrap();
        for (p, b) in files {
            zip.start_file(*p, opts).unwrap();
            zip.write_all(b).unwrap();
        }
        zip.finish().unwrap();
    }

    #[test]
    fn pack_and_verify_refuse_an_empty_payload_and_one_without_the_policy() {
        // Review rv4's fixture, through the command: both used to exit 0.
        let dir = std::env::temp_dir().join(format!("ragon-np-cli-refuse-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let bin = dir.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let (b, out) = (bin.display().to_string(), dir.join("a.zip"));
        let o = out.display().to_string();
        let pack = args(&["pack", "--version", "0.9.11", "--target", "windows-x86_64", "--bin", &b, "--out", &o]);
        assert!(run(&pack).unwrap_err().contains("describes no sidecar"));
        std::fs::create_dir_all(bin.join("sidecars")).unwrap();
        std::fs::create_dir_all(bin.join("voice")).unwrap();
        std::fs::write(bin.join("sidecars/voice.json"), VOICE_JSON).unwrap();
        std::fs::write(bin.join("voice/ragon-voice.exe"), b"MZ voice").unwrap();
        assert!(run(&pack).unwrap_err().contains("lacks bin/sidecars/policy.json"));
        assert!(!out.exists());
        // An archive made some other way is refused by verify.
        raw_zip(&out, &[("bin/sidecars/voice.json", VOICE_JSON), ("bin/voice/ragon-voice.exe", b"MZ voice")]);
        assert!(run(&args(&["verify", "--archive", &o])).unwrap_err().contains("lacks bin/sidecars/policy.json"));
        raw_zip(&out, &[]);
        assert!(run(&args(&["verify", "--archive", &o])).unwrap_err().contains("describes no sidecar"));
        // With the policy it packs and verifies.
        std::fs::write(bin.join("sidecars/policy.json"), b"{}").unwrap();
        run(&pack).unwrap();
        run(&args(&["verify", "--archive", &o])).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
    }

    fn args(words: &[&str]) -> Vec<String> {
        words.iter().map(|w| w.to_string()).collect()
    }

    #[test]
    fn a_flag_without_a_value_or_an_unknown_verb_is_an_error() {
        assert_eq!(main("t", &[]), 1);
        assert_eq!(main("t", &args(&["dance"])), 1);
        assert_eq!(main("t", &args(&["verify", "--archive"])), 1);
        assert_eq!(main("t", &args(&["verify", "--archive", "/nonexistent.zip", "--sums", "x"])), 1);
    }

    #[test]
    fn health_reads_the_sidecars_a_tree_describes() {
        let dir = std::env::temp_dir().join(format!("ragon-np-described-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let bin = dir.join("bin");
        assert_eq!(described(&bin).unwrap(), (vec![], 90), "no folder: no sidecars");
        std::fs::create_dir_all(bin.join("sidecars")).unwrap();
        std::fs::write(bin.join("sidecars/voice.json"), crate::archive::testing::VOICE_JSON).unwrap();
        std::fs::write(bin.join("sidecars/image-search.json"), br#"{"schema":1,"id":"image-search","program":"images/ragon-images.exe","start_timeout_s":90}"#).unwrap();
        std::fs::write(bin.join("sidecars/policy.json"), b"{}").unwrap();
        // Both start in turn on a 64 GB node: 30 + 90 s, plus the margin.
        assert_eq!(described(&bin).unwrap(), (vec!["image-search".to_string(), "voice".to_string()], 150));
        std::fs::remove_dir_all(bin.join("sidecars")).unwrap();
        std::fs::write(bin.join("sidecars"), b"a file").unwrap();
        assert!(described(&bin).unwrap_err().contains("could not read the sidecar descriptors"));
        // Through the command: a state folder with no supervisor state and a 0 s limit fails.
        let p = |p: &Path| p.to_string_lossy().into_owned();
        std::fs::remove_file(bin.join("sidecars")).unwrap();
        std::fs::create_dir_all(bin.join("sidecars")).unwrap();
        std::fs::write(bin.join("sidecars/voice.json"), crate::archive::testing::VOICE_JSON).unwrap();
        assert_eq!(main("t", &args(&["health", "--state-dir", &p(&dir), "--ragon", "ragon", "--bin", &p(&bin), "--limit-s", "0"])), 1);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn stage_then_apply_and_commit_models_through_the_commands() {
        let dir = std::env::temp_dir().join(format!("ragon-np-cli-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let zip = dir.join("a.zip");
        std::fs::create_dir_all(&dir).unwrap();
        crate::archive::testing::write_zip(&zip, &crate::archive::testing::voice_files(), None);
        let (tree, store) = (dir.join("current"), dir.join("models"));
        let p = |p: &Path| p.to_string_lossy().into_owned();
        assert_eq!(main("t", &args(&["stage", "--archive", &p(&zip), "--tree", &p(&tree), "--models", &p(&store)])), 0);
        assert_eq!(main("t", &args(&["apply-models", "--models", &p(&store)])), 0);
        assert_eq!(main("t", &args(&["commit-models", "--models", &p(&store)])), 0);
        assert!(tree.join("bin/sidecars/voice.json").is_file());
        assert!(!crate::models::pending(&store));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn options_pairs_flags_with_values_and_refuses_a_bare_word_or_a_dangling_flag() {
        let o = options(&args(&["--archive", "a.zip", "--sums", "s", "--archive", "b.zip"])).unwrap();
        assert_eq!(o.get("archive").map(String::as_str), Some("b.zip"), "a repeated flag keeps the last value");
        assert_eq!(o.get("sums").map(String::as_str), Some("s"));
        assert!(options(&[]).unwrap().is_empty());
        assert_eq!(options(&args(&["archive", "a.zip"])).unwrap_err(), "unexpected argument archive");
        assert_eq!(options(&args(&["--tree"])).unwrap_err(), "--tree needs a value");
        // A flag swallows the next word even when that word looks like a flag.
        assert_eq!(options(&args(&["--tree", "--archive"])).unwrap().get("tree").map(String::as_str), Some("--archive"));
    }
}
