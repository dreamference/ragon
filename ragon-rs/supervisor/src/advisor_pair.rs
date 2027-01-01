//! The advisor pair's client side: one answer at a time over a transport to the two-box pair,
//! a clean failure for an answer the link loses, a reconnect by itself, and the restart rule
//! (rulings 15 and 92): the pair is restarted up to three times in a row without an answer
//! between, then the client stops and raises one alert. Ragon never waits on the pair: every
//! call returns within its limit, and a stopped pair answers `Stopped` at once.
//!
//! The transport is a trait. The tests drive it with `loopback` (a stage thread behind channels
//! that a script makes die mid-answer, drop the link or stay silent); the real one is the node
//! channel the advisor engine's stage link provides.

use std::time::{Duration, Instant};

/// Restarts allowed in a row (no answer between them) before the client stops and alerts.
pub const MAX_RESTARTS: u32 = 3;

/// What a transport sees while it waits for the pair's reply.
#[derive(Debug, PartialEq, Eq)]
pub enum Recv {
    /// The complete answer to request `id`.
    Answer(u64, String),
    /// The connection died (stage gone, link dropped): nothing more will come on it.
    PeerLost,
    /// Nothing arrived within the wait.
    Timeout,
}

pub trait Transport {
    /// (Re)start the pair and connect. False: it did not come up.
    fn restart(&mut self) -> bool;
    /// Send request `id`. False: the connection is already dead.
    fn send(&mut self, id: u64, prompt: &str) -> bool;
    /// Wait up to `wait` for the next event.
    fn recv(&mut self, wait: Duration) -> Recv;
}

/// Why an answer failed. None carries partial text.
#[derive(Debug, PartialEq, Eq, Clone)]
pub enum AskError {
    /// The link or a stage was lost before the answer was complete (advisor_peer_lost).
    PeerLost,
    /// The pair did not answer within the limit.
    TimedOut,
    /// The pair is down and could not be brought back for this call.
    Unavailable,
    /// Three restarts in a row did not give an answer: the client has stopped and alerted.
    Stopped,
}

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum State {
    Up,
    Down,
    Stopped,
}

pub struct PairClient<T: Transport> {
    transport: T,
    state: State,
    restarts: u32,
    next_id: u64,
    alerts: Vec<String>,
}

impl<T: Transport> PairClient<T> {
    /// A client whose first call starts the pair.
    pub fn new(transport: T) -> Self {
        PairClient { transport, state: State::Down, restarts: 0, next_id: 1, alerts: Vec::new() }
    }

    pub fn state(&self) -> State {
        self.state
    }

    pub fn restarts(&self) -> u32 {
        self.restarts
    }

    pub fn transport(&mut self) -> &mut T {
        &mut self.transport
    }

    /// The alerts raised since the last call, oldest first.
    pub fn take_alerts(&mut self) -> Vec<String> {
        std::mem::take(&mut self.alerts)
    }

    /// Bring a down pair back. Each attempt counts as one restart; the fourth stops the client.
    fn ensure_up(&mut self) -> Result<(), AskError> {
        match self.state {
            State::Up => return Ok(()),
            State::Stopped => return Err(AskError::Stopped),
            State::Down => {}
        }
        if self.restarts >= MAX_RESTARTS {
            self.state = State::Stopped;
            self.alerts.push(format!(
                "advisor pair stopped: {MAX_RESTARTS} restarts in a row gave no answer"
            ));
            return Err(AskError::Stopped);
        }
        self.restarts += 1;
        if self.transport.restart() {
            self.state = State::Up;
            Ok(())
        } else {
            Err(AskError::Unavailable)
        }
    }

    /// One answer within `limit`. A lost link or a silent pair fails this answer at once and
    /// leaves the next call to reconnect.
    pub fn ask(&mut self, prompt: &str, limit: Duration) -> Result<String, AskError> {
        self.ensure_up()?;
        let id = self.next_id;
        self.next_id += 1;
        if !self.transport.send(id, prompt) {
            self.state = State::Down;
            return Err(AskError::PeerLost);
        }
        let deadline = Instant::now() + limit;
        loop {
            let wait = deadline.saturating_duration_since(Instant::now());
            match self.transport.recv(wait) {
                Recv::Answer(got, text) if got == id => {
                    self.restarts = 0;
                    return Ok(text);
                }
                // An answer to an earlier, abandoned request: not this one's.
                Recv::Answer(..) => {}
                Recv::PeerLost => {
                    self.state = State::Down;
                    return Err(AskError::PeerLost);
                }
                Recv::Timeout => {
                    // The connection may hold a half-run answer nobody will read: start fresh.
                    self.state = State::Down;
                    return Err(AskError::TimedOut);
                }
            }
        }
    }
}

/// A stage behind channels, for tests and drills: the request goes to a stage thread that does
/// what the script says.
pub mod loopback {
    use super::{Recv, Transport};
    use std::collections::VecDeque;
    use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
    use std::thread::JoinHandle;
    use std::time::Duration;

    /// What the stage does with one request.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Act {
        /// Answer `advice: <prompt>`.
        Answer,
        /// Send part of the answer, then the stage dies.
        DieMidAnswer,
        /// The link drops with the request received and nothing sent.
        DropLink,
        /// Take the request and never answer.
        Silent,
    }

    enum Out {
        Part,
        Done(u64, String),
    }

    pub struct Loopback {
        script: VecDeque<Act>,
        /// Restarts to refuse (the pair does not come up) before one succeeds.
        pub refuse_restarts: u32,
        /// Restarts that were asked of the transport, accepted or not.
        pub restart_calls: u32,
        tx: Option<Sender<(u64, String, Act)>>,
        rx: Option<Receiver<Out>>,
        stage: Option<JoinHandle<()>>,
    }

    impl Loopback {
        /// A pair whose requests meet `script` in order; past its end the stage answers.
        pub fn new(script: &[Act]) -> Self {
            Loopback {
                script: script.iter().copied().collect(),
                refuse_restarts: 0,
                restart_calls: 0,
                tx: None,
                rx: None,
                stage: None,
            }
        }

        fn stop_stage(&mut self) {
            self.tx = None; // the stage's receive ends, its thread returns
            self.rx = None;
            if let Some(h) = self.stage.take() {
                let _ = h.join();
            }
        }
    }

    impl Drop for Loopback {
        fn drop(&mut self) {
            self.stop_stage();
        }
    }

    impl Transport for Loopback {
        fn restart(&mut self) -> bool {
            self.restart_calls += 1;
            self.stop_stage();
            if self.refuse_restarts > 0 {
                self.refuse_restarts -= 1;
                return false;
            }
            let (req_tx, req_rx) = channel::<(u64, String, Act)>();
            let (out_tx, out_rx) = channel::<Out>();
            self.stage = Some(std::thread::spawn(move || {
                // A silent stage holds the request, and with it the link, until the client
                // closes its end.
                while let Ok((id, prompt, act)) = req_rx.recv() {
                    match act {
                        Act::Answer => {
                            let _ = out_tx.send(Out::Done(id, format!("advice: {prompt}")));
                        }
                        Act::DieMidAnswer => {
                            let _ = out_tx.send(Out::Part);
                            return;
                        }
                        Act::DropLink => return,
                        Act::Silent => {
                            while req_rx.recv().is_ok() {}
                            return;
                        }
                    }
                }
            }));
            self.tx = Some(req_tx);
            self.rx = Some(out_rx);
            true
        }

        fn send(&mut self, id: u64, prompt: &str) -> bool {
            let act = self.script.pop_front().unwrap_or(Act::Answer);
            match &self.tx {
                Some(tx) => tx.send((id, prompt.to_string(), act)).is_ok(),
                None => false,
            }
        }

        fn recv(&mut self, wait: Duration) -> Recv {
            let Some(rx) = &self.rx else { return Recv::PeerLost };
            let deadline = std::time::Instant::now() + wait;
            loop {
                let left = deadline.saturating_duration_since(std::time::Instant::now());
                match rx.recv_timeout(left) {
                    // A partial answer is never handed on: only a Done ends an answer.
                    Ok(Out::Part) => {}
                    Ok(Out::Done(id, text)) => return Recv::Answer(id, text),
                    Err(RecvTimeoutError::Timeout) => return Recv::Timeout,
                    Err(RecvTimeoutError::Disconnected) => return Recv::PeerLost,
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::loopback::{Act, Loopback};
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::Arc;

    const LIMIT: Duration = Duration::from_millis(300);

    fn client(script: &[Act]) -> PairClient<Loopback> {
        PairClient::new(Loopback::new(script))
    }

    #[test]
    fn a_healthy_pair_answers() {
        let mut c = client(&[]);
        assert_eq!(c.ask("q", LIMIT).unwrap(), "advice: q");
        assert_eq!(c.state(), State::Up);
        assert_eq!(c.restarts(), 0);
    }

    #[test]
    fn a_stage_that_dies_mid_answer_fails_that_answer_without_partial_text() {
        let mut c = client(&[Act::DieMidAnswer]);
        let t = Instant::now();
        assert_eq!(c.ask("q", Duration::from_secs(5)), Err(AskError::PeerLost));
        assert!(t.elapsed() < Duration::from_secs(2), "fails at once, not at the limit");
        assert_eq!(c.state(), State::Down);
        // The next call reconnects by itself and answers.
        assert_eq!(c.ask("q2", LIMIT).unwrap(), "advice: q2");
        assert_eq!(c.state(), State::Up);
        assert!(c.take_alerts().is_empty());
    }

    #[test]
    fn a_dropped_link_fails_the_answer_and_the_client_reconnects() {
        let mut c = client(&[Act::DropLink]);
        assert_eq!(c.ask("q", LIMIT), Err(AskError::PeerLost));
        assert_eq!(c.ask("again", LIMIT).unwrap(), "advice: again");
        assert_eq!(c.transport().restart_calls, 2);
    }

    #[test]
    fn a_pair_that_never_answers_ends_the_wait_at_the_limit() {
        let mut c = client(&[Act::Silent]);
        let t = Instant::now();
        assert_eq!(c.ask("q", LIMIT), Err(AskError::TimedOut));
        let waited = t.elapsed();
        assert!(waited >= LIMIT && waited < LIMIT + Duration::from_secs(2), "{waited:?}");
        // The silent connection is dropped; the next call starts a fresh one.
        assert_eq!(c.ask("q2", LIMIT).unwrap(), "advice: q2");
    }

    #[test]
    fn three_restarts_in_a_row_then_stop_with_one_alert() {
        // Every request is lost: 1 start + restarts after each failure.
        let mut c = client(&[Act::DropLink; 8]);
        let mut errs = Vec::new();
        for _ in 0..6 {
            errs.push(c.ask("q", LIMIT).unwrap_err());
        }
        assert_eq!(
            errs,
            [
                AskError::PeerLost,
                AskError::PeerLost,
                AskError::PeerLost,
                AskError::Stopped,
                AskError::Stopped,
                AskError::Stopped
            ]
        );
        assert_eq!(c.state(), State::Stopped);
        assert_eq!(c.transport().restart_calls, MAX_RESTARTS);
        let alerts = c.take_alerts();
        assert_eq!(alerts.len(), 1, "one alert, not one per refused call: {alerts:?}");
        assert!(alerts[0].contains("stopped"));
    }

    #[test]
    fn refused_restarts_count_too() {
        let mut lb = Loopback::new(&[]);
        lb.refuse_restarts = 10;
        let mut c = PairClient::new(lb);
        for _ in 0..3 {
            assert_eq!(c.ask("q", LIMIT), Err(AskError::Unavailable));
        }
        assert_eq!(c.ask("q", LIMIT), Err(AskError::Stopped));
        assert_eq!(c.take_alerts().len(), 1);
    }

    #[test]
    fn an_answer_resets_the_restart_count() {
        // Lose, answer, lose, answer, ... never reaches three in a row.
        let script: Vec<Act> = (0..10).flat_map(|_| [Act::DropLink, Act::Answer]).collect();
        let mut c = client(&script);
        for _ in 0..10 {
            assert_eq!(c.ask("q", LIMIT), Err(AskError::PeerLost));
            assert!(c.ask("q", LIMIT).is_ok());
        }
        assert_eq!(c.state(), State::Up);
        assert!(c.take_alerts().is_empty());
    }

    #[test]
    fn ragon_keeps_working_while_the_pair_fails() {
        // Ragon's own work runs on another thread and never waits on the pair.
        let done = Arc::new(AtomicU64::new(0));
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let worker = {
            let (done, stop) = (done.clone(), stop.clone());
            std::thread::spawn(move || {
                while !stop.load(Ordering::SeqCst) {
                    done.fetch_add(1, Ordering::SeqCst);
                    std::thread::sleep(Duration::from_millis(5));
                }
            })
        };
        // The silent pair holds its call for the whole limit: at 100 ms a busy Mac gave the worker 4 turns of
        // the 5 asked for, so a limit of twenty times that.
        let silent = Duration::from_secs(2);
        // The worker's own start is not part of what is counted.
        let started = Instant::now();
        while done.load(Ordering::SeqCst) == 0 {
            assert!(started.elapsed() < Duration::from_secs(10), "the worker never ran");
            std::thread::yield_now();
        }
        let mut c = client(&[Act::DieMidAnswer, Act::Silent, Act::DropLink, Act::DropLink]);
        let before = done.load(Ordering::SeqCst);
        let t = Instant::now();
        let mut results = Vec::new();
        for _ in 0..6 {
            results.push(c.ask("q", silent));
        }
        let during = done.load(Ordering::SeqCst) - before;
        assert!(results.iter().all(|r| r.is_err()));
        assert_eq!(c.state(), State::Stopped);
        assert!(during >= 5, "Ragon's loop progressed while the pair failed: {during} steps");
        // ADV-T1's bound: no call waits past its limit plus slack, and the stopped pair is instant.
        assert!(t.elapsed() < silent + Duration::from_millis(2_900));
        // A refusal does not wait for its 30 s limit: each of three is far under it, and the quickest, which a
        // busy machine did not hold up, is instant.
        let refusals: Vec<Duration> = (0..3)
            .map(|_| {
                let t = Instant::now();
                assert_eq!(c.ask("q", Duration::from_secs(30)), Err(AskError::Stopped));
                t.elapsed()
            })
            .collect();
        assert!(refusals.iter().all(|took| *took < Duration::from_secs(2)), "{refusals:?}");
        assert!(refusals.iter().any(|took| *took < Duration::from_millis(50)), "{refusals:?}");
        stop.store(true, Ordering::SeqCst);
        worker.join().unwrap();
    }
}
