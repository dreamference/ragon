//! The release table (`release/fit-table.json`, schema 1) and the §3 tier and rounding rules.

use regex_lite::RegexBuilder;
use serde::{Deserialize, Serialize};

/// The newest `fit-table.json` schema this build understands.
pub const SCHEMA_VERSION: u32 = 1;

const EMBEDDED_TABLE: &str = include_str!("../fit-table.json");
const GIB: f64 = 1_073_741_824.0;

/// Machine tier (§3.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Tier {
    Full,
    Entry,
    Client,
}

impl Tier {
    pub fn as_str(self) -> &'static str {
        match self {
            Tier::Full => "full",
            Tier::Entry => "entry",
            Tier::Client => "client",
        }
    }

    /// Display label on the card and in human text (§6.3, §7.4).
    pub fn label(self) -> &'static str {
        match self {
            Tier::Full => "full node",
            Tier::Entry => "entry node",
            Tier::Client => "client only",
        }
    }
}

#[derive(Clone, Debug, Deserialize)]
pub struct TierStep {
    pub min_gb: u32,
    pub tier: Tier,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Rules {
    pub nominal_sizes_gb: Vec<u32>,
    pub below_fraction: f64,
    pub tiers: Vec<TierStep>,
    #[serde(default)]
    pub disk_needed_gb: u32,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct FamilyMatch {
    #[serde(default)]
    pub os: Option<String>,
    #[serde(default)]
    pub gpu_pci: Option<String>,
    #[serde(default)]
    pub gpu_name: Option<String>,
    #[serde(default)]
    pub cpu_brand_re: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Family {
    pub id: String,
    #[serde(rename = "match")]
    pub matcher: FamilyMatch,
    pub engine: bool,
    #[serde(default)]
    pub min_os: Option<String>,
    #[serde(default)]
    pub reason: Option<String>,
}

/// Measured (`M`) or estimated (`E`) cell in `fit-table.json`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Cell {
    pub value: f64,
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CompareCell {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    pub date: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(untagged)]
pub enum RowOs {
    One(String),
    Many(Vec<String>),
}

impl RowOs {
    pub fn matches(&self, os: &str) -> bool {
        match self {
            RowOs::One(s) => s == "any" || s == os,
            RowOs::Many(list) => list.iter().any(|s| s == "any" || s == os),
        }
    }
}

#[derive(Clone, Debug, Deserialize)]
pub struct TableRow {
    pub family: String,
    pub memory_gb: u32,
    pub os: RowOs,
    pub tier: Tier,
    #[serde(default)]
    pub read_tps: Option<Cell>,
    #[serde(default)]
    pub write_tps: Option<Cell>,
    #[serde(default)]
    pub first_token_2k_s: Option<Cell>,
    #[serde(default)]
    pub conversations: Option<Cell>,
    #[serde(default)]
    pub compare: Option<CompareCell>,
    #[serde(default)]
    pub reason: Option<String>,
    #[serde(default)]
    pub source: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct FitTable {
    pub schema: u32,
    pub release: String,
    pub rules: Rules,
    pub families: Vec<Family>,
    pub rows: Vec<TableRow>,
}

impl FitTable {
    /// Parses a `fit-table.json` document, refusing unknown schema versions.
    pub fn parse(text: &str) -> Result<Self, String> {
        let table: Self = serde_json::from_str(text).map_err(|e| format!("invalid fit-table.json: {e}"))?;
        if table.schema != SCHEMA_VERSION {
            return Err(format!(
                "fit-table schema {} is not supported (expected {SCHEMA_VERSION})",
                table.schema
            ));
        }
        if table.rules.nominal_sizes_gb.is_empty() {
            return Err("fit-table rules.nominal_sizes_gb is empty".into());
        }
        Ok(table)
    }

    /// Loads the release table embedded in the crate.
    pub fn embedded() -> Self {
        Self::parse(EMBEDDED_TABLE).expect("embedded fit-table.json must be valid schema 1")
    }

    /// Nominal memory size in GB (§3.3): smallest step `>=` bytes read, or one step down when
    /// below `below_fraction` of that step (`0` when below `below_fraction` of the smallest step).
    pub fn nominal_gb(&self, memory_bytes: u64) -> u32 {
        let sizes = &self.rules.nominal_sizes_gb;
        let gb = memory_bytes as f64 / GIB;
        let mut prev = 0u32;
        for &step in sizes {
            let step_f = step as f64;
            if step_f >= gb {
                return if gb < self.rules.below_fraction * step_f {
                    prev
                } else {
                    step
                };
            }
            prev = step;
        }
        *sizes.last().unwrap_or(&0)
    }

    /// First tier in `rules.tiers` whose `min_gb` the nominal memory reaches.
    pub fn tier_for_gb(&self, nominal_gb: u32) -> Tier {
        for step in &self.rules.tiers {
            if nominal_gb >= step.min_gb {
                return step.tier;
            }
        }
        Tier::Client
    }

    /// First family in `families` matching the probed OS, PCI IDs, GPU names, and CPU brand.
    pub fn match_family(
        &self,
        os: &str,
        cpu_brand: &str,
        gpu_names: &[String],
        pci_devices: &[String],
    ) -> Option<&Family> {
        for fam in &self.families {
            let m = &fam.matcher;
            if let Some(want_os) = &m.os
                && want_os != os
            {
                continue;
            }
            if m.gpu_pci.is_some() || m.gpu_name.is_some() {
                let pci_hit = m.gpu_pci.as_ref().is_some_and(|want| {
                    pci_devices
                        .iter()
                        .any(|d| d.trim().eq_ignore_ascii_case(want.trim()))
                });
                let gpu_hit = m.gpu_name.as_ref().is_some_and(|want| {
                    gpu_names.iter().any(|g| contains_word_ci(g, want))
                });
                if !pci_hit && !gpu_hit {
                    continue;
                }
            }
            if let Some(pattern) = &m.cpu_brand_re {
                let Ok(re) = RegexBuilder::new(pattern).case_insensitive(true).build() else {
                    continue;
                };
                if !re.is_match(cpu_brand) {
                    continue;
                }
            }
            return Some(fam);
        }
        None
    }

    /// Row for `(family_id, memory_gb, os)`.
    pub fn find_row(&self, family_id: &str, memory_gb: u32, os: &str) -> Option<&TableRow> {
        self.rows
            .iter()
            .find(|r| r.family == family_id && r.memory_gb == memory_gb && r.os.matches(os))
    }
}

/// Dotted major.minor version comparison (`a >= b`).
pub fn version_ge(a: &str, b: &str) -> bool {
    let parse_pair = |s: &str| -> Option<(u32, u32)> {
        let mut parts = s.trim().split('.');
        let major: u32 = parts.next()?.parse().ok()?;
        let minor: u32 = parts.next().unwrap_or("0").parse().ok()?;
        Some((major, minor))
    };
    let (Some(va), Some(vb)) = (parse_pair(a), parse_pair(b)) else {
        return false;
    };
    va >= vb
}

/// Whole-word case-insensitive match (matching `grep -qiw` in `fit.sh`).
fn contains_word_ci(haystack: &str, word: &str) -> bool {
    if word.is_empty() {
        return false;
    }
    let h = haystack.to_ascii_lowercase();
    let w = word.to_ascii_lowercase();
    let is_word = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
    let bytes = h.as_bytes();
    for (idx, _) in h.match_indices(&w) {
        let before_ok = idx == 0 || !is_word(bytes[idx - 1]);
        let end = idx + w.len();
        let after_ok = end == bytes.len() || !is_word(bytes[end]);
        if before_ok && after_ok {
            return true;
        }
    }
    false
}
