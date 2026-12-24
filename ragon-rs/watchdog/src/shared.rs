//! The account's services on Linux, through the node's shared tries (NODE_HEALTH N3, tracker #197).
//!
//! The node monitor keeps those tries and knows which unit files Ragon wrote. The watchdog asks its
//! program, as the installation's account, and links none of its code: a stopped or broken monitor
//! service does not matter, only the installed program.

use crate::repair::{Turn, Unit};
use crate::{RequestResult, Service};
use std::path::Path;

/// `ragon-node-monitor watchdog-repair`, an own process.
pub trait Monitor {
    /// Run it with these further arguments: its exit code and its output, or `None` without an
    /// answer within the caller's deadline.
    fn run(&mut self, arguments: &[&str]) -> Option<(i32, String)>;
}

/// What runs a program with the account's own rights and home, and with nothing of the watchdog's
/// environment. Further variables and the program follow.
pub fn as_account(account: u32, group: u32, home: &Path) -> Vec<String> {
    vec![
        "/usr/bin/setpriv".to_owned(),
        format!("--reuid={account}"),
        format!("--regid={group}"),
        "--clear-groups".to_owned(),
        "--".to_owned(),
        "/usr/bin/env".to_owned(),
        "-i".to_owned(),
        format!("HOME={}", home.display()),
        "PATH=/usr/bin:/bin".to_owned(),
    ]
}

/// The monitor's command in front of the arguments. It finds the account's service manager itself.
pub fn command(program: &str, account: u32, group: u32, home: &Path) -> Vec<String> {
    let mut line = as_account(account, group, home);
    line.extend([program.to_owned(), "watchdog-repair".to_owned()]);
    line
}

/// The monitor's word for the service. Signal is not the account's.
fn key(service: Service) -> Option<&'static str> {
    match service {
        Service::Web => Some("web"),
        Service::CodeIndex => Some("index"),
        Service::NodeMonitor => Some("reporter"),
        Service::Chat => Some("chat"),
        Service::Signal => None,
    }
}

fn ask(
    monitor: &mut impl Monitor,
    service: Service,
    unit: Unit,
    restart: Option<&str>,
) -> Option<String> {
    let mut arguments = vec![key(service)?];
    if unit == Unit::Hung {
        arguments.push("--hung");
    }
    if let Some(id) = restart {
        arguments.extend(["--restart", id]);
    }
    let (_, text) = monitor.run(&arguments).filter(|(code, _)| *code == 0)?;
    Some(text.trim().to_owned())
}

/// The service as its manager has it. [`Unit::Passing`] still needs the readiness check, which
/// alone can tell [`Unit::Hung`].
pub fn unit(monitor: &mut impl Monitor, service: Service) -> Unit {
    match ask(monitor, service, Unit::Unknown, None).as_deref() {
        Some("passing") => Unit::Passing,
        Some("off") => Unit::Off,
        Some("starting") => Unit::Starting,
        Some("unmanaged") => Unit::Unmanaged,
        Some("free" | "later" | "spent") => Unit::Dead,
        _ => Unit::Unknown,
    }
}

pub fn turn(monitor: &mut impl Monitor, service: Service, unit: Unit) -> Turn {
    match ask(monitor, service, unit, None).as_deref() {
        Some("free") => Turn::Free,
        // It changed since the sample, so the next one decides.
        Some("later" | "passing" | "starting" | "off") => Turn::Later,
        Some("spent") => Turn::Spent,
        _ => Turn::Unknown,
    }
}

/// `id` names this one request: a repeat of it restarts nothing more.
pub fn restart(
    monitor: &mut impl Monitor,
    service: Service,
    unit: Unit,
    id: &str,
) -> RequestResult {
    match ask(monitor, service, unit, Some(id)).as_deref() {
        Some("submitted") => RequestResult::Submitted,
        Some("refused") => RequestResult::Refused,
        _ => RequestResult::Failed,
    }
}
