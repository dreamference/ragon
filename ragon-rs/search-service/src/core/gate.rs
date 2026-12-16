use crate::{Engine, EngineCtx, EngineError, Query, RawResult};
use tokio::{
    sync::Mutex,
    time::{Duration, Instant, sleep, timeout},
};

#[derive(Default)]
struct Suspension {
    until: Option<Instant>,
    reason: Option<&'static str>,
}

impl Suspension {
    fn active_reason(&self) -> Option<&'static str> {
        self.reason
            .filter(|_| self.until.is_none_or(|t| t > Instant::now()))
    }
}

fn attempt_timeout(engine: &str) -> Duration {
    // PubMed waits for a provider slot before each of ESearch and EFetch.
    Duration::from_secs(if engine == "pubmed" { 25 } else { 8 })
}

pub(crate) struct Slot {
    pub engine: Box<dyn Engine>,
    suspension: Mutex<Suspension>,
}

impl Slot {
    pub fn new(engine: Box<dyn Engine>) -> Self {
        Self {
            engine,
            suspension: Mutex::default(),
        }
    }
    pub fn state(&self) -> (&'static str, Option<&'static str>) {
        match self.suspension.try_lock() {
            Err(_) => ("active", None),
            Ok(s) => match s.active_reason() {
                Some(reason) => ("suspended", Some(reason)),
                None => ("ready", None),
            },
        }
    }

    pub async fn run(&self, q: &Query, ctx: &EngineCtx) -> Result<Vec<RawResult>, String> {
        if self.engine.needs_key() && ctx.key(self.engine.id()).is_none() {
            return Err("API key required".into());
        }
        // Serialise attempts per engine. No concurrent request can slip past a refusal.
        let Ok(mut state) = timeout(Duration::from_secs(2), self.suspension.lock()).await else {
            return Err("Engine busy".into());
        };
        if let Some(reason) = state.active_reason() {
            return Err(format!("Suspended: {reason}"));
        }
        let budget = attempt_timeout(self.engine.id());
        let mut attempt = 0;
        loop {
            if ctx.airgapped() {
                return Err("air-gapped".into());
            }
            let result = timeout(budget, self.engine.search(q, ctx))
                .await
                .unwrap_or(Err(EngineError::Timeout));
            let (reason, delay) = match result {
                Ok(hits) => return Ok(hits),
                Err(EngineError::Refused { retry_after }) => (
                    "access denied",
                    retry_after
                        .unwrap_or_default()
                        .max(Duration::from_secs(900)),
                ),
                Err(EngineError::Http(401 | 402 | 403 | 407 | 429 | 451 | 511)) => {
                    ("access denied", Duration::from_secs(900))
                }
                Err(EngineError::Timeout | EngineError::Http(500..=599)) if attempt == 0 => {
                    attempt += 1;
                    sleep(Duration::from_millis(350)).await;
                    continue;
                }
                Err(EngineError::Timeout) => ("timeout", Duration::from_secs(30)),
                Err(EngineError::Http(500..=599)) => {
                    ("upstream unavailable", Duration::from_secs(30))
                }
                Err(EngineError::Http(code)) => return Err(format!("HTTP {code}")),
                // Adapter diagnostics can contain provider payloads or credentials.
                Err(EngineError::Parse(_)) => return Err("Invalid provider response".into()),
            };
            state.reason = Some(reason);
            state.until = Instant::now().checked_add(delay);
            return Err(format!("Suspended: {reason}"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_pubmed_gets_the_two_request_budget() {
        assert_eq!(attempt_timeout("pubmed"), Duration::from_secs(25));
        assert_eq!(attempt_timeout("arxiv"), Duration::from_secs(8));
        assert_eq!(attempt_timeout("stub"), Duration::from_secs(8));
    }
}
