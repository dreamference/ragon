//! Carry-over in the user's own browser (spec §7.1, R2): the conversation has read a page on one
//! origin and now types, fills, submits or navigates with a query string on a different one. The
//! user is asked once per pair of origins and conversation; "always" never covers it.
//!
//! The record is kept per conversation, in memory only, and every bound fails closed: when the
//! record cannot hold another origin the next action on any other origin is refused, never
//! allowed unasked.

use crate::elicit::ApprovalPrompt;
use crate::mcp::{Call, ToolOutput};
use crate::origins::{ValidatedUrl, validate_navigation_url};
use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::sync::{Arc, Mutex};

/// Origins one conversation may have read before carry-over can no longer be tracked.
const MAX_ORIGINS_PER_THREAD: usize = 64;
/// Conversations tracked at once.
const MAX_THREADS: usize = 256;

const OVERFLOW: &str = "not sent: too many sites were read in this conversation to check what could be carried between them; start a new conversation";

#[derive(Default)]
struct ThreadReads {
    read: Vec<String>,
    approved: HashSet<(String, String)>,
    saturated: bool,
}

/// What each conversation read, and which pairs the user allowed.
#[derive(Default)]
pub struct CarryOver {
    threads: HashMap<String, ThreadReads>,
    /// A conversation could not be recorded: every unrecorded conversation is refused.
    overflow: bool,
}

/// A shared handle: the read tools record, the acting tools ask.
pub type CarryHandle = Arc<Mutex<CarryOver>>;

/// The origin of a page worth tracking: an internet or LAN origin (not loopback, a file or a
/// blank page), in the canonical form approvals use.
fn tracked_origin(url: &str) -> Option<String> {
    match validate_navigation_url(url).ok()? {
        ValidatedUrl::Internet { origin, .. } | ValidatedUrl::Lan { origin, .. } => {
            crate::config::canonical_origin(&origin)
        }
        _ => None,
    }
}

/// Check carry-over for a query navigation in the user's browser.
pub(crate) fn ask_query<W: Write>(
    handle: Option<CarryHandle>,
    url: &str,
    call: &Call<'_, W>,
) -> Result<(), ToolOutput> {
    if url.split('#').next().is_some_and(|url| url.contains('?'))
        && let Some(handle) = handle
    {
        ask(&handle, url, call)?;
    }
    Ok(())
}

/// Whether [`ask_query`] would put a question to the user. A record that cannot be trusted asks
/// nothing: `ask_query` refuses it.
pub(crate) fn query_would_ask(handle: Option<&CarryHandle>, url: &str, thread: Option<&str>) -> bool {
    url.split('#').next().is_some_and(|url| url.contains('?'))
        && handle
            .and_then(|handle| handle.lock().ok())
            .is_some_and(|carry| carry.pending(thread, url).is_ok_and(|pairs| !pairs.is_empty()))
}

impl CarryOver {
    /// The conversation delivered the content of the page at `url` to the model.
    pub fn record_read(&mut self, thread: Option<&str>, url: &str) {
        let Some(origin) = tracked_origin(url) else {
            return;
        };
        let key = thread.unwrap_or("").to_owned();
        if !self.threads.contains_key(&key) && self.threads.len() >= MAX_THREADS {
            self.overflow = true;
            return;
        }
        let reads = self.threads.entry(key).or_default();
        if reads.read.contains(&origin) {
            return;
        }
        if reads.read.len() >= MAX_ORIGINS_PER_THREAD {
            reads.saturated = true;
            return;
        }
        reads.read.push(origin);
    }

    /// The pairs still to ask about before acting on `target_url`, or the refusal when the
    /// record cannot be trusted. Empty for a target that is not tracked.
    fn pending(&self, thread: Option<&str>, target_url: &str) -> Result<Vec<(String, String)>, ToolOutput> {
        let Some(target) = tracked_origin(target_url) else {
            return Ok(Vec::new());
        };
        let key = thread.unwrap_or("");
        let Some(reads) = self.threads.get(key) else {
            return if self.overflow { Err(ToolOutput::error(OVERFLOW)) } else { Ok(Vec::new()) };
        };
        let pairs: Vec<(String, String)> = reads
            .read
            .iter()
            .filter(|source| **source != target && !reads.approved.contains(&((*source).clone(), target.clone())))
            .map(|source| (source.clone(), target.clone()))
            .collect();
        if reads.saturated && !reads.read.contains(&target) {
            return Err(ToolOutput::error(OVERFLOW));
        }
        Ok(pairs)
    }

    fn approve(&mut self, thread: Option<&str>, pair: (String, String)) {
        if let Some(reads) = self.threads.get_mut(thread.unwrap_or("")) {
            reads.approved.insert(pair);
        }
    }

    /// Test only: drops everything read so far, so a test starts from what it arms itself.
    #[cfg(test)]
    pub(crate) fn clear_for_test(&mut self) {
        self.threads.clear();
    }

    /// Forget a conversation's record (its browser was closed).
    pub fn forget(&mut self, thread: Option<&str>) {
        self.threads.remove(thread.unwrap_or(""));
    }
}

/// Asks the carry-over question for acting on `target_url`, once per pair of origins and
/// conversation. `Err` is the refusal to hand back to the model: the answer was no, nobody
/// could answer, or the record overflowed.
pub fn ask<W: Write>(handle: &CarryHandle, target_url: &str, call: &Call<'_, W>) -> Result<(), ToolOutput> {
    let thread = call.scope().thread_id.as_deref();
    let pairs = handle.lock().map_err(|_| ToolOutput::error(OVERFLOW))?.pending(thread, target_url)?;
    for (source, target) in pairs {
        let Some(prompt) = ApprovalPrompt::carry_over(&source, &target) else {
            return Err(ToolOutput::error("not sent: the origins could not be named"));
        };
        let outcome = call.authorize(&prompt);
        if !outcome.is_approved() {
            return Err(ToolOutput::denied(outcome));
        }
        handle.lock().map_err(|_| ToolOutput::error(OVERFLOW))?.approve(thread, (source, target));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_other_tracked_origins_are_pending_and_an_approved_pair_is_not_asked_twice() {
        let mut carry = CarryOver::default();
        carry.record_read(Some("t1"), "https://mail.example/inbox");
        carry.record_read(Some("t1"), "http://127.0.0.1:8080/dev");
        carry.record_read(Some("t1"), "about:blank");
        assert!(carry.pending(Some("t1"), "https://mail.example/other").unwrap().is_empty());
        assert!(carry.pending(Some("t1"), "http://127.0.0.1:9/x").unwrap().is_empty());
        let pairs = carry.pending(Some("t1"), "https://other.example/collect").unwrap();
        assert_eq!(pairs, [("https://mail.example".to_owned(), "https://other.example".to_owned())]);
        // Another conversation read nothing.
        assert!(carry.pending(Some("t2"), "https://other.example/").unwrap().is_empty());
        carry.approve(Some("t1"), pairs[0].clone());
        assert!(carry.pending(Some("t1"), "https://other.example/collect").unwrap().is_empty());
        // The reverse pair is another question.
        carry.record_read(Some("t1"), "https://other.example/");
        assert_eq!(carry.pending(Some("t1"), "https://mail.example/").unwrap().len(), 1);
    }

    #[test]
    fn a_full_record_refuses_instead_of_forgetting() {
        let mut carry = CarryOver::default();
        for i in 0..MAX_ORIGINS_PER_THREAD + 1 {
            carry.record_read(Some("t1"), &format!("https://site{i}.example/"));
        }
        assert!(carry.pending(Some("t1"), "https://elsewhere.example/").is_err());
        assert!(carry.pending(Some("t1"), "https://site0.example/").unwrap().len() == MAX_ORIGINS_PER_THREAD - 1);
        let mut carry = CarryOver::default();
        for i in 0..MAX_THREADS {
            carry.record_read(Some(&format!("t{i}")), "https://a.example/");
        }
        carry.record_read(Some("late"), "https://secret.example/");
        assert!(carry.pending(Some("late"), "https://elsewhere.example/").is_err());
        assert!(carry.pending(Some("t1"), "https://elsewhere.example/").is_ok());
    }
}
