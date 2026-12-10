//! The client's end of "the primary is down" (REMOTE_SESSIONS RS-9, owner answer Q51; AUTH §7).
//!
//! * The bare `ragon --remote` has one address, the primary's. When the primary does not answer it
//!   says so once and waits, trying again, until it answers or the user stops it (Ctrl+C). It never
//!   goes to a secondary on its own: the user did not name one.
//! * An explicit secondary address is dialled as given, at once: no probe, no wait, no fallback to
//!   the primary. What a secondary does with the saved bearer is its own cache (AUTH §7: a cached
//!   bearer is served, anything else gets 401 "authentication server unreachable"); the client only
//!   repeats that sentence to the user ([`explain_refusal`]).
//! * "The primary is up" means its answer was checked against the CA pinned at sign-in, not that
//!   something answered. A different identity at the primary's address is never dialled, so the
//!   saved token is never sent to it; the client keeps waiting and says so once.
//!
//! The decision is a function of three stand-ins ([`Probe`], [`Pause`], [`Say`]); the launcher's
//! `--remote` argument path (row rs-w1-remote-default) supplies the real probe over the pinned CA.
//! The same words as `dreamference/accounts/accounts_attach_route.py` (RS-9, node side).

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// What the bare form says while the primary is down.
pub const WAITING: &str = "The primary is not answering; waiting for it. Press Ctrl+C to stop.";
/// What a secondary answers (status 401) when the primary is down and it has nothing cached.
pub const UNREACHABLE: &str = "authentication server unreachable";
/// The bare form with no primary signed in to.
pub const NO_PRIMARY: &str =
    "No primary is known on this computer. Sign in first, or give the node's address.";
/// Something answers at the primary's address that is not the pinned primary.
pub const IMPOSTOR: &str = "Something answers at the primary's address, but it is not the primary this computer signed in to; not connecting.";
/// An address that is empty is not an address: the bare form is spelled with no argument at all.
pub const EMPTY_ADDRESS: &str = "The address after --remote is empty.";
/// How long the bare form waits between two tries.
pub const POLL: Duration = Duration::from_secs(5);

/// What the primary's address said, checked against the CA pinned at sign-in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answer {
    /// The pinned primary answered.
    Primary,
    /// Something answered, but its identity is not the pinned primary's (or not verifiable).
    NotPrimary,
    /// Nothing answered.
    Silent,
}

/// Asks an address whether the pinned primary is there.
pub trait Probe {
    fn ask(&self, address: &str) -> Answer;
}

/// The wait between two tries; false when the user stopped it.
pub trait Pause {
    fn pause(&self) -> bool;
}

/// Where the client's sentences go (the terminal's error stream).
pub trait Say {
    fn say(&self, line: &str);
}

/// What the client does now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Plan {
    /// Dial this address. `verified` is true when the client checked the primary's identity first;
    /// an explicit address is dialled as given and Codex's own TLS check applies.
    Dial { address: String, verified: bool },
    /// The user stopped the wait.
    Stopped,
    /// Nothing is dialled; the sentence says why.
    Refused(&'static str),
}

/// Decides what `ragon --remote [address]` does. `explicit` is the address after the flag, `primary`
/// the address of the primary this computer signed in to.
pub fn plan(
    explicit: Option<&str>,
    primary: Option<&str>,
    probe: &dyn Probe,
    pause: &dyn Pause,
    say: &dyn Say,
) -> Plan {
    if let Some(address) = explicit {
        let address = address.trim();
        if address.is_empty() {
            return Plan::Refused(EMPTY_ADDRESS);
        }
        return Plan::Dial {
            address: address.to_owned(),
            verified: false,
        };
    }
    let Some(primary) = primary.map(str::trim).filter(|p| !p.is_empty()) else {
        return Plan::Refused(NO_PRIMARY);
    };
    let (mut told_waiting, mut told_impostor) = (false, false);
    loop {
        match probe.ask(primary) {
            Answer::Primary => {
                return Plan::Dial {
                    address: primary.to_owned(),
                    verified: true,
                };
            }
            Answer::NotPrimary if !told_impostor => {
                told_impostor = true;
                say.say(IMPOSTOR);
            }
            Answer::Silent if !told_waiting => {
                told_waiting = true;
                say.say(WAITING);
            }
            _ => {}
        }
        if !pause.pause() {
            return Plan::Stopped;
        }
    }
}

/// What dialling an address came to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Dialed {
    /// The session is up.
    Connected,
    /// The node refused with this status and body.
    Refused { status: u16, body: String },
}

/// Dials an address (the launcher's real session connection; a stand-in in tests).
pub trait Dial {
    fn dial(&self, address: &str, verified: bool) -> Dialed;
}

/// How `ragon --remote [address]` ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Attached {
    /// The session is up at this address.
    Connected { address: String },
    /// The user stopped the wait; nothing was dialled.
    Stopped,
    /// Nothing was dialled, or the node refused; the sentence says why.
    Failed(String),
}

/// The remote attach entry point: decides with [`plan`], dials only what the plan allows, and
/// turns a refusal into its sentence. The bare form dials nothing while the primary is silent or
/// is not the pinned one; an explicit secondary is dialled once and never replaced by the primary.
/// The launcher's `--remote` path (row rs-w1-remote-default) calls this with the real [`Probe`]
/// and [`Dial`]; until it does, nothing in the launcher reaches the bare-form wait.
pub fn attach(
    explicit: Option<&str>,
    primary: Option<&str>,
    probe: &dyn Probe,
    pause: &dyn Pause,
    say: &dyn Say,
    dial: &dyn Dial,
) -> Attached {
    match plan(explicit, primary, probe, pause, say) {
        Plan::Stopped => Attached::Stopped,
        Plan::Refused(sentence) => Attached::Failed(sentence.to_owned()),
        Plan::Dial { address, verified } => match dial.dial(&address, verified) {
            Dialed::Connected => Attached::Connected { address },
            Dialed::Refused { status, body } => Attached::Failed(explain_refusal(status, &body)),
        },
    }
}

/// The sentence for a secondary's refusal of an explicit attach.
pub fn explain_refusal(status: u16, body: &str) -> String {
    if status == 401 && body.contains(UNREACHABLE) {
        format!(
            "This node cannot reach the primary and has nothing saved for you: {UNREACHABLE}. Try again when the primary is back, or attach at the primary."
        )
    } else {
        format!("The node refused the connection (status {status}).")
    }
}

/// The real wait: sleeps `interval` in short slices so Ctrl+C is noticed at once.
pub struct SleepPause {
    stop: Arc<AtomicBool>,
    interval: Duration,
}

impl SleepPause {
    pub fn new(stop: Arc<AtomicBool>, interval: Duration) -> Self {
        Self { stop, interval }
    }
}

impl Pause for SleepPause {
    fn pause(&self) -> bool {
        let until = Instant::now() + self.interval;
        while Instant::now() < until {
            if self.stop.load(Ordering::SeqCst) {
                return false;
            }
            std::thread::sleep(Duration::from_millis(50).min(self.interval));
        }
        !self.stop.load(Ordering::SeqCst)
    }
}

/// The real output: the terminal's error stream.
pub struct StderrSay;

impl Say for StderrSay {
    fn say(&self, line: &str) {
        eprintln!("{line}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};

    /// Answers from a script (the last answer repeats) and records the addresses asked.
    struct Script {
        answers: Vec<Answer>,
        asked: RefCell<Vec<String>>,
    }
    impl Probe for Script {
        fn ask(&self, address: &str) -> Answer {
            let mut asked = self.asked.borrow_mut();
            asked.push(address.to_owned());
            self.answers[(asked.len() - 1).min(self.answers.len() - 1)]
        }
    }
    fn script(answers: &[Answer]) -> Script {
        Script {
            answers: answers.to_vec(),
            asked: RefCell::new(vec![]),
        }
    }

    /// Lets the wait go on for `tries` pauses, then plays Ctrl+C.
    struct Tries(Cell<usize>);
    impl Pause for Tries {
        fn pause(&self) -> bool {
            let left = self.0.get();
            self.0.set(left.saturating_sub(1));
            left > 0
        }
    }

    #[derive(Default)]
    struct Said(RefCell<Vec<String>>);
    impl Say for Said {
        fn say(&self, line: &str) {
            self.0.borrow_mut().push(line.to_owned());
        }
    }

    struct NeverAsked;
    impl Probe for NeverAsked {
        fn ask(&self, address: &str) -> Answer {
            panic!("an explicit address is dialled as given, never probed: {address}");
        }
    }

    const PRIMARY: &str = "wss://primary.local:8000/";

    #[test]
    fn the_bare_form_dials_the_primary_once_it_is_verified() {
        let (probe, said) = (script(&[Answer::Primary]), Said::default());
        let got = plan(None, Some(PRIMARY), &probe, &Tries(Cell::new(0)), &said);
        assert_eq!(
            got,
            Plan::Dial {
                address: PRIMARY.into(),
                verified: true
            }
        );
        assert!(said.0.borrow().is_empty());
    }

    #[test]
    fn the_bare_form_waits_says_so_once_and_attaches_when_the_primary_returns() {
        let (probe, said) = (
            script(&[
                Answer::Silent,
                Answer::Silent,
                Answer::Silent,
                Answer::Primary,
            ]),
            Said::default(),
        );
        let got = plan(None, Some(PRIMARY), &probe, &Tries(Cell::new(10)), &said);
        assert_eq!(
            got,
            Plan::Dial {
                address: PRIMARY.into(),
                verified: true
            }
        );
        assert_eq!(
            *said.0.borrow(),
            vec![WAITING.to_owned()],
            "the sentence is said once, not on every try"
        );
        assert_eq!(probe.asked.borrow().len(), 4);
        assert!(
            probe.asked.borrow().iter().all(|a| a == PRIMARY),
            "only the primary is ever tried"
        );
    }

    #[test]
    fn ctrl_c_ends_the_wait_and_dials_nothing() {
        let (probe, said) = (script(&[Answer::Silent]), Said::default());
        assert_eq!(
            plan(None, Some(PRIMARY), &probe, &Tries(Cell::new(3)), &said),
            Plan::Stopped
        );
        assert_eq!(probe.asked.borrow().len(), 4);
        assert_eq!(*said.0.borrow(), vec![WAITING.to_owned()]);
    }

    #[test]
    fn another_identity_at_the_primarys_address_is_never_dialled() {
        let (probe, said) = (script(&[Answer::NotPrimary]), Said::default());
        assert_eq!(
            plan(None, Some(PRIMARY), &probe, &Tries(Cell::new(4)), &said),
            Plan::Stopped
        );
        assert_eq!(*said.0.borrow(), vec![IMPOSTOR.to_owned()]);
        // and it is not taken for the primary when it later turns up again
        let (probe, said) = (
            script(&[Answer::NotPrimary, Answer::Silent, Answer::Primary]),
            Said::default(),
        );
        let got = plan(None, Some(PRIMARY), &probe, &Tries(Cell::new(9)), &said);
        assert_eq!(
            got,
            Plan::Dial {
                address: PRIMARY.into(),
                verified: true
            }
        );
        assert_eq!(
            *said.0.borrow(),
            vec![IMPOSTOR.to_owned(), WAITING.to_owned()]
        );
    }

    #[test]
    fn an_explicit_address_is_dialled_at_once_with_no_probe_and_no_fallback() {
        let said = Said::default();
        let got = plan(
            Some(" wss://second.local:8000/ "),
            Some(PRIMARY),
            &NeverAsked,
            &Tries(Cell::new(0)),
            &said,
        );
        assert_eq!(
            got,
            Plan::Dial {
                address: "wss://second.local:8000/".into(),
                verified: false
            }
        );
        assert!(said.0.borrow().is_empty());
        // no primary signed in to is no obstacle to naming a node
        assert!(matches!(
            plan(
                Some("wss://second.local:8000/"),
                None,
                &NeverAsked,
                &Tries(Cell::new(0)),
                &said
            ),
            Plan::Dial { .. }
        ));
    }

    #[test]
    fn an_empty_address_is_refused_not_taken_for_the_bare_form() {
        for empty in ["", "   "] {
            let got = plan(
                Some(empty),
                Some(PRIMARY),
                &NeverAsked,
                &Tries(Cell::new(0)),
                &Said::default(),
            );
            assert_eq!(got, Plan::Refused(EMPTY_ADDRESS));
        }
    }

    #[test]
    fn the_bare_form_without_a_primary_refuses_and_probes_nothing() {
        for none in [None, Some(""), Some("  ")] {
            assert_eq!(
                plan(
                    None,
                    none,
                    &NeverAsked,
                    &Tries(Cell::new(0)),
                    &Said::default()
                ),
                Plan::Refused(NO_PRIMARY)
            );
        }
    }

    #[test]
    fn a_secondary_with_nothing_saved_is_explained_in_its_own_words() {
        let says = explain_refusal(401, "authentication server unreachable");
        assert!(
            says.contains(UNREACHABLE) && says.contains("nothing saved"),
            "{says}"
        );
        assert_eq!(
            explain_refusal(401, "bad token"),
            "The node refused the connection (status 401)."
        );
        assert_eq!(
            explain_refusal(503, UNREACHABLE),
            "The node refused the connection (status 503)."
        );
    }

    #[test]
    fn the_real_pause_ends_at_once_when_stopped_and_otherwise_returns_true() {
        let stop = Arc::new(AtomicBool::new(false));
        let pause = SleepPause::new(stop.clone(), Duration::from_millis(5));
        assert!(pause.pause());
        stop.store(true, Ordering::SeqCst);
        let long = SleepPause::new(stop, Duration::from_secs(60));
        let t = Instant::now();
        assert!(!long.pause());
        assert!(t.elapsed() < Duration::from_secs(1));
    }

    struct Dials(RefCell<Vec<(String, bool)>>, Dialed);
    impl Dial for Dials {
        fn dial(&self, address: &str, verified: bool) -> Dialed {
            self.0.borrow_mut().push((address.to_owned(), verified));
            self.1.clone()
        }
    }
    fn dials(result: Dialed) -> Dials {
        Dials(RefCell::new(vec![]), result)
    }

    #[test]
    fn the_attach_entry_waits_through_a_primary_outage_and_dials_it_on_recovery() {
        let (probe, said, dial) = (
            script(&[Answer::Silent, Answer::Silent, Answer::Primary]),
            Said::default(),
            dials(Dialed::Connected),
        );
        let got = attach(
            None,
            Some(PRIMARY),
            &probe,
            &Tries(Cell::new(10)),
            &said,
            &dial,
        );
        assert_eq!(
            got,
            Attached::Connected {
                address: PRIMARY.into()
            }
        );
        assert_eq!(*said.0.borrow(), vec![WAITING.to_owned()]);
        assert_eq!(
            *dial.0.borrow(),
            vec![(PRIMARY.to_owned(), true)],
            "dialled once, verified"
        );
    }

    #[test]
    fn the_attach_entry_never_dials_while_the_primary_is_down_or_not_the_primary() {
        for answer in [Answer::Silent, Answer::NotPrimary] {
            let dial = dials(Dialed::Connected);
            let got = attach(
                None,
                Some(PRIMARY),
                &script(&[answer]),
                &Tries(Cell::new(3)),
                &Said::default(),
                &dial,
            );
            assert_eq!(got, Attached::Stopped);
            assert!(dial.0.borrow().is_empty(), "nothing dialled for {answer:?}");
        }
        let dial = dials(Dialed::Connected);
        let got = attach(
            None,
            None,
            &NeverAsked,
            &Tries(Cell::new(0)),
            &Said::default(),
            &dial,
        );
        assert_eq!(got, Attached::Failed(NO_PRIMARY.into()));
        assert!(dial.0.borrow().is_empty());
    }

    #[test]
    fn the_attach_entry_dials_an_explicit_secondary_as_given_and_explains_its_refusal() {
        let dial = dials(Dialed::Refused {
            status: 401,
            body: UNREACHABLE.into(),
        });
        let got = attach(
            Some(" wss://second.local:8000/ "),
            Some(PRIMARY),
            &NeverAsked,
            &Tries(Cell::new(0)),
            &Said::default(),
            &dial,
        );
        assert_eq!(
            *dial.0.borrow(),
            vec![("wss://second.local:8000/".to_owned(), false)]
        );
        assert_eq!(got, Attached::Failed(explain_refusal(401, UNREACHABLE)));
        let dial = dials(Dialed::Connected);
        let got = attach(
            Some(""),
            Some(PRIMARY),
            &NeverAsked,
            &Tries(Cell::new(0)),
            &Said::default(),
            &dial,
        );
        assert_eq!(got, Attached::Failed(EMPTY_ADDRESS.into()));
        assert!(dial.0.borrow().is_empty());
    }
}
