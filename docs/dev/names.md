# The project subdomain service (`ragon-rs/names`)

Row PW4 of `specs/DREAMFERENCE_RAGON_PUBLIC_WEB.md` (§13). A crate of its own with no path
dependency; no other crate builds against it. Tests: `cargo test --release` in `ragon-rs/names`
(`tests/pw4.rs`, `tests/tls.rs`), against an in-memory DNS stand-in, loopback HTTP and a stand-in
certificate authority.

- **API** (JSON over POST): `/v1/claim`, `/v1/update`, `/v1/release`; `GET /v1/health`. Every call is
  signed with the node's ed25519 key over `ragon-name-v1\n<op>\n<name>\n<address>\n<time>`; a claim
  carries the public key, later calls are checked against the stored key. A signed time must be within
  5 minutes of the service's clock and later than the last update (replay).
- **Names:** 3 to 32 lowercase letters, digits, inner single hyphens; the reserved list is in
  `src/rules.rs` (a name or its hyphen-stripped form). `dreamference` is reserved anywhere in a name,
  and `ragon` too, except inside an ordinary word such as `dragon` or `paragon` that is a whole
  hyphen part. Only new claims are refused; a held name can still be updated and released. Addresses must be public (no private, loopback,
  link-local, CGNAT, multicast, unique-local).
- **Store:** `names.json`, four fields per name (name, address, public key, time); a test reads it.
  Expiry 90 days; a request or `sweep` releases the stale names.
- **Abuse counters:** in memory, per address (requests per hour, claims and refusals per 24 hours) and
  per key (requests per hour, names held); none is written to disk. The address is the socket's peer;
  an IPv6 one is counted by its /64, an IPv4-mapped one as the IPv4 address. The table is bounded
  (`max_subjects`). Full, it drops the oldest request logs and never a claim, refusal or key counter;
  an eighth of it is kept for request logs and another eighth for refusals. A request
  whose refusal could not be counted, or a claim that could not, is answered `503 busy` and changes
  nothing; `/v1/health` always answers. The full sweep for day-old counters runs at most once a second.
- **DNS:** the `DnsZone` trait; `MemoryZone` (tests) and `ZoneFile` (an include file with one A or AAAA
  line per name, TTL 60). A provider adapter is a later row.
- **TLS:** `ragon-names-service --tls-cert PEM --tls-key PEM` serves HTTPS only (TLS 1.2 and 1.3). A file
  that cannot be loaded, or one flag alone, stops the start; without both the service listens on a
  loopback address only. In HTTPS mode the service checks the pair every second and uses
  `openssl x509` to read certificate expiry. If inspection fails at startup, HTTPS starts with
  the configured pair. The log and `tls-status.json` report that expiry warnings are unavailable,
  and the service retries inspection. During reload an inspection failure keeps the active pair
  and the service retries on the next check. Stage the new certificate chain and key beside
  their configured paths, then rename each file into place. A partial, unreadable, damaged or mismatched pair leaves
  the active certificate serving and records why. After a successful swap the next handshake uses
  the replacement. Existing connections finish normally.
- **Certificate notices:** The operator supplies replacement files. The service logs a daily warning
  starting 21 days before expiry and an hourly warning in the last three days. Once expired, the
  listener continues to present that pair and sends a daily notice until a valid replacement takes
  effect. Clients enforcing expiry refuse the old certificate. The data directory's
  `tls-status.json` records the active leaf's serial, fingerprint, Unix expiry time, notice and any
  reload error. The last notice time survives a restart. The node's client verifies `https://`
  against the system roots, follows no redirect, and takes `http://` for loopback only.
- **Automatic TLS renewal (Linux):** Keep the original TLS flags as the bootstrap pair. In the
  service unit's environment, set `RAGON_NAMES_CERT_NAME` to the listener's DNS hostname,
  `RAGON_NAMES_LEGO` to an absolute path to lego 5.5.2, and
  `RAGON_NAMES_CLOUDFLARE_TOKEN_FILE` to an absolute path to the service user's mode-0600 token
  file. Install lego from the Linux archive after verifying the SHA-256 pin in `runs/7206-s14.sh`.
  Give the token Zone:Read and DNS:Edit for the single Cloudflare zone holding the DNS-01 record.
  The service uses Let's Encrypt and gives lego only the checked file's descriptor path in its
  environment. Keep the service's data directory writable only by that service user.
  The private `acme/` directory holds the account, retry time and checked TLS generation. The
  service attempts renewal in the final third of the leaf's lifetime, up to 30 days before expiry.
  A failed attempt waits at least an hour and honors the authority's reset time up to seven days
  ahead. A saved deadline further in the future is discarded after a clock correction.
  A checked matching key and chain that cover all names on the serving leaf replace the managed
  generation in one rename. New connections receive that pair while open streams continue.
  On restart a valid managed pair with a later expiry than the bootstrap pair can stay in use
  when automatic ordering is off or its settings are refused. The watcher still picks up operator
  replacements from the original TLS paths while ordering is off.
- **Node:** `client::run` handles `claim <name> --address <ip>`, `update --address <ip>`, `release`; it
  refuses at `/airgapped on` before connecting and says names are public first. `ragon-admin web public
  name claim|update|release` (`remote_public_web_name.py`) asks the one air-gap reader, refuses unless it
  says `off`, and runs the `ragon-name` binary beside `ragon` with `--airgapped off`; the binary takes any
  other word, or none, as on. A claim whose answer was lost stays pending: the same claim again finishes
  it, `release` gives it up. A record keeps its service's address: a command for another service is
  refused before anything is sent, and a record without one is dropped only by a release that service
  accepts. There is no default service address (`--service` or `RAGON_NAME_SERVICE`).
- **Switch:** `[features] public_names` in `~/.config/dreamference/config.toml`, off by default: `claim`
  and `update` refuse, `release` still works. `ragon-name` is built and packaged beside `ragon` on every
  platform (never linked onto `PATH`); no public name service is deployed or configured by default (§13),
  so every command requires `--service https://<host>` or `RAGON_NAME_SERVICE`.
