use crate::{Category, Query};
use std::collections::HashMap;

pub(crate) struct Params {
    q: String,
    format: String,
    categories: String,
    engines: String,
    language: String,
    time_range: String,
    pageno: String,
}

pub(crate) enum Format {
    Html,
    Json,
}

impl Params {
    /// Form fields override the URL. Within one source the first occurrence wins.
    pub fn from_request(query: Option<&str>, form: &[u8]) -> Self {
        let mut fields = HashMap::new();
        for (name, value) in form_urlencoded::parse(form)
            .chain(form_urlencoded::parse(query.unwrap_or_default().as_bytes()))
        {
            fields.entry(name).or_insert(value);
        }
        let mut take = |name: &str| fields.remove(name).unwrap_or_default().into_owned();
        Self {
            q: take("q"),
            format: take("format"),
            categories: take("categories"),
            engines: take("engines"),
            language: take("language"),
            time_range: take("time_range"),
            pageno: take("pageno"),
        }
    }

    pub fn format(&self) -> Option<Format> {
        match self.format.as_str() {
            "" | "html" => Some(Format::Html),
            "json" => Some(Format::Json),
            _ => None,
        }
    }

    pub fn parse(self) -> Result<(Query, Vec<String>), String> {
        if self.q.trim().is_empty() {
            return Err("No query".into());
        }
        if self.q.len() > 2048 {
            return Err("Query too long".into());
        }
        let invalid =
            |value: &str, name: &str| format!("Invalid value {value} for parameter {name}");
        let pageno = if self.pageno.is_empty() {
            1
        } else {
            self.pageno
                .parse::<u32>()
                .ok()
                .filter(|n| (1..=100).contains(n))
                .ok_or_else(|| invalid(&self.pageno, "pageno"))?
        };
        if !matches!(
            self.time_range.as_str(),
            "" | "day" | "week" | "month" | "year"
        ) {
            return Err(invalid(&self.time_range, "time_range"));
        }
        let language = if self.language.is_empty() {
            "auto".into()
        } else {
            self.language
        };
        if !matches!(language.as_str(), "auto" | "all") {
            let mut parts = language.split('-');
            let lang = parts.next().unwrap_or_default();
            if !(2..=3).contains(&lang.len())
                || !lang.bytes().all(|c| c.is_ascii_alphabetic())
                || parts
                    .next()
                    .is_some_and(|s| s.len() != 2 || !s.bytes().all(|c| c.is_ascii_alphabetic()))
                || parts.next().is_some()
            {
                return Err(invalid(&language, "language"));
            }
        }
        // Providers match a lower-case primary subtag: "DE" must not fall back to English.
        let language = match language.split_once('-') {
            Some((lang, region)) => format!("{}-{region}", lang.to_ascii_lowercase()),
            None => language.to_ascii_lowercase(),
        };
        let mut categories: Vec<Category> = self
            .categories
            .split(',')
            .filter_map(|s| {
                serde_json::from_value(serde_json::Value::String(s.trim().to_ascii_lowercase()))
                    .ok()
            })
            .collect();
        if self.categories.trim().is_empty() {
            categories.push(Category::General);
        }
        categories.sort();
        categories.dedup();
        let mut engines: Vec<_> = self
            .engines
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_ascii_lowercase)
            .collect();
        engines.sort();
        engines.dedup();
        Ok((
            Query {
                q: self.q,
                categories,
                language,
                time_range: (!self.time_range.is_empty()).then_some(self.time_range),
                pageno,
            },
            engines,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(query: &str) -> Result<(Query, Vec<String>), String> {
        Params::from_request(Some(query), b"").parse()
    }

    #[test]
    fn the_form_overrides_the_url_and_the_first_occurrence_wins() {
        let p = Params::from_request(Some("q=url&q=url2&pageno=3"), b"q=form&q=form2");
        let (query, _) = p.parse().unwrap();
        assert_eq!(query.q, "form");
        assert_eq!(query.pageno, 3, "a field the form lacks comes from the URL");
    }

    #[test]
    fn percent_and_plus_encoding_are_decoded() {
        assert_eq!(parse("q=a+b%20c%C3%A9").unwrap().0.q, "a b c\u{e9}");
    }

    #[test]
    fn defaults_are_page_one_auto_language_and_the_general_category() {
        let (q, engines) = parse("q=x").unwrap();
        assert_eq!(
            (q.pageno, q.language.as_str(), q.time_range),
            (1, "auto", None)
        );
        assert_eq!(q.categories, [Category::General]);
        assert!(engines.is_empty());
    }

    #[test]
    fn an_empty_blank_or_oversized_query_is_refused() {
        assert_eq!(parse("").unwrap_err(), "No query");
        assert_eq!(parse("q=+%20+").unwrap_err(), "No query");
        assert_eq!(
            parse(&format!("q={}", "a".repeat(2049))).unwrap_err(),
            "Query too long"
        );
        assert!(parse(&format!("q={}", "a".repeat(2048))).is_ok());
    }

    #[test]
    fn the_page_number_is_one_to_one_hundred() {
        for ok in ["1", "100"] {
            assert!(parse(&format!("q=x&pageno={ok}")).is_ok(), "{ok}");
        }
        for bad in ["0", "101", "-1", "1.5", "a", "4294967296"] {
            assert_eq!(
                parse(&format!("q=x&pageno={bad}")).unwrap_err(),
                format!("Invalid value {bad} for parameter pageno")
            );
        }
    }

    #[test]
    fn the_time_range_is_one_of_four_words() {
        for ok in ["day", "week", "month", "year"] {
            assert_eq!(
                parse(&format!("q=x&time_range={ok}"))
                    .unwrap()
                    .0
                    .time_range
                    .as_deref(),
                Some(ok)
            );
        }
        assert_eq!(
            parse("q=x&time_range=Day").unwrap_err(),
            "Invalid value Day for parameter time_range"
        );
        assert_eq!(
            parse("q=x&time_range=hour").unwrap_err(),
            "Invalid value hour for parameter time_range"
        );
    }

    #[test]
    fn an_upper_case_language_code_is_normalised_so_providers_receive_it() {
        assert_eq!(parse("q=x&language=DE").unwrap().0.language, "de");
        assert_eq!(parse("q=x&language=EN-us").unwrap().0.language, "en-us");
        assert_eq!(parse("q=x&language=PT-BR").unwrap().0.language, "pt-BR");
    }

    #[test]
    fn the_language_is_auto_all_or_a_language_with_an_optional_region() {
        for ok in ["auto", "all", "en", "eng", "en-US", "zh-cn"] {
            assert_eq!(parse(&format!("q=x&language={ok}")).unwrap().0.language, ok);
        }
        for bad in [
            "e", "engl", "e1", "en-U", "en-USA", "en-US-x", "en-", "-US", "en_US", "AUTO ",
        ] {
            assert!(parse(&format!("q=x&language={bad}")).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn categories_are_trimmed_lower_cased_sorted_deduplicated_and_unknown_ones_dropped() {
        let (q, _) = parse("q=x&categories=%20News%20,IT,news,nonsense,general").unwrap();
        assert_eq!(
            q.categories,
            [Category::General, Category::It, Category::News]
        );
        let (q, _) = parse("q=x&categories=social+media").unwrap();
        assert_eq!(q.categories, [Category::SocialMedia]);
    }

    #[test]
    fn a_blank_category_list_means_general_but_only_unknown_names_mean_none() {
        assert_eq!(
            parse("q=x&categories=%20").unwrap().0.categories,
            [Category::General]
        );
        assert!(
            parse("q=x&categories=nonsense")
                .unwrap()
                .0
                .categories
                .is_empty()
        );
    }

    #[test]
    fn engine_names_are_trimmed_lower_cased_sorted_and_deduplicated() {
        let (_, engines) =
            parse("q=x&engines=%20Wikipedia%20,,arxiv,wikipedia,Google+CSE").unwrap();
        assert_eq!(engines, ["arxiv", "google cse", "wikipedia"]);
    }

    #[test]
    fn the_format_is_html_by_default_json_on_request_and_nothing_else() {
        let format = |q: &str| Params::from_request(Some(q), b"").format();
        assert!(matches!(format(""), Some(Format::Html)));
        assert!(matches!(format("format=html"), Some(Format::Html)));
        assert!(matches!(format("format=json"), Some(Format::Json)));
        assert!(format("format=JSON").is_none());
        assert!(format("format=csv").is_none());
    }
}
