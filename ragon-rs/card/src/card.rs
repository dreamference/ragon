//! Speed card representation, plain-text and JSON rendering (§7.4, §7.5), comparison with the
//! release table (§7.6), and local file persistence with 20-card rotation.

use crate::facts::MachineFacts;
use crate::prompts::{FIRST_TOKEN_NOMINAL_TOKENS, READING_NOMINAL_TOKENS};
use crate::protocol::{ProtocolResult, StepOutcome};
use crate::table::{Cell, FitTable, Tier};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

pub const CARD_SCHEMA: u32 = 1;
pub const MAX_SAVED_CARDS: usize = 20;

pub const PRODUCT_NAME: &str = "Ragon";
pub const TAGLINE: &str = "Frontier AI on hardware you own";
pub const PROVENANCE_LINE: &str =
    "Measured on this machine by `ragon card`; nothing was sent anywhere.";
pub const DID_NOT_FINISH: &str = "did not finish in time";
pub const NOT_MEASURED_YET: &str = "not measured yet";
pub const SLOW_HINT: &str = "slower than measured on the same chip: is anything else using the GPU?";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StepStatus {
    Ok,
    DidNotFinishInTime,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ReadingField {
    pub tokens_per_s: Option<f64>,
    pub prompt_tokens: u64,
    pub status: StepStatus,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RateField {
    pub tokens_per_s: Option<f64>,
    pub status: StepStatus,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SecondsField {
    pub seconds: Option<f64>,
    pub prompt_tokens: u64,
    pub status: StepStatus,
}

/// The speed card (§7.4): contains strictly the 14 allowed fields and zero machine identifiers,
/// paths, network addresses, model names, request IDs, or times of day.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Card {
    pub schema: u32,
    pub product: String,
    pub tagline: String,
    pub chip: String,
    pub memory_gb: Option<u32>,
    pub memory: String,
    pub os: String,
    pub release: String,
    pub tier: Tier,
    pub reading: ReadingField,
    pub writing: RateField,
    pub first_token: SecondsField,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub four_streams: Option<RateField>,
    pub conversations: Option<u32>,
    pub date: String,
    pub line: String,
}

impl Card {
    /// Builds a `Card` from sanitized `MachineFacts`, `ProtocolResult`, release version, and UTC date.
    pub fn from_parts(
        facts: &MachineFacts,
        measured: &ProtocolResult,
        release_version: &str,
        utc_date: Option<&str>,
    ) -> Self {
        let reading = match measured.reading {
            StepOutcome::Measured((tps, _)) => ReadingField {
                tokens_per_s: Some(round1(tps)),
                prompt_tokens: READING_NOMINAL_TOKENS,
                status: StepStatus::Ok,
            },
            StepOutcome::TimedOut => ReadingField {
                tokens_per_s: None,
                prompt_tokens: READING_NOMINAL_TOKENS,
                status: StepStatus::DidNotFinishInTime,
            },
        };

        let writing = match measured.writing_tps {
            StepOutcome::Measured(tps) => RateField {
                tokens_per_s: Some(round1(tps)),
                status: StepStatus::Ok,
            },
            StepOutcome::TimedOut => RateField {
                tokens_per_s: None,
                status: StepStatus::DidNotFinishInTime,
            },
        };

        let first_token = match measured.first_token_s {
            StepOutcome::Measured(secs) => SecondsField {
                seconds: Some(round2(secs)),
                prompt_tokens: FIRST_TOKEN_NOMINAL_TOKENS,
                status: StepStatus::Ok,
            },
            StepOutcome::TimedOut => SecondsField {
                seconds: None,
                prompt_tokens: FIRST_TOKEN_NOMINAL_TOKENS,
                status: StepStatus::DidNotFinishInTime,
            },
        };

        let four_streams = measured.four_streams_tps.map(|o| match o {
            StepOutcome::Measured(tps) => RateField {
                tokens_per_s: Some(round1(tps)),
                status: StepStatus::Ok,
            },
            StepOutcome::TimedOut => RateField {
                tokens_per_s: None,
                status: StepStatus::DidNotFinishInTime,
            },
        });

        let date = utc_date
            .and_then(sanitize_utc_date)
            .unwrap_or_else(today_utc_date);

        Self {
            schema: CARD_SCHEMA,
            product: PRODUCT_NAME.to_string(),
            tagline: TAGLINE.to_string(),
            chip: facts.chip.clone(),
            memory_gb: facts.memory_gb,
            memory: facts.memory_label.clone(),
            os: facts.os_display.clone(),
            release: format_release(release_version),
            tier: facts.tier,
            reading,
            writing,
            first_token,
            four_streams,
            conversations: measured.conversations,
            date,
            line: PROVENANCE_LINE.to_string(),
        }
    }

    /// Plain-text speed card (~11 lines, fixed width, for chat and forums; §7.4, §7.5).
    pub fn render_text(&self) -> String {
        let mut lines = Vec::with_capacity(12);
        lines.push(format!("{} \u{2014} {}", self.product, self.tagline));
        lines.push(format!(
            "  {} \u{00b7} {} \u{00b7} {}",
            self.chip, self.memory, self.os
        ));
        lines.push(format!(
            "  {} \u{00b7} {} \u{00b7} {}",
            self.release,
            self.tier.label(),
            self.date
        ));
        lines.push(String::new());

        let reading_val = match self.reading.tokens_per_s {
            Some(v) => format!(
                "{} tokens/s (8,000-token prompt)",
                format_int_commas(v.round() as u64)
            ),
            None => format!("{DID_NOT_FINISH} (8,000-token prompt)"),
        };
        lines.push(format!("  {:<22} {}", "reading", reading_val));

        let writing_val = match self.writing.tokens_per_s {
            Some(v) => format!("{v:.1} tokens/s"),
            None => DID_NOT_FINISH.to_string(),
        };
        lines.push(format!("  {:<22} {}", "writing", writing_val));

        let first_val = match self.first_token.seconds {
            Some(s) => format!("{s:.1} s (2,000-token prompt)"),
            None => format!("{DID_NOT_FINISH} (2,000-token prompt)"),
        };
        lines.push(format!("  {:<22} {}", "first token", first_val));

        if let Some(four) = &self.four_streams {
            let four_val = match four.tokens_per_s {
                Some(v) => format!("{v:.1} tokens/s total"),
                None => DID_NOT_FINISH.to_string(),
            };
            lines.push(format!("  {:<22} {}", "4 streams", four_val));
        }

        let conv_val = match self.conversations {
            Some(n) => n.to_string(),
            None => NOT_MEASURED_YET.to_string(),
        };
        lines.push(format!("  {:<22} {}", "conversations at once", conv_val));

        lines.push(String::new());
        lines.push(format!("  {}", self.line));
        let mut out = lines.join("\n");
        out.push('\n');
        out
    }

    /// Compact JSON representation of the card (§7.5).
    pub fn to_json(&self) -> String {
        serde_json::to_string(self).expect("Card serializes cleanly")
    }

    /// Pretty-printed JSON representation of the card for saved files (§7.5).
    pub fn to_json_pretty(&self) -> String {
        let mut s = serde_json::to_string_pretty(self).expect("Card serializes cleanly");
        s.push('\n');
        s
    }
}

/// Table comparison for the app (§7.6, never placed on the card itself per FC4).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TableComparison {
    pub matched_row: bool,
    pub read_tps: Option<Cell>,
    pub write_tps: Option<Cell>,
    pub first_token_2k_s: Option<Cell>,
    pub conversations: Option<Cell>,
    /// Present when card reading or writing is more than 25 % below a measured (`M`) table cell.
    pub hint: Option<String>,
}

/// Compares a `Card` with the matching row in `FitTable` (§7.6).
pub fn compare_with_table(
    card: &Card,
    table: &FitTable,
    facts: &MachineFacts,
) -> TableComparison {
    let row = facts
        .family_id
        .as_deref()
        .zip(facts.memory_gb)
        .and_then(|(fam, gb)| table.find_row(fam, gb, &facts.os));

    let Some(row) = row else {
        return TableComparison {
            matched_row: false,
            read_tps: None,
            write_tps: None,
            first_token_2k_s: None,
            conversations: None,
            hint: None,
        };
    };

    let below_measured = |measured: Option<f64>, cell: &Option<Cell>| -> bool {
        let (Some(actual), Some(c)) = (measured, cell.as_ref()) else {
            return false;
        };
        c.kind == "M" && c.value > 0.0 && actual < 0.75 * c.value
    };

    let slow = below_measured(card.reading.tokens_per_s, &row.read_tps)
        || below_measured(card.writing.tokens_per_s, &row.write_tps);

    TableComparison {
        matched_row: true,
        read_tps: row.read_tps.clone(),
        write_tps: row.write_tps.clone(),
        first_token_2k_s: row.first_token_2k_s.clone(),
        conversations: row.conversations.clone(),
        hint: slow.then(|| SLOW_HINT.to_string()),
    }
}

/// Paths written by [`save_card`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SavedCardPaths {
    pub stem: String,
    pub text_path: PathBuf,
    pub json_path: PathBuf,
}

/// Saves `ragon-card-<date>[-n].{txt,json}` into `dir` and keeps only the newest 20 cards (§7.5).
pub fn save_card(card: &Card, dir: &Path) -> Result<SavedCardPaths, std::io::Error> {
    std::fs::create_dir_all(dir)?;
    let date = sanitize_utc_date(&card.date).unwrap_or_else(today_utc_date);
    let stem = next_available_stem(dir, &date)?;
    let text_path = dir.join(format!("{stem}.txt"));
    let json_path = dir.join(format!("{stem}.json"));
    std::fs::write(&text_path, card.render_text())?;
    std::fs::write(&json_path, card.to_json_pretty())?;
    prune_old_cards(dir, MAX_SAVED_CARDS)?;
    Ok(SavedCardPaths {
        stem,
        text_path,
        json_path,
    })
}

/// Resolves the default `<data dir>/ragon/cards` folder on the current platform (§7.5).
pub fn default_cards_dir() -> Option<PathBuf> {
    cards_dir_for(cfg!(windows), &|k| std::env::var_os(k))
}

/// Testable `<data dir>/ragon/cards` resolver:
/// - Windows: `%LOCALAPPDATA%\ragon\cards`, else `%USERPROFILE%\AppData\Local\ragon\cards`.
/// - Unix: `$XDG_DATA_HOME/ragon/cards`, else `<HOME, else USERPROFILE>/.local/share/ragon/cards`.
pub fn cards_dir_for(
    windows: bool,
    var: &dyn Fn(&str) -> Option<OsString>,
) -> Option<PathBuf> {
    let non_empty = |name: &str| var(name).filter(|v| !v.is_empty());
    if windows {
        if let Some(local) = non_empty("LOCALAPPDATA") {
            return Some(join_platform(local, true, &["ragon", "cards"]));
        }
        return non_empty("USERPROFILE")
            .map(|p| join_platform(p, true, &["AppData", "Local", "ragon", "cards"]));
    }
    if let Some(xdg) = non_empty("XDG_DATA_HOME") {
        return Some(join_platform(xdg, false, &["ragon", "cards"]));
    }
    non_empty("HOME")
        .or_else(|| non_empty("USERPROFILE"))
        .map(|h| join_platform(h, false, &[".local", "share", "ragon", "cards"]))
}

fn join_platform(base: OsString, windows: bool, parts: &[&str]) -> PathBuf {
    let seps: &[char] = if windows { &['\\', '/'] } else { &['/'] };
    let mut path = match base.into_string() {
        Ok(s) => OsString::from(s.trim_end_matches(seps)),
        Err(raw) => raw,
    };
    let sep = if windows { "\\" } else { "/" };
    for part in parts {
        path.push(sep);
        path.push(part);
    }
    PathBuf::from(path)
}

fn next_available_stem(dir: &Path, date: &str) -> Result<String, std::io::Error> {
    let existing = list_card_files(dir)?;
    let base = format!("ragon-card-{date}");
    let stem_taken = |candidate: &str| existing.contains_key(candidate);
    if !stem_taken(&base) {
        return Ok(base);
    }
    let mut n = 2u32;
    loop {
        let candidate = format!("{base}-{n}");
        if !stem_taken(&candidate) {
            return Ok(candidate);
        }
        n += 1;
    }
}

fn prune_old_cards(dir: &Path, keep: usize) -> Result<(), std::io::Error> {
    let grouped = list_card_files(dir)?;
    if grouped.len() <= keep {
        return Ok(());
    }
    let mut ordered: Vec<((String, u32), Vec<PathBuf>)> = grouped
        .into_iter()
        .filter_map(|(stem, paths)| parse_card_stem(&stem).map(|key| (key, paths)))
        .collect();
    ordered.sort_by(|a, b| a.0.cmp(&b.0));
    if ordered.len() <= keep {
        return Ok(());
    }
    let remove_count = ordered.len() - keep;
    for (_, paths) in ordered.into_iter().take(remove_count) {
        for p in paths {
            let _ = std::fs::remove_file(p);
        }
    }
    Ok(())
}

fn list_card_files(dir: &Path) -> Result<BTreeMap<String, Vec<PathBuf>>, std::io::Error> {
    let mut map: BTreeMap<String, Vec<PathBuf>> = BTreeMap::new();
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        let Some((stem, ext)) = name.rsplit_once('.') else {
            continue;
        };
        if !matches!(ext, "txt" | "json" | "png" | "svg") {
            continue;
        }
        if parse_card_stem(stem).is_some() {
            map.entry(stem.to_string()).or_default().push(path);
        }
    }
    Ok(map)
}

/// Parses `"ragon-card-YYYY-MM-DD"` -> `("YYYY-MM-DD", 1)` or `"ragon-card-YYYY-MM-DD-N"` -> `("YYYY-MM-DD", N)`.
fn parse_card_stem(stem: &str) -> Option<(String, u32)> {
    let rest = stem.strip_prefix("ragon-card-")?;
    if rest.len() < 10 {
        return None;
    }
    let date = sanitize_utc_date(&rest[..10])?;
    let tail = &rest[10..];
    if tail.is_empty() {
        return Some((date, 1));
    }
    let idx_str = tail.strip_prefix('-')?;
    let idx: u32 = idx_str.parse().ok()?;
    (idx >= 2).then_some((date, idx))
}

pub fn today_utc_date() -> String {
    chrono::Utc::now().format("%Y-%m-%d").to_string()
}

pub fn sanitize_utc_date(raw: &str) -> Option<String> {
    let s = raw.trim();
    if s.len() < 10 {
        return None;
    }
    let head = &s[..10];
    let bytes = head.as_bytes();
    let valid = bytes[0].is_ascii_digit()
        && bytes[1].is_ascii_digit()
        && bytes[2].is_ascii_digit()
        && bytes[3].is_ascii_digit()
        && bytes[4] == b'-'
        && bytes[5].is_ascii_digit()
        && bytes[6].is_ascii_digit()
        && bytes[7] == b'-'
        && bytes[8].is_ascii_digit()
        && bytes[9].is_ascii_digit();
    valid.then(|| head.to_string())
}

fn format_release(version: &str) -> String {
    let trimmed = version.trim();
    let stripped = trimmed
        .strip_prefix("Ragon ")
        .or_else(|| trimmed.strip_prefix("ragon "))
        .unwrap_or(trimmed);
    let stripped = stripped.strip_prefix('v').unwrap_or(stripped);
    let clean: String = stripped
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
        .collect();
    if clean.is_empty() {
        PRODUCT_NAME.to_string()
    } else {
        format!("{PRODUCT_NAME} {clean}")
    }
}

fn format_int_commas(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, ch) in s.chars().rev().enumerate() {
        if i > 0 && i % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    out.chars().rev().collect()
}

fn round1(v: f64) -> f64 {
    (v * 10.0).round() / 10.0
}

fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}
