//! `/api/monitor/status` and `/status` (specs/DREAMFERENCE_MONITORING.md §11, Phase 1): the node
//! monitor's `status --json`, run once per ten seconds however many pages ask, and drawn as a page
//! with no script. Read-only: the monitor probes and reports, it changes nothing. The program is
//! `Config::monitor`, so a test points it at a stub and never touches the real machine.

use serde_json::Value;
use std::path::Path;
use std::time::{Duration, Instant};
use tokio::io::AsyncReadExt;
use tokio::process::Command;
use tokio::sync::Mutex;

/// How long a result is reused.
pub const CACHE_SECONDS: u64 = 10;
/// How long one run of the monitor may take.
const RUN_SECONDS: u64 = 15;
/// The most output read from the monitor.
const MAX_OUTPUT: u64 = 1 << 20;

#[derive(Default)]
pub struct Cache {
    // Held across the run, so two requests at once start one process.
    last: Mutex<Option<(Instant, Value)>>,
}

impl Cache {
    pub async fn status(&self, program: &Path) -> Result<Value, String> {
        let mut last = self.last.lock().await;
        if let Some((at, value)) = last.as_ref()
            && at.elapsed() < Duration::from_secs(CACHE_SECONDS)
        {
            return Ok(value.clone());
        }
        let mut value = run(program, &["status", "--json"]).await?;
        // The charts are a bonus: no history (an older monitor, no store) leaves the page without them.
        if let Ok(history) = run(program, &["history"]).await
            && let Some(series) = history.get("series")
        {
            value["history"] = series.clone();
        }
        *last = Some((Instant::now(), value.clone()));
        Ok(value)
    }
}

pub(crate) async fn run(program: &Path, args: &[&str]) -> Result<Value, String> {
    let start = ragon_safegit::programs::given(program).and_then(|start| start.into_program());
    let mut child = Command::from(start.map_err(|e| format!("the monitor did not start: {}", e.kind()))?)
        .args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| format!("the monitor did not start: {}", e.kind()))?;
    let mut out = child.stdout.take().ok_or("no output")?.take(MAX_OUTPUT);
    let mut text = Vec::new();
    let read = tokio::time::timeout(Duration::from_secs(RUN_SECONDS), async {
        out.read_to_end(&mut text).await?;
        child.wait().await
    })
    .await
    .map_err(|_| "the monitor took too long".to_string())?
    .map_err(|e| format!("the monitor failed: {}", e.kind()))?;
    if !read.success() {
        return Err("the monitor exited with an error".to_string());
    }
    let value: Value = serde_json::from_slice(&text).map_err(|_| "the monitor's output was not JSON".to_string())?;
    if args[0] == "status" && !value.get("items").is_some_and(Value::is_array) {
        return Err("the monitor's output has no items".to_string());
    }
    Ok(value)
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// The page for a monitor document, or for the reason there is none.
pub fn page(status: &Result<Value, String>) -> String {
    page_for(None, status)
}

/// The page for a monitor document naming the node it describes, with read-only retry and way back.
pub fn page_for(node_name: Option<&str>, status: &Result<Value, String>) -> String {
    let named = status
        .as_ref()
        .ok()
        .and_then(|value| value.pointer("/node/name"))
        .and_then(Value::as_str)
        .filter(|name| !name.is_empty())
        .or_else(|| node_name.filter(|name| !name.is_empty()));
    let title = match named {
        Some(name) => format!("Node status · {name}"),
        None => "Node status".to_string(),
    };
    let heading = match named {
        Some(name) => format!("Node status: {}", escape(name)),
        None => "Node status".to_string(),
    };
    let body = match status {
        Err(reason) => match named {
            Some(name) => format!(
                "<h1>{heading}</h1>\n<p class=\"error\">The node monitor on <code>{}</code> could not be read: {}.</p>",
                escape(name),
                escape(reason)
            ),
            None => format!(
                "<h1>{heading}</h1>\n<p class=\"error\">The node monitor could not be read: {}.</p>",
                escape(reason)
            ),
        },
        Ok(value) => {
            let node = value.pointer("/node/state").and_then(Value::as_str).unwrap_or("unknown");
            let state_class = class(node);
            let scope = match named {
                Some(name) => format!(
                    "<p>Node <code>{}</code>: <strong class=\"state {state_class}\">{state_class}</strong></p>",
                    escape(name)
                ),
                None => format!(
                    "<p>Node: <strong class=\"state {state_class}\">{state_class}</strong></p>"
                ),
            };
            let mut out = format!("<h1>{heading}</h1>\n{scope}\n<ul>\n");
            for item in value.get("items").and_then(Value::as_array).into_iter().flatten() {
                let text = |key| item.get(key).and_then(Value::as_str).unwrap_or("");
                let state = text("state");
                out.push_str(&format!(
                    "<li><span class=\"state {}\">{}</span><span class=\"name\">{}</span><span class=\"detail\">{}</span></li>\n",
                    class(state),
                    escape(state),
                    escape(text("name")),
                    escape(text("detail")),
                ));
            }
            out.push_str("</ul>\n");
            out.push_str(&charts(value.get("history")));
            out
        }
    };
    crate::devices::page(
        &title,
        &format!("{body}\n<p><a href=\"/status\">Retry</a> · <a href=\"/\">Back to Ragon</a></p>"),
    )
}

const CHART_WIDTH: f64 = 200.0;
const CHART_HEIGHT: f64 = 40.0;

/// One inline SVG strip chart per series (`[{name, points: [[ts, rank], ...]}]`, rank 0 ok to 2 down),
/// or one line saying there is no history yet. No script, and every name is escaped.
fn charts(history: Option<&Value>) -> String {
    let series: Vec<&Value> = history
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|s| s.get("points").and_then(Value::as_array).is_some_and(|p| !p.is_empty()))
        .collect();
    let mut out = String::from("<h2>History</h2>\n");
    if series.is_empty() {
        out.push_str("<p class=\"empty\">No samples recorded yet.</p>\n");
        return out;
    }
    out.push_str("<div class=\"charts\">\n");
    for entry in series {
        let name = entry.get("name").and_then(Value::as_str).unwrap_or("");
        let points: Vec<(f64, f64)> = entry
            .get("points")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|p| Some((p.get(0)?.as_f64()?, p.get(1)?.as_f64()?.clamp(0.0, 2.0))))
            .collect();
        let (first, last) = (points.first().map_or(0.0, |p| p.0), points.last().map_or(0.0, |p| p.0));
        let span = (last - first).max(1.0);
        let line: Vec<String> = points
            .iter()
            .map(|(ts, rank)| {
                let x = (ts - first) / span * (CHART_WIDTH - 2.0) + 1.0;
                let y = CHART_HEIGHT - 3.0 - rank / 2.0 * (CHART_HEIGHT - 6.0);
                format!("{x:.1},{y:.1}")
            })
            .collect();
        out.push_str(&format!(
            "<div class=\"chart\"><div class=\"name\">{0}</div><svg viewBox=\"0 0 {1} {2}\" preserveAspectRatio=\"none\" role=\"img\" aria-label=\"{0}\"><polyline points=\"{3}\"/></svg></div>\n",
            escape(name),
            CHART_WIDTH,
            CHART_HEIGHT,
            line.join(" ")
        ));
    }
    out.push_str("</div>\n");
    out
}

/// A state as a CSS class: only the known words, so a made-up one cannot add markup.
fn class(state: &str) -> &'static str {
    match state {
        "ok" => "ok",
        "degraded" => "degraded",
        "down" => "down",
        "off" => "off",
        _ => "unknown",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn class_admits_only_known_words() {
        for ok in ["ok", "degraded", "down", "off"] {
            assert_eq!(class(ok), ok);
        }
        assert_eq!(class("\"><script>"), "unknown");
        assert_eq!(class(""), "unknown");
    }

    #[test]
    fn escape_covers_markup_characters() {
        assert_eq!(escape("<a href=\"x\">&</a>"), "&lt;a href=&quot;x&quot;&gt;&amp;&lt;/a&gt;");
    }

    #[test]
    fn an_error_page_escapes_the_reason_and_the_name() {
        let html = page_for(Some("n<1>"), &Err("bad <b>".to_string()));
        assert!(html.contains("could not be read: bad &lt;b&gt;."));
        assert!(html.contains("<code>n&lt;1&gt;</code>"));
        assert!(!html.contains("bad <b>"));
        assert!(html.contains("href=\"/status\""));
    }

    #[test]
    fn an_unnamed_error_page_has_no_node_code() {
        let html = page(&Err("down".to_string()));
        assert!(html.contains("The node monitor could not be read: down."));
        assert!(!html.contains("on <code>"));
    }

    #[test]
    fn the_document_name_wins_over_the_argument() {
        let doc = json!({"node": {"name": "from-doc", "state": "ok"}, "items": []});
        let html = page_for(Some("from-arg"), &Ok(doc));
        assert!(html.contains("Node status: from-doc"));
        assert!(!html.contains("from-arg"));
        let empty = json!({"node": {"name": "", "state": "ok"}, "items": []});
        assert!(page_for(Some("from-arg"), &Ok(empty)).contains("Node status: from-arg"));
    }

    #[test]
    fn items_are_listed_with_known_classes_and_escaped_text() {
        let doc = json!({
            "node": {"state": "weird"},
            "items": [{"state": "down", "name": "<disk>", "detail": "a&b"}, {"state": "evil\"x", "name": "n"}]
        });
        let html = page(&Ok(doc));
        assert!(html.contains("<strong class=\"state unknown\">unknown</strong>"));
        assert!(html.contains("<span class=\"state down\">down</span><span class=\"name\">&lt;disk&gt;</span><span class=\"detail\">a&amp;b</span>"));
        assert!(html.contains("<span class=\"state unknown\">evil&quot;x</span>"));
    }
}
