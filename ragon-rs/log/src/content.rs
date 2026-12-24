//! The content boundary of the text logs (specs/DREAMFERENCE_OBSERVABILITY.md O4), in force while
//! `[features] telemetry` is on: a line holds sizes, counts, times, ids and registered names, and
//! no text from outside. The formatter makes such lines ([`crate::Formatter::without_content`]) and
//! [`ContentFree`] checks each one again in front of its sink. Python has the same rules in
//! `dreamference/config/log_content_guard.py`; both run `vectors/logging/content-free.json`.

use crate::level::Level;
use crate::sink::Sink;
use crate::time::iso_ms;
use crate::writer::components;
use regex::Regex;
use std::sync::OnceLock;

/// The values a content-free line may hold: a number, a marker (`[addr]`), a version or digest, a
/// name or id of one word, the loopback address. Short, and nothing with a path separator, a space or a quote.
const VALUE: &str = r"(?:-?[0-9]+(?:\.[0-9]+)?|\[[a-z]+\]|v?[0-9][A-Za-z0-9.+:_-]{0,39}|sha256:[0-9a-f]{64}|[A-Za-z_][A-Za-z0-9_-]{0,36}|::1)";
/// The message, and `site`, which repeats one: a literal of the source, never a value.
const MESSAGE: &str = r"[a-z0-9][a-z0-9 _.:/-]{0,119}";

fn whole(pattern: &str) -> Regex {
    Regex::new(&format!("^(?:{pattern})$")).expect("a fixed pattern")
}

/// Whether a written value may stand in a content-free line.
pub(crate) fn value_is_content_free(value: &str) -> bool {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| whole(VALUE)).is_match(value)
}

/// Whether a line is a typed line of a registered component whose every value is content-free.
pub fn content_free(line: &str) -> bool {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| {
        whole(&format!(
            r#"[0-9]{{4}}-[0-9]{{2}}-[0-9]{{2}}T[0-9]{{2}}:[0-9]{{2}}:[0-9]{{2}}\.[0-9]{{3}}Z ([a-z][a-z0-9-]*) (?:ERROR|WARN|INFO|DEBUG|TRACE) {MESSAGE}(?: site="{MESSAGE}"| [a-z][a-z0-9_]*={VALUE})*"#
        ))
    });
    re.captures(line).is_some_and(|found| components().contains(&&found[1]))
}

/// The line that stands for one of another program's output: its size only.
pub fn output_line(ts_ms: u64, component: &str, bytes: usize) -> String {
    format!("{} {component} INFO child output bytes={bytes}", iso_ms(ts_ms))
}

/// A sink that lets only content-free lines through. Any other line is replaced by its size, so
/// that a call site which slipped past the types is seen and its text is not.
pub struct ContentFree {
    component: String,
    inner: Box<dyn Sink>,
}

impl ContentFree {
    pub fn new(component: &str, inner: Box<dyn Sink>) -> ContentFree {
        ContentFree { component: component.to_string(), inner }
    }
}

impl Sink for ContentFree {
    fn write(&mut self, level: Level, line: &str, now_ms: u64) -> bool {
        if content_free(line) {
            return self.inner.write(level, line, now_ms);
        }
        let (at, component, bytes) = (iso_ms(now_ms), &self.component, line.len());
        let refused = format!("{at} {component} WARN log line refused reason=content bytes={bytes}");
        self.inner.write(Level::Warn, &refused, now_ms)
    }

    fn pending_drop(&self, now_ms: u64) -> Option<(u64, &'static str)> {
        self.inner.pending_drop(now_ms)
    }

    fn clear_drop(&mut self) {
        self.inner.clear_drop();
    }
}
