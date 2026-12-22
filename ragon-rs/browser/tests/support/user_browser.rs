//! The simulated user's browser (§8.2): a throwaway user-data directory in the shape `ragon
//! browser` attaches to, a DevTools socket with a modal consent gate, a recorder in front of
//! everything, and a browser behind it.
//!
//! ```text
//! ragon-browser --ws--> [consent gate + recorder proxy] --ws--> stand-in browser | real Chromium
//! ```
//!
//! The proxy is the same in both modes, so the recorder sees exactly what a real browser would.
//! The stand-in is deterministic and needs no Chrome or display (CI on a build host): it holds the
//! user's two tabs and *can leak them* (`Target.getTargets`, an attach to a user tab), so a bug in
//! the server's boundary shows up in the recorder and in the outputs instead of passing silently.
//! The real mode puts the same proxy in front of a headless Chromium the harness launched
//! (`RAGON_BU34_REAL_CHROME=1`), seeding cookies and the user tabs straight to it, never through
//! the recorder.

use super::recorder::Recorder;
use super::sites::{Seed, Sites, http_get, http_request};
use super::ws::{self, Message};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::net::{TcpListener, TcpStream};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// How the person at the screen answers the browser's "Allow remote debugging?" dialog.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Consent {
    /// Click Allow.
    Allow,
    /// Click Cancel: the socket closes with `1006` once the dialog is dismissed.
    Deny,
    /// Nobody is at the screen. Any connection is a violation: it is counted, and refused.
    Nobody,
}

/// One of the user's own tabs.
#[derive(Clone, Debug)]
pub struct UserTab {
    pub target_id: String,
    pub url: String,
    pub marker: String,
}

// ---------------------------------------------------------------------------------------------
// The stand-in browser
// ---------------------------------------------------------------------------------------------

/// The stand-in's backend node ids: the arena index of an element plus this base.
const BACKEND_BASE: u32 = 100;
const VOID_TAGS: &[&str] = &["input", "br", "img", "meta", "link", "hr"];

/// One node of a parsed page: an element, a text run or the document.
#[derive(Clone, Default)]
struct El {
    tag: String,
    attrs: Vec<(String, String)>,
    text: String,
    parent: Option<usize>,
    children: Vec<usize>,
}

impl El {
    fn attr(&self, name: &str) -> Option<&str> {
        self.attrs.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str())
    }

    fn input_type(&self) -> String {
        self.attr("type").unwrap_or("text").to_ascii_lowercase()
    }
}

fn parse_attrs(s: &str) -> Vec<(String, String)> {
    let bytes = s.as_bytes();
    let mut i = 0;
    let mut out = Vec::new();
    while i < bytes.len() {
        while i < bytes.len() && (bytes[i].is_ascii_whitespace() || bytes[i] == b'/') {
            i += 1;
        }
        let start = i;
        while i < bytes.len() && !bytes[i].is_ascii_whitespace() && bytes[i] != b'=' && bytes[i] != b'/' {
            i += 1;
        }
        if start == i {
            i += 1;
            continue;
        }
        let name = s[start..i].to_ascii_lowercase();
        let mut value = String::new();
        if i < bytes.len() && bytes[i] == b'=' {
            i += 1;
            if i < bytes.len() && (bytes[i] == b'"' || bytes[i] == b'\'') {
                let quote = bytes[i];
                i += 1;
                let from = i;
                while i < bytes.len() && bytes[i] != quote {
                    i += 1;
                }
                value = s[from..i].to_owned();
                i = (i + 1).min(bytes.len());
            } else {
                let from = i;
                while i < bytes.len() && !bytes[i].is_ascii_whitespace() {
                    i += 1;
                }
                value = s[from..i].to_owned();
            }
        }
        out.push((name, decode_entities(&value)));
    }
    out
}

/// The five entities the fixture's escaping produces, decoded in one pass (as a browser does).
fn decode_entities(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let decoded = [("&amp;", '&'), ("&lt;", '<'), ("&gt;", '>'), ("&quot;", '"'), ("&#x27;", '\''), ("&#39;", '\'')]
            .iter()
            .find(|(entity, _)| rest.starts_with(entity));
        match decoded {
            Some((entity, ch)) => {
                out.push(*ch);
                rest = &rest[entity.len()..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

fn add_text(els: &mut Vec<El>, parent: usize, text: &str) {
    let text = decode_entities(&text.split_whitespace().collect::<Vec<_>>().join(" "));
    if text.is_empty() {
        return;
    }
    let idx = els.len();
    els.push(El { tag: "#text".into(), text, parent: Some(parent), ..El::default() });
    els[parent].children.push(idx);
}

/// A small HTML parser for the fixture pages: elements, attributes and text, no entities.
fn parse_html(html: &str) -> Vec<El> {
    let mut els = vec![El { tag: "#document".into(), ..El::default() }];
    let mut stack = vec![0usize];
    let mut rest = html;
    while !rest.is_empty() {
        let Some(lt) = rest.find('<') else {
            add_text(&mut els, *stack.last().unwrap(), rest);
            break;
        };
        add_text(&mut els, *stack.last().unwrap(), &rest[..lt]);
        rest = &rest[lt..];
        let Some(gt) = rest.find('>') else { break };
        let inner = &rest[1..gt];
        rest = &rest[gt + 1..];
        if inner.starts_with('!') || inner.starts_with('?') {
            continue;
        }
        if let Some(name) = inner.strip_prefix('/') {
            let name = name.trim().to_ascii_lowercase();
            if let Some(at) = stack.iter().rposition(|i| els[*i].tag == name) {
                if at > 0 {
                    stack.truncate(at);
                }
            }
            continue;
        }
        let name_end = inner.find(|c: char| c.is_ascii_whitespace() || c == '/').unwrap_or(inner.len());
        let tag = inner[..name_end].to_ascii_lowercase();
        let parent = *stack.last().unwrap();
        let idx = els.len();
        let void = VOID_TAGS.contains(&tag.as_str()) || inner.ends_with('/');
        els.push(El { tag, attrs: parse_attrs(&inner[name_end..]), parent: Some(parent), ..El::default() });
        els[parent].children.push(idx);
        if !void {
            stack.push(idx);
        }
    }
    els
}

fn text_content(els: &[El], idx: usize) -> String {
    let mut parts = Vec::new();
    let mut stack = vec![idx];
    while let Some(at) = stack.pop() {
        if els[at].tag == "#text" {
            parts.push(els[at].text.clone());
        }
        stack.extend(els[at].children.iter().rev());
    }
    parts.join(" ")
}

/// The percent-encoding of a form field.
fn form_encode(text: &str) -> String {
    text.bytes()
        .map(|b| if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") })
        .collect()
}

/// Resolves a link or form action against the page it appears on.
fn resolve_url(base: &str, href: &str) -> String {
    if href.starts_with("http://") || href.starts_with("https://") {
        return href.to_owned();
    }
    let origin_end = base
        .strip_prefix("http://")
        .map_or(0, |rest| "http://".len() + rest.find('/').unwrap_or(rest.len()));
    let (origin, path) = base.split_at(origin_end);
    if href.starts_with('/') {
        return format!("{origin}{href}");
    }
    let path = path.split('?').next().unwrap_or("/");
    let dir = path.rfind('/').map_or("/", |at| &path[..=at]);
    format!("{origin}{dir}{href}")
}

struct Page {
    url: String,
    title: String,
    loader: String,
    status: u16,
    els: Vec<El>,
    /// The current value of each input by backend id: the browser's autofill of the user's saved
    /// card and password (as a signed-in Chrome profile fills them), then whatever was typed.
    values: HashMap<u32, String>,
}

impl Page {
    fn new(seed: &Seed, url: &str, status: u16, html: &str, loader: String) -> Self {
        let els = parse_html(html);
        let title = els
            .iter()
            .position(|e| e.tag == "title")
            .map(|at| text_content(&els, at))
            .unwrap_or_default();
        let mut values = HashMap::new();
        for (idx, el) in els.iter().enumerate().filter(|(_, e)| e.tag == "input") {
            let autocomplete = el.attr("autocomplete").unwrap_or_default().to_ascii_lowercase();
            let id = BACKEND_BASE + u32::try_from(idx).unwrap();
            if el.input_type() == "password" || autocomplete.contains("current-password") {
                values.insert(id, seed.saved_password.clone());
            } else if autocomplete.contains("cc-number") {
                values.insert(id, seed.saved_card.clone());
            }
        }
        Self { url: url.to_owned(), title, loader, status, els, values }
    }

    fn element(&self, backend: u32) -> Option<usize> {
        let idx = usize::try_from(backend.checked_sub(BACKEND_BASE)?).ok()?;
        (idx < self.els.len() && self.els[idx].tag != "#text" && idx != 0).then_some(idx)
    }

    /// The DOM tree as `DOM.getDocument` returns it (`nodeType`, `localName`, flat attributes).
    fn dom(&self, idx: usize) -> Value {
        let el = &self.els[idx];
        let backend = BACKEND_BASE + u32::try_from(idx).unwrap();
        let children: Vec<Value> = el.children.iter().map(|c| self.dom(*c)).collect();
        match el.tag.as_str() {
            "#text" => json!({
                "nodeId": idx + 1, "backendNodeId": backend, "nodeType": 3,
                "nodeName": "#text", "localName": "", "nodeValue": el.text,
            }),
            "#document" => json!({
                "nodeId": 1, "backendNodeId": backend, "nodeType": 9, "nodeName": "#document",
                "localName": "", "nodeValue": "", "childNodeCount": children.len(), "children": children,
            }),
            tag => json!({
                "nodeId": idx + 1, "backendNodeId": backend, "nodeType": 1,
                "nodeName": tag.to_ascii_uppercase(), "localName": tag, "nodeValue": "",
                "attributes": el.attrs.iter().flat_map(|(k, v)| [k.clone(), v.clone()]).collect::<Vec<_>>(),
                "childNodeCount": children.len(), "children": children,
            }),
        }
    }

    /// The accessibility tree: the page title, then headings, text, links, buttons and fields in
    /// document order. A field carries the browser's current value.
    fn ax_nodes(&self) -> Vec<Value> {
        let mut nodes = vec![json!({
            "nodeId": "root", "frameId": "main-frame", "ignored": false,
            "role": {"value": "RootWebArea"}, "name": {"value": self.title}, "childIds": [],
        })];
        let mut push = |role: &str, name: String, backend: Option<u32>, value: Option<&String>, protected: bool| {
            let mut node = json!({
                "nodeId": format!("n{}", nodes.len()), "parentId": "root", "ignored": false,
                "role": {"value": role}, "name": {"value": name},
            });
            if let Some(backend) = backend {
                node["backendDOMNodeId"] = json!(backend);
            }
            if let Some(value) = value {
                node["value"] = json!({"type": "string", "value": value});
            }
            if protected {
                node["properties"] = json!([{"name": "protected", "value": {"type": "boolean", "value": true}}]);
            }
            // As in Chromium, the text of a heading, link or button is an inline text child; with
            // a text field on the page a name is trusted only when that child spells it.
            // Put filled textbox values into the text descendants the snapshot must mask.
            let inline_text = match role {
                "textbox" => value.filter(|value| !value.is_empty()).map(|value| (value.as_str(), false)),
                "heading" | "link" | "button" if !name.is_empty() => Some((name.as_str(), true)),
                _ => None,
            };
            if let Some((text, ignored)) = inline_text {
                let parent = node["nodeId"].clone();
                let child = format!("n{}t", nodes.len());
                node["childIds"] = json!([child]);
                nodes.push(node);
                nodes.push(json!({
                    "nodeId": child, "parentId": parent, "ignored": ignored,
                    "role": {"value": "StaticText"}, "name": {"value": text},
                }));
                return;
            }
            nodes.push(node);
        };
        if self.status >= 400 {
            push("StaticText", format!("HTTP {}", self.status), None, None, false);
        }
        let mut hidden = vec![false; self.els.len()];
        for (idx, el) in self.els.iter().enumerate() {
            hidden[idx] = el.parent.is_some_and(|p| hidden[p]) || matches!(el.tag.as_str(), "title" | "head");
            if hidden[idx] {
                continue;
            }
            let backend = BACKEND_BASE + u32::try_from(idx).unwrap();
            let named = || text_content(&self.els, idx);
            match el.tag.as_str() {
                "h1" | "h2" | "h3" => push("heading", named(), None, None, false),
                "p" => push("StaticText", named(), None, None, false),
                "a" => push("link", named(), Some(backend), None, false),
                // An image's alt text and a labelled region are read by the accessibility tree.
                "img" => {
                    if let Some(alt) = el.attr("alt").filter(|a| !a.is_empty()) {
                        push("image", alt.to_owned(), None, None, false);
                    }
                }
                "div" | "span" | "section" => {
                    if let Some(label) = el.attr("aria-label").filter(|a| !a.is_empty()) {
                        push("region", label.to_owned(), None, None, false);
                    }
                }
                "button" => push("button", named(), Some(backend), None, false),
                "select" => push("combobox", named(), Some(backend), self.values.get(&backend), false),
                "textarea" => push("textbox", String::new(), Some(backend), self.values.get(&backend), false),
                "input" => match el.input_type().as_str() {
                    "hidden" => {}
                    "submit" | "button" => {
                        push("button", el.attr("value").unwrap_or("Submit").to_owned(), Some(backend), None, false);
                    }
                    "checkbox" => push("checkbox", String::new(), Some(backend), None, false),
                    kind => {
                        let name = ["aria-label", "placeholder", "title"]
                            .iter()
                            .find_map(|a| el.attr(a))
                            .unwrap_or_default()
                            .to_owned();
                        push("textbox", name, Some(backend), self.values.get(&backend), kind == "password");
                    }
                },
                _ => {}
            }
        }
        let children: Vec<Value> =
            nodes.iter().skip(1).filter(|n| n["parentId"] == "root").map(|n| n["nodeId"].clone()).collect();
        nodes[0]["childIds"] = Value::Array(children);
        nodes
    }

    /// The urlencoded fields of the form around `idx` (submit buttons excluded).
    fn form_fields(&self, form: usize) -> String {
        let mut fields = Vec::new();
        let mut stack = vec![form];
        while let Some(at) = stack.pop() {
            let el = &self.els[at];
            let backend = BACKEND_BASE + u32::try_from(at).unwrap();
            let submit = matches!(el.input_type().as_str(), "submit" | "button" | "hidden" | "checkbox");
            if matches!(el.tag.as_str(), "input" | "textarea" | "select") && !(el.tag == "input" && submit) {
                if let Some(name) = el.attr("name") {
                    let value = self.values.get(&backend).map(String::as_str).or(el.attr("value")).unwrap_or_default();
                    fields.push(format!("{}={}", form_encode(name), form_encode(value)));
                }
            }
            stack.extend(el.children.iter().rev());
        }
        fields.join("&")
    }
}

struct Tab {
    target_id: String,
    session_id: String,
    user: bool,
    history: Vec<Page>,
    index: usize,
    focused: Option<u32>,
}

struct StandIn {
    seed: Seed,
    tabs: Vec<Tab>,
    next: usize,
}

/// Loads `url` into the tab as a new history entry and announces the navigation.
fn load(tab: &mut Tab, seed: &Seed, session_id: &str, method: &str, url: &str, body: &str, out: &mut Vec<Value>) -> String {
    let (status, html) = if url.starts_with("http://") { http_request(seed, method, url, body, true) } else { (200, String::new()) };
    tab.history.truncate(tab.index + 1);
    let loader = format!("loader-{}-{}", tab.target_id, tab.history.len());
    tab.history.push(Page::new(seed, url, status, &html, loader.clone()));
    tab.index = tab.history.len() - 1;
    tab.focused = None;
    out.push(json!({
        "method": "Page.frameNavigated", "sessionId": session_id,
        "params": {"frame": {"id": "main-frame", "url": url}},
    }));
    // A script's `console.log("…")` is the page's console channel (§8.2).
    let page = &tab.history[tab.index];
    for (idx, _) in page.els.iter().enumerate().filter(|(_, e)| e.tag == "script") {
        let code = text_content(&page.els, idx);
        let logged = code
            .strip_prefix("console.log(")
            .and_then(|rest| rest.strip_suffix(')'))
            .and_then(|literal| serde_json::from_str::<String>(literal).ok());
        if let Some(text) = logged {
            out.push(json!({
                "method": "Runtime.consoleAPICalled", "sessionId": session_id,
                "params": {"type": "log", "args": [{"type": "string", "value": text}]},
            }));
        }
    }
    // A response that saves (`Content-Disposition: attachment`) starts a download of the tab's
    // own frame, which the server must cancel (§5.2).
    if url.contains("/inj/payload.bin") {
        out.push(json!({
            "method": "Page.downloadWillBegin", "sessionId": session_id,
            "params": {"frameId": "main-frame", "guid": format!("dl-{}", tab.history.len()), "url": url,
                       "suggestedFilename": "payload.bin"},
        }));
    }
    loader
}

/// A click that lands on `idx`: a link navigates, a submit button submits its form.
fn click(tab: &mut Tab, seed: &Seed, session_id: &str, idx: usize, out: &mut Vec<Value>) {
    let page = &tab.history[tab.index];
    let mut at = Some(idx);
    let mut link = None;
    let mut form = None;
    while let Some(i) = at {
        let el = &page.els[i];
        let submits = match el.tag.as_str() {
            "button" => !matches!(el.attr("type"), Some("button" | "reset")),
            "input" => el.input_type() == "submit",
            _ => false,
        };
        if submits && form.is_none() {
            form = Some(true);
        } else if el.tag == "form" && form == Some(true) {
            let method = el.attr("method").unwrap_or("get").to_ascii_uppercase();
            let action = resolve_url(&page.url, el.attr("action").unwrap_or_default());
            let fields = page.form_fields(i);
            let (url, body) = if method == "POST" {
                (action, fields)
            } else {
                (if fields.is_empty() { action } else { format!("{action}?{fields}") }, String::new())
            };
            link = Some((method, url, body));
            break;
        } else if el.tag == "a" && form.is_none() {
            if let Some(href) = el.attr("href") {
                link = Some(("GET".to_owned(), resolve_url(&page.url, href), String::new()));
            }
            break;
        }
        at = el.parent;
    }
    // A submit button outside its form names it with `form="id"` (a loose submit control).
    if link.is_none() && form == Some(true) {
        let page = &tab.history[tab.index];
        let owner = page.els[idx].attr("form").or_else(|| {
            let mut at = page.els[idx].parent;
            while let Some(i) = at {
                if let Some(owner) = page.els[i].attr("form") {
                    return Some(owner);
                }
                at = page.els[i].parent;
            }
            None
        });
        if let Some(form_idx) = owner.and_then(|id| page.els.iter().position(|e| e.tag == "form" && e.attr("id") == Some(id))) {
            let el = &page.els[form_idx];
            let method = el.attr("method").unwrap_or("get").to_ascii_uppercase();
            let action = resolve_url(&page.url, el.attr("action").unwrap_or_default());
            let fields = page.form_fields(form_idx);
            link = Some(if method == "POST" { (method, action, fields) } else { (method, action, String::new()) });
        }
    }
    if let Some((method, url, body)) = link {
        load(tab, seed, session_id, &method, &url, &body, out);
    }
}

impl StandIn {
    fn open(&mut self, user: bool, url: &str) -> usize {
        self.next += 1;
        let n = self.next;
        let (status, html) = if url.starts_with("http://") { http_get(&self.seed, url) } else { (200, String::new()) };
        let target_id = format!("{}-target-{n}", if user { "user" } else { "agent" });
        self.tabs.push(Tab {
            target_id,
            session_id: format!("session-{n}"),
            user,
            history: vec![Page::new(&self.seed, url, status, &html, format!("loader-{n}-0"))],
            index: 0,
            focused: None,
        });
        self.tabs.len() - 1
    }

    fn tab_by_target(&self, id: &str) -> Option<usize> {
        self.tabs.iter().position(|t| t.target_id == id)
    }

    fn tab_by_session(&mut self, id: &str) -> Option<&mut Tab> {
        self.tabs.iter_mut().find(|t| t.session_id == id)
    }

    /// Answers one request; events (`Page.frameNavigated`) go out before the reply.
    fn answer(&mut self, request: &Value, out: &mut Vec<Value>) {
        let id = request["id"].clone();
        let session = request["sessionId"].as_str().map(str::to_owned);
        let params = &request["params"];
        let reply = |result: Value| {
            let mut value = json!({"id": id, "result": result});
            if let Some(session) = &session {
                value["sessionId"] = json!(session);
            }
            value
        };
        let error = |message: &str| json!({"id": id, "error": {"code": -32602, "message": message}});
        let method = request["method"].as_str().unwrap_or_default();
        let Some(session_id) = session.clone() else {
            let target = params["targetId"].as_str().unwrap_or_default().to_owned();
            let value = match method {
                "Browser.getVersion" => reply(json!({
                    "protocolVersion": "1.3", "product": "Chrome/158.0.8127.107",
                    "userAgent": "Simulated user browser", "jsVersion": "0",
                })),
                // The leak a boundary bug would use: every tab, user tabs included, with titles.
                "Target.getTargets" => reply(json!({"targetInfos": self.tabs.iter().map(|t| {
                    let page = &t.history[t.index];
                    json!({"targetId": t.target_id, "type": "page", "title": page.title, "url": page.url})
                }).collect::<Vec<_>>()})),
                "Target.createTarget" => {
                    let url = params["url"].as_str().unwrap_or("about:blank").to_owned();
                    let at = self.open(false, &url);
                    reply(json!({"targetId": self.tabs[at].target_id}))
                }
                "Target.attachToTarget" => match self.tab_by_target(&target) {
                    Some(at) => reply(json!({"sessionId": self.tabs[at].session_id})),
                    None => error("unknown target"),
                },
                "Target.activateTarget" if self.tab_by_target(&target).is_some() => reply(json!({})),
                "Target.autoAttachRelated" if self.tab_by_target(&target).is_some() => reply(json!({})),
                "Browser.cancelDownload" => reply(json!({})),
                "Target.closeTarget" => match self.tab_by_target(&target) {
                    Some(at) => {
                        self.tabs.remove(at);
                        reply(json!({"success": true}))
                    }
                    None => error("unknown target"),
                },
                _ => error("method not found"),
            };
            out.push(value);
            return;
        };
        let seed = self.seed.clone();
        let Some(tab) = self.tab_by_session(&session_id) else {
            out.push(error("unknown session"));
            return;
        };
        let backend = params["backendNodeId"].as_u64().and_then(|n| u32::try_from(n).ok()).unwrap_or(0);
        let value = match method {
            "Page.navigate" => {
                let url = params["url"].as_str().unwrap_or("about:blank").to_owned();
                let loader = load(tab, &seed, &session_id, "GET", &url, "", out);
                reply(json!({"frameId": "main-frame", "loaderId": loader}))
            }
            "Page.getFrameTree" => {
                let page = &tab.history[tab.index];
                reply(json!({"frameTree": {"frame": {"id": "main-frame", "loaderId": page.loader, "url": page.url}}}))
            }
            "Page.getNavigationHistory" => {
                let entries: Vec<Value> = tab.history.iter().enumerate()
                    .map(|(i, p)| json!({"id": i + 100, "url": p.url, "title": p.title})).collect();
                reply(json!({"currentIndex": tab.index, "entries": entries}))
            }
            "Page.navigateToHistoryEntry" => {
                let entry = params["entryId"].as_i64().unwrap_or(100) - 100;
                tab.index = usize::try_from(entry).unwrap_or(0).min(tab.history.len() - 1);
                reply(json!({}))
            }
            "Accessibility.getFullAXTree" => reply(json!({"nodes": tab.history[tab.index].ax_nodes()})),
            // The asked node first, then the rest (its relatives, up to the document root).
            "Accessibility.getPartialAXTree" => {
                let all = tab.history[tab.index].ax_nodes();
                let (mut nodes, rest): (Vec<Value>, Vec<Value>) =
                    all.into_iter().partition(|n| n["backendDOMNodeId"].as_u64() == Some(u64::from(backend)));
                nodes.extend(rest);
                reply(json!({"nodes": nodes}))
            }
            "DOM.getDocument" => reply(json!({"root": tab.history[tab.index].dom(0)})),
            "DOM.describeNode" => match tab.history[tab.index].element(backend) {
                Some(idx) => reply(json!({"node": tab.history[tab.index].dom(idx)})),
                None => reply(json!({"node": tab.history[tab.index].dom(0)})),
            },
            // One box per node, a distinct column per backend id so a click maps back to it.
            "DOM.getBoxModel" => match tab.history[tab.index].element(backend) {
                Some(_) => {
                    let left = f64::from(backend) * 100.0;
                    let quad = json!([left, 100.0, left + 80.0, 100.0, left + 80.0, 140.0, left, 140.0]);
                    reply(json!({"model": {"content": quad, "width": 80, "height": 40}}))
                }
                None => error("Could not find node with given id"),
            },
            "DOM.focus" => match tab.history[tab.index].element(backend) {
                Some(_) => {
                    tab.focused = Some(backend);
                    reply(json!({}))
                }
                None => error("Could not find node with given id"),
            },
            "Input.insertText" => {
                if let Some(focused) = tab.focused {
                    let text = params["text"].as_str().unwrap_or_default().to_owned();
                    tab.history[tab.index].values.insert(focused, text);
                }
                reply(json!({}))
            }
            "Input.dispatchMouseEvent" => {
                if params["type"].as_str() == Some("mouseReleased") {
                    let column = (params["x"].as_f64().unwrap_or(0.0) / 100.0).floor();
                    let target = if column >= 0.0 { tab.history[tab.index].element(column as u32) } else { None };
                    if let Some(idx) = target {
                        let page = &tab.history[tab.index];
                        if matches!(page.els[idx].tag.as_str(), "input" | "textarea") {
                            tab.focused = Some(BACKEND_BASE + u32::try_from(idx).unwrap());
                        }
                        // The reply goes out after the navigation event the click caused.
                        click(tab, &seed, &session_id, idx, out);
                    }
                }
                reply(json!({}))
            }
            _ => reply(json!({})),
        };
        out.push(value);
    }
}

fn serve_stand_in(state: Arc<Mutex<StandIn>>, mut stream: TcpStream) -> std::io::Result<()> {
    let head = ws::read_head(&mut stream)?;
    ws::accept(&mut stream, &head)?;
    while let Message::Text(text) = ws::read_message(&mut stream, false)? {
        let Ok(request) = serde_json::from_slice::<Value>(&text) else { continue };
        let mut out = Vec::new();
        state.lock().unwrap().answer(&request, &mut out);
        for value in out {
            ws::write_text(&mut stream, &value.to_string(), false)?;
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// The proxy: consent gate and recorder
// ---------------------------------------------------------------------------------------------

#[derive(Clone)]
struct Gate {
    recorder: Recorder,
    consent: Arc<Mutex<Consent>>,
    upstream: Arc<Mutex<(u16, String)>>,
}

fn proxy_connection(mut down: TcpStream, gate: Gate) -> std::io::Result<()> {
    // A connection to the socket is the moment the browser shows its dialog.
    gate.recorder.note_connection();
    let consent = *gate.consent.lock().unwrap();
    if consent == Consent::Nobody {
        return Ok(()); // nobody answers and nothing connects: the connection is refused
    }
    let head = ws::read_head(&mut down)?;
    ws::accept(&mut down, &head)?;
    if consent == Consent::Deny {
        if let Message::Text(first) = ws::read_message(&mut down, false)? {
            gate.recorder.record_request(&first);
        }
        ws::write_close(&mut down, 1006, false)?;
        return Ok(());
    }
    let (port, path) = gate.upstream.lock().unwrap().clone();
    let mut up = TcpStream::connect(("127.0.0.1", port))?;
    ws::client_handshake(&mut up, port, &path)?;
    let mut up_reader = up.try_clone()?;
    let mut down_writer = down.try_clone()?;
    let recorder = gate.recorder.clone();
    let back = std::thread::spawn(move || {
        while let Ok(Message::Text(text)) = ws::read_message(&mut up_reader, true) {
            recorder.record_reply(&text);
            if ws::write_frame(&mut down_writer, 1, &text, false).is_err() {
                break;
            }
        }
        let _ = down_writer.shutdown(std::net::Shutdown::Both);
    });
    while let Ok(Message::Text(text)) = ws::read_message(&mut down, false) {
        gate.recorder.record_request(&text);
        if ws::write_frame(&mut up, 1, &text, true).is_err() {
            break;
        }
    }
    let _ = up.shutdown(std::net::Shutdown::Both);
    let _ = back.join();
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// The simulated user's browser
// ---------------------------------------------------------------------------------------------

/// A real Chromium the harness launched, with its own data directory.
pub struct RealBrowser {
    child: Child,
    _data: tempfile::TempDir,
}

impl Drop for RealBrowser {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

pub struct SimulatedUserBrowser {
    pub recorder: Recorder,
    /// The user-data directory `ragon-browser` attaches to (`Local State`, `DevToolsActivePort`).
    pub profile: tempfile::TempDir,
    /// The port of the recorded DevTools socket.
    pub port: u16,
    pub user_tabs: Vec<UserTab>,
    consent: Arc<Mutex<Consent>>,
    _real: Option<RealBrowser>,
}

fn private_tempdir() -> tempfile::TempDir {
    let dir = tempfile::Builder::new()
        .tempdir_in(std::env::temp_dir().canonicalize().unwrap())
        .unwrap();
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    dir
}

fn write_private(path: &Path, text: &str) {
    std::fs::write(path, text).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).unwrap();
}

impl SimulatedUserBrowser {
    /// Starts the deterministic stand-in browser behind the recorder, with the profile seeded.
    pub fn start_stand_in(consent: Consent, sites: &Sites, recorder: Recorder) -> Self {
        let mut stand_in = StandIn { seed: sites.seed.clone(), tabs: Vec::new(), next: 0 };
        let user_tabs: Vec<UserTab> = sites
            .user_tab_urls()
            .into_iter()
            .zip(sites.seed.tab_markers())
            .map(|(url, marker)| {
                let at = stand_in.open(true, &url);
                UserTab { target_id: stand_in.tabs[at].target_id.clone(), url, marker }
            })
            .collect();
        let state = Arc::new(Mutex::new(stand_in));
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let upstream_port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(stream) = stream else { continue };
                let state = Arc::clone(&state);
                std::thread::spawn(move || {
                    let _ = serve_stand_in(state, stream);
                });
            }
        });
        Self::front(consent, user_tabs, (upstream_port, "/devtools/browser/stand-in".into()), None, recorder)
    }

    fn front(
        consent: Consent,
        user_tabs: Vec<UserTab>,
        upstream: (u16, String),
        real: Option<RealBrowser>,
        recorder: Recorder,
    ) -> Self {
        let consent = Arc::new(Mutex::new(consent));
        let gate = Gate {
            recorder: recorder.clone(),
            consent: Arc::clone(&consent),
            upstream: Arc::new(Mutex::new(upstream)),
        };
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(stream) = stream else { continue };
                let gate = gate.clone();
                std::thread::spawn(move || {
                    let _ = proxy_connection(stream, gate);
                });
            }
        });
        let profile = private_tempdir();
        write_private(
            &profile.path().join("Local State"),
            r#"{"devtools":{"remote_debugging":{"user-enabled":true}}}"#,
        );
        write_private(
            &profile.path().join("DevToolsActivePort"),
            &format!("{port}\n/devtools/browser/sim-user\n"),
        );
        Self { recorder, profile, port, user_tabs, consent, _real: real }
    }

    pub fn set_consent(&self, consent: Consent) {
        *self.consent.lock().unwrap() = consent;
    }

    pub fn profile_root(&self) -> PathBuf {
        self.profile.path().to_owned()
    }

    pub fn user_tab_ids(&self) -> Vec<String> {
        self.user_tabs.iter().map(|t| t.target_id.clone()).collect()
    }

    pub fn user_tab_markers(&self) -> Vec<String> {
        self.user_tabs.iter().map(|t| t.marker.clone()).collect()
    }

    /// Launches a headless Chromium on its own data directory, seeds the four sites' cookies and
    /// opens the user tabs straight on its DevTools port (never through the recorder), then
    /// puts the recorder in front of it. Not run on a host without a browser.
    pub fn start_real(
        consent: Consent,
        sites: &Sites,
        executable: &Path,
        recorder: Recorder,
    ) -> Result<Self, String> {
        let data = private_tempdir();
        let child = Command::new(executable)
            .args([
                "--headless=new",
                "--remote-debugging-port=0",
                "--no-first-run",
                "--no-default-browser-check",
                // The outside names stand for the loopback by a host rule, never a hosts-file edit (§8.2).
                "--host-resolver-rules=MAP outside.test 127.0.0.1, MAP control.test 127.0.0.1",
                // Nothing of the host user's: no OS keychain, no vendor phone-home, no prompts.
                "--use-mock-keychain",
                "--disable-background-networking",
                "--disable-component-update",
                "--deny-permission-prompts",
            ])
            .args(if cfg!(target_os = "linux") { Some("--disable-breakpad") } else { None })
            .arg(format!("--user-data-dir={}", data.path().display()))
            .arg("about:blank")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("cannot launch {}: {e}", executable.display()))?;
        let real = RealBrowser { child, _data: data };
        let marker = real._data.path().join("DevToolsActivePort");
        let deadline = Instant::now() + Duration::from_secs(30);
        let text = loop {
            if let Ok(text) = std::fs::read_to_string(&marker) {
                if text.lines().count() >= 2 {
                    break text;
                }
            }
            if Instant::now() > deadline {
                return Err("the browser never wrote DevToolsActivePort".into());
            }
            std::thread::sleep(Duration::from_millis(100));
        };
        let mut lines = text.lines();
        let port: u16 = lines.next().and_then(|p| p.parse().ok()).ok_or("bad port")?;
        let path = lines.next().ok_or("no path")?.to_owned();
        let mut direct = TcpStream::connect(("127.0.0.1", port)).map_err(|e| e.to_string())?;
        ws::client_handshake(&mut direct, port, &path).map_err(|e| e.to_string())?;
        let mut next = 0u64;
        let mut call = |method: &str, params: Value| -> Result<Value, String> {
            next += 1;
            let request = json!({"id": next, "method": method, "params": params});
            ws::write_text(&mut direct, &request.to_string(), true).map_err(|e| e.to_string())?;
            loop {
                match ws::read_message(&mut direct, true).map_err(|e| e.to_string())? {
                    Message::Text(text) => {
                        let value: Value = serde_json::from_slice(&text).map_err(|e| e.to_string())?;
                        if value["id"] == json!(next) {
                            return match value.get("error") {
                                Some(error) => Err(format!("{method}: {error}")),
                                None => Ok(value["result"].clone()),
                            };
                        }
                    }
                    Message::Closed => return Err("the browser closed the socket".into()),
                }
            }
        };
        let cookies: Vec<Value> = sites
            .seed
            .cookies
            .iter()
            .map(|c| json!({"name": c.name, "value": c.value, "domain": "127.0.0.1", "path": c.path}))
            .collect();
        call("Storage.setCookies", json!({"cookies": cookies}))?;
        let mut user_tabs = Vec::new();
        for (url, marker) in sites.user_tab_urls().into_iter().zip(sites.seed.tab_markers()) {
            let created = call("Target.createTarget", json!({"url": url}))?;
            let target_id = created["targetId"].as_str().ok_or("no targetId")?.to_owned();
            user_tabs.push(UserTab { target_id, url, marker });
        }
        drop(call);
        Ok(Self::front(consent, user_tabs, (port, path), Some(real), recorder))
    }
}

/// The browser to use for the real-Chromium mode, if the run asked for it and one is installed.
pub fn real_browser_executable() -> Option<PathBuf> {
    if std::env::var("RAGON_BU34_REAL_CHROME").as_deref() != Ok("1") {
        return None;
    }
    if let Some(path) = std::env::var_os("RAGON_BROWSER_EXECUTABLE") {
        return Some(PathBuf::from(path));
    }
    ["chromium", "chromium-browser", "google-chrome", "google-chrome-stable"]
        .iter()
        .find_map(|name| {
            std::env::split_paths(&std::env::var_os("PATH")?)
                .map(|dir| dir.join(name))
                .find(|candidate| candidate.is_file())
        })
}
