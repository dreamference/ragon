//! `ragon-card`: the speed card core (specs/DREAMFERENCE_FIT_CARD.md §3, §5.1, §7.3-§7.6, R8).
//!
//! Provides:
//! - [`table`]: schema-1 `fit-table.json` reader, nominal memory rounding (§3.3) and family matching.
//! - [`facts`]: machine probes with the `RAGON_FIT_FIXTURES` seam and §3 tier evaluation.
//! - [`prompts`]: fixed prompts (`ragon-rs/card/prompts/`) and unique per-request nonce prefixes.
//! - [`protocol`]: the §7.3 streaming test protocol against an OpenAI-compatible local endpoint.
//! - [`card`]: the 14-field [`Card`] struct, plain-text and JSON rendering, §7.6 table comparison,
//!   and saving to `<data dir>/ragon/cards/` with 20-card rotation.

pub mod card;
pub mod facts;
pub mod http;
pub mod prompts;
pub mod protocol;
pub mod table;

pub use card::{
    CARD_SCHEMA, Card, DID_NOT_FINISH, MAX_SAVED_CARDS, NOT_MEASURED_YET, PRODUCT_NAME,
    PROVENANCE_LINE, RateField, ReadingField, SLOW_HINT, SavedCardPaths, SecondsField, StepStatus,
    TAGLINE, TableComparison, cards_dir_for, compare_with_table, default_cards_dir, save_card,
};
pub use facts::{MachineFacts, RawProbes, clean_chip_name, evaluate_facts, probe_fixture_dir, probe_machine};
pub use protocol::{
    Budgets, ProtocolConfig, ProtocolError, ProtocolResult, ServerPlan, StepOutcome,
    parse_metrics_sessions, parse_server_plan, run_protocol,
};
pub use table::{Cell, CompareCell, Family, FitTable, Rules, SCHEMA_VERSION, TableRow, Tier, version_ge};

/// High-level options to run the §7.3 protocol and build a [`Card`].
#[derive(Clone, Debug)]
pub struct RunCardOptions {
    pub protocol: ProtocolConfig,
    /// Launcher release version (e.g. `"0.9.10"`); defaults to the table's `release` when `None`.
    pub release_version: Option<String>,
    /// Optional fixed UTC date (`"YYYY-MM-DD"`) for deterministic tests; defaults to today UTC.
    pub utc_date: Option<String>,
}

#[derive(Debug)]
pub enum CardError {
    Facts(String),
    Protocol(ProtocolError),
    Io(std::io::Error),
}

impl std::fmt::Display for CardError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CardError::Facts(e) => write!(f, "{e}"),
            CardError::Protocol(e) => write!(f, "{e}"),
            CardError::Io(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for CardError {}

impl From<ProtocolError> for CardError {
    fn from(e: ProtocolError) -> Self {
        CardError::Protocol(e)
    }
}

impl From<std::io::Error> for CardError {
    fn from(e: std::io::Error) -> Self {
        CardError::Io(e)
    }
}

/// Probes machine facts (or `RAGON_FIT_FIXTURES`), runs the §7.3 protocol, and returns `(Card, TableComparison)`.
pub fn measure_card(opts: &RunCardOptions) -> Result<(Card, TableComparison), CardError> {
    let (table, facts) = probe_machine().map_err(CardError::Facts)?;
    measure_card_with_facts(&table, &facts, opts)
}

/// Runs the §7.3 protocol with pre-evaluated `FitTable` and `MachineFacts` (used in tests and by callers
/// that already probed the host in the §7.2 gate).
pub fn measure_card_with_facts(
    table: &FitTable,
    facts: &MachineFacts,
    opts: &RunCardOptions,
) -> Result<(Card, TableComparison), CardError> {
    let measured = run_protocol(&opts.protocol)?;
    let version = opts
        .release_version
        .as_deref()
        .unwrap_or(&table.release);
    let card = Card::from_parts(facts, &measured, version, opts.utc_date.as_deref());
    let comparison = compare_with_table(&card, table, facts);
    Ok((card, comparison))
}
