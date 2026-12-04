//! Fixed prompts shipped with the release (`ragon-rs/card/prompts/`, §7.3) and unique per-request
//! nonce prefixes so no KV cache hit flatters any step.

use sha2::{Digest, Sha256};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

pub const WARMUP: &str = include_str!("../prompts/warmup.txt");
pub const FIRST_TOKEN_2K: &str = include_str!("../prompts/first_token_2k.txt");
pub const READING_8K: &str = include_str!("../prompts/reading_8k.txt");
pub const WRITING: &str = include_str!("../prompts/writing.txt");

pub const STREAMS_2K: [&str; 4] = [
    include_str!("../prompts/stream_1_2k.txt"),
    include_str!("../prompts/stream_2_2k.txt"),
    include_str!("../prompts/stream_3_2k.txt"),
    include_str!("../prompts/stream_4_2k.txt"),
];

pub const FIRST_TOKEN_NOMINAL_TOKENS: u64 = 2_000;
pub const READING_NOMINAL_TOKENS: u64 = 8_000;

static COUNTER: AtomicU64 = AtomicU64::new(1);

/// Generates unique per-request nonce prefixes for one card run. Never stored on the card.
#[derive(Clone, Debug)]
pub struct NoncePrefix {
    run_tag: String,
}

impl NoncePrefix {
    pub fn fresh() -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        let mut h = Sha256::new();
        h.update(nanos.to_le_bytes());
        h.update(seq.to_le_bytes());
        h.update(pid.to_le_bytes());
        let digest = h.finalize();
        let run_tag: String = digest[..8].iter().map(|b| format!("{b:02x}")).collect();
        Self { run_tag }
    }

    /// Prepends a unique nonce header line to `prompt` so prefix caches cannot reuse prior runs.
    pub fn apply(&self, step: &str, stream: usize, prompt: &str) -> String {
        let req_seq = COUNTER.fetch_add(1, Ordering::Relaxed);
        format!(
            "[card nonce: {}-{step}-{stream}-{req_seq}]\n{prompt}",
            self.run_tag
        )
    }
}
