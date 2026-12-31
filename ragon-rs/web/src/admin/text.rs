//! Every sentence Admin mode's routes say to a person, in one place (English source only: the
//! translation table of row A3 takes these keys over in one step).

pub const BUSY: &str = "admin.busy";
pub const NEEDS_PASSWORD: &str = "admin.needsPassword";
pub const STEP_UP_REFUSED: &str = "admin.stepUpRefused";
pub const STEP_UP_LOCKED: &str = "admin.stepUpLocked";
pub const STEP_UP_REQUIRED: &str = "admin.stepUpRequired";
pub const NODE_NAME_WRONG: &str = "admin.nodeNameWrong";
pub const NO_LINK_ADDRESS: &str = "admin.noLinkAddress";
pub const NO_LINK_CERTIFICATE: &str = "admin.noLinkCertificate";
pub const NO_LINK_NAME: &str = "admin.noLinkName";
pub const NO_LINK_PROXY: &str = "admin.noLinkProxy";
pub const KEY_REFUSED: &str = "admin.keyRefused";
pub const NOT_READY: &str = "admin.notReady";
pub const MEMBER_BUSY: &str = "admin.memberBusy";
pub const BAD_REQUEST: &str = "admin.badRequest";
pub const NODE_IDENTITY_MISSING: &str = "admin.nodeIdentityMissing";
pub const UNKNOWN_NODE: &str = "admin.unknownNode";
pub const SAME_NONCE_RUNNING: &str = "admin.sameNonceRunning";
pub const NONCE_USED: &str = "admin.nonceUsed";
pub const WRONG_TYPE: &str = "admin.wrongContentType";
pub const WRONG_ORIGIN: &str = "admin.wrongOrigin";
pub const NO_SUCH_JOB: &str = "admin.noSuchJob";
pub const JOB_UNREADABLE: &str = "admin.jobUnreadable";
pub const LOCKED_IDLE: &str = "admin.lockedIdle";
pub const WRONG_PASSWORD: &str = "admin.wrongPassword";
pub const RATE_LIMITED: &str = "admin.rateLimited";
pub const ASK_RATE: &str = "admin.askRate";
pub const ASK_ADVISOR: &str = "admin.askAdvisor";
pub const ASK_BUSY: &str = "admin.askBusy";
pub const ASK_CREDENTIAL: &str = "admin.askCredential";
pub const ASK_TOO_LONG: &str = "admin.askTooLong";
pub const ASK_PAGE_INPUT: &str = "admin.askPageInput";
pub const ASK_STALE: &str = "admin.askStale";
pub const ASK_MISMATCH: &str = "admin.askMismatch";
pub const ASK_USED: &str = "admin.askUsed";
pub const OUTCOME_UNCONFIRMED: &str = "admin.outcomeUnconfirmed";
pub const ASK_CONFIRM: &str = "admin.askConfirm";

/// The English text of a key.
pub fn english(key: &str) -> &'static str {
    match key {
        BUSY => "{admin} is running {action} on {node} since {since}.",
        NEEDS_PASSWORD => "Set a password for your account first.",
        STEP_UP_REFUSED => "The password was not accepted.",
        STEP_UP_REQUIRED => "Type your password to confirm.",
        STEP_UP_LOCKED => "Too many wrong passwords: try again in ten minutes.",
        NODE_NAME_WRONG => "Type the node's name to confirm.",
        NO_LINK_ADDRESS => "No link was made. The person sets a password behind it, so it must open over HTTPS from another machine, and this node has no such address. Open Admin at the node's HTTPS address, or turn on the web page for the network, then try again.",
        NO_LINK_CERTIFICATE => "No link was made. The person sets a password behind it, so it must open over HTTPS from another machine, and this node has no certificate for that. Open Admin at an HTTPS address in front of the node, then try again.",
        NO_LINK_NAME => "No link was made. Setting a password from another machine requires HTTPS. This node has no usable network name matching its certificate. Check the node's host name and the names on its certificate, then try again.",
        NO_LINK_PROXY => "No link was made. The proxy in front of this node does not say that it uses HTTPS. Set it to send X-Forwarded-Proto: https, then try again.",
        KEY_REFUSED => "This key may not run that action here.",
        NOT_READY => "This part of Admin mode is not available yet.",
        MEMBER_BUSY => "The node is busy with other requests. Nothing ran. Try again in a moment.",
        BAD_REQUEST => "The request is not one Admin mode accepts.",
        NODE_IDENTITY_MISSING => "This Windows Web home has no node identity. Open Admin on the node's Web service.",
        UNKNOWN_NODE => "No such node.",
        SAME_NONCE_RUNNING => "That request is still running.",
        NONCE_USED => "That request nonce was already used for another action.",
        WRONG_TYPE => "Admin requests are JSON.",
        WRONG_ORIGIN => "Requests from other sites are refused.",
        NO_SUCH_JOB => "No such job.",
        JOB_UNREADABLE => "The job could not be read now: its node may be off the network.",
        LOCKED_IDLE => "Admin mode locked after 30 minutes without activity. Type your password to continue.",
        WRONG_PASSWORD => "The password is wrong.",
        RATE_LIMITED => "Too many requests from this credential. Try again after the wait in Retry-After.",
        ASK_RATE => "The box has asked for too many actions in the last minute. Try again shortly.",
        ASK_ADVISOR => "Ask explains and takes you to the right page; it does not change settings itself. Make the change on that page.",
        ASK_BUSY => "The box is already carrying out an action. Wait for it to finish.",
        ASK_CREDENTIAL => "That request looks like it holds a password, key or code, so it was not kept. Enter secrets only in the page's own masked field.",
        ASK_TOO_LONG => "That request is too long for the box (at most 2,048 bytes).",
        ASK_PAGE_INPUT => "That value is entered in the page's own field, never through the box.",
        ASK_STALE => "That review is no longer valid. Nothing ran. Ask again for a fresh review.",
        ASK_MISMATCH => "That submission does not match its review. Nothing ran. Ask again for a fresh review.",
        ASK_USED => "That review was already used. Nothing ran again.",
        OUTCOME_UNCONFIRMED => "That request was already handed to the node and its answer was lost, so it was not run again. Check Jobs and Audit before sending a new request.",
        ASK_CONFIRM => "Type the confirmation shown in the review to continue.",
        _ => "",
    }
}

/// The text of `key` with `{name}` placeholders filled from `values`.
pub fn say(key: &str, values: &[(&str, &str)]) -> String {
    let mut text = english(key).to_string();
    for (name, value) in values {
        text = text.replace(&format!("{{{name}}}"), value);
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_ask_key_has_english_text() {
        for key in [ASK_TOO_LONG, ASK_PAGE_INPUT, ASK_STALE, ASK_MISMATCH, ASK_USED, OUTCOME_UNCONFIRMED, ASK_CONFIRM, ASK_BUSY, BUSY] {
            assert!(!english(key).is_empty(), "{key}");
        }
    }

    #[test]
    fn an_unknown_key_is_empty() {
        assert_eq!(english("admin.nope"), "");
        assert_eq!(say("admin.nope", &[("a", "b")]), "");
    }

    #[test]
    fn say_fills_every_placeholder_and_leaves_others() {
        let text = say(BUSY, &[("admin", "Ann"), ("action", "restart"), ("node", "n1")]);
        assert!(text.starts_with("Ann is running restart on n1 since "));
        assert!(text.contains("{since}"));
        assert_eq!(say(BUSY, &[]), english(BUSY));
    }
}
