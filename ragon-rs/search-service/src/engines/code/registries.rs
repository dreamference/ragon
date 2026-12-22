use super::*;

enum Registry {
    Crates,
    Npm,
    PyPi,
}

pub(super) fn engines() -> Vec<Box<dyn Engine>> {
    vec![
        boxed(Registry::Crates),
        boxed(Registry::Npm),
        boxed(Registry::PyPi),
    ]
}

// PyPI's JSON API addresses a project by its distribution name (PEP 508).
fn project_name(query: &str) -> bool {
    let bytes = query.as_bytes();
    bytes.first().is_some_and(u8::is_ascii_alphanumeric)
        && bytes.last().is_some_and(u8::is_ascii_alphanumeric)
        && bytes
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(b))
}

// PyPI answers a non-canonical name with a redirect, and the transport treats any
// redirect as a refusal that suspends the engine. Ask for the PEP 503 form instead.
fn normalized_project(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    for b in name.bytes() {
        if matches!(b, b'-' | b'_' | b'.') {
            if !out.ends_with('-') {
                out.push('-');
            }
        } else {
            out.push(b.to_ascii_lowercase() as char);
        }
    }
    out
}

impl Provider for Registry {
    fn id(&self) -> &'static str {
        match self {
            Self::Crates => "crates.io",
            Self::Npm => "npm",
            Self::PyPi => "pypi",
        }
    }
    fn missing_is_empty(&self) -> bool {
        matches!(self, Self::PyPi)
    }
    fn request(&self, q: &Query, ctx: &EngineCtx) -> Result<Option<RequestBuilder>, EngineError> {
        let query = q.q.trim();
        let request = match self {
            Self::Crates => ctx.get("https://crates.io/api/v1/crates").query(&[
                ("q", query),
                ("per_page", "10"),
                ("page", &page(q).to_string()),
            ]),
            Self::Npm => ctx.get("https://registry.npmjs.org/-/v1/search").query(&[
                ("text", query),
                ("size", "10"),
                ("from", &((u64::from(page(q)) - 1) * 10).to_string()),
            ]),
            Self::PyPi if page(q) == 1 && project_name(query) => {
                ctx.get(&format!(
                    "https://pypi.org/pypi/{}/json",
                    normalized_project(query)
                ))
            }
            Self::PyPi => return Ok(None),
        };
        Ok(Some(request))
    }
    fn parse(&self, body: &str) -> Result<Vec<Hit>, EngineError> {
        let response = json(body)?;
        Ok(match self {
            Self::Crates => rows(&response, "crates")?
                .iter()
                .filter_map(|row| {
                    let name = field(row, "name");
                    if !project_name(name) {
                        return None;
                    }
                    Hit::new(
                        &format!("https://crates.io/crates/{name}"),
                        "crates.io",
                        name,
                        field(row, "description"),
                    )
                })
                .collect(),
            Self::Npm => rows(&response, "objects")?
                .iter()
                .filter_map(|row| {
                    let pkg = &row["package"];
                    Hit::new(
                        field(&pkg["links"], "npm"),
                        "www.npmjs.com",
                        field(pkg, "name"),
                        field(pkg, "description"),
                    )
                })
                .collect(),
            Self::PyPi => {
                let info = response
                    .get("info")
                    .filter(|info| info.is_object())
                    .ok_or_else(|| EngineError::Parse("missing project metadata".into()))?;
                Hit::new(
                    field(info, "project_url"),
                    "pypi.org",
                    field(info, "name"),
                    field(info, "summary"),
                )
                .into_iter()
                .collect()
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn registry_requests_use_offsets_and_exact_names() {
        let ctx = EngineCtx::new(Default::default()).unwrap();
        let query = test_query("@scope/pkg & tags", 3);
        let npm = Registry::Npm
            .request(&query, &ctx)
            .unwrap()
            .unwrap()
            .build()
            .unwrap();
        assert!(
            npm.url()
                .query_pairs()
                .any(|(k, v)| k == "from" && v == "20")
        );
        assert!(
            npm.url()
                .query_pairs()
                .any(|(k, v)| k == "text" && v == query.q)
        );
        assert!(
            Registry::PyPi
                .request(&test_query("a/b", 1), &ctx)
                .unwrap()
                .is_none()
        );
        assert!(
            Registry::PyPi
                .request(&test_query("pip", 2), &ctx)
                .unwrap()
                .is_none()
        );
        let exact = Registry::PyPi
            .request(&test_query("pip", 1), &ctx)
            .unwrap()
            .unwrap()
            .build()
            .unwrap();
        assert_eq!(exact.url().as_str(), "https://pypi.org/pypi/pip/json");
    }
    #[test]
    fn pypi_is_asked_for_the_canonical_name_because_a_redirect_would_suspend_it() {
        let ctx = EngineCtx::new(Default::default()).unwrap();
        for (typed, canonical) in [
            ("Django", "django"),
            ("typing_extensions", "typing-extensions"),
            ("Zope.Interface", "zope-interface"),
            ("a-_.b", "a-b"),
        ] {
            let url = Registry::PyPi
                .request(&test_query(typed, 1), &ctx)
                .unwrap()
                .unwrap()
                .build()
                .unwrap();
            assert_eq!(
                url.url().as_str(),
                format!("https://pypi.org/pypi/{canonical}/json"),
                "{typed}"
            );
        }
    }
    #[test]
    fn registry_metadata_points_to_the_project() {
        for (engine, body, title, url) in [
            (
                Registry::Crates,
                fixture!("crates.io/response.json"),
                "serde_json",
                "https://crates.io/crates/serde_json",
            ),
            (
                Registry::Npm,
                fixture!("npm/response.json"),
                "typescript",
                "https://www.npmjs.com/package/typescript",
            ),
            (
                Registry::PyPi,
                fixture!("pypi/response.json"),
                "packaging",
                "https://pypi.org/project/packaging/",
            ),
        ] {
            let hits = engine.parse(body).unwrap();
            assert_eq!(hits.len(), 1);
            assert_eq!(hits[0].title, title);
            assert_eq!(hits[0].url, url);
            assert!(!hits[0].content.is_empty());
        }
    }
    #[test]
    fn pypi_accepts_only_distribution_names_and_stops_on_a_challenge() {
        for invalid in ["", "..", "some package", "/simple", "x?y", "%2e"] {
            assert!(!project_name(invalid));
        }
        assert!(project_name("a_b.c-2"));
        assert!(matches!(
            reject_challenge(fixture!("pypi/challenge.html")),
            Err(EngineError::Refused { .. })
        ));
    }
    #[test]
    fn crates_request_pages_directly_and_trims_the_query() {
        let ctx = EngineCtx::new(Default::default()).unwrap();
        let request = Registry::Crates
            .request(&test_query("  serde  ", 4), &ctx)
            .unwrap()
            .unwrap()
            .build()
            .unwrap();
        let pairs: std::collections::BTreeMap<_, _> = request.url().query_pairs().collect();
        assert_eq!(pairs["q"], "serde");
        assert_eq!(pairs["page"], "4");
        assert_eq!(pairs["per_page"], "10");
        let first = Registry::Npm
            .request(&test_query("x", 0), &ctx)
            .unwrap()
            .unwrap()
            .build()
            .unwrap();
        assert!(
            first
                .url()
                .query_pairs()
                .any(|(k, v)| k == "from" && v == "0")
        );
        assert!(
            Registry::PyPi
                .request(&test_query(" pip ", 1), &ctx)
                .unwrap()
                .is_some()
        );
    }
    #[test]
    fn registry_parse_skips_bad_rows_and_rejects_wrong_shapes() {
        let crates = Registry::Crates
            .parse(r#"{"crates":[{"name":"../x"},{"name":"ok_1","description":"d"},{"name":""}]}"#)
            .unwrap();
        assert_eq!(crates.len(), 1);
        assert_eq!(crates[0].url, "https://crates.io/crates/ok_1");
        let npm = Registry::Npm
            .parse(
                r#"{"objects":[{"package":{"name":"a","links":{"npm":"https://evil.example/a"}}},
                {"package":{"name":"b"}},
                {"package":{"name":"c","links":{"npm":"https://www.npmjs.com/package/c"}}}]}"#,
            )
            .unwrap();
        assert_eq!(npm.len(), 1);
        assert_eq!(npm[0].title, "c");
        assert!(matches!(
            Registry::Crates.parse("[]"),
            Err(EngineError::Parse(_))
        ));
        assert!(matches!(
            Registry::Npm.parse("{}"),
            Err(EngineError::Parse(_))
        ));
        for body in [r#"{}"#, r#"{"info":"x"}"#, r#"{"info":null}"#] {
            assert!(matches!(
                Registry::PyPi.parse(body),
                Err(EngineError::Parse(_))
            ));
        }
        assert!(Registry::PyPi.missing_is_empty());
        assert!(!Registry::Crates.missing_is_empty());
    }
}
