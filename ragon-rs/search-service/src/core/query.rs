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
