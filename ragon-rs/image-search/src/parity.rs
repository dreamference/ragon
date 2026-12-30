//! The Q26 bar for image search (W5): on a fixed set, the native embedder's top 10 of each query's
//! candidates overlaps the Linux sidecar's top 10 by at least 90 %. The fixed set and the
//! reference ranking are recorded by `parity/record_reference.py` (the Linux embedder's model through
//! transformers, ranked by cosine as the funnel ranks) into a folder with `manifest.json`; this module
//! ranks the same thumbnails with [`crate::onnx::OnnxEmbedder`] and measures the overlap.

use std::collections::HashSet;
use std::path::Path;

use serde_json::Value;

use crate::upstream::Embedder;

pub const TOP: usize = 10;
pub const BAR: f64 = 0.90;

/// One query's overlap: shared indices of the two top lists over the reference list's length.
pub fn overlap(reference: &[usize], native: &[usize]) -> f64 {
    if reference.is_empty() {
        return 0.0;
    }
    let shared = reference.iter().filter(|i| native.contains(i)).count();
    shared as f64 / reference.len() as f64
}

/// The top `n` indices by score, best first (ties keep the earlier index, as Python's sort does).
pub fn top(scores: &[f32], n: usize) -> Vec<usize> {
    let mut order: Vec<usize> = (0..scores.len()).collect();
    order.sort_by(|&a, &b| scores[b].total_cmp(&scores[a]));
    order.truncate(n);
    order
}

/// Ranks every query of the set; returns (query, overlap) and the mean overlap.
pub fn measure(dir: &Path, embedder: &dyn Embedder) -> Result<(Vec<(String, f64)>, f64), String> {
    let manifest: Value = serde_json::from_str(&std::fs::read_to_string(dir.join("manifest.json")).map_err(|e| e.to_string())?)
        .map_err(|e| e.to_string())?;
    let mut rows = Vec::new();
    for entry in manifest["queries"].as_array().ok_or("manifest without queries")? {
        let query = entry["query"].as_str().unwrap_or_default().to_string();
        let invalid_reference = || format!("invalid reference_top10 for query {query:?}");
        let reference: Vec<usize> = entry["reference_top10"]
            .as_array()
            .ok_or_else(invalid_reference)?
            .iter()
            .map(|value| value.as_u64().and_then(|index| usize::try_from(index).ok()).ok_or_else(invalid_reference))
            .collect::<Result<_, _>>()?;
        let thumbnails = entry["thumbnails"].as_array().ok_or_else(|| format!("missing thumbnails for query {query:?}"))?;
        let mut unique = HashSet::new();
        if reference.is_empty() || reference.len() > TOP
            || reference.iter().any(|&index| index >= thumbnails.len() || !unique.insert(index))
        {
            return Err(invalid_reference());
        }
        let thumbs: Vec<Vec<u8>> = thumbnails
            .iter()
            .map(|value| {
                let name = value.as_str().ok_or_else(|| format!("invalid thumbnail name for query {query:?}"))?;
                std::fs::read(dir.join(name)).map_err(|error| format!("cannot read thumbnail {name:?}: {error}"))
            })
            .collect::<Result<_, _>>()?;
        let scores = embedder.score(&query, &thumbs)?;
        rows.push((query, overlap(&reference, &top(&scores, reference.len()))));
    }
    if rows.is_empty() {
        return Err("no ranked queries in the manifest".into());
    }
    let mean = rows.iter().map(|(_, o)| o).sum::<f64>() / rows.len() as f64;
    Ok((rows, mean))
}

/// The model and parity directories for [`tests::the_native_top_10_overlaps_the_linux_one_by_90_percent`].
/// A release-gate run (`release_gate = true`, i.e. `RAGON_RELEASE_GATE=1`) must have both: fail,
/// never report `ok` unrun.
#[cfg(test)]
fn parity_dirs(
    model_dir: Option<String>,
    parity_dir: Option<String>,
    release_gate: bool,
) -> Result<Option<(String, String)>, &'static str> {
    match (model_dir.filter(|d| !d.is_empty()), parity_dir.filter(|d| !d.is_empty())) {
        (Some(model), Some(set)) => Ok(Some((model, set))),
        _ if release_gate => Err("RAGON_RELEASE_GATE=1 but RAGON_SIGLIP_TEST_MODEL_DIR / RAGON_IMAGE_PARITY_DIR is unset"),
        _ => Ok(None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::onnx::OnnxEmbedder;
    use serde_json::json;

    struct FixtureEmbedder;

    impl Embedder for FixtureEmbedder {
        fn score(&self, _query: &str, thumbnails: &[Vec<u8>]) -> Result<Vec<f32>, String> {
            Ok(vec![1.0; thumbnails.len()])
        }
    }

    #[test]
    fn an_empty_reference_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("thumb.jpg"), b"fixture").unwrap();
        let measure_entry = |thumbnails, reference| {
            let manifest = json!({"queries": [{
                "query": "fixture",
                "thumbnails": thumbnails,
                "reference_top10": reference,
            }]});
            std::fs::write(dir.path().join("manifest.json"), manifest.to_string()).unwrap();
            measure(dir.path(), &FixtureEmbedder)
        };
        assert_eq!(measure_entry(json!(["thumb.jpg"]), json!([0])).unwrap().1, 1.0);
        for (thumbnails, reference) in [
            (json!([]), json!([])),
            (json!(["thumb.jpg"]), json!(["bad"])),
            (json!(["thumb.jpg"]), json!([1])),
            (json!(["thumb.jpg"]), json!([0, 0])),
            (json!(["missing.jpg"]), json!([0])),
        ] {
            assert!(measure_entry(thumbnails.clone(), reference.clone()).is_err(), "{thumbnails}: {reference}");
        }
    }

    #[test]
    fn overlap_and_top() {
        assert_eq!(overlap(&[1, 2, 3, 4], &[4, 3, 9, 8]), 0.5);
        assert_eq!(top(&[0.1, 0.9, 0.5, 0.9], 3), vec![1, 3, 2]);
    }

    #[test]
    fn release_gate_fails_when_model_or_parity_dir_is_unset() {
        const ERR: &str = "RAGON_RELEASE_GATE=1 but RAGON_SIGLIP_TEST_MODEL_DIR / RAGON_IMAGE_PARITY_DIR is unset";
        assert_eq!(parity_dirs(None, None, true), Err(ERR));
        assert_eq!(parity_dirs(Some("/tmp/model".into()), None, true), Err(ERR));
        assert_eq!(parity_dirs(None, Some("/tmp/parity".into()), true), Err(ERR));
        assert_eq!(parity_dirs(Some(String::new()), Some("/tmp/parity".into()), true), Err(ERR));
        assert_eq!(parity_dirs(None, None, false), Ok(None));
        assert_eq!(
            parity_dirs(Some("/tmp/model".into()), Some("/tmp/parity".into()), true),
            Ok(Some(("/tmp/model".into(), "/tmp/parity".into())))
        );
    }

    /// The bar itself, with the model (`RAGON_SIGLIP_TEST_MODEL_DIR`) and the recorded set
    /// (`RAGON_IMAGE_PARITY_DIR`); `RAGON_IMAGE_PARITY_GPU=1` measures DirectML instead of the CPU.
    #[test]
    fn the_native_top_10_overlaps_the_linux_one_by_90_percent() {
        let Some((model, set)) = parity_dirs(
            std::env::var("RAGON_SIGLIP_TEST_MODEL_DIR").ok(),
            std::env::var("RAGON_IMAGE_PARITY_DIR").ok(),
            std::env::var("RAGON_RELEASE_GATE").is_ok_and(|v| v == "1"),
        )
        .unwrap_or_else(|msg| panic!("{msg}")) else {
            return;
        };
        let gpu = std::env::var("RAGON_IMAGE_PARITY_GPU").is_ok_and(|v| v == "1");
        let embedder = OnnxEmbedder::load(Path::new(&model), gpu).unwrap();
        let (rows, mean) = measure(Path::new(&set), &embedder).unwrap();
        for (query, o) in &rows {
            eprintln!("parity {:?} {query}: {:.0} %", embedder.device, o * 100.0);
        }
        eprintln!("parity {:?} mean: {:.1} % over {} queries", embedder.device, mean * 100.0, rows.len());
        assert!(mean >= BAR, "mean top-10 overlap {:.1} % is under the 90 % bar", mean * 100.0);
    }
}
