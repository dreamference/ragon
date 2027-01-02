//! Metal launch recipes per Mac memory size (engine Metal spec §4.2), read from
//! `vectors/metal-recipes.json`, the export of the Python `MetalRecipes`.
//!
//! `pick` returns the recipe of the largest listed size that fits the machine's RAM; 128 GB is the
//! Mac node's gate recipe. `weights_sha256` is the slot for the converted weights' digest (spec §5).

use serde::Deserialize;

#[derive(Debug, Clone, Deserialize, PartialEq)]
pub struct MetalRecipe {
    pub memory_gb: u32,
    pub gpu_cap_gb: u32,
    /// None: the engine fits the session count to the free memory at the start.
    #[serde(default)]
    pub sessions: Option<u32>,
    #[serde(default)]
    pub batch: Option<u32>,
    pub max_context: u32,
    pub prefill_chunk: u32,
    pub vision: bool,
    pub sparse_head_dir: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct MetalRecipes {
    pub model: String,
    pub weights_sha256: Option<String>,
    pub gate_memory_gb: u32,
    /// A Mac below this many GB starts with `small_memory_warning` (it is not refused).
    #[serde(default)]
    pub small_memory_below_gb: Option<u32>,
    #[serde(default)]
    pub small_memory_warning: Option<String>,
    pub recipes: Vec<MetalRecipe>,
}

impl MetalRecipe {
    /// The Metal ragon-serve's arguments for this recipe after the program name: the model, the
    /// drafter with its sparse head (`sparse_head_dir` under `head_root`, the snapshot the recipe's
    /// directory is relative to), the context, the prefill chunk and, only when the recipe names one,
    /// the session slots. A recipe without a count leaves it to the engine, which fits the sessions
    /// to the free memory at the start; an explicit `--sessions` it cannot fit is refused. `vision` and `batch`
    /// have no Metal flag yet and are left out.
    pub fn serve_args(
        &self,
        model_dir: &str,
        draft_dir: &str,
        head_root: &str,
        host: &str,
        port: u16,
    ) -> Vec<String> {
        let head = std::path::Path::new(head_root).join(&self.sparse_head_dir);
        let sessions = self.sessions.map(|n| ("--sessions", n.to_string()));
        [
            Some(("--model", model_dir.to_string())),
            Some(("--host", host.to_string())),
            Some(("--port", port.to_string())),
            Some(("--max-context", self.max_context.to_string())),
            Some(("--chunk", self.prefill_chunk.to_string())),
            sessions,
            Some(("--draft", draft_dir.to_string())),
            Some(("--sparse-head-dir", head.to_string_lossy().into_owned())),
        ]
        .into_iter()
        .flatten()
        .flat_map(|(flag, value)| [flag.to_string(), value])
        .collect()
    }
}

impl MetalRecipes {
    /// The export built into the binary (`vectors/metal-recipes.json`).
    pub fn bundled() -> Self {
        Self::parse(include_str!("../vectors/metal-recipes.json")).expect("vectors/metal-recipes.json parses")
    }

    /// Parses the export.
    pub fn parse(text: &str) -> Result<Self, serde_json::Error> {
        serde_json::from_str(text)
    }

    /// The recipe for `memory_gb` of RAM: the largest listed size not above it, None below the smallest.
    pub fn pick(&self, memory_gb: u32) -> Option<&MetalRecipe> {
        self.recipes.iter().filter(|r| r.memory_gb <= memory_gb).max_by_key(|r| r.memory_gb)
    }

    /// The warning a Mac with `memory_gb` of RAM starts with: below `small_memory_below_gb`, None at
    /// or above it and for an unknown size (0), as the Python `MetalRecipes.small_memory_warning`.
    pub fn small_memory_warning(&self, memory_gb: u32) -> Option<&str> {
        match self.small_memory_below_gb {
            Some(below) if memory_gb > 0 && memory_gb < below => self.small_memory_warning.as_deref(),
            _ => None,
        }
    }

    /// The gate recipe (MN5).
    pub fn gate(&self) -> Option<&MetalRecipe> {
        self.recipes.iter().find(|r| r.memory_gb == self.gate_memory_gb)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> MetalRecipes {
        MetalRecipes::bundled()
    }

    #[test]
    fn picks_the_64_gb_recipe() {
        let r = fixture();
        let p = r.pick(64).unwrap();
        assert_eq!((p.sessions, p.max_context, p.vision), (None, 131072, false));
        assert_eq!(r.pick(96).unwrap().memory_gb, 64);
    }

    #[test]
    fn picks_the_128_gb_gate_recipe() {
        let r = fixture();
        let p = r.pick(128).unwrap();
        assert_eq!((p.sessions, p.batch, p.max_context), (None, None, 262144));
        assert_eq!(Some(p), r.gate());
        assert_eq!(p.sparse_head_dir, "sparse-head");
        assert!(r.weights_sha256.is_none());
    }

    #[test]
    fn the_256_gb_recipe_keeps_the_tables_eight_and_small_macs_get_a_warning() {
        let r = fixture();
        assert_eq!(r.pick(256).unwrap().sessions, Some(8));
        assert_eq!(r.small_memory_below_gb, Some(36));
        assert!(r.small_memory_warning(32).is_some_and(|w| w.contains("starts")));
        assert_eq!(r.small_memory_warning(36), None);
        assert_eq!(r.small_memory_warning(0), None, "an unknown size gets no warning");
    }

    // The sparse head's path is joined with the host's separator: Unix only (the node is a Mac).
    #[cfg(unix)]
    #[test]
    fn serve_args_carry_a_session_count_only_when_the_recipe_names_one() {
        let r = fixture();
        let args = r
            .gate()
            .unwrap()
            .serve_args("/m", "/d", "/d", "127.0.0.1", 18080);
        let value = |args: &[String], flag: &str| {
            args.iter()
                .position(|a| a == flag)
                .map(|i| args[i + 1].clone())
        };
        assert_eq!(value(&args, "--sessions"), None);
        assert_eq!(value(&args, "--max-context").as_deref(), Some("262144"));
        assert_eq!(value(&args, "--chunk").as_deref(), Some("2048"));
        assert_eq!(value(&args, "--sparse-head-dir").as_deref(), Some("/d/sparse-head"));
        let mid = r.pick(64).unwrap().serve_args("/m", "/d", "/d", "127.0.0.1", 1);
        assert_eq!(value(&mid, "--sessions"), None);
        let small = r.pick(36).unwrap().serve_args("/m", "/d", "/d", "127.0.0.1", 1);
        assert_eq!(value(&small, "--sessions").as_deref(), Some("2"));
    }

    #[test]
    fn nothing_below_the_smallest_size() {
        assert!(fixture().pick(16).is_none());
    }
}
