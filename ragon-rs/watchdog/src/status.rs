//! The read-only status page (spec W7, tracker #200): this machine's loopback only, one path, no
//! scripts and nothing to submit. It shows a copy of the state that the watchdog hands over, so
//! a request never waits for the repair ledger.

use crate::alert::{AlertLine, Held};
use crate::repair::Report;
use crate::{
    Action, History, Observation, Outcome, Readiness, RequestResult, Role, SERVICES, Service,
    Settings,
};
use std::fmt::Write as _;
use std::io::{self, Read, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

/// Reserved for this page (OBSERVABILITY O7 denies it to exporters).
pub const PORT: u16 = 3197;
const HEAD_LIMIT: usize = 8 * 1024;
const REQUEST_DEADLINE: Duration = Duration::from_secs(2);

/// What the page shows. No field can hold a name, address, key or message text.
#[derive(Clone, Debug, Default)]
pub struct Status {
    pub outcome: Option<Outcome>,
    /// The time of the last evaluation, also when it could take no sample.
    pub checked_at: u64,
    pub sample: Option<Observation>,
    pub report: Report,
    pub history: Option<History>,
    pub alerts: Vec<AlertLine>,
    pub held: Option<Held>,
}

pub type Board = Arc<Mutex<Status>>;

/// The running listeners. Dropping it closes them.
pub struct StatusPage {
    listeners: Vec<(SocketAddr, JoinHandle<()>)>,
    stop: Arc<AtomicBool>,
}

impl StatusPage {
    /// Serve on [`PORT`], or do nothing with the switch off or away from the confirmed primary.
    ///
    /// # Errors
    /// The IPv4 loopback address cannot be bound; a port that another program holds is named, as
    /// dreamference/config/port_claim.py does. A machine without IPv6 serves IPv4 only.
    pub fn start(settings: Settings, role: Role, board: &Board) -> io::Result<Option<Self>> {
        Self::start_on(PORT, settings, role, board)
    }

    pub(crate) fn start_on(
        port: u16,
        settings: Settings,
        role: Role,
        board: &Board,
    ) -> io::Result<Option<Self>> {
        if !settings.primary_watchdog || role != Role::Primary {
            return Ok(None);
        }
        let mut page = Self {
            listeners: Vec::new(),
            stop: Arc::default(),
        };
        page.listen(IpAddr::V4(Ipv4Addr::LOCALHOST), port, board)?;
        match page.listen(IpAddr::V6(Ipv6Addr::LOCALHOST), port, board) {
            Err(error) if error.kind() == io::ErrorKind::AddrInUse => return Err(error),
            // No IPv6 on this machine.
            Ok(()) | Err(_) => {}
        }
        Ok(Some(page))
    }

    pub fn addresses(&self) -> Vec<SocketAddr> {
        self.listeners.iter().map(|(address, _)| *address).collect()
    }

    fn listen(&mut self, address: IpAddr, port: u16, board: &Board) -> io::Result<()> {
        let listener = TcpListener::bind((address, port)).map_err(|error| match error.kind() {
            io::ErrorKind::AddrInUse => io::Error::new(
                error.kind(),
                format!(
                    "port {port} is already in use. Stop the program that holds it, then start again."
                ),
            ),
            _ => error,
        })?;
        let address = listener.local_addr()?;
        let board = Arc::clone(board);
        let stop = Arc::clone(&self.stop);
        let thread = thread::Builder::new()
            .name("watchdog-status".to_owned())
            .stack_size(256 * 1024)
            .spawn(move || {
                while !stop.load(Ordering::Acquire) {
                    match listener.accept() {
                        // A failed exchange is the client's loss; the page keeps no log.
                        Ok((stream, peer)) if peer.ip().is_loopback() => {
                            let _ = answer(stream, address, &board);
                        }
                        Ok(_) => {}
                        Err(_) => thread::sleep(Duration::from_millis(100)),
                    }
                }
            })?;
        self.listeners.push((address, thread));
        Ok(())
    }
}

impl Drop for StatusPage {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        for (address, thread) in self.listeners.drain(..) {
            // The thread waits in accept: one connection lets it see the flag.
            if TcpStream::connect_timeout(&address, REQUEST_DEADLINE).is_ok() {
                let _ = thread.join();
            }
        }
    }
}

fn answer(mut stream: TcpStream, bound: SocketAddr, board: &Board) -> io::Result<()> {
    let deadline = Instant::now() + REQUEST_DEADLINE;
    let mut request = Vec::new();
    let mut part = [0; 1024];
    while !request.windows(4).any(|bytes| bytes == b"\r\n\r\n") && request.len() <= HEAD_LIMIT {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(io::ErrorKind::TimedOut.into());
        }
        stream.set_read_timeout(Some(left))?;
        match stream.read(&mut part)? {
            0 => return Ok(()),
            count => request.extend_from_slice(&part[..count]),
        }
    }
    let status = board.lock().unwrap_or_else(PoisonError::into_inner).clone();
    stream.set_write_timeout(Some(REQUEST_DEADLINE))?;
    stream.write_all(&respond(bound, &request, &status))
}

/// The answer to one request head received on `bound`.
pub(crate) fn respond(bound: SocketAddr, request: &[u8], status: &Status) -> Vec<u8> {
    let (line, body, show_body) = match check(bound, request) {
        Ok(show_body) => ("200 OK", render(status), show_body),
        Err(line) => (line, format!("{line}\n"), true),
    };
    let kind = if line == "200 OK" { "html" } else { "plain" };
    let allow = if line.starts_with("405") {
        "Allow: GET, HEAD\r\n"
    } else {
        ""
    };
    let length = body.len();
    let body = if show_body { body.as_str() } else { "" };
    format!(
        "HTTP/1.1 {line}\r\nContent-Type: text/{kind}; charset=utf-8\r\nContent-Length: {length}\r\n\
         Cache-Control: no-store\r\nContent-Security-Policy: default-src 'none'; \
         frame-ancestors 'none'; base-uri 'none'; form-action 'none'\r\n\
         X-Content-Type-Options: nosniff\r\nReferrer-Policy: no-referrer\r\n\
         Cross-Origin-Resource-Policy: same-origin\r\n{allow}Connection: close\r\n\r\n{body}"
    )
    .into_bytes()
}

/// Whether to send a body (GET) or only its headers (HEAD), or the status line that refuses.
fn check(bound: SocketAddr, request: &[u8]) -> Result<bool, &'static str> {
    const MALFORMED: &str = "400 Bad Request";
    const FORBIDDEN: &str = "403 Forbidden";
    let end = request
        .windows(4)
        .position(|bytes| bytes == b"\r\n\r\n")
        .filter(|end| *end <= HEAD_LIMIT)
        .ok_or("431 Request Header Fields Too Large")?;
    let head = std::str::from_utf8(&request[..end]).map_err(|_| MALFORMED)?;
    let mut lines = head.split("\r\n");
    let mut first = lines.next().unwrap_or_default().split(' ');
    let (Some(method), Some(target), Some("HTTP/1.1"), None) =
        (first.next(), first.next(), first.next(), first.next())
    else {
        return Err(MALFORMED);
    };
    let mut hosts = Vec::new();
    let mut foreign = false;
    for line in lines {
        let (name, value) = line.split_once(':').ok_or(MALFORMED)?;
        // Also refuses a folded line and a space before the colon, which parsers read differently.
        if name.is_empty()
            || !name
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"-_".contains(&byte))
            || value
                .bytes()
                .any(|byte| byte.is_ascii_control() && byte != b'\t')
        {
            return Err(MALFORMED);
        }
        let name = name.to_ascii_lowercase();
        let value = value.trim();
        match name.as_str() {
            "host" => hosts.push(value),
            "content-length" if value != "0" => return Err(MALFORMED),
            "transfer-encoding" => return Err(MALFORMED),
            "sec-fetch-site" => foreign |= !matches!(value, "same-origin" | "none"),
            // The page sends no form and no script request, so an Origin is another site's.
            "origin" | "forwarded" | "via" | "x-real-ip" => foreign = true,
            _ => foreign |= name.starts_with("x-forwarded"),
        }
    }
    let [host] = hosts[..] else {
        return Err(MALFORMED);
    };
    if host != bound.to_string() {
        return Err("421 Misdirected Request");
    }
    if foreign {
        return Err(FORBIDDEN);
    }
    if !matches!(method, "GET" | "HEAD") {
        return Err("405 Method Not Allowed");
    }
    if target != "/" {
        return Err("404 Not Found");
    }
    Ok(method == "GET")
}

/// Every value is a number or one of this crate's own words, so nothing needs escaping.
fn render(status: &Status) -> String {
    let mut page = String::from(
        "<!doctype html>\n<html lang=\"en\">\n<title>Ragon watchdog</title>\n<h1>Ragon watchdog</h1>\n",
    );
    let mut line = |text: &str| {
        let _ = writeln!(page, "{text}");
    };
    line(&match status.outcome {
        Some(outcome) => format!("<p>State: {}</p>", outcome_text(outcome)),
        None => "<p>State: no check yet</p>".to_owned(),
    });
    line(&format!("<p>Last check: {}</p>", time(status.checked_at)));
    line("<h2>Last probe</h2>");
    match &status.sample {
        None => line("<p>none</p>"),
        Some(sample) => {
            line(&format!("<p>{}</p>\n<ul>", time(sample.now)));
            for (name, readiness) in SERVICES
                .into_iter()
                .map(service_name)
                .zip(sample.services)
                .chain([("disk", sample.disk), ("model", sample.model)])
            {
                line(&format!("<li>{name}: {}</li>", readiness_text(readiness)));
            }
            line("</ul>");
        }
    }
    for (title, words) in [
        ("Services left alone", status.report.unmanaged()),
        ("Unavailable on this computer", status.report.unavailable()),
        ("Repairs skipped", status.report.skipped()),
    ] {
        if !words.is_empty() {
            line(&format!("<h2>{title}</h2>\n<ul>"));
            for word in words {
                line(&format!("<li>{word}</li>"));
            }
            line("</ul>");
        }
    }
    line("<h2>Repair actions of this incident</h2>");
    match &status.history {
        None => line("<p>The repair ledger cannot be read.</p>"),
        Some(history) => {
            if history.clock_fault {
                line("<p>The clock went back: repairs are off.</p>");
            }
            if history.actions.is_empty() {
                line("<p>none</p>");
            } else {
                line("<ul>");
                for (at, action) in &history.actions {
                    line(&format!("<li>{}: {}</li>", time(*at), action_text(*action)));
                }
                line("</ul>");
            }
        }
    }
    line("<h2>Alerts</h2>");
    if let Some(held) = status.held {
        line(&format!("<p>Not sending: {}.</p>", held.reason()));
    }
    if status.alerts.is_empty() {
        line("<p>none</p>");
    } else {
        line("<ul>");
        for alert in &status.alerts {
            let state = match (alert.finished, alert.delivered) {
                (false, _) => "waiting",
                (true, 0) => "not delivered",
                (true, _) => "delivered",
            };
            line(&format!(
                "<li>{}: {}, {state}, attempts: {}, administrators reached: {}</li>",
                time(alert.at),
                alert.kind.name(),
                alert.attempts,
                alert.delivered
            ));
        }
        line("</ul>");
    }
    page.push_str("</html>\n");
    page
}

pub(crate) fn outcome_text(outcome: Outcome) -> &'static str {
    match outcome {
        Outcome::Idle => "off",
        Outcome::LeaseBusy => "another repair or update is running",
        Outcome::Waiting => "waiting",
        Outcome::Healthy => "healthy",
        Outcome::Recovered => "recovered",
        Outcome::AlertOnly => "needs attention: automatic repairs have stopped",
        Outcome::Requested(_, RequestResult::Submitted) => "a repair was started",
        Outcome::Requested(_, RequestResult::Refused) => "a repair was refused as unsafe",
        Outcome::Requested(_, RequestResult::Failed) => "a repair could not be started",
    }
}

fn readiness_text(readiness: Readiness) -> &'static str {
    match readiness {
        Readiness::Passing => "passing",
        Readiness::Disabled => "off",
        Readiness::Starting => "starting",
        Readiness::Failed => "failed",
        Readiness::Unknown => "unknown",
    }
}

pub(crate) fn service_name(service: Service) -> &'static str {
    match service {
        Service::Web => "web",
        Service::CodeIndex => "code index",
        Service::NodeMonitor => "node monitor",
        Service::Chat => "chat",
        Service::Signal => "signal",
    }
}

fn action_text(action: Action) -> &'static str {
    match action {
        Action::RestartService(_) => "restart of one service",
        Action::RestartGroup => "restart of the services",
        Action::ReclaimCaches => "removal of caches",
        Action::StartModel => "start of the model",
        Action::Rollback { .. } => "return to the previous version",
        Action::SoftwareReboot => "restart of the computer",
    }
}

/// Unix seconds as UTC, by the civil-from-days method for the Gregorian calendar.
fn time(seconds: u64) -> String {
    let (days, rest) = (seconds / 86_400 + 719_468, seconds % 86_400);
    let (era, day) = (days / 146_097, days % 146_097);
    let year = (day - day / 1460 + day / 36_524 - day / 146_096) / 365;
    let day = day - (365 * year + year / 4 - year / 100);
    let shifted = (5 * day + 2) / 153;
    let date = day - (153 * shifted + 2) / 5 + 1;
    let month = if shifted < 10 {
        shifted + 3
    } else {
        shifted - 9
    };
    let year = year + era * 400 + u64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{date:02} {:02}:{:02}:{:02} UTC",
        rest / 3600,
        rest / 60 % 60,
        rest % 60
    )
}
