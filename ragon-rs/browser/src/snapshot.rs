//! Accessibility snapshots and references scoped to an agent-owned DevTools tab.

use serde_json::{Value, json};
use std::collections::HashMap;
use std::io;

pub const DEFAULT_MAX_TOKENS: usize = 4_000;
pub const STALE_REF: &str = "the page changed; take a snapshot";

/// The read-only DevTools requests needed to capture or revalidate a snapshot.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SnapshotQuery<'a> {
    Document,
    Tree { frame_id: &'a str },
    Node { backend_node_id: u32 },
}

impl SnapshotQuery<'_> {
    pub fn command(self) -> (&'static str, Value) {
        match self {
            Self::Document => ("Page.getFrameTree", json!({})),
            Self::Tree { frame_id } => {
                ("Accessibility.getFullAXTree", json!({"frameId": frame_id}))
            }
            Self::Node { backend_node_id } => (
                "Accessibility.getPartialAXTree",
                json!({"backendNodeId": backend_node_id, "fetchRelatives": false}),
            ),
        }
    }
}

/// A pruned accessibility tree and its output cap.
#[derive(Debug)]
pub struct Snapshot {
    pub text: String,
    pub max_tokens: usize,
    pub truncated: bool,
}

#[derive(Debug, Eq, PartialEq)]
struct Document {
    frame_id: String,
    loader_id: String,
}

impl Document {
    fn read(value: Value) -> io::Result<Self> {
        let frame = &value["frameTree"]["frame"];
        let key = |name: &str| {
            frame[name]
                .as_str()
                .filter(|value| !value.is_empty())
                .map(str::to_owned)
                .ok_or_else(|| invalid_tree("missing DevTools document identity"))
        };
        Ok(Self {
            frame_id: key("id")?,
            loader_id: key("loaderId")?,
        })
    }
}

struct Element {
    backend_node_id: u32,
    role: String,
    name: String,
}

struct TabSnapshot {
    document: Document,
    elements: HashMap<String, Element>,
}

/// One store per browser server session. Keys are the flattened DevTools session IDs of tabs
/// owned by the agent. Ref numbers are shared across tabs and never reused within the store.
#[derive(Default)]
pub struct Snapshots {
    last_ref: u64,
    tabs: HashMap<String, TabSnapshot>,
}

impl Snapshots {
    /// Capture the tab's root-document tree. The request function must return the CDP result
    /// for the supplied session ID. Publishing a snapshot replaces that tab's previous refs.
    pub fn capture(
        &mut self,
        session_id: &str,
        max_tokens: Option<usize>,
        mut request: impl FnMut(&str, SnapshotQuery<'_>) -> io::Result<Value>,
    ) -> io::Result<Snapshot> {
        let document = Document::read(request(session_id, SnapshotQuery::Document)?)?;
        let tree = request(
            session_id,
            SnapshotQuery::Tree {
                frame_id: &document.frame_id,
            },
        )?;
        if Document::read(request(session_id, SnapshotQuery::Document)?)? != document {
            return Err(stale_ref());
        }

        let (snapshot, elements) = self.render(&tree, &document, max_tokens)?;
        self.tabs
            .insert(session_id.to_owned(), TabSnapshot { document, elements });
        Ok(snapshot)
    }

    /// Drop references when the session is detached or its tab is closed.
    pub fn forget(&mut self, session_id: &str) {
        self.tabs.remove(session_id);
    }

    /// Resolve a live DOM node for a tool whose schema takes a ref without a label.
    pub fn resolve(
        &self,
        session_id: &str,
        reference: &str,
        request: impl FnMut(&str, SnapshotQuery<'_>) -> io::Result<Value>,
    ) -> io::Result<u32> {
        self.resolve_element(session_id, reference, None, request)
    }

    /// Resolve a click's DOM node only if its label matches the snapshot's accessible name.
    /// The caller must use the returned backend node ID on the same session.
    pub fn resolve_click(
        &self,
        session_id: &str,
        reference: &str,
        element: &str,
        request: impl FnMut(&str, SnapshotQuery<'_>) -> io::Result<Value>,
    ) -> io::Result<u32> {
        self.resolve_element(session_id, reference, Some(element), request)
    }

    fn resolve_element(
        &self,
        session_id: &str,
        reference: &str,
        label: Option<&str>,
        mut request: impl FnMut(&str, SnapshotQuery<'_>) -> io::Result<Value>,
    ) -> io::Result<u32> {
        let tab = self.tabs.get(session_id).ok_or_else(stale_ref)?;
        let element = tab.elements.get(reference).ok_or_else(stale_ref)?;
        if label.is_some_and(|label| label != element.name) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "element label does not match the accessible name in the snapshot",
            ));
        }

        if Document::read(request(session_id, SnapshotQuery::Document)?)? != tab.document {
            return Err(stale_ref());
        }
        let backend_node_id = element.backend_node_id;
        let tree = request(session_id, SnapshotQuery::Node { backend_node_id })
            .map_err(|_| stale_ref())?;
        let node = tree["nodes"]
            .as_array()
            .and_then(|nodes| nodes.first())
            .ok_or_else(stale_ref)?;
        if !is_visible(node, &tab.document)
            || backend_id(node) != Some(backend_node_id)
            || ax_string(node, "role") != Some(element.role.as_str())
            || accessible_name(node) != element.name
            || Document::read(request(session_id, SnapshotQuery::Document)?)? != tab.document
        {
            return Err(stale_ref());
        }
        Ok(backend_node_id)
    }

    fn render(
        &mut self,
        tree: &Value,
        document: &Document,
        max_tokens: Option<usize>,
    ) -> io::Result<(Snapshot, HashMap<String, Element>)> {
        let mut snapshot = Snapshot {
            text: String::new(),
            max_tokens: max_tokens.unwrap_or(DEFAULT_MAX_TOKENS),
            truncated: false,
        };
        let nodes = tree["nodes"]
            .as_array()
            .ok_or_else(|| invalid_tree("missing DevTools accessibility tree"))?;
        let Some(root) = nodes.first() else {
            return Ok((snapshot, HashMap::new()));
        };
        let root_id = root["nodeId"]
            .as_str()
            .ok_or_else(|| invalid_tree("missing DevTools accessibility root"))?;
        let mut by_id: HashMap<_, _> = nodes
            .iter()
            .filter_map(|node| Some((node["nodeId"].as_str()?, node)))
            .collect();
        let mut elements = HashMap::new();
        let mut stack = vec![(root_id, 0usize)];
        while let Some((id, depth)) = stack.pop() {
            // Removes consumed nodes so malformed links cannot cause repeats or loops.
            let Some(node) = by_id.remove(id) else {
                continue;
            };
            if !is_in_document(node, document) {
                continue;
            }
            let mut child_depth = depth;
            if let Some(role) = ax_string(node, "role")
                .filter(|role| is_visible(node, document) && keep_role(role, node))
            {
                let name = accessible_name(node);
                let label = Value::String(name.to_owned());
                let backend_node_id = backend_id(node);
                let next_ref = self
                    .last_ref
                    .checked_add(1)
                    .ok_or_else(|| io::Error::other("element reference space exhausted"))?;
                let reference = format!("e{next_ref}");
                let mut line = format!("{}{role} {label}", "  ".repeat(depth));
                if backend_node_id.is_some() {
                    line.push_str(&format!(" [ref={reference}]"));
                }
                line.push('\n');

                // Count UTF-8 bytes as a conservative cap for byte-level model tokenizers.
                // Keep lines whole, including their labels and refs.
                if line.len() > snapshot.max_tokens - snapshot.text.len() {
                    snapshot.truncated = true;
                } else {
                    snapshot.text.push_str(&line);
                    child_depth += 1;
                    if let Some(backend_node_id) = backend_node_id {
                        self.last_ref = next_ref;
                        elements.insert(
                            reference,
                            Element {
                                backend_node_id,
                                role: role.to_owned(),
                                name: name.to_owned(),
                            },
                        );
                    }
                }
            }
            if let Some(children) = node["childIds"].as_array() {
                stack.extend(
                    children
                        .iter()
                        .rev()
                        .filter_map(|child| Some((child.as_str()?, child_depth))),
                );
            }
        }
        Ok((snapshot, elements))
    }
}

fn is_visible(node: &Value, document: &Document) -> bool {
    node["ignored"] == false && is_in_document(node, document)
}

fn is_in_document(node: &Value, document: &Document) -> bool {
    match node.get("frameId") {
        Some(frame) => frame.as_str() == Some(&document.frame_id),
        None => true,
    }
}

fn backend_id(node: &Value) -> Option<u32> {
    u32::try_from(node["backendDOMNodeId"].as_u64()?)
        .ok()
        .filter(|id| *id != 0)
}

fn ax_string<'a>(node: &'a Value, field: &str) -> Option<&'a str> {
    node[field]["value"].as_str()
}

fn accessible_name(node: &Value) -> &str {
    // AX value and description can carry field contents. Only read the accessible name.
    ax_string(node, "name").unwrap_or_default()
}

fn keep_role(role: &str, node: &Value) -> bool {
    matches!(
        role,
        "alert"
            | "alertdialog"
            | "article"
            | "banner"
            | "button"
            | "cell"
            | "checkbox"
            | "columnheader"
            | "combobox"
            | "complementary"
            | "contentinfo"
            | "dialog"
            | "document"
            | "form"
            | "grid"
            | "gridcell"
            | "heading"
            | "image"
            | "link"
            | "list"
            | "listbox"
            | "listitem"
            | "log"
            | "main"
            | "menu"
            | "menubar"
            | "menuitem"
            | "menuitemcheckbox"
            | "menuitemradio"
            | "navigation"
            | "option"
            | "paragraph"
            | "radio"
            | "radiogroup"
            | "region"
            | "row"
            | "rowheader"
            | "scrollbar"
            | "search"
            | "searchbox"
            | "slider"
            | "spinbutton"
            | "StaticText"
            | "status"
            | "switch"
            | "tab"
            | "table"
            | "tablist"
            | "tabpanel"
            | "textbox"
            | "toolbar"
            | "tree"
            | "treegrid"
            | "treeitem"
            | "DisclosureTriangle"
            | "ListMarker"
            | "LabelText"
            | "menuListPopup"
            | "menuListOption"
    ) || (role == "generic"
        && node["properties"].as_array().is_some_and(|properties| {
            properties.iter().any(|property| {
                property["name"] == "focusable" && property["value"]["value"] == true
            })
        }))
}

fn invalid_tree(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

fn stale_ref() -> io::Error {
    io::Error::new(io::ErrorKind::NotFound, STALE_REF)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn document(loader: &str) -> Value {
        json!({"frameTree": {"frame": {"id": "frame", "loaderId": loader}}})
    }

    fn node(id: u32, role: &str, name: &str, children: &[&str]) -> Value {
        json!({
            "nodeId": id.to_string(), "backendDOMNodeId": id,
            "ignored": false, "role": {"value": role}, "name": {"value": name},
            "childIds": children,
        })
    }

    fn request(
        expected_session: &str,
        loader: &str,
        nodes: Vec<Value>,
    ) -> impl FnMut(&str, SnapshotQuery<'_>) -> io::Result<Value> {
        move |session, query| {
            assert_eq!(session, expected_session);
            Ok(match query {
                SnapshotQuery::Document => document(loader),
                SnapshotQuery::Tree { frame_id } => {
                    assert_eq!(frame_id, "frame");
                    json!({"nodes": nodes})
                }
                SnapshotQuery::Node { backend_node_id } => json!({
                    "nodes": nodes.iter().filter(|node| backend_id(node) == Some(backend_node_id))
                        .collect::<Vec<_>>(),
                }),
            })
        }
    }

    fn fixture(button_name: &str) -> Vec<Value> {
        vec![
            node(1, "RootWebArea", "Fixture", &["2"]),
            node(2, "main", "", &["3"]),
            node(3, "button", button_name, &[]),
        ]
    }

    #[test]
    fn prunes_in_tree_order_and_emits_only_complete_refs_and_labels() {
        let mut hidden = node(5, "button", "Hidden", &[]);
        hidden["ignored"] = json!(true);
        let mut textbox = node(6, "textbox", "Account code", &[]);
        textbox["value"] = json!({"value": "secret-text-value"});
        let mut foreign = node(7, "button", "Another document", &[]);
        foreign["frameId"] = json!("foreign");
        let fixture = vec![
            node(1, "RootWebArea", "Fixture", &["2", "6", "7"]),
            node(2, "generic", "Layout only", &["3", "4", "5"]),
            node(4, "StaticText", "Café", &[]),
            node(3, "heading", "Hello", &[]),
            hidden,
            textbox,
            foreign,
        ];

        let mut snapshots = Snapshots::default();
        let snapshot = snapshots
            .capture("tab", None, request("tab", "doc", fixture.clone()))
            .unwrap();
        assert_eq!(snapshot.max_tokens, 4_000);
        assert!(!snapshot.truncated);
        assert_eq!(
            snapshot.text,
            "heading \"Hello\" [ref=e1]\nStaticText \"Café\" [ref=e2]\ntextbox \"Account code\" [ref=e3]\n"
        );

        let cap = "heading \"Hello\" [ref=e4]\nStaticText \"Café\" [ref=e5]\n".len() - 1;
        let short = snapshots
            .capture("tab", Some(cap), request("tab", "doc", fixture.clone()))
            .unwrap();
        assert_eq!(short.max_tokens, cap);
        assert!(short.truncated);
        assert_eq!(short.text, "heading \"Hello\" [ref=e4]\n");
        assert_eq!(
            snapshots
                .resolve("tab", "e5", |_, _| unreachable!())
                .unwrap_err()
                .to_string(),
            STALE_REF
        );
        let empty = snapshots
            .capture("tab", Some(0), request("tab", "doc", fixture))
            .unwrap();
        assert!(empty.text.is_empty() && empty.truncated);
        assert_eq!(
            snapshots
                .resolve("tab", "e4", |_, _| unreachable!())
                .unwrap_err()
                .to_string(),
            STALE_REF
        );
    }

    #[test]
    fn stale_and_foreign_refs_fail_before_querying_and_never_alias() {
        let mut snapshots = Snapshots::default();
        let nodes = fixture("Save");
        for tab in ["left", "right", "left"] {
            snapshots
                .capture(tab, None, request(tab, "doc", nodes.clone()))
                .unwrap();
        }
        let no_query = |_: &str, _: SnapshotQuery<'_>| unreachable!();
        for (tab, reference) in [
            ("left", "e2"),
            ("left", "e4"),
            ("right", "e6"),
            ("left", "e999"),
        ] {
            assert_eq!(
                snapshots
                    .resolve_click(tab, reference, "Save", no_query)
                    .unwrap_err()
                    .to_string(),
                STALE_REF
            );
        }
        assert_eq!(
            snapshots
                .resolve_click(
                    "right",
                    "e4",
                    "Save",
                    request("right", "doc", nodes.clone())
                )
                .unwrap(),
            3,
        );
        snapshots.forget("right");
        assert_eq!(
            snapshots
                .resolve("right", "e4", no_query)
                .unwrap_err()
                .to_string(),
            STALE_REF
        );
        assert_eq!(
            snapshots
                .resolve("left", "e6", request("left", "doc", nodes))
                .unwrap(),
            3,
        );
    }

    #[test]
    fn clicks_require_the_exact_snapshot_name_and_reject_live_changes() {
        let name = "Save \"draft\"\nnow";
        let mut snapshots = Snapshots::default();
        let nodes = fixture(name);
        let snap = snapshots
            .capture("tab", None, request("tab", "doc", nodes.clone()))
            .unwrap();
        assert!(
            snap.text
                .contains(r#"button "Save \"draft\"\nnow" [ref=e2]"#)
        );
        for label in ["Save", "save \"draft\"\nnow", "Save \"draft\" now", ""] {
            let mismatch = snapshots
                .resolve_click("tab", "e2", label, |_, _| unreachable!())
                .unwrap_err();
            assert_eq!(
                mismatch.to_string(),
                "element label does not match the accessible name in the snapshot"
            );
        }
        assert_eq!(
            snapshots
                .resolve_click("tab", "e2", name, request("tab", "doc", nodes.clone()))
                .unwrap(),
            3
        );

        for (loader, current) in [
            ("new-document", nodes.clone()),
            ("doc", fixture("Delete")),
            ("doc", vec![node(4, "button", name, &[])]),
            ("doc", vec![node(3, "link", name, &[])]),
        ] {
            assert_eq!(
                snapshots
                    .resolve_click("tab", "e2", name, request("tab", loader, current))
                    .unwrap_err()
                    .to_string(),
                STALE_REF,
            );
        }
        assert_eq!(
            snapshots
                .resolve_click("tab", "e2", name, |_, query| match query {
                    SnapshotQuery::Document => Ok(document("doc")),
                    SnapshotQuery::Node { .. } => Err(io::Error::other("no node found")),
                    _ => unreachable!(),
                })
                .unwrap_err()
                .to_string(),
            STALE_REF,
        );
    }

    #[test]
    fn rejects_navigation_during_capture_or_live_validation() {
        let mut snapshots = Snapshots::default();
        let nodes = fixture("Save");
        snapshots
            .capture("tab", None, request("tab", "old", nodes.clone()))
            .unwrap();
        let mut loader = "old";
        assert_eq!(
            snapshots
                .capture("tab", None, |_, query| match query {
                    SnapshotQuery::Tree { .. } => {
                        loader = "new";
                        Ok(json!({"nodes": nodes}))
                    }
                    SnapshotQuery::Document => Ok(document(loader)),
                    _ => unreachable!(),
                })
                .unwrap_err()
                .to_string(),
            STALE_REF,
        );
        let mut loader = "old";
        assert_eq!(
            snapshots
                .resolve_click("tab", "e2", "Save", |_, query| match query {
                    SnapshotQuery::Document => Ok(document(loader)),
                    SnapshotQuery::Node { backend_node_id: 3 } => {
                        loader = "new";
                        Ok(json!({"nodes": [nodes[2]]}))
                    }
                    _ => unreachable!(),
                })
                .unwrap_err()
                .to_string(),
            STALE_REF,
        );
    }
}
