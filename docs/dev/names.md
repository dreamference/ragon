# The project subdomain service (`ragon-rs/names`)

Row PW4 of `specs/DREAMFERENCE_RAGON_PUBLIC_WEB.md` (§13). A crate of its own with no path
dependency; no other crate builds against it. Tests: `cargo test --release` in `ragon-rs/names`
(`tests/pw4.rs`, `tests/tls.rs`), against an in-memory DNS stand-in, loopback HTTP and a stand-in
certificate authority. CI: `.github/workflows/names-test.yml` (`cargo test --release --locked` and
clippy; the crate's `Cargo.lock` is committed for that).

- **API** (JSON over POST): `/v1/claim`, `/v1/update`, `/v1/release`; `GET /v1/health`. Every call is
  signed with the node's ed25519 key over `ragon-name-v1\n<op>\n<name>\n<address>\n<time>`; a claim
  carries the public key, later calls are checked against the stored key. A signed time must be within
  5 minutes of the service's clock and later than the last update (replay).
- **Names:** 3 to 32 lowercase letters, digits, inner single hyphens; the reserved list is in
  `src/rules.rs` (a name or its hyphen-stripped form). Addresses must be public (no private, loopback,
  link-local, CGNAT, multicast, unique-local).
- **Store:** `names.json`, four fields per name (name, address, public key, time); a test reads it.
  Expiry 90 days; a request or `sweep` releases the stale names.
- **Abuse counters:** in memory, per address (requests per hour, claims and refusals per 24 hours) and
  per key (requests per hour, names held); none is written to disk. The address is the socket's peer.
- **DNS:** the `DnsZone` trait; `MemoryZone` (tests) and `ZoneFile` (an include file with one A or AAAA
  line per name, TTL 60). A provider adapter is a later row.
- **TLS front:** `ragon-names-service --tls-cert PEM --tls-key PEM` serves HTTPS (rustls, aws-lc, TLS 1.2
  and 1.3 only). A cert or key that cannot be loaded, or one flag alone, stops the start; without
  both the service listens on a loopback address only and refuses any other. At most 256
  connections at once; the peer address for the counters is the TCP peer (so a PROXY-protocol
  front is a later row).
- **Client transport:** `https://` is verified against the system roots (no skip switch, no
  redirects); `http://` only for loopback; an empty root store is an error. `ragon-name` has no
  default service address (`--service` or `RAGON_NAME_SERVICE`).
- **Node:** `client::run` handles `claim <name> --address <ip>`, `update --address <ip>`, `release`; it
  refuses at `/airgapped on` before connecting and says names are public first. It is wired as
  `ragon-admin web public name claim|update|release`, which resolves the air-gap level with the one
  reader (an unreadable level counts as on), refuses at on, and runs the `ragon-name` binary beside
  `ragon` with `--airgapped off`; the binary treats anything but `off` as on.
