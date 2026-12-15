//! The sidecar archive's commands, for `ragon-node-package` and for the launcher's `ragon sidecars`
//! (install.ps1 stages an offline install through the latter).
//!   pack --version V --target T --bin DIR [--models DIR] [--notices DIR] --out ZIP
//!   verify --archive ZIP [--sums SHA256SUMS --asset NAME]
//!   stage --archive ZIP --tree DIR --models DIR [--sums SHA256SUMS --asset NAME]
//!   apply-models|commit-models|rollback-models --models DIR
//!   health --state-dir DIR --ragon EXE --ids a,b [--limit-s N]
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
    let (verb, rest) = args.split_first().ok_or(USAGE)?;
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
            let ids: Vec<String> = need("ids")?.split(',').filter(|s| !s.is_empty()).map(str::to_string).collect();
            let limit = o.get("limit-s").and_then(|s| s.parse().ok()).unwrap_or(90);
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

const USAGE: &str = "usage: <pack|verify|stage|apply-models|commit-models|rollback-models|health> --flag value ...";

/// Runs one command; `program` names the caller in error lines. Returns the process exit code.
pub fn main(program: &str, args: &[String]) -> i32 {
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
}
