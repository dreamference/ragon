//! The default model's launch recipe and release-asset hashes, read from
//! `vectors/model-registry.json`, the export of the Python model registry
//! (`dreamference/hardware/registry_export.py`). A node with no Python reads this.
//!
//! Field names are the registry's own. Only the fields a node needs are typed; the rest of a
//! recipe stays in the file and is ignored here. A file whose `schema_version` is newer than
//! `SCHEMA_VERSION` is refused rather than half read.

use std::collections::BTreeMap;

use serde::Deserialize;

/// The newest export format this reader understands.
pub const SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Clone, Deserialize, PartialEq)]
pub struct SpeculativeConfig {
    pub model: String,
    pub revision: String,
    pub num_speculative_tokens: u32,
}

#[derive(Debug, Clone, Deserialize, PartialEq)]
pub struct EngineAsset {
    pub repo: String,
    pub revision: String,
    pub engine: String,
    pub feature: String,
    pub flag: String,
}

/// One engine's launch recipe (`engines.<name>` in the export).
#[derive(Debug, Clone, Deserialize, PartialEq)]
pub struct Recipe {
    pub engine: String,
    #[serde(default)]
    pub docker_image: Option<String>,
    #[serde(default)]
    pub engine_commit: Option<String>,
    #[serde(default)]
    pub engine_features: Vec<String>,
    #[serde(default)]
    pub engine_assets: Vec<EngineAsset>,
    pub revision: String,
    pub max_model_len: u32,
    #[serde(default)]
    pub sessions: Option<u32>,
    #[serde(default)]
    pub batch: Option<u32>,
    #[serde(default)]
    pub kv_pages: Option<bool>,
    #[serde(default)]
    pub vision: Option<bool>,
    #[serde(default)]
    pub extra_args: Vec<String>,
    #[serde(default)]
    pub speculative_config: Option<SpeculativeConfig>,
}

#[derive(Debug, Clone, Deserialize, PartialEq)]
pub struct ReleaseFile {
    pub url: String,
    pub sha256: String,
}

#[derive(Debug, Clone, Deserialize, PartialEq)]
pub struct ReleaseSource {
    pub revision: String,
    pub files: BTreeMap<String, ReleaseFile>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Model {
    pub name: String,
    pub hf_repo_id: String,
    pub supports_vision: bool,
    pub min_memory_gb: f64,
    pub max_memory_gb: f64,
    pub pinned_revision: Option<String>,
    pub default_engine: String,
    pub engines: BTreeMap<String, Recipe>,
    pub release_sources: BTreeMap<String, ReleaseSource>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ModelRegistry {
    pub schema_version: u32,
    pub models_release_tag: String,
    pub default_model: String,
    pub model: Model,
}

impl ModelRegistry {
    /// Parses the export; refuses a schema newer than this reader's.
    pub fn parse(text: &str) -> Result<Self, String> {
        let reg: Self = serde_json::from_str(text).map_err(|e| e.to_string())?;
        if reg.schema_version > SCHEMA_VERSION {
            return Err(format!(
                "model registry schema {} is newer than the {} this build reads",
                reg.schema_version, SCHEMA_VERSION
            ));
        }
        Ok(reg)
    }

    /// The default model's launch recipe for its default engine.
    pub fn default_recipe(&self) -> Option<&Recipe> {
        self.model.engines.get(&self.model.default_engine)
    }

    /// The registry this build carries: the export committed beside the crate.
    pub fn bundled() -> Result<Self, String> {
        Self::parse(include_str!("../vectors/model-registry.json"))
    }

    /// The repositories a node needs to serve `model_key`, each at the revision its folder holds:
    /// the checkpoint, every recipe's drafter and engine assets, the default engine's first,
    /// without duplicates. These are the folders `ragon-admin node sync-model` sends
    /// (`NodeModelSync.repos`, compared by vectors/model-sync-folders.json). None for a key this
    /// registry does not carry.
    pub fn sync_folders(&self, model_key: &str) -> Option<Vec<(String, String)>> {
        if model_key != self.default_model {
            return None;
        }
        let revision = self.model.pinned_revision.clone().or_else(|| self.default_recipe().map(|r| r.revision.clone()))?;
        let mut folders = vec![(self.model.hf_repo_id.clone(), revision)];
        let recipes = self
            .default_recipe()
            .into_iter()
            .chain(self.model.engines.iter().filter(|(name, _)| **name != self.model.default_engine).map(|(_, r)| r));
        for recipe in recipes {
            let drafter = recipe.speculative_config.iter().map(|d| (d.model.clone(), d.revision.clone()));
            let assets = recipe.engine_assets.iter().map(|a| (a.repo.clone(), a.revision.clone()));
            for (repo, revision) in drafter.chain(assets) {
                if !folders.iter().any(|(r, _)| *r == repo) {
                    folders.push((repo, revision));
                }
            }
        }
        Some(folders)
    }

    /// The SHA-256 of a file of a release-hosted repository (the drafter, the sparse head).
    pub fn release_sha256(&self, repo: &str, file: &str) -> Option<&str> {
        self.model.release_sources.get(repo)?.files.get(file).map(|f| f.sha256.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> ModelRegistry {
        ModelRegistry::parse(include_str!("../vectors/model-registry.json")).unwrap()
    }

    #[test]
    fn reads_the_default_models_recipe() {
        let r = fixture();
        assert_eq!(r.default_model, "qwen3.8-27b-nvfp4-dflash2");
        assert_eq!(r.model.default_engine, "ragon");
        let p = r.default_recipe().unwrap();
        assert_eq!(p.kv_pages, Some(true));
        assert_eq!((p.sessions, p.batch, p.max_model_len), (Some(10), Some(8), 196608));
        assert_eq!(p.vision, Some(true));
        assert!(p.engine_features.iter().any(|f| f == "sparse-head"));
        let d = p.speculative_config.as_ref().unwrap();
        assert_eq!(d.num_speculative_tokens, 12);
        assert_eq!(r.model.engines["sglang"].max_model_len, 262144);
    }

    #[test]
    fn reads_the_release_hashes() {
        let r = fixture();
        let sha = r.release_sha256("dreamference/qwen3.8-27b-sparse-head", "model.safetensors");
        assert_eq!(sha.map(str::len), Some(64));
        let drafter = &r.default_recipe().unwrap().speculative_config.as_ref().unwrap().model;
        assert!(r.release_sha256(drafter, "model.safetensors").is_some());
        assert!(r.release_sha256("nobody/nothing", "x").is_none());
    }

    #[test]
    fn the_folders_a_model_copy_carries_are_the_senders() {
        let r = ModelRegistry::bundled().unwrap();
        let vector: serde_json::Value = serde_json::from_str(include_str!("../vectors/model-sync-folders.json")).unwrap();
        let want: Vec<(String, String)> = vector["folders"]
            .as_array()
            .unwrap()
            .iter()
            .map(|f| (f["repo"].as_str().unwrap().to_string(), f["revision"].as_str().unwrap().to_string()))
            .collect();
        assert_eq!(r.sync_folders(vector["model"].as_str().unwrap()), Some(want));
        assert_eq!(r.sync_folders("another-model"), None);
    }

    #[test]
    fn refuses_a_newer_schema() {
        let text = include_str!("../vectors/model-registry.json")
            .replacen("\"schema_version\": 1", "\"schema_version\": 2", 1);
        assert!(ModelRegistry::parse(&text).unwrap_err().contains("newer"));
    }
}
