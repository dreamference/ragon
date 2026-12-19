use super::*;
use std::time::Duration;

struct Questions {
    site: &'static str,
    host: &'static str,
}
const STACK_OVERFLOW: Questions = Questions {
    site: "stackoverflow",
    host: "stackoverflow.com",
};
const SUPER_USER: Questions = Questions {
    site: "superuser",
    host: "superuser.com",
};
const ASK_UBUNTU: Questions = Questions {
    site: "askubuntu",
    host: "askubuntu.com",
};
pub(super) fn engines() -> Vec<Box<dyn Engine>> {
    vec![boxed(STACK_OVERFLOW), boxed(SUPER_USER), boxed(ASK_UBUNTU)]
}

impl Provider for Questions {
    fn id(&self) -> &'static str {
        self.site
    }
    fn request(&self, q: &Query, ctx: &EngineCtx) -> Result<Option<RequestBuilder>, EngineError> {
        let mut request = ctx
            .get("https://api.stackexchange.com/2.3/search/advanced")
            .query(&[
                ("q", q.q.as_str()),
                ("site", self.site),
                ("sort", "relevance"),
                ("pagesize", "10"),
                ("page", &page(q).to_string()),
            ]);
        if let Some(key) = ctx.key(self.site) {
            request = request.query(&[("key", key)]);
        }
        Ok(Some(request))
    }
    fn parse(&self, body: &str) -> Result<Vec<Hit>, EngineError> {
        let response = json(body)?;
        let backoff = response["backoff"].as_u64().filter(|n| *n > 0);
        if backoff.is_some()
            || response["quota_remaining"] == 0
            || matches!(response["error_id"].as_u64(), Some(502 | 503))
        {
            return Err(EngineError::Refused {
                retry_after: backoff.map(Duration::from_secs),
            });
        }
        Ok(rows(&response, "items")?
            .iter()
            .filter_map(|row| {
                // The default Stack Exchange filter supplies HTML-escaped title text.
                let title = scraper::Html::parse_fragment(field(row, "title"))
                    .root_element()
                    .text()
                    .collect::<String>();
                let tags = row["tags"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join(", ");
                Hit::new(field(row, "link"), self.host, &title, &tags)
            })
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sister_sites_keep_their_own_question_urls() {
        for (engine, body) in [
            (SUPER_USER, fixture!("superuser/response.json")),
            (ASK_UBUNTU, fixture!("askubuntu/response.json")),
        ] {
            let hits = engine.parse(body).unwrap();
            assert_eq!(hits.len(), 1);
            assert_eq!(
                Url::parse(&hits[0].url).unwrap().host_str(),
                Some(engine.host)
            );
            assert!(hits[0].url.contains("/questions/"));
        }
    }
    #[test]
    fn maps_question_link_title_and_tags() {
        let hits = STACK_OVERFLOW
            .parse(fixture!("stackoverflow/response.json"))
            .unwrap();
        assert_eq!(hits.len(), 1);
        assert!(hits[0].url.contains("/questions/517923/"));
        assert!(hits[0].title.contains("normalize"));
        assert!(hits[0].content.contains("unicode"));
    }
    #[test]
    fn respects_api_backoff_even_on_success() {
        assert!(
            matches!(STACK_OVERFLOW.parse(r#"{"items":[],"backoff":11}"#),
            Err(EngineError::Refused { retry_after: Some(d) }) if d == Duration::from_secs(11))
        );
    }
    #[test]
    fn question_request_carries_site_page_and_only_a_configured_key() {
        let plain = EngineCtx::new(Default::default()).unwrap();
        let request = SUPER_USER
            .request(&test_query("grub", 0), &plain)
            .unwrap()
            .unwrap()
            .build()
            .unwrap();
        let pairs: std::collections::BTreeMap<_, _> = request.url().query_pairs().collect();
        assert_eq!(pairs["site"], "superuser");
        assert_eq!(pairs["page"], "1");
        assert_eq!(pairs["q"], "grub");
        assert!(!pairs.contains_key("key"));
        let keys = [("askubuntu".to_string(), "k-123".to_string())]
            .into_iter()
            .collect();
        let keyed = EngineCtx::new(keys).unwrap();
        let with_key = ASK_UBUNTU
            .request(&test_query("apt", 2), &keyed)
            .unwrap()
            .unwrap()
            .build()
            .unwrap();
        assert!(
            with_key
                .url()
                .query_pairs()
                .any(|(k, v)| k == "key" && v == "k-123")
        );
        let other = SUPER_USER
            .request(&test_query("apt", 2), &keyed)
            .unwrap()
            .unwrap()
            .build()
            .unwrap();
        assert!(!other.url().query_pairs().any(|(k, _)| k == "key"));
    }
    #[test]
    fn exhausted_quota_and_gateway_errors_are_refusals_without_a_delay() {
        for body in [
            r#"{"items":[],"quota_remaining":0}"#,
            r#"{"error_id":502}"#,
            r#"{"error_id":503}"#,
            r#"{"items":[],"backoff":0,"quota_remaining":0}"#,
        ] {
            assert!(matches!(
                STACK_OVERFLOW.parse(body),
                Err(EngineError::Refused { retry_after: None })
            ));
        }
        assert!(
            STACK_OVERFLOW
                .parse(r#"{"items":[],"backoff":0,"quota_remaining":5}"#)
                .unwrap()
                .is_empty()
        );
        assert!(matches!(
            STACK_OVERFLOW.parse(r#"{"error_id":400}"#),
            Err(EngineError::Parse(_))
        ));
    }
    #[test]
    fn question_titles_are_unescaped_and_foreign_links_dropped() {
        let hits = STACK_OVERFLOW
            .parse(
                r#"{"items":[
                {"title":"a &amp; b &lt;c&gt;","link":"https://stackoverflow.com/questions/1/x","tags":["t1","t2"]},
                {"title":"off site","link":"https://evil.example/questions/2/x"},
                {"title":"","link":"https://stackoverflow.com/questions/3/x"}]}"#,
            )
            .unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].title, "a & b <c>");
        assert_eq!(hits[0].content, "t1, t2");
    }
}
