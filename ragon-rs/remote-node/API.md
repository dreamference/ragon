# ragon-remote-node: modules, owners and the API between them

Remote access (NetBird) on a node without Python or Docker: the Windows node first (0.9.11 bar row W7), then Mac and Linux from the same code. The crate is std-only plus `ragon-supervisor` (for its `json`). Every function takes the paths, names and answers it needs, so the tests run on Linux.

## Who owns what (W7 split, 2026-12-15)

| Piece | Module or file | Owner |
|--|--|--|
| Native `netbird-server` build | `scripts/build_netbird_server.sh` | rel11-w-netbird |
| Control plane: config, command line, first start, management API | `control_plane.rs`, `confine.rs`, `management.rs`, `sidecars/netbird-server.json` | rel11-w-netbird |
| Paths of the remote state | `paths.rs` | rel11-w-netbird (add helpers freely, keep the existing names) |
| CA and certificates (rcgen), public certificate and its renewal task | new modules, e.g. `ca.rs`, `public_cert.rs` | rel11-w-remote-server |
| Box deploy and the reverse tunnel sidecar | `tunnel.rs`, `sidecars/netbird-tunnel.json`, new `box_deploy.rs` | rel11-w-remote-server |
| The node's own peer and the `netbird` watcher sidecar | `peer.rs`, `watch.rs`, `sidecars/netbird.json` | rel11-w-remote-client |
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
- `server_command(install_dir, &dirs, windows, first_start: Option<&Confined>) -> Command { program, args, env }`. Pass `Some` only for the first start. The supervised start (the descriptor) is the same command with `None`.
- `management_url(dns)`, `relay_address(relay)`, `program_name(windows)`, `node_peer_name(node_id)` (`ragon-<id>`), `overlay_name(node_id)` (`ragon-<id>.netbird.selfhosted`).

### `confine`
- `Confined` is the proof the first start needs. Outside this crate's tests only `prove(program)` makes one, and it reads the platform itself (it takes no evidence from its caller):
  - Windows: the shared firewall code's read-back `ragon_supervisor::firewall::confined_blocks(program) -> Result<Vec<Block>, String>` (rel11-w-shared; signature agreed by HOOK 12-16). Both `Block::Inbound` and `Block::Outbound` must be blocked now; a missing direction, or a read-back that fails (a profile off, local rules not honoured, nothing readable), refuses and names what is missing.
  - elsewhere: the kernel's `/proc/self/net/dev` for this process, which must list only `lo` (the bwrap integration test).
- A build without the shared read-back (feature `shared-confined` off) refuses on Windows: a Windows primary's first start needs rel11/w-shared's read-back (PR #522). Once #522 is in next/0.9.11 the feature goes and every build has it.
- The descriptor `sidecars/netbird-server.json` is `confined` (I1), so the shared install gives the program an unnarrowed inbound and outbound block on every profile (`ragon_supervisor::sidecar_run::firewall_rules`, `firewall::Block::BOTH`), each tier checked on its own by `tests/confined_descriptor.rs` (`cargo test --features shared-confined` with rel11/w-shared's supervisor in ../supervisor). Its Windows `box_proof` tests (ignored, elevated) make the rules on the real firewall and read the proof back, also with either block switched off.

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
- **Setup order.** The first setup runs in this order, then hands the token to the secret store (Q63), never to a file or a command line:
  1. `render_config`;
  2. `confine::prove`;
  3. start `server_command(.., Some(&proof))`;
  4. wait for `setup_required() == Some(true)`;
  5. `first_setup`, then `renew_token`;
  6. stop;
  7. the supervised start.
- **Air-gapped start.** Every start of the server sets `GEOLOCATION_OFF_ENV`; the descriptor does too.
- **Descriptors.** The three descriptors stay in `sidecars/` here until the supervisor can leave a sidecar off until `remote setup` turns it on. The supervisor starts every descriptor in its own folder (spec §0.6).

## Rules for every piece

- **Never in a repository:** credentials in errors, logs or arguments; real addresses or home paths (tests generate them: `peer::test_overlay_ip()`).
- **Tests run on Linux.** Windows behaviour is pure functions with tests plus box rows. Builds and tests run on the NetBird build host (I9) under its lock.
- **Running the integration test.** The real-server test runs in a loopback-only namespace: `NETBIRD_SERVER_BIN=<scripts/build_netbird_server.sh linux <arch> output> bwrap --unshare-net --dev-bind / / cargo test --offline -- --include-ignored`. Build it first, outside the namespace.
