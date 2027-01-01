//! Remote access (NetBird) on a node with no Python and no Docker: the Windows node first (0.9.11
//! bar row W7), then the Mac and Linux nodes from the same code (owner answers Q77, Q78).
//!
//! The Linux primary's orchestration (dreamference/remote/, specs/DREAMFERENCE_RAGON_REMOTE_ACCESS.md
//! §2, §3) runs NetBird's combined server in a container, the reverse tunnel in a systemd user unit
//! and keeps its state in `~/.config/dreamference/remote`. A Windows node has none of those. This
//! crate is the portable replacement, and the native supervisor starts its processes from their
//! descriptors (`netbird-server.json`, `netbird-tunnel.json`, `netbird.json`, schema 1 of
//! ragon-rs/supervisor/src/sidecar.rs). They ship in the supervisor's folder
//! (`ragon-rs/supervisor/sidecars/`, interfaces I1), which the installer copies beside the
//! supervisor, so a normal install plans them, the control plane's firewall blocks included. The
//! node policy keeps all three off (`"enabled": false`) until `remote setup` turns them on: nothing
//! of remote access runs on a node whose owner never set it up (spec §0.6).
//!
//! - [`paths`]: where the remote state and the control plane's files live on each platform.
//! - [`ca`]: the node's certificate authority (EC P-256, name-constrained, `pathlen:0`) and the
//!   control plane's and the relay's certificates it issues, made in Rust instead of with `openssl`.
//! - [`confine`]: the proof, required before the control plane's first start, that no other host
//!   can reach it (on Windows the shared read-back of its `confined` descriptor's firewall blocks,
//!   elsewhere a loopback-only network namespace).
//! - [`control_plane`]: NetBird's combined server (management, signal and private DNS) as a native
//!   process on loopback (`netbird-server`): its configuration and its command line.
//! - [`tunnel`]: the reverse tunnel to the box (`ssh -N -R`) as a native process
//!   (`netbird-tunnel`), on Windows' own OpenSSH client; [`tunnel_key`], its own key and
//!   known-hosts file, closed to the engine's account; [`tunnel_run`], the sidecar's body (ssh
//!   started again ten seconds after it exits, as the Linux unit's `Restart=always`).
//! - [`box_deploy`]: the box deployed, updated and removed over the user's SSH, its files rendered
//!   here byte for byte as on Linux and the relay binary read from its pinned image without Docker.
//! - [`management`]: NetBird's management API as the node uses it (first setup, the node's token,
//!   setup keys, peers, revocation), over the caller's HTTPS.
//! - [`setup`]: the control plane's stage of `remote setup`: its secrets and configuration, the
//!   owner made on the confined first start alone, and the node's token renewed on every rerun.
//! - [`public_cert`]: the control plane's public certificate: lego (pinned), DNS-01 in Cloudflare,
//!   the CAA record, serving and renewing it; [`public_cert_task`], its daily renewal as a Windows
//!   scheduled task instead of a systemd timer.
//! - [`inventory`]: the remote rows of the node's certificate inventory (`overlay_ca`,
//!   `remote_control_plane`, `remote_relay`), each verified against its issuer.
//! - [`setup_run`]: the rest of `remote setup`'s steps as plain functions: the inputs, the plan,
//!   the box's facts, the relay's files, the record.
//! - [`status`]: `remote status`'s lines from the facts the launcher gathers, and the port-443
//!   TLS handshakes with the box (the Linux `RemoteBox._handshake`).
//! - [`switch`]: the supervisor's sidecars switched on or off in its settings, and its start and
//!   stop requests.
//! - [`peer`] and [`watch`]: the node's own peer as the `netbird` sidecar reports it, with the
//!   overlay address in its status detail (the Matrix bridge needs it).
//!
//! Beside remote access, the node's half of the cluster's certificates (FRONTDOOR R35, R39), which a
//! node with no Python needs too and which uses the same crates:
//!
//! - [`primary_pin`]: the one primary this node follows, pinned at pairing.
//! - [`primary_trust`]: whether a certificate is that of the primary a client means.
//! - [`cluster_certificate`]: the key, the request, and the checked and installed answer.
//! - [`node_account`]: the same two for a node whose service runs as an account of its own, which
//!   keeps the files and is asked over a local socket (on Windows a named pipe).
//! - [`cluster_port`]: the TLS of the node port, which accepts that primary only.
//! - [`node_doors`]: the node port itself, and the public model port of a paired node, which serves
//!   this machine alone; [`primary_only`], when it does and what other machines are told;
//!   [`link_report`], what the primary reads there.
//!
//! What stays as it is: NetBird itself (0.80.0, unpatched, scripts/build_netbird_server.sh), the
//! box (a Linux machine, deployed over SSH as today), the enrolment protocol (already in Rust on
//! the client side, ragon-rs/src/remote_join.rs) and every name, port and file of the spec.
//!
//! Pure where it can be: the functions take the paths and names they need, so the tests run on
//! every platform.

pub mod box_deploy;
pub mod ca;
pub mod cluster_certificate;
pub mod cluster_port;
pub mod confine;
pub mod control_plane;
pub mod former_relay;
pub mod inventory;
pub mod link_report;
pub mod management;
pub mod node_account;
pub mod node_doors;
mod node_http;
pub mod pairing_request;
pub mod pairing_wire;
pub mod paths;
pub mod peer;
pub mod primary_only;
pub mod primary_pin;
pub mod primary_trust;
pub mod public_cert;
pub mod public_cert_task;
pub mod record_fault;
mod served_model;
pub mod setup;
pub mod setup_run;
pub mod status;
pub mod switch;
pub mod tunnel;
pub mod tunnel_key;
pub mod tunnel_run;
pub mod watch;
