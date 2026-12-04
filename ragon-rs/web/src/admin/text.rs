//! Every sentence Admin mode's routes say to a person, in one place (English source only: the
//! translation table of row A3 takes these keys over in one step).

pub const BUSY: &str = "admin.busy";
pub const NEEDS_PASSWORD: &str = "admin.needsPassword";
pub const STEP_UP_REFUSED: &str = "admin.stepUpRefused";
pub const STEP_UP_LOCKED: &str = "admin.stepUpLocked";
pub const NODE_NAME_WRONG: &str = "admin.nodeNameWrong";
pub const KEY_REFUSED: &str = "admin.keyRefused";
pub const NOT_READY: &str = "admin.notReady";
pub const BAD_REQUEST: &str = "admin.badRequest";
pub const UNKNOWN_NODE: &str = "admin.unknownNode";
pub const SAME_NONCE_RUNNING: &str = "admin.sameNonceRunning";
pub const WRONG_TYPE: &str = "admin.wrongContentType";
pub const WRONG_ORIGIN: &str = "admin.wrongOrigin";
pub const NO_SUCH_JOB: &str = "admin.noSuchJob";
pub const JOB_UNREADABLE: &str = "admin.jobUnreadable";
pub const LOCKED_IDLE: &str = "admin.lockedIdle";
pub const WRONG_PASSWORD: &str = "admin.wrongPassword";
pub const SECOND_STEP_REQUIRED: &str = "admin.secondStepRequired";
pub const SECOND_STEP_SET_UP: &str = "admin.secondStepSetUp";
pub const SECOND_STEP_WRONG: &str = "admin.secondStepWrong";
pub const SECOND_STEP_LOCKED: &str = "admin.secondStepLocked";
pub const SECOND_STEP_NO_PHONE: &str = "admin.secondStepNoPhone";
pub const SECOND_STEP_TAP_GONE: &str = "admin.secondStepTapGone";
pub const SECOND_STEP_LAN_ONLY: &str = "admin.secondStepLanOnly";

/// The English text of a key.
pub fn english(key: &str) -> &'static str {
    match key {
        BUSY => "{admin} is running {action} on {node} since {since}.",
        NEEDS_PASSWORD => "Set a password for your account first.",
        STEP_UP_REFUSED => "The password was not accepted.",
        STEP_UP_LOCKED => "Too many wrong passwords: try again in ten minutes.",
        NODE_NAME_WRONG => "Type the node's name to confirm.",
        KEY_REFUSED => "This key may not run that action here.",
        NOT_READY => "This part of Admin mode is not available yet.",
        BAD_REQUEST => "The request is not one Admin mode accepts.",
        UNKNOWN_NODE => "No such node.",
        SAME_NONCE_RUNNING => "That request is still running.",
        WRONG_TYPE => "Admin requests are JSON.",
        WRONG_ORIGIN => "Requests from other sites are refused.",
        NO_SUCH_JOB => "No such job.",
        JOB_UNREADABLE => "The job could not be read now: its node may be off the network.",
        LOCKED_IDLE => "Admin mode locked after 30 minutes without activity. Type your password to continue.",
        WRONG_PASSWORD => "The password is wrong.",
        SECOND_STEP_REQUIRED => "Admin mode over remote access needs your second sign-in step: the code from your authenticator app, or a tap on your phone.",
        SECOND_STEP_SET_UP => "Admin mode over remote access needs a second sign-in step. Set up an authenticator app on your Account page on the local network first.",
        SECOND_STEP_WRONG => "That code is not right, or it was used already.",
        SECOND_STEP_LOCKED => "Too many wrong codes: try again in ten minutes.",
        SECOND_STEP_NO_PHONE => "No paired phone can be reached: use the code from your authenticator app.",
        SECOND_STEP_TAP_GONE => "That phone tap expired or was used. Ask for a new one.",
        SECOND_STEP_LAN_ONLY => "Set up or remove the second sign-in step on the local network.",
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
