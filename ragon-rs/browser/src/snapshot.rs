//! Accessibility snapshots and references scoped to an agent-owned DevTools tab.

use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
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
                json!({"backendNodeId": backend_node_id, "fetchRelatives": true}),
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
    pub(crate) rendered_refs: usize,
}

#[derive(Debug, Eq, PartialEq)]
pub(crate) struct Document {
    pub(crate) frame_id: String,
    pub(crate) loader_id: String,
}

impl Document {
    fn read(frame: &Value) -> io::Result<Self> {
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

pub(crate) fn read_documents(value: Value) -> io::Result<Vec<Document>> {
    let mut documents = Vec::new();
    let mut frames = vec![&value["frameTree"]];
    while let Some(tree) = frames.pop() {
        documents.push(Document::read(&tree["frame"])?);
        if let Some(children) = tree["childFrames"].as_array() {
            frames.extend(children.iter().rev());
        }
    }
    Ok(documents)
}

struct Element {
    document_index: usize,
    backend_node_id: u32,
    role: String,
    name: String,
}

struct TabSnapshot {
    documents: Vec<Document>,
    elements: HashMap<String, Element>,
}

impl TabSnapshot {
    fn contains_document(&self, document_index: usize, current: &[Document]) -> bool {
        current.first() == self.documents.first()
            && current.contains(&self.documents[document_index])
    }
}

/// One store per browser server session. Keys are the flattened DevTools session IDs of tabs
/// owned by the agent. Ref numbers are shared across tabs and never reused within the store.
#[derive(Default)]
pub struct Snapshots {
    last_ref: u64,
    tabs: HashMap<String, TabSnapshot>,
}

impl Snapshots {
    /// Capture the frame documents exposed by the owned tab's DevTools session. The request
    /// function must return the CDP result for that session. Publishing replaces its refs.
    pub fn capture(
        &mut self,
        session_id: &str,
        max_tokens: Option<usize>,
        mut request: impl FnMut(&str, SnapshotQuery<'_>) -> io::Result<Value>,
    ) -> io::Result<Snapshot> {
        let documents = read_documents(request(session_id, SnapshotQuery::Document)?)?;
        let mut snapshot = Snapshot {
            text: String::new(),
            max_tokens: max_tokens.unwrap_or(DEFAULT_MAX_TOKENS),
            truncated: false,
            rendered_refs: 0,
        };
        let mut elements = HashMap::new();
        for (index, document) in documents.iter().enumerate() {
            let tree = request(
                session_id,
                SnapshotQuery::Tree {
                    frame_id: &document.frame_id,
                },
            )?;
            self.render(&tree, document, index, &mut snapshot, &mut elements)?;
        }
        if read_documents(request(session_id, SnapshotQuery::Document)?)? != documents {
            return Err(stale_ref());
        }

        self.tabs.insert(
            session_id.to_owned(),
            TabSnapshot {
                documents,
                elements,
            },
        );
        Ok(snapshot)
    }

    /// Drop references when the session is detached or its tab is closed.
    pub fn forget(&mut self, session_id: &str) {
        self.tabs.remove(session_id);
    }

    /// Find elements whose accessible name or role matches `needle` (case-insensitive),
    /// returning matching lines with ancestor and neighbor surroundings and live refs.
    pub fn find(
        &mut self,
        session_id: &str,
        needle: &str,
        max_tokens: Option<usize>,
        mut request: impl FnMut(&str, SnapshotQuery<'_>) -> io::Result<Value>,
    ) -> io::Result<Snapshot> {
        let needle_lower = needle.trim().to_lowercase();
        if needle_lower.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "find text must not be empty",
            ));
        }
        let documents = read_documents(request(session_id, SnapshotQuery::Document)?)?;
        let mut snapshot = Snapshot {
            text: String::new(),
            max_tokens: max_tokens.unwrap_or(DEFAULT_MAX_TOKENS),
            truncated: false,
            rendered_refs: 0,
        };
        let same_documents = self
            .tabs
            .get(session_id)
            .is_some_and(|tab| tab.documents == documents);
        let mut elements = if same_documents {
            self.tabs
                .get(session_id)
                .map(|tab| {
                    tab.elements
                        .iter()
                        .map(|(k, v)| {
                            (
                                k.clone(),
                                Element {
                                    document_index: v.document_index,
                                    backend_node_id: v.backend_node_id,
                                    role: v.role.clone(),
                                    name: v.name.clone(),
                                },
                            )
                        })
                        .collect()
                })
                .unwrap_or_default()
        } else {
            HashMap::new()
        };
        let mut existing_refs: HashMap<(usize, u32), String> = elements
            .iter()
            .map(|(reference, elem)| {
                (
                    (elem.document_index, elem.backend_node_id),
                    reference.clone(),
                )
            })
            .collect();

        struct FlatEntry {
            document_index: usize,
            depth: usize,
            parent_entry: Option<usize>,
            role: String,
            name: String,
            backend_node_id: Option<u32>,
        }

        let mut entries: Vec<FlatEntry> = Vec::new();
        for (doc_index, document) in documents.iter().enumerate() {
            let tree = request(
                session_id,
                SnapshotQuery::Tree {
                    frame_id: &document.frame_id,
                },
            )?;
            let nodes = tree["nodes"]
                .as_array()
                .ok_or_else(|| invalid_tree("missing DevTools accessibility tree"))?;
            let Some(root) = nodes.first() else {
                continue;
            };
            if root["frameId"].as_str() != Some(&document.frame_id) {
                return Err(invalid_tree(
                    "DevTools accessibility root belongs to an unknown document",
                ));
            }
            let root_id = root["nodeId"]
                .as_str()
                .ok_or_else(|| invalid_tree("missing DevTools accessibility root"))?;
            let names = NameTree::new(nodes);
            let mut seen = HashSet::new();
            let mut stack: Vec<(&str, usize, Option<usize>)> = vec![(root_id, 0, None)];
            while let Some((id, depth, parent_entry)) = stack.pop() {
                let Some(&node) = names.by_id.get(id) else {
                    continue;
                };
                if !seen.insert(id) || !is_in_document(node, document) {
                    continue;
                }
                let role = ax_string(node, "role");
                let editable = has_editable_value(node);
                let mut child_depth = depth;
                let mut child_parent = parent_entry;
                if let Some(role) = role.filter(|role| {
                    node["ignored"] == false
                        && !(editable && matches!(*role, "StaticText" | "InlineTextBox"))
                        && keep_role(role, node)
                }) {
                    let name = names.accessible_name(node);
                    let entry_index = entries.len();
                    entries.push(FlatEntry {
                        document_index: doc_index,
                        depth,
                        parent_entry,
                        role: role.to_owned(),
                        name: name.to_owned(),
                        backend_node_id: backend_id(node),
                    });
                    child_depth += 1;
                    child_parent = Some(entry_index);
                }
                if !editable && let Some(children) = node["childIds"].as_array() {
                    stack.extend(
                        children
                            .iter()
                            .rev()
                            .filter_map(|child| Some((child.as_str()?, child_depth, child_parent))),
                    );
                }
            }
        }

        let mut included = vec![false; entries.len()];
        for (idx, entry) in entries.iter().enumerate() {
            if entry.name.to_lowercase().contains(&needle_lower)
                || entry.role.to_lowercase().contains(&needle_lower)
            {
                included[idx] = true;
                let mut anc = entry.parent_entry;
                while let Some(p) = anc {
                    included[p] = true;
                    anc = entries[p].parent_entry;
                }
                if idx > 0 && entries[idx - 1].document_index == entry.document_index {
                    included[idx - 1] = true;
                }
                if idx + 1 < entries.len()
                    && entries[idx + 1].document_index == entry.document_index
                {
                    included[idx + 1] = true;
                }
            }
        }

        for (idx, entry) in entries.iter().enumerate() {
            if !included[idx] {
                continue;
            }
            let label = Value::String(entry.name.clone());
            let mut assigned_ref = None;
            let mut line = format!("{}{} {label}", "  ".repeat(entry.depth), entry.role);
            if let Some(backend_node_id) = entry.backend_node_id {
                let reference = if let Some(existing) =
                    existing_refs.get(&(entry.document_index, backend_node_id))
                {
                    existing.clone()
                } else {
                    let next_ref = self
                        .last_ref
                        .checked_add(1)
                        .ok_or_else(|| io::Error::other("element reference space exhausted"))?;
                    format!("e{next_ref}")
                };
                line.push_str(&format!(" [ref={reference}]"));
                assigned_ref = Some((backend_node_id, reference));
            }
            line.push('\n');
            if line.len() > snapshot.max_tokens - snapshot.text.len() {
                snapshot.truncated = true;
            } else {
                snapshot.text.push_str(&line);
                if let Some((backend_node_id, reference)) = assigned_ref
                    && !existing_refs.contains_key(&(entry.document_index, backend_node_id))
                {
                    self.last_ref += 1;
                    existing_refs
                        .insert((entry.document_index, backend_node_id), reference.clone());
                    elements.insert(
                        reference,
                        Element {
                            document_index: entry.document_index,
                            backend_node_id,
                            role: entry.role.clone(),
                            name: entry.name.clone(),
                        },
                    );
                }
            }
        }

        if read_documents(request(session_id, SnapshotQuery::Document)?)? != documents {
            return Err(stale_ref());
        }
        self.tabs.insert(
            session_id.to_owned(),
            TabSnapshot {
                documents,
                elements,
            },
        );
        Ok(snapshot)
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

        let current = read_documents(request(session_id, SnapshotQuery::Document)?)?;
        if !tab.contains_document(element.document_index, &current) {
            return Err(stale_ref());
        }
        let backend_node_id = element.backend_node_id;
        let tree = request(session_id, SnapshotQuery::Node { backend_node_id })
            .map_err(|_| stale_ref())?;
        let nodes = tree["nodes"].as_array().ok_or_else(stale_ref)?;
        let node = nodes.first().ok_or_else(stale_ref)?;
        let document = &tab.documents[element.document_index];
        if node["ignored"] != false
            || backend_id(node) != Some(backend_node_id)
            || ax_string(node, "role") != Some(element.role.as_str())
            || !has_document_root(node, nodes, document)
        {
            return Err(stale_ref());
        }
        // A partial AX tree can omit the label or an embedded control. Use the same
        // frame evidence as capture when the partial result omits part of the tree.
        let names = NameTree::new(nodes);
        if literal_or_value_name(node).is_some() || names.complete_for(node) {
            if names.accessible_name(node) != element.name {
                return Err(stale_ref());
            }
        } else {
            let frame = request(
                session_id,
                SnapshotQuery::Tree {
                    frame_id: &document.frame_id,
                },
            )
            .map_err(|_| stale_ref())?;
            let nodes = frame["nodes"].as_array().ok_or_else(stale_ref)?;
            let node = nodes
                .iter()
                .find(|node| backend_id(node) == Some(backend_node_id))
                .ok_or_else(stale_ref)?;
            if node["ignored"] != false
                || ax_string(node, "role") != Some(element.role.as_str())
                || !has_document_root(node, nodes, document)
                || NameTree::new(nodes).accessible_name(node) != element.name
            {
                return Err(stale_ref());
            }
        }
        let current = read_documents(request(session_id, SnapshotQuery::Document)?)?;
        if !tab.contains_document(element.document_index, &current) {
            return Err(stale_ref());
        }
        Ok(backend_node_id)
    }

    fn render(
        &mut self,
        tree: &Value,
        document: &Document,
        document_index: usize,
        snapshot: &mut Snapshot,
        elements: &mut HashMap<String, Element>,
    ) -> io::Result<()> {
        let nodes = tree["nodes"]
            .as_array()
            .ok_or_else(|| invalid_tree("missing DevTools accessibility tree"))?;
        let Some(root) = nodes.first() else {
            return Ok(());
        };
        if root["frameId"].as_str() != Some(&document.frame_id) {
            return Err(invalid_tree(
                "DevTools accessibility root belongs to an unknown document",
            ));
        }
        let root_id = root["nodeId"]
            .as_str()
            .ok_or_else(|| invalid_tree("missing DevTools accessibility root"))?;
        let names = NameTree::new(nodes);
        let mut seen = HashSet::new();
        let mut stack = vec![(root_id, 0usize)];
        while let Some((id, depth)) = stack.pop() {
            let Some(&node) = names.by_id.get(id) else {
                continue;
            };
            if !seen.insert(id) || !is_in_document(node, document) {
                continue;
            }
            let role = ax_string(node, "role");
            let editable = has_editable_value(node);
            let mut child_depth = depth;
            if let Some(role) = role.filter(|role| {
                node["ignored"] == false
                    && !(editable && matches!(*role, "StaticText" | "InlineTextBox"))
                    && keep_role(role, node)
            }) {
                let name = names.accessible_name(node);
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
                        snapshot.rendered_refs += 1;
                        self.last_ref = next_ref;
                        elements.insert(
                            reference,
                            Element {
                                document_index,
                                backend_node_id,
                                role: role.to_owned(),
                                name: name.to_owned(),
                            },
                        );
                    }
                }
            }
            // Chromium can repeat the value as named AX nodes inside a text control,
            // including through ignored wrappers. Keep the control and prune its subtree.
            if !editable && let Some(children) = node["childIds"].as_array() {
                stack.extend(
                    children
                        .iter()
                        .rev()
                        .filter_map(|child| Some((child.as_str()?, child_depth))),
                );
            }
        }
        Ok(())
    }
}

fn has_document_root<'a>(mut node: &'a Value, nodes: &'a [Value], document: &Document) -> bool {
    // Chromium sets frameId on AX roots. Follow parent IDs from the matched node so a
    // sibling, a missing parent, or a root from a different active document cannot validate it.
    let mut by_id: HashMap<_, _> = nodes
        .iter()
        .filter_map(|node| Some((node["nodeId"].as_str()?, node)))
        .collect();
    loop {
        if !is_in_document(node, document) {
            return false;
        }
        let Some(parent) = node.get("parentId") else {
            return node["frameId"].as_str() == Some(&document.frame_id);
        };
        let Some(ancestor) = parent.as_str().and_then(|id| by_id.remove(id)) else {
            return false;
        };
        node = ancestor;
    }
}

pub(crate) fn is_in_document(node: &Value, document: &Document) -> bool {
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

pub(crate) fn ax_string<'a>(node: &'a Value, field: &str) -> Option<&'a str> {
    node[field]["value"].as_str()
}

/// Whether `node` holds a value the page typed or filled in, whose AX subtree must not be read:
/// text boxes and `spinbutton` sub-fields (a `type=month` or number control), a control Chromium
/// marks `protected` (a password, whatever its role), an editable text control, and a read-only
/// `combobox` (a script can set `readOnly` after an autofill, which hides `editable`).
/// Mark every AX node whose DOM node is a secret control (a card number, a one-time code, a
/// password, an expiry `type=month`, whatever its role or `readonly` state) as `protected`, so
/// the page's own value text under it is pruned like a password's: `browser_snapshot`,
/// `browser_find` and `browser_read` all read the tree through [`has_editable_value`].
pub(crate) fn mark_secret_nodes(
    mut tree: Value,
    query: SnapshotQuery<'_>,
    secrets: &HashSet<u32>,
) -> Value {
    if secrets.is_empty() || !matches!(query, SnapshotQuery::Tree { .. }) {
        return tree;
    }
    if let Some(nodes) = tree["nodes"].as_array_mut() {
        for node in nodes {
            let secret = node["backendDOMNodeId"]
                .as_u64()
                .and_then(|id| u32::try_from(id).ok())
                .is_some_and(|id| secrets.contains(&id));
            if !secret {
                continue;
            }
            let mark = json!({"name": "protected", "value": {"type": "boolean", "value": true}});
            match node["properties"].as_array_mut() {
                Some(properties) => properties.push(mark),
                None => node["properties"] = json!([mark]),
            }
        }
    }
    tree
}

pub(crate) fn has_editable_value(node: &Value) -> bool {
    let role = ax_string(node, "role");
    matches!(role, Some("textbox" | "searchbox" | "spinbutton"))
        || node["properties"].as_array().is_some_and(|properties| {
            properties.iter().any(|property| {
                let truthy = || property["value"]["value"].as_bool() == Some(true);
                match property["name"].as_str() {
                    Some("editable") => {
                        matches!(ax_string(property, "value"), Some("plaintext" | "richtext"))
                    }
                    Some("protected") => truthy(),
                    Some("readonly") => role == Some("combobox") && truthy(),
                    _ => false,
                }
            })
        })
}

// CDP can flatten a label containing a text field into the name of a different
// control. With editors present, accept literal labels and text that can be traced
// to ordinary StaticText nodes outside every editable subtree.
pub(crate) struct NameTree<'a> {
    pub(crate) by_id: HashMap<&'a str, &'a Value>,
    by_backend: HashMap<u32, &'a Value>,
    editable: HashSet<&'a str>,
}

impl<'a> NameTree<'a> {
    pub(crate) fn new(nodes: &'a [Value]) -> Self {
        let by_id: HashMap<_, _> = nodes
            .iter()
            .filter_map(|node| Some((node["nodeId"].as_str()?, node)))
            .collect();
        let by_backend = nodes
            .iter()
            .filter_map(|node| Some((backend_id(node)?, node)))
            .collect();
        let mut editable = HashSet::new();
        let mut pending: Vec<_> = nodes
            .iter()
            .filter(|node| has_editable_value(node))
            .collect();
        while let Some(node) = pending.pop() {
            if let Some(id) = node["nodeId"].as_str()
                && editable.insert(id)
            {
                pending.extend(child_ids(node).filter_map(|id| by_id.get(id).copied()));
            }
        }
        Self {
            by_id,
            by_backend,
            editable,
        }
    }

    fn complete_for(&self, node: &Value) -> bool {
        self.by_id
            .values()
            .all(|n| child_ids(n).all(|id| self.by_id.contains_key(id)))
            && name_sources(node)
                .flat_map(related_labels)
                .flatten()
                .all(|label| backend_id(label).is_some_and(|id| self.by_backend.contains_key(&id)))
    }

    pub(crate) fn accessible_name(&self, node: &'a Value) -> &'a str {
        let name = ax_string(node, "name").unwrap_or_default();
        if let Some(label) = literal_or_value_name(node) {
            return label;
        }
        let mut from_label = false;
        for source in name_sources(node) {
            let mut labels = related_labels(source).peekable();
            if source["type"] == "relatedElement"
                && source.get("value").is_some()
                && labels.peek().is_none()
            {
                return "";
            }
            for related in labels {
                let roots: Option<Vec<_>> = related
                    .iter()
                    .map(|r| self.by_backend.get(&backend_id(r)?).copied())
                    .collect();
                if !roots.is_some_and(|roots| self.plain_text_matches(roots, name)) {
                    return "";
                }
                from_label = true;
            }
        }
        if name.is_empty()
            || from_label
            || self.editable.is_empty()
            || self.plain_text_matches(vec![node], name)
        {
            name
        } else {
            ""
        }
    }

    fn plain_text_matches(&self, mut pending: Vec<&'a Value>, name: &str) -> bool {
        let mut seen = HashSet::new();
        let mut text = Vec::new();
        pending.reverse();
        while let Some(node) = pending.pop() {
            let Some(id) = node["nodeId"].as_str() else {
                return false;
            };
            if self.editable.contains(id) || !seen.insert(id) {
                return false;
            }
            if let Some(label) = literal_or_value_name(node) {
                if label.is_empty() {
                    return false;
                }
                text.push(label);
            } else if ax_string(node, "role") == Some("StaticText") {
                text.push(ax_string(node, "name").unwrap_or_default());
            } else {
                for child in child_ids(node).rev() {
                    let Some(child) = self.by_id.get(child) else {
                        return false;
                    };
                    pending.push(child);
                }
            }
        }
        text.iter()
            .flat_map(|part| part.split_whitespace())
            .eq(name.split_whitespace())
    }
}

// These sources identify the name without consulting the rest of the AX tree.
fn literal_or_value_name(node: &Value) -> Option<&str> {
    let name = ax_string(node, "name")?;
    // Submit and image inputs can have authored captions on non-editable buttons.
    let caption_button = ax_string(node, "role") == Some("button") && !has_editable_value(node);
    let mut literal = None;
    for source in name_sources(node) {
        let attribute = source["attribute"].as_str();
        if attribute == Some("value") && !caption_button {
            return Some("");
        }
        let authored_attribute = match attribute {
            Some("aria-label" | "title" | "placeholder" | "aria-placeholder") => true,
            Some("value" | "alt") => caption_button,
            _ => false,
        };
        if authored_attribute
            && matches!(source["type"].as_str(), Some("attribute" | "placeholder"))
            && ax_string(source, "value") == Some(name)
        {
            literal = Some(name);
        }
    }
    literal
}

fn name_sources(node: &Value) -> impl Iterator<Item = &Value> {
    node["name"]["sources"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|s| s["superseded"] != true && s["invalid"] != true)
}

fn related_labels(source: &Value) -> impl Iterator<Item = &Vec<Value>> {
    ["value", "attributeValue", "nativeSourceValue"]
        .into_iter()
        .filter_map(|field| source[field]["relatedNodes"].as_array())
}

pub(crate) fn child_ids(node: &Value) -> impl DoubleEndedIterator<Item = &str> {
    node["childIds"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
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
            | "ColorWell"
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
    ) || (role != "RootWebArea"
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

    #[test]
    fn nodes_of_secret_dom_controls_are_marked_protected() {
        let tree = json!({"nodes": [
            {"nodeId": "1", "backendDOMNodeId": 7, "role": {"value": "combobox"}},
            {"nodeId": "2", "backendDOMNodeId": 8, "role": {"value": "button"}, "properties": []},
        ]});
        let secrets: HashSet<u32> = [7].into();
        let marked = mark_secret_nodes(
            tree.clone(),
            SnapshotQuery::Tree { frame_id: "f" },
            &secrets,
        );
        assert!(has_editable_value(&marked["nodes"][0]));
        assert!(!has_editable_value(&marked["nodes"][1]));
        // Only trees are touched.
        let same = mark_secret_nodes(tree.clone(), SnapshotQuery::Document, &secrets);
        assert_eq!(same, tree);
    }

    #[test]
    fn spinbutton_protected_and_readonly_combobox_values_are_never_read() {
        let node = |role: &str, props: Value| json!({"role": {"value": role}, "properties": props});
        assert!(has_editable_value(&node("spinbutton", json!([]))));
        assert!(has_editable_value(&node(
            "combobox",
            json!([{"name": "protected", "value": {"value": true}}])
        )));
        assert!(has_editable_value(&node(
            "combobox",
            json!([{"name": "readonly", "value": {"value": true}}])
        )));
        // Ordinary controls stay readable.
        assert!(!has_editable_value(&node("button", json!([]))));
        assert!(!has_editable_value(&node(
            "link",
            json!([{"name": "readonly", "value": {"value": true}}])
        )));
        assert!(!has_editable_value(&node(
            "combobox",
            json!([{"name": "protected", "value": {"value": false}}])
        )));
    }

    fn node(id: u32, role: &str, name: &str, children: &[&str]) -> Value {
        json!({
            "nodeId": id.to_string(), "backendDOMNodeId": id,
            "ignored": false, "role": {"value": role}, "name": {"value": name},
            "childIds": children,
        })
    }

    fn labeled_node(id: u32, role: &str, name: &str, children: &[&str]) -> Value {
        let mut n = node(id, role, name, children);
        n["name"]["sources"] = json!([{"type": "attribute", "attribute": "aria-label",
            "value": {"type": "computedString", "value": name}}]);
        n
    }

    fn root(id: u32, frame: &str, children: &[&str]) -> Value {
        let mut root = node(id, "RootWebArea", "Fixture", children);
        root["frameId"] = json!(frame);
        root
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
                        .chain(nodes.iter().filter(|node| backend_id(node) != Some(backend_node_id)))
                        .collect::<Vec<_>>(),
                }),
            })
        }
    }

    fn fixture(button_name: &str) -> Vec<Value> {
        let mut main = node(2, "main", "", &["3"]);
        main["parentId"] = json!("1");
        let mut button = node(3, "button", button_name, &[]);
        button["parentId"] = json!("2");
        vec![root(1, "frame", &["2"]), main, button]
    }

    #[test]
    fn prunes_in_tree_order_and_emits_only_complete_refs_and_labels() {
        let mut hidden = node(5, "button", "Hidden", &[]);
        hidden["ignored"] = json!(true);
        let mut textbox = labeled_node(6, "textbox", "Account code", &["8"]);
        textbox["value"] = json!({"value": "secret-text-value"});
        let mut foreign = node(7, "button", "Another document", &[]);
        foreign["frameId"] = json!("foreign");
        let fixture = vec![
            root(1, "frame", &["2", "6", "7"]),
            node(2, "generic", "Layout only", &["3", "4", "5"]),
            node(4, "StaticText", "Café", &[]),
            labeled_node(3, "heading", "Hello", &[]),
            hidden,
            textbox,
            foreign,
            node(8, "generic", "", &["9"]),
            node(9, "StaticText", "secret-text-value", &[]),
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
    fn editable_controls_keep_labels_and_refs_but_hide_value_descendants() {
        let mut nodes = vec![root(1, "frame", &["2", "6", "10", "14", "18", "20"])];
        for (id, role, label, value, editable) in [
            (2, "textbox", "Password", "••••", "plaintext"),
            (6, "combobox", "City", "private draft city", "plaintext"),
            (
                10,
                "textbox",
                "Notes",
                "private multiline draft",
                "plaintext",
            ),
            (14, "generic", "Message", "private rich draft", "richtext"),
        ] {
            let editable =
                json!({"name": "editable", "value": {"type": "token", "value": editable}});
            let mut field = labeled_node(id, role, label, &[&(id + 1).to_string()]);
            field["value"] = json!({"value": value});
            field["properties"] = json!([
                {"name": "focusable", "value": {"value": true}},
                editable,
            ]);
            field["parentId"] = json!("1");
            let mut wrapper = node(id + 1, "generic", "", &[&(id + 2).to_string()]);
            wrapper["ignored"] = json!(true);
            wrapper["parentId"] = json!(id.to_string());
            let mut text = node(id + 2, "StaticText", value, &[&(id + 3).to_string()]);
            text["properties"] = json!([editable]);
            text["parentId"] = json!((id + 1).to_string());
            let mut line = node(id + 3, "InlineTextBox", value, &[]);
            line["parentId"] = json!((id + 2).to_string());
            nodes.extend([field, wrapper, text, line]);
        }
        // Select-only comboboxes still expose their options. An editing host whose name
        // comes from its own contents keeps its role and ref with an empty label.
        let mut host = node(20, "button", "private host contents", &[]);
        host["properties"] = json!([{"name": "editable", "value": {"value": "richtext"}}]);
        host["name"]["sources"] = json!([{"type": "contents"}]);
        host["parentId"] = json!("1");
        nodes.extend([
            labeled_node(18, "combobox", "Country", &["19"]),
            labeled_node(19, "option", "Portugal", &[]),
            host,
        ]);
        let mut snapshots = Snapshots::default();
        let snapshot = snapshots
            .capture("tab", None, request("tab", "doc", nodes.clone()))
            .unwrap();
        assert_eq!(
            snapshot.text,
            concat!(
                "textbox \"Password\" [ref=e1]\n",
                "combobox \"City\" [ref=e2]\n",
                "textbox \"Notes\" [ref=e3]\n",
                "generic \"Message\" [ref=e4]\n",
                "combobox \"Country\" [ref=e5]\n",
                "  option \"Portugal\" [ref=e6]\n",
                "button \"\" [ref=e7]\n",
            )
        );
        for (reference, label, id) in [("e1", "Password", 2), ("e4", "Message", 14), ("e7", "", 20)]
        {
            assert_eq!(
                snapshots
                    .resolve_click(
                        "tab",
                        reference,
                        label,
                        request("tab", "doc", nodes.clone())
                    )
                    .unwrap(),
                id
            );
        }
        assert_eq!(snapshots.tabs["tab"].elements.len(), 7);
    }

    #[test]
    fn embedded_labels_keep_receiving_controls_and_resolve_with_safe_names() {
        let root = root(1, "frame", &["2", "4", "5", "7", "8"]);
        let contents = |text: &str| json!({"type": "contents", "value": {"value": text}});
        let related = |id, text: &str| {
            json!({
                "type": "relatedElement", "attribute": "aria-labelledby",
                "attributeValue": {"type": "idrefList", "relatedNodes": [{"backendDOMNodeId": id}]},
                "value": {"type": "computedString", "value": text}
            })
        };
        let mut nodes = vec![
            root,
            node(2, "button", "Use sample", &["9", "3"]),
            labeled_node(3, "textbox", "Term", &[]),
            node(4, "button", "Use sample", &[]),
            node(5, "button", "Continue", &["6"]),
            node(6, "StaticText", "Continue", &[]),
            node(7, "button", "Continue", &[]),
            labeled_node(8, "button", "Done", &[]),
            node(9, "StaticText", "Use", &[]),
        ];
        for (node, parent) in nodes[1..]
            .iter_mut()
            .zip(["1", "2", "1", "1", "5", "1", "1", "2"])
        {
            node["parentId"] = json!(parent);
        }
        nodes[1]["name"]["sources"] = json!([contents("Use sample")]);
        nodes[2]["value"] = json!({"type": "string", "value": "sample"});
        nodes[3]["name"]["sources"] = json!([related(2, "Use sample")]);
        nodes[4]["name"]["sources"] = json!([contents("Continue")]);
        nodes[6]["name"]["sources"] = json!([related(6, "Continue")]);
        let mut snapshots = Snapshots::default();
        let snapshot = snapshots
            .capture("tab", None, request("tab", "doc", nodes.clone()))
            .unwrap();
        assert_eq!(
            snapshot.text,
            concat!(
                "button \"\" [ref=e1]\n",
                "  StaticText \"Use\" [ref=e2]\n",
                "  textbox \"Term\" [ref=e3]\n",
                "button \"\" [ref=e4]\n",
                "button \"Continue\" [ref=e5]\n",
                "  StaticText \"Continue\" [ref=e6]\n",
                "button \"Continue\" [ref=e7]\n",
                "button \"Done\" [ref=e8]\n",
            )
        );
        nodes[1]["name"]["value"] = json!("Use example");
        nodes[1]["name"]["sources"] = json!([contents("Use example")]);
        nodes[2]["value"]["value"] = json!("example");
        nodes[3]["name"]["value"] = json!("Use example");
        nodes[3]["name"]["sources"] = json!([related(2, "Use example")]);
        for (reference, label, id) in [
            ("e1", "", 2),
            ("e4", "", 4),
            ("e5", "Continue", 5),
            ("e7", "Continue", 7),
            ("e8", "Done", 8),
        ] {
            let resolved = snapshots
                .resolve_click("tab", reference, label, |_, query| {
                    Ok(match query {
                        SnapshotQuery::Document => document("doc"),
                        SnapshotQuery::Node { backend_node_id } => {
                            assert_eq!(backend_node_id, id);
                            json!({"nodes": [nodes[(id - 1) as usize], nodes[0]]})
                        }
                        SnapshotQuery::Tree { frame_id: "frame" } => json!({"nodes": nodes}),
                        _ => unreachable!(),
                    })
                })
                .unwrap();
            assert_eq!(resolved, id);
        }
    }

    #[test]
    fn authored_button_captions_survive_beside_an_editor_and_invalidate_old_refs() {
        let fixture = |submit: &str, image: &str, draft: &str| {
            let mut nodes = vec![root(1, "frame", &["2", "3", "4"])];
            for (id, role, attribute, name) in [
                (2, "button", "value", submit),
                (3, "button", "alt", image),
                (4, "textbox", "value", draft),
            ] {
                let mut control = node(id, role, name, &[]);
                control["parentId"] = json!("1");
                control["name"]["sources"] = json!([{
                    "type": "attribute", "attribute": attribute,
                    "value": {"type": "computedString", "value": name},
                }]);
                if role == "textbox" {
                    control["value"] = json!({"type": "string", "value": name});
                }
                nodes.push(control);
            }
            nodes
        };
        let mut snapshots = Snapshots::default();
        let snapshot = snapshots
            .capture(
                "tab",
                None,
                request(
                    "tab",
                    "doc",
                    fixture("Send form", "Preview image", "Draft one"),
                ),
            )
            .unwrap();
        assert_eq!(
            snapshot.text,
            concat!(
                "button \"Send form\" [ref=e1]\n",
                "button \"Preview image\" [ref=e2]\n",
                "textbox \"\" [ref=e3]\n",
            )
        );
        let current = fixture("Send form", "Preview image", "Draft two");
        for (reference, label, id) in [
            ("e1", "Send form", 2),
            ("e2", "Preview image", 3),
            ("e3", "", 4),
        ] {
            assert_eq!(
                snapshots
                    .resolve_click(
                        "tab",
                        reference,
                        label,
                        request("tab", "doc", current.clone())
                    )
                    .unwrap(),
                id
            );
        }
        for (reference, old_label, changed) in [
            (
                "e1",
                "Send form",
                fixture("Submit form", "Preview image", "Draft two"),
            ),
            (
                "e2",
                "Preview image",
                fixture("Send form", "Open image", "Draft two"),
            ),
        ] {
            assert_eq!(
                snapshots
                    .resolve_click("tab", reference, old_label, request("tab", "doc", changed))
                    .unwrap_err()
                    .to_string(),
                STALE_REF,
            );
        }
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
                        Ok(json!({"nodes": [nodes[2], nodes[1], nodes[0]]}))
                    }
                    _ => unreachable!(),
                })
                .unwrap_err()
                .to_string(),
            STALE_REF,
        );
    }

    #[test]
    fn embedded_controls_bind_to_their_own_frame_and_loader() {
        let mut frames = document("top-document");
        frames["frameTree"]["childFrames"] = json!([{
            "frame": {"id": "child", "parentId": "frame", "loaderId": "child-document"}
        }]);
        let color = json!({
            "nodeId": "5", "backendDOMNodeId": 5, "parentId": "4", "ignored": false,
            "role": {"type": "internalRole", "value": "ColorWell"},
            "chromeRole": {"type": "internalRole", "value": 17},
            "name": {"type": "computedString", "value": "Accent color"},
            "value": {"type": "string", "value": "#112233"},
            "childIds": [],
        });
        let mut focusable = node(6, "group", "Keyboard target", &[]);
        focusable["properties"] = json!([
            {"name": "focusable", "value": {"type": "booleanOrUndefined", "value": true}}
        ]);
        let child_root = root(4, "child", &["5", "6"]);
        let mut snapshots = Snapshots::default();
        let snapshot = snapshots
            .capture("tab", None, |session, query| {
                assert_eq!(session, "tab");
                Ok(match query {
                    SnapshotQuery::Document => frames.clone(),
                    SnapshotQuery::Tree { frame_id: "frame" } => json!({"nodes": fixture("Save")}),
                    SnapshotQuery::Tree { frame_id: "child" } => {
                        json!({"nodes": [child_root, color, focusable]})
                    }
                    _ => unreachable!(),
                })
            })
            .unwrap();
        assert!(
            snapshot
                .text
                .contains("ColorWell \"Accent color\" [ref=e3]\n")
        );
        assert!(
            snapshot
                .text
                .contains("group \"Keyboard target\" [ref=e4]\n")
        );
        assert!(!snapshot.text.contains("#112233"));

        assert_eq!(
            snapshots
                .resolve_click("tab", "e3", "Accent color", |_, query| Ok(match query {
                    SnapshotQuery::Document => frames.clone(),
                    SnapshotQuery::Node { backend_node_id: 5 } =>
                        json!({"nodes": [color, child_root]}),
                    SnapshotQuery::Tree { frame_id: "child" } =>
                        json!({"nodes": [child_root, color, focusable]}),
                    _ => unreachable!(),
                }))
                .unwrap(),
            5
        );

        // The same element can be adopted by a different active document while both
        // original loaders remain unchanged. Its own AX node still has no frame ID.
        for live_nodes in [
            json!([color, root(4, "frame", &["5"])]),
            json!([color, root(9, "child", &[])]),
            json!([color]),
        ] {
            assert_eq!(
                snapshots
                    .resolve_click("tab", "e3", "Accent color", |_, query| Ok(match query {
                        SnapshotQuery::Document => frames.clone(),
                        SnapshotQuery::Node { backend_node_id: 5 } => json!({"nodes": live_nodes}),
                        _ => unreachable!(),
                    }))
                    .unwrap_err()
                    .to_string(),
                STALE_REF
            );
        }

        frames["frameTree"]["childFrames"][0]["frame"]["loaderId"] = json!("reloaded");
        assert_eq!(
            snapshots
                .resolve("tab", "e3", |_, query| match query {
                    SnapshotQuery::Document => Ok(frames.clone()),
                    _ => unreachable!("a navigated frame must be rejected before node lookup"),
                })
                .unwrap_err()
                .to_string(),
            STALE_REF
        );
    }

    #[test]
    fn find_rejects_a_blank_needle_before_asking_the_browser_anything() {
        for needle in ["", "   ", "\t\n"] {
            let mut snapshots = Snapshots::default();
            let error = snapshots
                .find("tab", needle, None, |_, _| {
                    panic!("no request for a blank needle")
                })
                .unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
        }
    }

    #[test]
    fn find_matches_name_or_role_case_insensitively_with_ancestor_and_neighbours() {
        let mut nodes = vec![
            root(1, "frame", &["2"]),
            node(2, "main", "", &["3", "4", "5", "6"]),
        ];
        nodes[1]["parentId"] = json!("1");
        for (id, role, name) in [
            (3, "button", "Save"),
            (4, "button", "Cancel"),
            (5, "link", "Help"),
            (6, "heading", "Unrelated"),
        ] {
            let mut child = node(id, role, name, &[]);
            child["parentId"] = json!("2");
            nodes.push(child);
        }
        let mut snapshots = Snapshots::default();
        let captured = snapshots
            .capture("tab", None, request("tab", "doc", nodes.clone()))
            .unwrap();
        let cancel_line = |text: &str| {
            text.lines()
                .find(|line| line.contains("\"Cancel\""))
                .unwrap()
                .to_owned()
        };
        let found = snapshots
            .find(
                "tab",
                "  cAnCeL ",
                None,
                request("tab", "doc", nodes.clone()),
            )
            .unwrap();
        // The ancestor and both neighbours come along; the far sibling does not.
        assert!(found.text.contains("main"));
        assert!(found.text.contains("\"Save\""));
        assert!(found.text.contains("\"Help\""));
        assert!(!found.text.contains("Unrelated"));
        // The same document keeps the refs the earlier capture handed out.
        assert_eq!(cancel_line(&found.text), cancel_line(&captured.text));
        // A role match works too.
        let by_role = snapshots
            .find("tab", "HEADING", None, request("tab", "doc", nodes))
            .unwrap();
        assert!(by_role.text.contains("heading \"Unrelated\""));
        assert!(by_role.text.contains("link \"Help\""));
        assert!(!by_role.text.contains("\"Save\""));
    }
}
