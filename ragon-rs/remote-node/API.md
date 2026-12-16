# ragon-remote-node: modules, owners and the API between them

Remote access (NetBird) on a node without Python or Docker: the Windows node first (0.9.11 bar row W7), then Mac and Linux from the same code. The crate is std-only plus `ragon-supervisor` (for its `json`). Every function takes the paths, names and answers it needs, so the tests run on Linux.

## Who owns what (W7 split, 2026-12-15)

| Piece | Module or file | Owner |
|--|--|--|
| Native `netbird-server` build | `scripts/build_netbird_server.sh` | rel11-w-netbird |
| Control plane: config, command line, first start, management API | `control_plane.rs`, `confine.rs`, `management.rs`, `../supervisor/sidecars/netbird-server.json` | rel11-w-netbird |
| Paths of the remote state | `paths.rs` | rel11-w-netbird (add helpers freely, keep the existing names) |
| CA and certificates (rcgen), public certificate and its renewal task | new modules, e.g. `ca.rs`, `public_cert.rs` | rel11-w-remote-server |
| Box deploy and the reverse tunnel sidecar | `tunnel.rs`, `../supervisor/sidecars/netbird-tunnel.json`, new `box_deploy.rs` | rel11-w-remote-server |
| The node's own peer and the `netbird` watcher sidecar | `peer.rs`, `watch.rs`, `../supervisor/sidecars/netbird.json` | rel11-w-remote-client |
| Launcher wiring `ragon node remote …`, the HTTPS `Transport`, enrolment listener, peers, revoke, status, remove | `ragon-rs/src/` (launcher), not this crate | rel11-w-remote-client |
| Box proofs (W7 rows in the Windows proofs list) and W7 integration | | rel11-w-netbird |

A change to a module someone else owns goes through that owner (an inbox line). Supervisor, firewall, advertisement, status and log code stays rel11-w-shared's (interfaces I1/I2); ask with `HOOK for rel11-w-shared`.

## The API

### `paths`
- `RemoteDirs { state, server }`. `RemoteDirs::unix(home)` gives `~/.config/dreamference/remote` and its `server/`. `RemoteDirs::windows(node_dir)` gives `<node_dir>\netbird` and `<node_dir>\netbird-server`. `RemoteDirs::here()` and `from_env(windows, var)` read `RAGON_NODE_DIR`, `ProgramData` or `HOME`.
- Files: `server_config()` (config.yaml), `server_certificate()` (tls.crt), `server_key()` (tls.key), `server_data()`, `tunnel_key()` (tunnel_ed25519), `tunnel_known_hosts()` (known_hosts), `record()` (remote.json).
- Constants `STATE_SIDECAR` ("netbird") and `SERVER_SIDECAR` ("netbird-server").

### `control_plane`
- Constants:
  - `NETBIRD_VERSION`;
  - ports: `CONTROL_PLANE_PORT` (33073, the management, signal and API listener, which the tunnel forwards to), `HEALTH_PORT` (33446), `METRICS_PORT` (33447);
  - on the box: `BOX_PUBLIC_PORT` (443), `RELAY_PORT` (33080), `STUN_PORT` (3478);
  - `OVERLAY_DOMAIN` (netbird.selfhosted);
  - environment: `SETUP_PAT_ENV`, `GEOLOCATION_OFF_ENV`.
- `ServerConfig::new(dns_name, relay_name, secret, store_key)`, then `render_config(&config, &dirs) -> Result<String, Refused>`.
- `server_command(install_dir, &dirs, windows) -> Command { program, args, env }`: the supervised start (the descriptor's command); it never hands out a setup token.
- `first_start_command(install_dir, &dirs, windows, &Confined) -> Result<Command, String>`: the first start, with the setup switch. The proof must be for exactly the program the command runs (`Confined::is_for`: the same file once resolved); a proof read back for another file is refused, and the command runs the proven path.
- `management_url(dns)`, `relay_address(relay)`, `program_name(windows)`, `node_peer_name(node_id)` (`ragon-<id>`), `overlay_name(node_id)` (`ragon-<id>.netbird.selfhosted`).

### `confine`
- `Confined` is the proof the first start needs. Outside this crate's tests only `prove(program) -> Result<Confined, String>` makes one, and it is the shared supervisor's read-back alone, `ragon_supervisor::confine::prove(program)` (rel11-w-shared, merged into this branch from rel11/w-shared 8ebb6651); it takes no evidence from its caller. A refusal keeps the shared reason and adds that the first start waits.
  - Windows: the active firewall policy holds an enabled, unnarrowed block of exactly this program inbound and outbound on every profile, the firewall service runs with every profile on, and no enabled allow rule overrides block rules; a refused or failed read refuses.
  - Linux: this process's network namespace lists only `lo` (the bwrap integration test). Elsewhere nothing is proven.
- `Confined::program()` is the program the read-back was for; `Confined::how()` the evidence text.
- The descriptor `../supervisor/sidecars/netbird-server.json` is `confined` (I1), so the shared install gives the program an unnarrowed inbound and outbound block on every profile (`ragon_supervisor::sidecar_run::firewall_rules`, `firewall::Block::BOTH`), each tier checked on its own by `tests/confined_descriptor.rs`. Its Windows `box_proof` tests (ignored, elevated) make the rules on the real firewall and read the proof back, also with either block switched off.

### `management` (NetBird's REST API over a caller-supplied HTTPS)
- `trait Transport { fn request(&mut self, method, path, body: Option<&str>, token: Option<&str>) -> (u16, String) }`. It sends `Authorization: Token <token>` and returns status 0 when nothing answered. The launcher's implementation (reqwest and rustls, CA pinned) belongs to rel11-w-remote-client.
- `setup_required(t) -> Option<bool>`.
- `first_setup(t, &Confined, node_peer_name, password) -> Result<FirstSetup { token, user_id }, Refused>`.
- `renew_token(t, token, user_id, "YYYYMMDD") -> Result<String, Refused>`: a 365-day token; it prunes the older ones and the setup token.
- `owner_id(t, token)`.
- `setup_key(t, token, name, minutes 1..=1440, ephemeral) -> Result<String, Refused>`: one use, bounded life.
- `peers(t, token) -> Option<Vec<Peer { id, name, dns_label, connected, last_seen, os }>>`.
- `delete_peer(t, token, id) -> bool`.
- `pick_peer(&peers, wanted, node_overlay_name) -> Pick::{One, None, Several, ThisNode}`: an exact match wins over a prefix, case-insensitive.
- `Refused(String)` is console wording from the HTTP status alone. It never carries server text.

### `setup` (rel11-w-netbird)
- `Stage::new(&dirs, install_dir, windows, dns_name, relay_name, node_id, "YYYYMMDD")`; `health_port`, `metrics_port` and `ready_within` are public, so tests can move them.
- `trait Processes { stop_tunnel, start_supervised, start_first(&Command), stop_server }`: each returns `Result<(), String>` and is Ok when there is nothing to do.
- `control_plane(&stage, transport, processes, prove) -> Result<String, Refused>`: the stage as a whole (see "Setup order"). It returns the token, which it also keeps in `admin-token`.
- `write_files(&stage) -> Result<relay secret, Refused>`. The box's relay shares that secret.
- `wait_ready(t, within)`, `read_private(&dirs, name)`, and the names `RELAY_SECRET`, `STORE_KEY`, `ADMIN_TOKEN`, `OWNER_PASSWORD`.
- The launcher's `remote setup` arm (rel11-w-remote-client's `src/remote_primary.rs`) calls `control_plane` after the CA and certificate stages and before the box, tunnel and own-peer stages, as Linux orders them.

### `tunnel` (rel11-w-remote-server)
- `BOX_TUNNEL_PORT` (8443), `BOX_TUNNEL_USER`.
- `ssh_program(windows, system_root, path_ssh)`, `ssh_args(&dirs, dns, windows)`.
- `tunnel_start(RAGON_AIRGAPPED, …) -> TunnelStart::{Dial(args), Hold(reason)}`: it dials only on an explicit `0`.
- `tunnel_start_here(&dirs, dns_name) -> TunnelStart`: the same, reading `AIRGAPPED_ENV` (`RAGON_AIRGAPPED`) from this process's environment as the supervisor left it, on this system. The launcher's `ragon node remote tunnel` (rel11-w-remote-client's wiring) must call this one; nothing on this branch calls it yet. Unset, empty or anything but `0` holds.

### `peer` and `watch` (rel11-w-remote-client)
- `parse_status(netbird status --json) -> PeerState { fqdn, ip, management, signal, peers_connected, peers_total }`.
- `Observed::{Status, NoClient}`.
- `detail(&observed)` is the one-line detail.
- `status_body(&observed)` gives `{detail, overlay_up, overlay_ip, overlay_name}`, which Matrix reads.
- `watch::serve(loopback addr, observe)` serves `GET /healthz` and `GET /status`. `ask_client(path)`, `client_path(…)`.

## The contracts between the pieces

- **Certificates to control plane.** The control plane reads PEM files at `dirs.server_certificate()` (the chain) and `dirs.server_key()`, and loads them once at start. After a renewal, restart the `netbird-server` sidecar.
- **Tunnel to control plane.** The tunnel forwards box `127.0.0.1:8443` to node `127.0.0.1:CONTROL_PLANE_PORT`.
- **Setup order.** `setup::control_plane(&Stage, transport, processes, confine::prove)` runs the control plane's stage of `remote setup` (the Linux `_stage_control_plane`). The launcher supplies `setup::Processes`: stop the tunnel, the supervised start, the first start as its own child, and stop. The order is:
  1. `confine::prove` for the program, before any start. A store with no owner answers `/api/setup` on any start, the supervised one included, and only a start can tell whether the store has its owner. Without the proof nothing starts and nothing is written;
  2. `write_files`: the relay secret and the store key, made once and then kept (a new store key leaves the store unreadable), and `render_config` written privately. A file is written only when its value changes, whole, through a temporary file renamed over it;
  3. the tunnel stopped (the caller's tunnel stage starts it again), then the supervised start and `wait_ready`;
  4. already set up with `admin-token` kept: `owner_id` and `renew_token`, and the old token is kept if that fails. Already set up with the token lost: refused, and nothing changes (`remove --purge` starts over);
  5. not set up: stop; start `first_start_command(.., &proof)?` with the proof from step 1; wait for `setup_required() == Some(true)`; `first_setup` with a random password kept in `owner-password`; the one-day token kept at once, then `renew_token`; stop the first start (also on any failure); the supervised start.

  The token and the password go to private files in the state folder, `admin-token` and `owner-password`. On Unix they are 0600 in a 0700 folder. On Windows they live in the installer's state folder, closed to the engine's account. This is how Linux keeps them (`RemoteSettings.write_private`) and where the launcher reads them (`src/remote_primary.rs`). The chat crate's secrets (Q63, I2) are also private files written whole, but they live under its own `secrets/` folder. Whether the token should move there is an open question for the owner. The token never goes into a console line, a log or a command line.
- **Air-gapped start.** Every start of the server sets `GEOLOCATION_OFF_ENV`; the descriptor does too.
- **Descriptors.** The three descriptors ship in the supervisor's folder `ragon-rs/supervisor/sidecars/` (I1), which the installer copies beside the supervisor, so a normal install plans them and makes the control plane's two blocks (`tests/confined_descriptor.rs` loads that folder with the supervisor's own loader). The node policy keeps all three off until `remote setup` turns them on (spec §0.6).

## Rules for every piece

- **Never in a repository:** credentials in errors, logs or arguments; real addresses or home paths (tests generate them: `peer::test_overlay_ip()`).
- **Tests run on Linux.** Windows behaviour is pure functions with tests plus box rows. Builds and tests run on the NetBird build host (I9) under its lock.
- **Running the integration test.** The real-server tests run in a loopback-only namespace (they take turns on port 33073, so no thread option is needed): `NETBIRD_SERVER_BIN=<scripts/build_netbird_server.sh linux <arch> output> bwrap --unshare-net --dev-bind / / cargo test --offline -- --include-ignored`. Build it first, outside the namespace.
