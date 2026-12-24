//! Which node is installed on this machine, judged from what the system starts: the plists of a Mac
//! ([`crate::macos_launchd::daemon_node`]), the services of Windows (ragon_remote_node::node_account).

use std::fmt;
use std::path::PathBuf;

/// A node's service.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FoundNode {
    pub name: String,
    /// The program it runs.
    pub program: PathBuf,
    pub state: PathBuf,
}

/// Why it is not known which node is installed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Unsure {
    /// This account may not look, so nothing is known.
    Unread(String),
    /// There are several, or one that does not say where its state folder is.
    Several {
        reason: String,
        /// All of them; None when one of them does not say it, or may not be read.
        nodes: Option<Vec<FoundNode>>,
    },
}

impl fmt::Display for Unsure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (Unsure::Unread(reason) | Unsure::Several { reason, .. }) = self;
        f.write_str(reason)
    }
}

impl From<Unsure> for String {
    fn from(unsure: Unsure) -> String {
        unsure.to_string()
    }
}

/// What one entry of the system says.
#[derive(Clone, Debug)]
pub enum Entry {
    Node(FoundNode),
    /// It may be a node, and this account may not read it.
    Unread(String),
    /// It does not say what it runs, or where.
    Unclear(String),
}

/// The one node among `entries`, None without any; `two` says that there are these two.
///
/// # Errors
/// It is not known which one it is.
pub fn the_one(entries: Vec<Entry>, two: impl Fn(&FoundNode, &FoundNode) -> String) -> Result<Option<FoundNode>, Unsure> {
    if let [Entry::Unread(reason)] = &entries[..] {
        return Err(Unsure::Unread(reason.clone()));
    }
    let (mut nodes, mut unknown) = (Vec::new(), None);
    for entry in entries {
        match entry {
            Entry::Node(node) => nodes.push(node),
            Entry::Unread(reason) | Entry::Unclear(reason) => unknown = unknown.or(Some(reason)),
        }
    }
    match (unknown, &nodes[..]) {
        (Some(reason), _) => Err(Unsure::Several { reason, nodes: None }),
        (None, [one, other, ..]) => Err(Unsure::Several { reason: two(one, other), nodes: Some(nodes) }),
        (None, _) => Ok(nodes.pop()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_node_is_known_only_when_nothing_else_may_be_one() {
        let node = |name: &str| FoundNode { name: name.into(), program: "/x/ragon".into(), state: format!("/{name}").into() };
        let one = |entries: Vec<Entry>| the_one(entries, |one, other| format!("{} and {}", one.name, other.name));
        let (a, b, c) = (|| Entry::Node(node("a")), || Entry::Node(node("b")), || Entry::Node(node("c")));
        let (unread, unclear) = (|| Entry::Unread("closed".into()), || Entry::Unclear("damaged".into()));
        assert_eq!(one(vec![]), Ok(None));
        assert_eq!(one(vec![a()]), Ok(Some(node("a"))));
        assert_eq!(one(vec![unread()]), Err(Unsure::Unread("closed".into())), "nothing is known");
        let all = Some(vec![node("a"), node("b"), node("c")]);
        assert_eq!(one(vec![a(), b(), c()]), Err(Unsure::Several { reason: "a and b".into(), nodes: all }));
        for (entries, reason) in [
            (vec![unclear()], "damaged"),
            (vec![a(), unread()], "closed"),
            (vec![unread(), unread()], "closed"),
            (vec![unclear(), a(), b()], "damaged"),
        ] {
            assert_eq!(one(entries), Err(Unsure::Several { reason: reason.into(), nodes: None }));
        }
    }
}
