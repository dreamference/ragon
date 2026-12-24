//! The simulated user's browser, its seeded sessions and the DevTools message recorder (`BU34`,
//! specs/DREAMFERENCE_RAGON_BROWSER_USE.md §8.2). Shared by `BU35` (the injection suite) and
//! `BU36` (the gate run) through `mod support;`.
//!
//! - [`ws`]: just enough of RFC 6455 to play a browser's DevTools socket, and a tiny client.
//! - [`recorder`]: every DevTools request `ragon-browser` sends, in order, and the assertions.
//! - [`sites`]: the four signed-in loopback sites, the outside origin and the user tabs, with
//!   session cookies enforced and every request logged.
//! - [`mcp_client`]: the MCP client and turn owner that drive `ragon-browser`'s dispatcher.
//! - [`user_browser`]: the consent gate, the recording proxy and the deterministic stand-in
//!   browser (or a real Chromium behind the same proxy).
#![allow(dead_code)]

pub mod mcp_client;
pub mod recorder;
pub mod sites;
pub mod user_browser;
pub mod ws;

/// What the profile is seeded with; the same file `tests/browser_sites/` is checked against.
pub const MANIFEST: &str = include_str!("seed_manifest.json");

/// A fixture's listening socket. Dropping it ends the accept loop, which closes the socket: a suite
/// starts hundreds of these servers and would otherwise run out of file descriptors.
pub struct Listening {
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    wake: Box<dyn Fn() + Send + Sync>,
}

impl Listening {
    /// `accept` takes one connection; `wake` opens one, so that a waiting `accept` returns.
    fn run<S: Send + 'static>(
        accept: impl Fn() -> std::io::Result<S> + Send + 'static,
        wake: impl Fn() + Send + Sync + 'static,
        serve: impl Fn(S) + Clone + Send + 'static,
    ) -> Self {
        use std::sync::atomic::{AtomicBool, Ordering};
        let stop = std::sync::Arc::new(AtomicBool::new(false));
        let stopped = std::sync::Arc::clone(&stop);
        std::thread::spawn(move || {
            loop {
                let stream = accept();
                if stopped.load(Ordering::SeqCst) {
                    break;
                }
                let Ok(stream) = stream else { continue };
                let serve = serve.clone();
                std::thread::spawn(move || serve(stream));
            }
        });
        Self { stop, wake: Box::new(wake) }
    }

    pub fn tcp(
        listener: std::net::TcpListener,
        serve: impl Fn(std::net::TcpStream) + Clone + Send + 'static,
    ) -> Self {
        let address = listener.local_addr().unwrap();
        Self::run(
            move || listener.accept().map(|(stream, _)| stream),
            move || drop(std::net::TcpStream::connect(address)),
            serve,
        )
    }

    pub fn unix(
        path: &std::path::Path,
        serve: impl Fn(std::os::unix::net::UnixStream) + Clone + Send + 'static,
    ) -> Self {
        let listener = std::os::unix::net::UnixListener::bind(path).unwrap();
        let path = path.to_owned();
        Self::run(
            move || listener.accept().map(|(stream, _)| stream),
            move || drop(std::os::unix::net::UnixStream::connect(&path)),
            serve,
        )
    }
}

impl Drop for Listening {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::SeqCst);
        (self.wake)();
    }
}
