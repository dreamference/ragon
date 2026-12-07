# The web UI on the public internet

*Proposed 2026-12-07 for 0.9.11; nothing built: `ragon web` (the crate `ragon-rs/web`, port 3100) can be served on the public internet like a hosted chat site, with sign-in by the primary's accounts, TLS and a public address, through the user's relay box. Open points carry "DEFAULT, open point Pn" (local to this document; P1 to P9 are questions Q107 to Q115) and are worked on with that default until the owner answers.*

**Builds on:** [RAGON_ASK](./DREAMFERENCE_RAGON_ASK.md) §4.2 and §4.3 (binding, credentials, `Origin` and `Host` checks), §19 (what is built of the web UI); [AUTH](./DREAMFERENCE_AUTH.md) §5.4 (the password grant), §5.6 (the accounts API), §14.4 (the login page on the primary); [RAGON_REMOTE_ACCESS](./DREAMFERENCE_RAGON_REMOTE_ACCESS.md) §1 (the box is untrusted), §2 (the pass-through and the reverse tunnel), §15 (a public certificate for the control plane); [RAGON_REMOTE_SESSIONS](./DREAMFERENCE_RAGON_REMOTE_SESSIONS.md) §14 (the phone page, requirement RS-3, which this document changes); [RAGON_AIRGAPPED](./DREAMFERENCE_RAGON_AIRGAPPED.md) and [RAGON_EGRESS](./DREAMFERENCE_RAGON_EGRESS.md); `ragon-rs/web/policy.json` (the message policy that `ragon web` and the desktop app both enforce).

---

## 0. Owner decisions

| # | Decision | Source |
|---|---|---|
| W0.1 | **The web UI can run on the public internet, like a hosted chat site:** sign-in with accounts, TLS, a public address. It is a 0.9.11 feature. | Owner, 2026-12-07 |
| W0.2 | **Users are the accounts on the primary node.** There is no separate sign-up. | Owner, 2026-12-07 |
| W0.3 | **Scope is chat and work:** Ask, and Work (coding and desk tasks on the node, with approvals). Work from the public page has the same sandbox and approvals as the desktop app. | Owner, 2026-12-07 |
| W0.4 | **Exposure is through the user's relay box, with a certificate; the node opens no port at home.** | Owner, 2026-12-07 |
| W0.5 | **Sign-in in the first release is password only, no second factor** (the owner corrected an earlier answer that required one). | Owner, 2026-12-07 |
| W0.6 | **Both address kinds:** a free name from the project (a subdomain service the project runs) by default, the user's own domain as an option; certificates are automatic. The domain and its hosting are an owner step (§13). | Owner, 2026-12-07 |
| W0.7 | **The phone page for remote control is reachable also from the internet,** through the user's relay box, with sign-in. It is the same page and the same switch as this document's (§11). Internet-facing work needs a hard security review on the strongest model, a gate row (PW13). | Owner, 2026-12-07 |
| W0.8 | **Sign-in attempts are rate-limited with lockout; a second factor stays available as an option later.** Coordinator default, the owner's veto is open. | Coordinator default, 2026-12-07, veto open |

---

## 1. Scope

In: the public listener and its route through the relay box (§3); the public address and certificates (§4, §5); sign-in and sessions for the internet (§6); what Ask and Work may do from there (§7); abuse limits (§8); logging (§9); the switch (§10); the phone page (§11); the platform table (§12).

Out: §14.

The threat model changes in one respect. Until now every `ragon web` client was on the machine, the LAN or the overlay, and the credential kept sandboxed commands out (ASK §4.3). From the internet, anyone can reach the sign-in page, so the password is the only gate, and a stolen session gives its holder the same power as the account has in the desktop app: Work threads on the node. Every rule below follows from that.

---

## 2. Who may sign in

- **PW-1. Accounts of the primary only.** The page signs in against the primary's password grant (AUTH §5.4). A secondary node never serves the public page in 0.9.11 (DEFAULT, open point P7).
- **PW-2. No sign-up from the internet.** The public page has no "Create an account" line and the listener refuses `POST /ragon/v1/users` (AUTH §5.6). Accounts are made by an admin on the primary or on the LAN page, as today.
- **PW-3. Service accounts are refused** (AUTH §5.4 already refuses them for the password grant); the refusal text is the same as for a wrong password, so the page does not reveal which names exist.
- **PW-4. An account with an empty or short password cannot sign in from the internet.** AUTH allows an empty password on the LAN. From the internet the account needs a password of at least 12 characters (DEFAULT, open point P3); the page answers with the same sentence as a wrong password and the account's owner sees the reason on the next LAN sign-in or in `ragon-admin user list` ("not allowed from the internet: password too short"). Password change is available from the internet once signed in, and enforces the same minimum.
- **PW-5. An account with the must-change flag** (AUTH §9) signs in and is taken to the change page only; no thread opens until the password is changed.
- **PW-6. Per-account switch.** An admin can bar an account from the internet (`ragon-admin web public deny <user>`) while it stays valid on the LAN. Default: every account with a long enough password may sign in.
- **PW-7. Admin accounts** may sign in, but the admin actions of `policy.json` (`adminActions`) are refused from the internet (§7).

---

## 3. How it is exposed

The relay box already runs haproxy in TCP mode on port 443, passing a connection whose TLS server name is the control plane's name to a reverse tunnel into the node (REMOTE_ACCESS §2). The public web UI adds a second route of the same kind.

- **PW-8. TLS ends on the node, not on the box** (DEFAULT, open point P1). haproxy routes by server name: the public name goes to a second loopback port of the reverse tunnel (the `ragon-tunnel` account may listen on a second port), the node's `ragon web` terminates TLS there with its own public certificate. The box therefore sees only TLS records, the server name and the byte counts, as it does for the control plane (REMOTE_ACCESS §1). A box that is taken over cannot read a prompt, a reply or a password, and cannot present a forged page because it holds no key of the name.
- **PW-9. The node opens no port.** The tunnel is outbound, kept by a user unit like `ragon-remote-tunnel.service`; `ragon web` binds the public listener to loopback only (a port distinct from 3100), and the box's tunnel account reaches only that port. A test scans the node's listening sockets with the public listener on and finds nothing on a non-loopback address that was not there before.
- **PW-10. The client's address reaches the node** through the PROXY protocol (version 2) that haproxy prepends on this route. The listener accepts it only from the tunnel's loopback connection and refuses a connection without it; without it every visitor would look like the box and no per-address limit would work (§8).
- **PW-11. The same box serves both uses.** The public name and the control plane's name are two server names on one port 443; one box, one tunnel unit pair. A user without remote access set up runs `ragon-admin web public setup`, which does the box half (the second route, the second tunnel port) exactly as `remote setup` does the first, over the same SSH alias (DEFAULT, open point P2).
- **PW-12. Port 80** passes through too (TCP, to the node's loopback) for the certificate's HTTP challenge (§5) and answers a redirect to HTTPS and nothing else.
- **PW-13. TLS profile:** version 1.2 and 1.3 only, modern cipher suites, HSTS with a one-year lifetime on the public name once a certificate has been issued, `Strict-Transport-Security` without `includeSubDomains` (the project's subdomain service hosts other users' names). The external scan (PW12) checks it.
- **PW-14. Only one origin is served:** the public name. `Host` must equal it (ASK §4.3, DNS rebinding); a request for any other host is closed without an answer.

---

## 4. The address

### 4.1 A name from the project (default)

The project runs a subdomain service (§13). A node claims a name under the project's domain, for example `<name>.<project domain>`, which points to the user's relay box.

- **PW-15. What the service stores:** the name, the box's public address, a public key chosen by the node, the time of the last update. Nothing else; no account, no email, no node id, no traffic.
- **PW-16. What passes through it:** DNS only. A visitor's browser asks the project's DNS for the name and gets the box's address; the page's bytes never touch a project machine. The project cannot read, redirect (without the node's key it cannot obtain a certificate for the name) or log a session. It does see, as any DNS operator does, which resolvers asked for the name.
- **PW-17. Claim and update:** `ragon-admin web public name claim <name>` sends the name, the box's address and the public key; later updates are signed with the key (a box that changes address calls `name update`). First come, first served; a name is 3 to 32 characters of letters, digits and hyphens, with a reserved list (the project's own names, common brand and service words). An unused name is released after 90 days of no update, or at once by `name release`.
- **PW-18. The service is optional.** A node with no network path to it, or at `/airgapped on`, keeps its last name and certificate; nothing in the page depends on the service being up after the claim.
- **PW-19. The names are public:** certificate transparency logs list every issued certificate, so a name is visible to anyone. The setup command says this before it claims a name.

### 4.2 The user's own domain (option)

- **PW-20.** The user points a DNS record (A or AAAA, or a CNAME) of their own name at the box and runs `ragon-admin web public domain <name>`. The node checks that the name resolves to the box before it asks for a certificate, and refuses a name that does not.
- **PW-21.** Nothing is sent to the project. The certificate is issued by the HTTP challenge through the box's port 80 route (PW-12). A DNS-challenge issuance (for a user whose box has no port 80) is not offered in 0.9.11 (DEFAULT, open point P5).
- **PW-22.** A user may have the project's name and their own name at the same time; the node then serves both, each with its own certificate and `Host` check.

---

## 5. Certificates

- **PW-23. Automatic.** The node obtains a certificate for each served name from a public ACME certificate authority (the same family of authority REMOTE_ACCESS §15 uses for the control plane), keeps the private key on the node (mode 0600 in `~/.config/dreamference/web-public/`, never on the box, never written to the repository), renews at one third of the lifetime remaining, and reloads `ragon web` without dropping open sessions.
- **PW-24. Which challenge:** HTTP-01 through the box's port 80 route, a request that the node answers itself; the box needs no ACME client. A failed renewal raises a warning in `ragon web public status` and in the page's admin banner 14 days before expiry; the certificate in use stays until it expires, then the listener closes rather than serve an expired one (DEFAULT, open point P4: the other choice is to keep serving it).
- **PW-25. Rate limits of the authority.** The project's domain is listed on the public suffix list (owner step, §13) so that each user's name has its own certificate quota; a test cannot check this, the acceptance row PW3 records the listing.
- **PW-26. Staging first.** `web public enable --staging` obtains a certificate from the authority's staging service and serves it, so the route can be checked without spending the production quota (as `remote certificate issue --staging` does).
- **PW-27. Egress.** The ACME exchange is one declared outbound connection of `ragon-admin`, listed in the egress audit's declared exceptions beside the tunnel's (REMOTE_ACCESS §6); at `/airgapped on` it is refused (§10).

---

## 6. Sign-in and sessions

- **PW-28. Password only** (W0.5). The sign-in form posts the username and password to the node's page; the page runs the primary's password grant (AUTH §5.4) as the LAN page does and receives the token set. A second factor is not part of 0.9.11 (§14); the session record has a field for the method used (`password`), so a later factor adds a value, not a migration.
- **PW-29. Cookies.** One session cookie, `HttpOnly`, `Secure`, `SameSite=Strict`, host-only (no `Domain` attribute), the `__Host-` prefix, path `/`. The tokens stay on the node: the cookie holds a random session id (at least 128 bits) and the node maps it to the token set, so a stolen cookie can be revoked at the node and no token ever reaches the browser's storage from the internet. (The LAN page keeps its current behaviour, ASK §4.3.)
- **PW-30. Lifetimes** (DEFAULT, open point P6): idle timeout 12 hours, absolute lifetime 14 days, then sign in again. "Stay signed in" is not offered on the internet page. The primary's refresh token (which does not expire, AUTH §1) is held by the node and never given to a browser; the node ends the session when either lifetime passes and revokes the refresh token it holds.
- **PW-31. Revocation.** A user sees and ends their internet sessions in Settings, Devices, or with `ragon-admin user sessions` (AUTH §5.6, `GET`, `DELETE /ragon/v1/users/me/sessions`); a password change, an admin's reset and a `deny` (PW-6) end every internet session of the account at once.
- **PW-32. CSRF and same-origin.** `SameSite=Strict` is the first layer; every state-changing request and every WebSocket upgrade also checks `Origin` equal to the public name and `Host` equal to it (ASK §4.3), and carries a per-session token in a request header (a double-submit value the page reads from a non-cookie response) so that a cross-site form post or a sibling subdomain cannot act. A request that fails any check gets status 403 and a log line (§9) and no detail.
- **PW-33. Content security.** The page is served with a strict `Content-Security-Policy` (own origin only, no inline script, `frame-ancestors 'none'`), `X-Content-Type-Options: nosniff`, `Referrer-Policy: no-referrer` and `Cache-Control: no-store` on API answers. The model's output is rendered by the page as it is on the LAN; the review row (PW13) names the rendering of untrusted Markdown, images and links as a review target.
- **PW-34. The sign-in page leaks nothing before sign-in:** it shows the primary's display name only if the admin set one for the public page; no version, no node id, no model name, no counts. `/healthz` and every other route answer status 401 without a session, and the listener serves nothing from the sidecar routes (`/images/`, `/forge/`, `/api/transcribe`) before sign-in.

---

## 7. What Ask and Work may do from the internet

The same two thread kinds as the desktop app, run on the node under the same sandbox and approvals (W0.3). The public listener enforces `policy.json` exactly as the LAN listener does and the same conformance cases run against it; in addition it applies an **internet profile**.

- **PW-35. Same sandbox and approvals.** An Ask thread is read-only in its scratch folder; a Work thread runs in the sandbox the thread opener fixes (`repoThreadParams`) with the approval policy the desktop app uses; an approval request goes to the person on the page and nowhere else, and a command the sandbox would ask about waits for that person's answer. Nothing in the internet profile loosens a rule of the desktop.
- **PW-36. The internet profile only tightens.** `policy.json` gains a list `internetRefusedRequests` (the same form as `airgappedRefusedRequests`, with reasons in `internetRefusalReasons`). This is a tightening this spec proposes, not an owner rule (DEFAULT, open point P8, question Q114); the list holds:
  - every `adminActions` request (user administration, node and server control, model and adapter changes);
  - every request that writes `config` outside the page's own settings (the model's host, the sandbox mode, the air gap, the approvals);
  - the Full Access and "never ask" choices on a thread (the desktop app offers them; the internet page does not);
  - device pairing and the Devices page's pair and revoke-others actions (a signed-in internet session cannot add a second device by itself);
  - the Apps page's connect actions (they need the node's own browser, ASK §4.3) and any request that opens a local path outside a project the account owns.
- **PW-37. A refusal is explicit.** The page shows the refusal reason ("not available from the internet: do it at the node or on your network") and the request is logged (§9). The refusal is enforced in `policy.rs`, not in the page.
- **PW-38. Same limits for the model gate.** A request from the internet counts against the signed-in account's usage and rate limits at the gate like one from the LAN; the internet profile adds the per-account caps of §8.
- **PW-39. Ask is open to every signed-in account; Work needs the project's checkout** that `ragon web` made under `$CODEX_HOME/chat-repos/` (the phone Work thread, `repoPrompts`), so a Work thread from the internet starts only in a checkout the page made, never in an arbitrary folder of the node. Files are reached through the page's file views, not by path.
- **PW-40. Uploads** are limited as in §8 and are screened as the LAN page does (type, size); the node never executes an upload.
- **PW-41. Voice** works from the internet page because it is a secure context (ASK §19.2 limits the microphone to secure contexts); the 25 MB audio limit and the speech sidecar's loopback route are unchanged.
- **PW-42. What a sandboxed command can do is unchanged:** it still reaches loopback at `/airgapped off`. The public listener therefore requires the session cookie and its token on every route, loopback included, as ASK §4.3 requires; a sandboxed command that connects to the public listener on loopback has no session.

---

## 8. Abuse limits

The table below is a coordinator default, the owner may veto it (W0.8); its numbers are open point P3 (question Q109).

All numbers are defaults in `~/.config/dreamference/web-public.toml` (set by an admin; DEFAULT, open point P3 for the sign-in numbers) and enforced on the node, which knows the real client address (PW-10).

| Limit | Default | Effect |
|---|---|---|
| Failed sign-ins per account and address | 5 in 15 minutes | that pair waits (delay doubling from 30 seconds to 15 minutes) |
| Failed sign-ins per address, any account | 20 in 15 minutes | the address is refused for 15 minutes |
| Failed sign-ins per account, any address | 10 in 15 minutes | **lockout** of the account's internet sign-in for 15 minutes, doubling at each further lockout to 24 hours, reset by one success after the lockout ends; the LAN sign-in is not affected |
| Sign-in requests per address | 30 per minute | status 429 |
| API requests per signed-in session | 120 per minute | status 429 |
| Connections per address | 20 at once | the 21st is closed |
| Open WebSocket sessions per account | 5 | the oldest is closed |
| Running turns per account | 2 at once | the third waits or is refused as on the LAN |
| Request body (JSON) | 1 MB | status 413 |
| Upload | 25 MB per file, 100 MB per account per day | status 413 |
| WebSocket frame | 1 MB | the connection closes |
| Slow requests (headers or body) | 15 seconds to the headers, 60 seconds to a body | closed |

- **PW-43. Lockout is a denial of service the attacker can cause** (anyone can lock a known account's internet sign-in). Three things limit the harm: the lockout covers the internet only; the account's owner is told on the next sign-in anywhere ("12 failed internet sign-ins, locked out 15 minutes"); the failures are counted per address first, so an address that guesses many names is refused before it locks them (the 20-per-address row fires first when one address tries many accounts). An admin clears a lockout with `ragon-admin web public unlock <user>`.
- **PW-44. Uniform answers and timing.** A wrong password, an unknown name, a barred account (PW-6), a short password (PW-4) and a locked account give the same answer and about the same time (the node does the password check against a dummy record when the name does not exist).
- **PW-45. Limits are clock-driven pure code** in the style of `ragon-rs/web/src/limits.rs` (the caller passes the time), so tests run without waiting.
- **PW-46. Global cap.** With more than the configured number of unauthenticated connections at once (default 200), the listener closes new unauthenticated connections and keeps the signed-in ones, so a flood from many addresses cannot starve the sessions in use. The box's haproxy adds a connection-rate limit per source address on the route (default 100 per 10 seconds) so a flood is stopped before it crosses the tunnel.

---

## 9. Logging and what the box sees

- **PW-47. The node's access log** (`~/.local/state/dreamference/web-public/`, mode 0600, rotated, 30 days by default): time, client address, route, status, the account name for a signed-in request, the result and reason of each sign-in attempt, each refusal (§7, §8). It never holds a password, a cookie, a token, a prompt or a reply. A failed attempt logs the name as typed, truncated to 64 characters.
- **PW-48. The box sees:** the TCP connection (time, source address, bytes each way, duration), the TLS server name, and nothing inside it. haproxy's TCP log on the box keeps these for 7 days by default and `web public setup` says so; `web public setup --no-box-log` turns it off. The box cannot see a path, a header, a status, an account or any content (PW-8).
- **PW-49. The project sees** only what §4.1 lists (DNS queries for the name).
- **PW-50. The admin sees** sign-in failures and lockouts in `ragon-admin web public status` and `... log`, and the Admin page on the LAN shows the same; a lockout or a burst of failures from one address is also a notice through the node's existing notice channel (the monitor notices of `policy.json`).
- **PW-51. The egress audit** (`audit egress`) lists the public listener's tunnel and the ACME exchange as declared exceptions while enabled, and fails if anything else new leaves.

---

## 10. How it is turned on and off

- **PW-52. Off by default,** on every install and every upgrade to 0.9.11, and after a reinstall. The listener, the tunnel route and the certificate do not exist until an admin runs the enabling command.
- **PW-53. Commands** (admin on the primary, run at the node; the page itself cannot run them, PW-36):
  - `ragon-admin web public setup` (the box half, PW-11),
  - `ragon-admin web public enable [--staging]` (needs setup and a name, claims or checks it, obtains the certificate, starts the listener and the tunnel route, prints the address),
  - `ragon-admin web public disable` (closes the listener, stops the tunnel route, ends every internet session; keeps the certificate and the key unless `--forget`),
  - `status`, `log`, `deny <user>`, `allow <user>`, `unlock <user>`, `name claim|update|release`, `domain <name>`.
  - `enable` refuses when no account has a password that passes PW-4, and says so, because a page nobody can sign in to is a configuration error.
- **PW-54. The first enabling shows a notice** that lists what it exposes (the sign-in page, the node's chat and work threads, to anyone who knows or guesses the address and a password), what the box and the project see (§9), and requires a typed confirmation. A second notice is shown in the page's admin banner while it is on.
- **PW-55. `/airgapped on`:** the public listener is closed and the tunnel route is stopped at once; every internet session ends; the sign-in page is not served. `enable` refuses with the air-gap sentence while the level is `on`, the ACME exchange and the name service are refused (PW-18, PW-27), and `ragon web` on the LAN is unchanged. Going back to `off` does not turn the public page on again by itself: an admin runs `enable` (a user who relied on it sees the notice at the next `ragon-admin` command). The reason: the page is a network entrance, and the level exists to close the entrances.
- **PW-56. The setting is the node's, not the repository's:** `web-public.toml` lives in `~/.config/dreamference/` and is not read from a checkout or written by the agent (AGENTS.md: the user's choices are never written where a clone could write them). The strictest of the repository's and the user's air-gap settings wins, as for `/airgapped`.
- **PW-57. A reboot** brings the listener back if it was on; a power cut that leaves no network keeps it closed (the tunnel is the only way in).

---

## 11. The phone page

- **PW-58. The phone page is the public page.** REMOTE_SESSIONS requirement RS-3 ("the phone page is reachable on the LAN and the user's overlay only, never from the internet") is replaced: the page remote control uses is also reachable from the internet through the user's relay box, **with sign-in** (W0.7), under the same switch (§10), name, certificate, profile and limits as everything above. There is no second public listener and no second switch.
- **PW-59.** The pairing code of ASK §4.3 stays for the LAN and overlay. From the internet the account's password is the only way in (PW-28); a paired device's long-lived cookie is never honoured on the public listener, because it would bypass the lockout and the session lifetimes.
- **PW-60.** The remote-session actions the phone page offers (list, attach, approve, interrupt) run under the internet profile (PW-36) and under the same per-account caps. Approvals from the phone are the person's own on their own session.
- **PW-61.** REMOTE_SESSIONS §14.2 RS-3 and its answer line change when this document lands; row PW10 makes the edit.

---

## 12. Platforms and clients

| | DGX Spark | Linux AMD | Windows AMD | Windows RTX | Linux RTX | macOS |
|---|---|---|---|---|---|---|
| Serves the public page (the primary) | yes | yes | no | no | no (secondary) | no |
| Hosts the relay box's route | n/a (the box is a rented Linux machine) | n/a | n/a | n/a | n/a | n/a |
| Browser client of the page | any (this is a browser matter) | any | any | any | any | any |

- **PW-62.** The primary runs on DGX Spark and Linux AMD today, and the control plane and the tunnel are not hosted on Windows or Mac nodes (SIDECARS S0.5), so those are the serving platforms (DEFAULT, open point P7). A secondary, whatever its platform, does not serve the page; its sessions are reached through the primary's page (REMOTE_SESSIONS §6).
- **PW-63. Clients tested** (current stable release of each, on the day of the gate): Chrome and Edge on Windows and Linux, Chrome on Android, Safari on macOS and iOS, Firefox on Windows and Linux. The page needs a secure context, cookies with `SameSite=Strict` and WebSocket; a browser without them gets a short "this browser cannot sign in safely" page. Acceptance row PW11 runs the matrix with a real browser on the Mac gate box for Safari and a real phone for Android and iOS.
- **PW-64. The relay box** is any Linux machine the REMOTE_ACCESS spec supports (a small cloud machine with a static address, with haproxy 2.2 or newer for the PROXY protocol v2 option on a TCP route).

---

## 13. The project-run subdomain service, and the owner's steps

**The service** (rows PW3, PW4): a small server the project runs at one name under the project's domain.

- It answers one API (claim, update, release; PW-15 to PW-17) and the project's authoritative DNS for the subdomain zone. Records are the box's address only, with a short lifetime so an address change takes effect quickly.
- It holds no user data beyond PW-15, keeps no request log beyond the abuse counters (per address, 24 hours), has its own rate limit per address and per key, and rejects names on the reserved list.
- Its source is in this repository (`dreamference/` or a `ragon-rs/` crate; DEFAULT, open point P9: a crate in `ragon-rs/`), tested with a stand-in DNS server; it is deployed by the owner.

**Owner steps** (none can be done by an agent):

1. **The domain:** choose and register the project's domain for the names, or a subdomain of an existing project domain.
2. **Its DNS hosting:** an authoritative DNS provider with an API (or a server the project runs) for the subdomain zone; an API credential for the service, stored only on the machine that runs it, never in the repository.
3. **The service's host:** a machine for the service (a small cloud machine is enough), its firewall and backups of the claim store.
4. **The public suffix list:** a request to list the project's domain, so each name has its own certificate quota and its own cookie scope (PW-25); this takes the list's maintainers some days or weeks, so it is filed first.
5. **A relay box** with a static public address, and the provider's firewall opened for port 80 and port 443 (the REMOTE_ACCESS steps already open port 443 for the control plane's name).
6. **The gate evidence:** an outside machine on another network for the scan (PW12) and the owner's decision on the open points of the final report.
7. **The review's go:** the release is held until the hard security review (PW13) reports no open high finding.

---

## 14. Out of scope

- **A second factor** (authenticator code, passkey, hardware key) in this release (W0.5). The session record and the sign-in handler keep a place for one (PW-28), and the lockout of §8 is its stand-in.
- **Open sign-up** and any account that is not an account of the primary (W0.2).
- **Sign-in with another provider** (a social login, single sign-on).
- **Serving from a secondary node,** or a page served by the relay box's own process (the box stays a blind pass-through, PW-8).
- **Terminating TLS on the box** (see open point P1).
- **A content delivery network or a web application firewall** in front of the box.
- **Password recovery by email:** an admin resets the password at the node (AUTH §5.6); the page has no "forgot password" mail.
- **Hosting other people's chats:** this is one user's or one team's node reached from the internet, not a multi-tenant service.
- **A public API for tools** (the page's own routes are not a supported API; the model API stays on the gate).
- **IPv6 specifics:** the box's address may be IPv6; the listener works with what haproxy passes, and nothing is tested beyond that.

---

## 15. Rows

Sizes are agent-days **[E]**. Box classes: *none*, *Linux build host*, *DGX Spark gate box*, *Mac gate box*. Model class: *strongest* for the security rows, *mid* for the rest, *cheapest* where the work is mechanical.

| Row | What | Depends on | Size | Box | Model |
|---|---|---|---|---|---|
| PW1 | The box's second route: haproxy SNI route for the public name, the second tunnel port, PROXY protocol v2, port 80 pass-through; `web public setup` and the box half's scripts (`bash -n`, a stand-in haproxy) | REMOTE_ACCESS (built) | 3 | Linux build host | mid |
| PW2 | The public listener in `ragon-rs/web`: loopback bind, TLS termination, PROXY protocol accepted only from the tunnel, `Host` and `Origin` checks, the CSP and cache headers | PW1 | 4 | Linux build host | mid |
| PW3 | Certificates: the ACME client (HTTP-01 through the box), storage, renewal, staging, the expiry rules and warnings | PW2 | 4 | Linux build host | mid |
| PW4 | The project subdomain service (API, DNS zone, abuse counters, reserved list) and the node's `name claim|update|release` | – | 4 | Linux build host | mid |
| PW5 | The user's own domain option: resolution check, certificate, two names at once | PW3 | 2 | Linux build host | mid |
| PW6 | Internet sign-in: password policy (PW-4), uniform answers and timing, the cookie and session store on the node, lifetimes, revocation, CSRF token | PW2 | 5 | Linux build host | strongest |
| PW7 | Rate limits and lockout (`limits`-style pure code), per-address and per-account counters, the global cap, the box's rate limit, `unlock` | PW6 | 3 | Linux build host | mid |
| PW8 | The internet profile in `policy.json` and `policy.rs`, the Desktop-side conformance cases, vectors for every refused request, the refusal reasons in the page | PW2 | 3 | Linux build host | strongest |
| PW9 | The admin commands, the switch, `/airgapped on` closing the listener, the first-enable notice, the egress audit's declared exceptions, a node reboot test | PW3, PW6 | 4 | DGX Spark gate box | mid |
| PW10 | The phone page on the internet: the pairing cookie is refused on the public listener, the remote-session actions under the profile, the edit of REMOTE_SESSIONS RS-3 | PW8 | 1.5 | Linux build host | mid |
| PW11 | The client matrix: the page in each tested browser (sign-in, an Ask turn, a Work approval, the microphone, a refusal) against a staging name | PW9 | 3 | Mac gate box | mid |
| PW12 | **External scan and penetration-style test:** from a machine on another network, against the real route with a staging certificate: a port scan (only 80 and 443 on the box, nothing on the node's address), a TLS scan (protocols, ciphers, certificate chain, HSTS), a web scanner pass of the page, a scripted password-guessing run that must hit the limits and the lockout, and a replay of a stolen cookie after revocation | PW9 | 3 | DGX Spark gate box | strongest |
| PW13 | **Hard security review on the strongest model, a gate for the release:** the whole internet path read end to end (the box's route, the TLS and PROXY handling, the sign-in, the session store, the policy profile, the rendering of untrusted model output, the subdomain service, the lockout as a denial of service, what a sandboxed command on the node can reach); each finding fixed or recorded before 0.9.11 ships; the review's report is in `docs/dev/` | PW2 to PW10 | 4 | none | strongest |
| PW14 | Docs: the user page, `docs/dev/public-web.md`, the owner's steps, `ragon-admin` help, the spec's README line; the site's FAQ line on what is exposed | PW9 | 1.5 | none | cheapest |

Total about 45 agent-days. PW4 and PW5's service half run in parallel with PW1 to PW3; PW6 and PW7 are the long pole.

### 15.1 Acceptance, one line per row

| Row | Accepted when |
|---|---|
| PW1 | On a real box with a staging setup, 443 with the public name reaches the node's loopback listener with the client's real address in the PROXY header, a connection without the header is refused, other names are still handled as before, and port 80 passes through |
| PW2 | The listener answers only on loopback; a scan of the node's sockets finds no new non-loopback listener; a wrong `Host` or `Origin` is closed or answered 403; the headers of PW-33 are present on every route |
| PW3 | A staging certificate is issued through the box and served; a renewal succeeds without dropping a session; an expired certificate closes the listener (P4) |
| PW4 | A name is claimed, updated and released against a stand-in DNS; a reserved or malformed name is refused; the service stores nothing beyond PW-15 (a test reads its store); a claim without the key is refused |
| PW5 | A name that does not resolve to the box is refused; a name that does gets a certificate; two names are served at once |
| PW6 | An empty or short password cannot sign in from the internet and gets the same answer as a wrong one in about the same time; the cookie has every attribute of PW-29; a cookie after logout, a password change or `deny` is refused; the lifetimes end a session; a cross-site POST is refused |
| PW7 | The table of §8 holds under a scripted run (a clock stand-in): the thresholds, the delays, the lockout, the doubling, the reset, the LAN sign-in untouched; one address trying many names is refused before the accounts lock |
| PW8 | Every request of `internetRefusedRequests` is refused from the internet listener and allowed on the LAN listener; the desktop app's and the LAN listener's cases still pass unchanged; every refusal carries its reason |
| PW9 | `enable` is refused with no eligible account, at `/airgapped on` and without `setup`; `disable` ends every session; going to `/airgapped on` closes the listener and the route at once and `off` does not reopen it; the egress audit passes with the declared exceptions and fails on anything else; the first-enable notice is shown and needs the typed confirmation |
| PW10 | A paired-device cookie is refused on the public listener; a phone remote-session list, attach and approve work through the public name under the profile; RS-3 is edited |
| PW11 | Each browser of PW-63 signs in, runs an Ask turn, answers a Work approval, records a voice message and sees a refusal reason; the unsupported-browser page appears where a feature is missing |
| PW12 | The report shows only ports 80 and 443 open on the box and none new on the node's address; the TLS scan has no protocol below version 1.2 and no weak suite; the guessing run is stopped by the limits; a revoked cookie fails; every finding is fixed or recorded with a reason |
| PW13 | The report names no open high or medium finding; each fixed finding has a test; the owner reads the report before the release (an owner step); the release does not ship while PW13 is open |
| PW14 | The docs build, every command in them is in `ragon-admin --help`, and the user page lists what is exposed in the words of PW-54 |

### 15.2 Tests that every requirement names

- Rust: `ragon-rs/web` tests for the listener, the PROXY protocol parser, the limits, the session store and the profile; the shared vectors in `ragon-rs/web/vectors/` gain the internet cases, run by the web crate and the desktop app's tests so the three hosts cannot drift.
- Python: the admin commands, the box scripts, the egress audit's declared exceptions, the name service client, with every network, ACME and DNS call stood in (the test rules of AGENTS.md: nothing touches the real machine).
- Real-network checks (PW1, PW3, PW11, PW12) run once, by the owner's request, on the gate boxes with the owner's relay box; no automated test connects to the internet.

---

## 16. Open points for the owner

Each is worked with its default until answered. P1 to P9 are questions Q107 to Q115 of the 0.9.11 owner questions.

- **P1 (Q107).** TLS on the node (the box stays blind) or on the box (simpler certificates, but the box sees every page): default, on the node (PW-8).
- **P2 (Q108).** One relay box for remote access and the public page, or a second box for the page: default, one box (PW-11).
- **P3 (Q109).** The sign-in numbers: password of at least 12 characters, 5 failures per pair, 10 per account, lockout from 15 minutes doubling to 24 hours (§8, PW-4).
- **P4 (Q110).** An expired certificate closes the listener, or the page keeps serving it: default, closes (PW-24).
- **P5 (Q111).** Certificate by DNS challenge for a user's own domain, offered or not: default, not in 0.9.11 (PW-21).
- **P6 (Q112).** Session lifetimes: 12 hours idle, 14 days absolute (PW-30).
- **P7 (Q113).** Which nodes serve: the primary on DGX Spark and Linux AMD only (PW-1, PW-62).
- **P8 (Q114).** The internet profile's refused list (PW-36).
- **P9 (Q115).** Where the subdomain service's source lives: a crate in `ragon-rs/` (§13).
