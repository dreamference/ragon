# Accounts: the service, the launcher half, the patches and the cap

The specification is `specs/DREAMFERENCE_AUTH.md`; the user guide is [accounts](../nodes/accounts.md). This note says where the pieces are and what to keep when touching them.

## The accounts service (Python, `dreamference/accounts/`)

It runs beside the model gate, not in it: the user unit `ragon-accounts.service` (`AccountsService.ensure_running`), written, enabled and restarted by every `ragon-admin server start` once the gate answers, stopped and disabled by `server stop`, bounded at 256 MiB (one argon2id hash at a time, 64 MiB each), on 127.0.0.1:18100 only; a secondary's unit runs it with `--secondary`. `ragon-admin node primary <node id or name>` finds the primary in the advertisements, pins its CA at `~/.ragon/nodes/<id>/ca.pem` (fetched once, then only the chain counts: the certificate names DNS names, the advertisement an address), pins its id, rewrites the unit and `try-restart`s it, so a node pinned after `server start` forwards at once; a pinned node's service forwards even from an older unit. The first open of a store of 0.9.12, by whichever command comes first after an update, stops this unit before it changes the store and starts it after the last step (`accounts_cutover.py`); if the older service does not end, the command refuses and the store stays as it is. The primary keeps everything in one SQLite file under the node's state directory (mode `0600`).

At startup and while it runs, the accounts service checks paired nodes for a later emergency promotion. When it verifies one, it closes the local writer and records the replacement. Use `ragon-admin node primary <id>` to rejoin as a secondary. It asks over SSH with the key and the pinned host key of the pairing. An emergency promotion removes the former primary's full key from the promoted node and leaves one line that only answers `accounts-role`; a new pairing with that primary replaces the line. An answer that cannot be verified closes nothing. If the service cannot ask another node and has no recorded replacement, it opens the store and reports that in Admin and the service log. A copied backup restored on a machine that was never paired still requires the operator to turn off the old primary first.

| File | Holds |
|---|---|
| `accounts_store.py` | users, argon2id password hashes, refresh tokens and API keys as SHA-256 only, the audit lines (never a password, token or key) |
| `accounts_service.py`, `accounts_oauth.py`, `accounts_jwt.py`, `accounts_auth_code.py` | `/oauth/token` grants, the vendor-shaped tokens and claims, authorization codes |
| `accounts_device.py`, `accounts_device_entry.py` | the device authorization flow and its entry page |
| `accounts_admin.py`, `accounts_migrate.py` | `ragon-admin node user …`, `node primary`, `node migrate` |
| `accounts_secondary.py` | a secondary's pinned primary, its key set (re-read hourly and on an unknown key id, at most once a minute) and 60 s answer cache; it keeps no accounts. When nobody answers at the primary's model port it asks at the primary's door (`node/primary_door.py`), whose certificate has to name the pinned primary. A primary pinned at its door is known at a reopened model port by the machine's own authority, which it proves at the door and which is kept beside the pin as `machine-ca.pem` |
| `accounts_key_set.py`, `accounts_key_admin.py` | the signing-key rollover: current, next and retiring key files, the timetable, `ragon-admin node signing-key {status,rotate,rotate-and-retire,auto}` |
| `accounts_bindings.py` | phone and chat pairings |
| `accounts_usage.py` | usage per user, day and client kind, and the unauthenticated counts |
| `accounts_forgejo_client.py`, `forge_oauth_client.py`, `forge_accounts.py` | Forgejo sign-in through the primary |

`accounts_error.py` fixes the error shapes: `/oauth/*` uses RFC 6749's, `/ragon/v1/*` the vendor's. The node's service account and its key file live in `dreamference/node/service_key.py`.

## Lockout and rate limits

The primary reads `[accounts] shared_throttle` from its user-level `config.toml` when the accounts service starts. It defaults to off and is listed in Admin Labs. Turn it on and restart the primary accounts service to use the same SQLite counters across web, desktop and every other OAuth password client. Wrong passwords delay the next attempt for that account and address, and ten failures lock that pair for 15 minutes. Over 50 remote failures in one hour pause remote sign-in for that account. The primary's loopback bypasses both limits, and existing sessions and refreshes continue. The counters survive restarts. Admin lists active address and hourly locks. The Admin unlock action and `ragon-admin accounts unlock <user>` clear both limits.

`accounts_limiter.py` keeps the legacy non-browser password limits and the account creation, pairing, device code and enterprise request limits in memory. `accounts_limit_routes.py` wires those limits to the routes. `accounts_source.py` uses the caller address set by the gate or web relay. The gate replaces incoming source headers, and forwarded addresses from a secondary count only when its key belongs to a paired node. Company sign-in starts and callbacks share 30 requests a minute per source. Limited answers include `Retry-After`.

## The launcher half (Rust, `ragon-rs/src/auth/`)

`mod.rs::start` runs at every start: it asks the gate who it is (`/ragon/v1/info`), pins the node's CA at first contact (`pin.rs`), checks that the one sign-in belongs to it and that it proves the authority the user confirmed and sets the environment every Codex process inherits. Against a node with no gate it does nothing.

**One pin store, one rule** (`pin.rs`). The terminal, the desktop app and the editor extension all reach the primary through this launcher, so the pins under `$CODEX_HOME/nodes` are the only ones. What is pinned is the cluster's authority (`/ragon/v1/ca.pem`), by the primary's id, plus the id last trusted at each name (`nodes/.names`). The user confirms it once, by the cluster's name and short fingerprint (the first ten bytes of the authority's SHA-256, `BA78-16BF-8F01-CFEA-4141`); a certificate remembered only for reading public pages gives no right to send a sign-in. A certificate renewed by the same authority is no change. Neither is the cluster's authority at the door (port 443) for a client that remembers the one of the model port, which is the machine's own: while the model port is closed, the machine proves itself at the door under the remembered one and names the other over that connection (`door_gate`, tracker #2047). With a pin held that proof is asked every time, by a list too, and an authority of the system never stands in for it. Where the door's own address was typed or saved, the proof is asked before the first question about a certificate that is not the pin (`meet_at`, tracker #2059). The cluster's authority is kept in `door-ca.pem` beside the pin, which stays as it is and still fits when the model port is open again; the launcher's own clients trust that authority alone at the door. A client that first met the primary at its door has it the other way round: the cluster's authority is the pin, and the machine's own, which the door gives at `/ragon/v1/machine-ca.pem`, is kept in `machine-ca.pem` beside it once the machine proved it, for the model port and the VPN name (`Door::keep_machine`, tracker #2321). `pin::path_at` gives the file for an address. Another authority, or another primary at a remembered name, is `pin::Replaced`: the start stops at once and asks once. Nothing is sent. The terminal says that the cluster's identity changed and names `ragon login --primary`, and the windows draw the same from `replaced` in `ragon login status --json`. A yes signs in again under the new fingerprint; it never points a stored sign-in at another authority.

`screen.rs` is the sign-in screen, `commands.rs` the `login`, `logout` and `sessions` forms, `slash.rs` the account slash commands, `signin_rpc.rs` the app-server request, `strings.rs` the five-language table. It writes `auth.json` only through Codex's `save_auth`.

## Managed settings for one account's remote sessions

With `[features] remote_sessions = true` in the primary's `~/.ragon/config.toml`, the operator can give an account Codex settings for its remote sessions: `~/.local/state/dreamference/model-gate/managed-config/<account id>.toml`, at most 64 KiB (`ragon-admin node user export` shows the id). `dreamference/vllm_server/model_gate_managed.py` reads the file once per attach and adds the settings to `thread/start`, `thread/resume` and `thread/fork` of that connection, as Codex's `config` overrides. The shared app-server checks them like any other setting; its own login plays no part, so two accounts on one node never see each other's settings.

- They are defaults: a setting that the client sends itself stays, and a thread that is already loaded keeps what it runs with.
- A change, a new file and the switch count from the next attach. An account without a file is carried byte for byte.
- A file that is not usable (not TOML, too large, a date in it) refuses that account's attach with 500 `managed_config_unavailable`; other accounts are not affected.
- A session that goes to the account's own linked computer (remote control) does not get them.
- `GET /backend-api/wham/config/bundle` answers the same file in Codex's bundle format to the signed-in account, `{}` without a file and the old 404 with the switch off. Ragon's own client does not ask for it.

The test with a real app-server runs with `RAGON_MANAGED_CONFIG_TEST_BIN=<built ragon> pytest tests/test_model_gate_managed.py`.

## The first account (AUTH §8.6)

`GET /ragon/v1/setup` says whether the node still has no account and whether the caller is on the node. The gate (`model_gate_service.py`, `mark_local` and `on_this_machine`) strips a client's `X-Ragon-Local` and adds it only for a loopback peer or one from the address it reached; the service (`accounts_oauth.py`, `first_account_refused`) refuses the first account without it. The first account runs `AccountsMigrate.migrate` once (`accounts_service.py::first_account`, and `accounts_admin.py::_first_account` for `node user add`). `AccountsService.ensure_running` installs the `ragon-accounts.service` user unit from `ModelGate.start`. In the launcher, `auth::start(gate, home, interactive)` reads the setup document only when `interactive`, and `first_run` decides: the create form (`screen::Node.first`), the plain line for another machine's node, or the usual screen. Unattended callers must stay outside that branch; `tests/auth_old_gate.rs` holds the test.

## The patches and the cap

`0005-hide-vendor-login` is deleted; `0038` to `0042` are the sign-in step, the account commands and status item, the login issuer, the sign-in bound to its primary and the `account/ragon/signIn` request. Their sizes, and the cap's history up to 115,500 bytes, are in [codex-build.md](codex-build.md). The cap is `test_the_patches_stay_small` in `tests/test_codex_branded_builder.py`; raise it only explicitly, in the row that needs it, and record the measured size in that row's report. The generated app-server schema files are regenerated in `0042`'s row and nowhere else.

`0046-ragon-loopback-http-origin` lets the account read and the request routing take a plain http origin on loopback (`localhost`, 127.0.0.0/8, `::1`). A node's own machine reaches its gate over plain http (`ragon-rs/src/auth/mod.rs`, `secure_gate` leaves a local host as it is), the gate's account stub answers `NO_CONSTRAINT` (no origin of its own), and Codex then checks the configured `chatgpt_base_url`; 0.9.9 accepted only https there, so the first account made `ragon` refuse to start on the node's own machine. Any other address is held to https as before, and an origin a server names (`workspace_backend_origin`) must still be https.

## Keep when touching this

- A struct the dependants build (the web crate's `Config`) needs every initializer found by `rg -n "Config \{" ragon-rs --type rust` before a change is done.
- A password never goes on a command line, into a log or an audit line.
- A secondary stores no accounts; do not add a table to it.
- The gate check of AUTH §10 (served and counted in 0.9.9, refused at 1.0) has its own tests; a change to the gate runs them.

## Directory provisioning and roles from groups (ENTERPRISE_AUTH part 2, planned for 0.9.13)

Not built yet. [DREAMFERENCE_ENTERPRISE_AUTH.md](../../specs/DREAMFERENCE_ENTERPRISE_AUTH.md) §10–§18 specifies the SCIM service (§11), the viewer role, the local administrator and the group mapping (§12), one test per rule (§15) and the issues in build order (§16). Until then two roles exist, group claims are ignored and nothing is pushed. When you change the re-check, the suspension flag, `set_role` or the last-admin check, read §11.5 and §12.2 first: both change what those mean.

## Signing-key rollover (ENTERPRISE_AUTH §6.2)

`signing-key.pem` stays the current key (an upgraded node's single key is simply current: nothing else is written until a step happens). A rollover adds `signing-key-next.pem` (listed in the JWKS at once, signs an hour later), then moves the old key to `signing-key-retiring.pem` (listed 3,900 s more, then its private part is deleted); `signing-keys.json` holds only times and key ids. Every file is 0600 and every change takes `signing-keys.lock`. The service and `ragon-admin` are different processes: the service re-reads when the state file changes and runs the timed steps (promote, delete, the 90-day automatic start) lazily on its next sign, verify or JWKS call. `rotate-and-retire` makes a new key current at once and removes every older key (and a staged one); outstanding access tokens stop verifying and clients use their refresh tokens. `rotate` and `rotate-and-retire` are refused while a paired member advertises a release before 0.9.11 or none (an unknown member counts as old); `--acknowledge-old-members` overrides it by hand, the automatic start never does. A secondary re-reads on `GET /.well-known/jwks.json?kid=<unknown>` (the gate names the kid of the token it could not verify) and every hour; a failed re-read keeps the held set. The Admin envelope signer has its own key, `admin-envelope-key.pem` (`AccountsEnvelopeJwt`), never rolled with this set: members pin its public key at pairing. It is a copy of the signing key made before the first rollover (an upgrade's pins keep verifying); its rotation stays with node certificates and fleet PKI (3.0). A primary move snapshots and restores the whole set (`signing-key*.pem`, `signing-keys.json`) and the envelope key, and relays the envelope public key to followers.
