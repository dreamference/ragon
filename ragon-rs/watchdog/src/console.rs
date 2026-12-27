//! One evaluation with its alert and its status page (tracker #200). The program's loop calls
//! [`Console::step`] where it would call [`crate::tick`].

use crate::alert::{Kind, Paths, Pumped, Sender, Transport};
use crate::repair::Report;
use crate::status::{Board, PORT, StatusPage};
use crate::{FileLedger, Observation, Outcome, Probes, Role, ServiceManager, Settings, tick};
use std::path::PathBuf;
use std::sync::{MutexGuard, PoisonError};

pub struct Console<T> {
    ledger: PathBuf,
    sender: Sender<T>,
    board: Board,
    page: Option<StatusPage>,
    port: u16,
    /// Why the page is not open, once it was said.
    said: Option<String>,
}

impl<T: Transport> Console<T> {
    pub fn new(ledger: PathBuf, paths: Paths, transport: T) -> Self {
        Self {
            ledger,
            sender: Sender::new(paths, transport),
            board: Board::default(),
            page: None,
            port: PORT,
            said: None,
        }
    }

    #[cfg(test)]
    pub(crate) fn on_port(mut self, port: u16) -> Self {
        self.port = port;
        self
    }

    /// The page's addresses, empty while it is off or its port is taken.
    pub fn addresses(&self) -> Vec<std::net::SocketAddr> {
        self.page.iter().flat_map(StatusPage::addresses).collect()
    }

    /// Open the page on the enabled primary, unless it is open.
    ///
    /// # Errors
    /// As [`StatusPage::start`]. A program that starts ends when another one holds the port.
    pub fn open_page(&mut self, settings: Settings, role: Role) -> std::io::Result<()> {
        if self.page.is_none() {
            self.page = StatusPage::start_on(self.port, settings, role, &self.board)?;
        }
        Ok(())
    }

    /// Queue a test alert. It is sent by the next [`Self::step`] on the enabled primary.
    ///
    /// # Errors
    /// The record of alerts cannot be used.
    pub fn queue_test(&mut self, now: u64) -> Result<(), crate::alert::Held> {
        self.sender.queue(Kind::Test, None, now)
    }

    /// `now` is in Unix seconds. A fault of the page or the sender never changes the outcome.
    pub fn step(
        &mut self,
        settings: Settings,
        probes: &mut impl Probes,
        manager: &mut impl ServiceManager,
        now: u64,
    ) -> Outcome {
        let mut seen = Seen {
            probes,
            role: Role::Unknown,
            sample: None,
            report: None,
        };
        let outcome = tick(settings, &self.ledger, &mut seen, manager);
        let (role, sample, report) = (seen.role, seen.sample, seen.report);
        if !settings.primary_watchdog || role != Role::Primary {
            self.page = None;
            self.said = None;
            *self.board() = Default::default();
            return outcome;
        }
        let history = FileLedger::try_open(&self.ledger).map(|ledger| ledger.history());
        let queued = match (&history, outcome) {
            (history, Outcome::AlertOnly) => {
                let episode = history.as_ref().ok().map(|history| history.episode);
                self.sender.queue(Kind::Attention, episode, now)
            }
            (Ok(history), Outcome::Healthy | Outcome::Recovered) if !history.incident_open => {
                self.sender.settle()
            }
            _ => Ok(()),
        };
        {
            let mut status = self.board();
            status.outcome = Some(outcome);
            status.checked_at = now;
            status.sample = sample.or(status.sample);
            if let Some(report) = report {
                status.report = report;
            }
            if outcome != Outcome::LeaseBusy {
                status.history = history.ok();
            }
        }
        // A port taken since the start is said once and tried again on the next step; alerts do not
        // depend on the page.
        let why = self
            .open_page(settings, role)
            .err()
            .map(|error| error.to_string());
        if let Some(why) = why.as_ref().filter(|_| why != self.said) {
            eprintln!("the status page is not open and is tried again: {why}");
        }
        self.said = why;
        let pumped = self.sender.pump(settings, role, now);
        let lines = self.sender.lines();
        let mut status = self.board();
        status.alerts = lines;
        status.held = match (pumped, queued) {
            (Pumped::Held(held), _) | (_, Err(held)) => Some(held),
            _ => None,
        };
        drop(status);
        outcome
    }

    fn board(&self) -> MutexGuard<'_, crate::status::Status> {
        self.board.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Passes the probes on and keeps what they said.
struct Seen<'a, P> {
    probes: &'a mut P,
    role: Role,
    sample: Option<Observation>,
    report: Option<Report>,
}

impl<P: Probes> Probes for Seen<'_, P> {
    fn role(&mut self) -> Role {
        self.role = self.probes.role();
        self.role
    }

    fn observe(&mut self) -> Observation {
        let sample = self.probes.observe();
        self.sample = Some(sample);
        self.report = Some(self.probes.report());
        sample
    }
}
