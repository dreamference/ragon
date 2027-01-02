//! The project subdomain service and the node's name client (PW-15 to PW-19, §13).
//!
//! * [`rules`]: what a name and an address may be, and the reserved list (PW-17).
//! * [`limits`]: the abuse counters, per address (24 hours, in memory) and per key.
//! * [`store`]: the claim store; it holds exactly the four fields of PW-15.
//! * [`dns`]: the zone-write trait, an in-memory stand-in and a zone-file writer.
//! * [`service`]: the API as a pure request handler (no socket, injected clock).
//! * [`http`]: a small HTTP/1.1 server and client over `std::net`, plain on loopback or over TLS.
//! * [`tls`]: the TLS configurations of the service and of the node's client.
//! * [`args`]: the service's command line.
//! * [`client`]: the node's `name claim|update|release`.

pub mod args;
pub mod client;
pub mod dns;
pub mod http;
pub mod limits;
#[cfg(target_os = "linux")]
mod renewal;
pub mod rules;
pub mod service;
pub mod store;
pub mod tls;
pub mod wire;
