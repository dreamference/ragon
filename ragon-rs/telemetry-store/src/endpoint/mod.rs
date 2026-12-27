//! One component's endpoint: a private Unix socket, or a named pipe of Windows. Both give the peers whose
//! account the system names as one that may write here, and what those send.

#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;

#[cfg(target_os = "linux")]
pub use unix::peer_allowed;
#[cfg(unix)]
pub(crate) use unix::{Conn, Endpoint};
#[cfg(windows)]
pub(crate) use windows::{Conn, Endpoint};
