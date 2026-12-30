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
    let request_budget = Duration::from_secs(8);
    match engine {
        // PubMed waits for a slot before each of ESearch and EFetch.
        "pubmed" => Duration::from_secs(25),
        "arxiv" | "semantic scholar" | "crossref" | "openalex" => {
            crate::engines::science::MIN_PROVIDER_INTERVAL + request_budget
        }
        _ => request_budget,
    }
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
        if self.engine.needs_key() && !ctx.configured(self.engine.id()) {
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
                    // A provider's Retry-After is advice: floor 15 minutes, ceiling one day. An
                    // absurd value would overflow the deadline and suspend the engine for ever.
                    retry_after
                        .unwrap_or_default()
                        .clamp(Duration::from_secs(900), Duration::from_secs(86_400)),
                ),
                Err(EngineError::Http(code @ (407 | 511))) => {
                    return Err(format!(
                        "Proxy or network authentication required (HTTP {code})"
                    ));
                }
                Err(EngineError::Http(401 | 402 | 403 | 429 | 451)) => {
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
    fn paced_engines_get_a_budget_for_their_provider_slots() {
        assert_eq!(attempt_timeout("pubmed"), Duration::from_secs(25));
        assert_eq!(attempt_timeout("arxiv"), Duration::from_secs(18));
        assert_eq!(attempt_timeout("stub"), Duration::from_secs(8));
    }
}

#[cfg(test)]
mod behaviour {
    use super::*;
    use crate::{Category, EngineCtx, EngineError};
    use async_trait::async_trait;
    use std::collections::BTreeMap;
    use std::sync::{Arc, Mutex as StdMutex};

    struct Stub {
        id: &'static str,
        key: bool,
        script: StdMutex<Vec<Result<Vec<RawResult>, EngineError>>>,
        calls: Arc<StdMutex<u32>>,
    }

    #[async_trait]
    impl Engine for Stub {
        fn id(&self) -> &'static str {
            self.id
        }
        fn categories(&self) -> &'static [Category] {
            &[Category::General]
        }
        fn needs_key(&self) -> bool {
            self.key
        }
        async fn search(&self, _: &Query, _: &EngineCtx) -> Result<Vec<RawResult>, EngineError> {
            *self.calls.lock().unwrap() += 1;
            let mut script = self.script.lock().unwrap();
            if script.is_empty() {
                Ok(vec![])
            } else {
                script.remove(0)
            }
        }
    }

    fn slot(
        key: bool,
        script: Vec<Result<Vec<RawResult>, EngineError>>,
    ) -> (Slot, Arc<StdMutex<u32>>) {
        let calls = Arc::new(StdMutex::new(0));
        let engine = Stub {
            id: "stub",
            key,
            script: StdMutex::new(script),
            calls: calls.clone(),
        };
        (Slot::new(Box::new(engine)), calls)
    }

    fn query() -> Query {
        Query {
            q: "x".into(),
            categories: vec![Category::General],
            language: "auto".into(),
            time_range: None,
            pageno: 1,
        }
    }

    fn ctx() -> EngineCtx {
        EngineCtx::new(BTreeMap::new()).unwrap()
    }

    struct HttpFixture(String);

    #[async_trait]
    impl Engine for HttpFixture {
        fn id(&self) -> &'static str {
            "fixture"
        }

        fn categories(&self) -> &'static [Category] {
            &[Category::General]
        }

        fn needs_key(&self) -> bool {
            false
        }

        async fn search(&self, _: &Query, ctx: &EngineCtx) -> Result<Vec<RawResult>, EngineError> {
            ctx.send(ctx.get(&self.0)).await?;
            Ok(Vec::new())
        }
    }

    #[tokio::test]
    async fn proxy_authentication_does_not_suspend_provider_for_fifteen_minutes() {
        use axum::{Router, http::StatusCode, routing::get};
        use std::{
            net::Ipv4Addr,
            sync::atomic::{AtomicUsize, Ordering},
        };

        for status in [
            StatusCode::PROXY_AUTHENTICATION_REQUIRED,
            StatusCode::NETWORK_AUTHENTICATION_REQUIRED,
        ] {
            let count = Arc::new(AtomicUsize::new(0));
            let attempts = count.clone();
            let app = Router::new().route(
                "/",
                get(move || {
                    let attempts = attempts.clone();
                    async move {
                        if attempts.fetch_add(1, Ordering::Relaxed) == 0 {
                            status
                        } else {
                            StatusCode::OK
                        }
                    }
                }),
            );
            let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
                .await
                .unwrap();
            let url = format!("http://{}/", listener.local_addr().unwrap());
            let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
            let slot = Slot::new(Box::new(HttpFixture(url)));
            let ctx = ctx();
            let first = slot.run(&query(), &ctx).await;
            let state = slot.state();
            let second = slot.run(&query(), &ctx).await;
            server.abort();

            assert!(first.unwrap_err().contains("network authentication"));
            assert_eq!(state, ("ready", None));
            assert!(second.is_ok());
            assert_eq!(count.load(Ordering::Relaxed), 2);
        }
    }

    #[tokio::test]
    async fn an_engine_that_needs_a_key_is_not_called_without_one() {
        let (slot, calls) = slot(true, vec![]);
        assert_eq!(
            slot.run(&query(), &ctx()).await.unwrap_err(),
            "API key required"
        );
        assert_eq!(*calls.lock().unwrap(), 0);
    }

    #[tokio::test]
    async fn a_forbidden_or_rate_limited_answer_suspends_the_engine_and_later_calls_do_not_reach_it()
     {
        for code in [401, 402, 403, 429, 451] {
            let (slot, calls) = slot(false, vec![Err(EngineError::Http(code))]);
            assert_eq!(
                slot.run(&query(), &ctx()).await.unwrap_err(),
                "Suspended: access denied",
                "{code}"
            );
            assert_eq!(slot.state(), ("suspended", Some("access denied")));
            assert_eq!(
                slot.run(&query(), &ctx()).await.unwrap_err(),
                "Suspended: access denied"
            );
            assert_eq!(
                *calls.lock().unwrap(),
                1,
                "{code}: the second call never reached the engine"
            );
        }
    }

    #[tokio::test]
    async fn a_refusal_with_a_short_retry_after_is_still_held_for_fifteen_minutes() {
        let refused = EngineError::Refused {
            retry_after: Some(Duration::from_secs(1)),
        };
        let (slot, _) = slot(false, vec![Err(refused)]);
        assert!(slot.run(&query(), &ctx()).await.is_err());
        let until = slot.suspension.lock().await.until.unwrap();
        assert!(
            until > Instant::now() + Duration::from_secs(800),
            "retry_after below the floor is raised to 900 s"
        );
    }

    #[tokio::test]
    async fn an_absurd_retry_after_does_not_suspend_the_engine_for_ever() {
        let refused = EngineError::Refused {
            retry_after: Some(Duration::from_secs(u64::MAX)),
        };
        let (slot, _) = slot(false, vec![Err(refused)]);
        assert!(slot.run(&query(), &ctx()).await.is_err());
        let until = slot.suspension.lock().await.until;
        assert!(
            until.is_some_and(|t| t <= Instant::now() + Duration::from_secs(86_400)),
            "a provider's Retry-After is capped at one day: {until:?}"
        );
    }

    #[tokio::test]
    async fn a_server_error_is_retried_once_and_a_second_one_suspends_for_thirty_seconds() {
        let (slot, calls) = slot(false, vec![Err(EngineError::Http(503)), Ok(vec![])]);
        assert!(slot.run(&query(), &ctx()).await.unwrap().is_empty());
        assert_eq!(*calls.lock().unwrap(), 2);
        let (slot, calls) = slot_twice();
        assert_eq!(
            slot.run(&query(), &ctx()).await.unwrap_err(),
            "Suspended: upstream unavailable"
        );
        assert_eq!(*calls.lock().unwrap(), 2);
        let until = slot.suspension.lock().await.until.unwrap();
        assert!(until <= Instant::now() + Duration::from_secs(30));
    }

    fn slot_twice() -> (Slot, Arc<StdMutex<u32>>) {
        slot(
            false,
            vec![Err(EngineError::Http(500)), Err(EngineError::Http(599))],
        )
    }

    #[tokio::test]
    async fn other_client_errors_and_parse_errors_are_reported_without_suspending() {
        let (slot, calls) = slot(
            false,
            vec![
                Err(EngineError::Http(404)),
                Err(EngineError::Parse("secret-key=abc".into())),
            ],
        );
        assert_eq!(slot.run(&query(), &ctx()).await.unwrap_err(), "HTTP 404");
        let error = slot.run(&query(), &ctx()).await.unwrap_err();
        assert_eq!(
            error, "Invalid provider response",
            "a parse diagnostic is never echoed"
        );
        assert_eq!(slot.state(), ("ready", None));
        assert_eq!(*calls.lock().unwrap(), 2);
    }

    #[tokio::test]
    async fn a_suspension_that_has_run_out_lets_the_next_call_through() {
        let (slot, calls) = slot(false, vec![Err(EngineError::Http(429)), Ok(vec![])]);
        assert!(slot.run(&query(), &ctx()).await.is_err());
        slot.suspension.lock().await.until = Some(Instant::now() - Duration::from_secs(1));
        assert_eq!(slot.state(), ("ready", None));
        assert!(slot.run(&query(), &ctx()).await.unwrap().is_empty());
        assert_eq!(*calls.lock().unwrap(), 2);
    }
}
