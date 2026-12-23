# The web UI on the public internet

For 0.9.11, every Admin function uses the [official Admin REST API](DREAMFERENCE_RAGON_ADMIN_REST_API.md), including the Admin Ask box.

*Proposed 2026-12-07 for 0.9.11; nothing built: `ragon web` (the crate `ragon-rs/web`, port 3100) can be served on the public internet like a hosted chat site, with sign-in by the primary's accounts, TLS and a public address, through the user's relay box. The owner's answers of 2026-12-07 to questions Q107 to Q115 are folded in: each former open point is now an owner answer or a coordinator default the owner may veto (§16). One mark remains: question Q111 (the DNS challenge), a lead default with no answer in that round.*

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
| W0.9 | **TLS ends on the node; the relay box only forwards** (PW-8). | Owner answer Q107 of 2026-12-07 |
| W0.10 | **One relay box serves remote access and the public page** (PW-11). | Coordinator default, owner may veto, question Q108 |
| W0.11 | **Sign-in limits as proposed:** a password of at least 12 characters from the internet, 5 failures per account and address, lockout from 15 minutes doubling to 24 hours (PW-4, §8). | Coordinator default, owner may veto, question Q109 |
| W0.12 | **An expired certificate keeps serving** (the owner's choice), with a loud notice to the admin (PW-24). The risk is stated in §7.1. | Owner answer Q110 of 2026-12-07 |
| W0.13 | **No DNS challenge for the user's own domain in 0.9.11** (PW-21). | Lead default, no answer in the 12-07 round, owner may veto, question Q111 |
| W0.14 | **Sessions:** 12 hours idle, 14 days at most (PW-30). | Coordinator default, owner may veto, question Q112 |
| W0.15 | **Every node platform serves the public page:** a primary on DGX Spark, Linux AMD, Windows AMD, Windows RTX, Linux RTX or macOS (PW-1, PW-62, §12). | Owner answer Q113 of 2026-12-07 |
| W0.16 | **Nothing is refused from the internet to a signed-in user by reason of coming from the internet:** the admin pages, Full Access and "never ask", connecting Apps and pairing new devices all work from the public page (PW-7, PW-36). The risk is stated in §7.1. | Owner answer Q114 of 2026-12-07 |
| W0.17 | **The free-name service is written in Rust** (§13). | Coordinator default, owner may veto, question Q115 |
| W0.18 | **The project-run services (the free web-UI names) are hosted on the owner's existing relay box.** The owner's own services on that box are never touched; the new services run as separate units with their own user and ports; deploying there is a step the owner sees first (§13). | Owner, 2026-12-07 |

---

## 1. Scope

In: the public listener and its route through the relay box (§3); the public address and certificates (§4, §5); sign-in and sessions for the internet (§6); what Ask and Work may do from there (§7); abuse limits (§8); logging (§9); the switch (§10); the phone page (§11); the platform table (§12).

Out: §14.

The threat model changes in one respect. Until now every `ragon web` client was on the machine, the LAN or the overlay, and the credential kept sandboxed commands out (ASK §4.3). From the internet, anyone can reach the sign-in page, so the password is the only gate, and a stolen session gives its holder the same power as the account has in the desktop app and on the LAN page: Work threads on the node and, for an admin account, the admin pages and Full Access (W0.16). Every rule below follows from that; §7.1 states the risk the owner accepted.

---

## 2. Who may sign in

- **PW-1. Accounts of the primary only.** The page signs in against the primary's password grant (AUTH §5.4). The serving node is the primary, on whichever node platform it runs (owner answer Q113 of 2026-12-07; §12). A secondary node never serves the public page in 0.9.11; its sessions are reached through the primary's page.
- **PW-2. No sign-up from the internet.** The public page has no "Create an account" line and the listener refuses `POST /ragon/v1/users` (AUTH §5.6) without a signed-in admin session. A signed-in admin makes accounts from the public page's Admin page as on the LAN page (W0.16).
- **PW-3. Service accounts are refused** (AUTH §5.4 already refuses them for the password grant); the refusal text is the same as for a wrong password, so the page does not reveal which names exist.
- **PW-4. An account with an empty or short password cannot sign in from the internet.** AUTH allows an empty password on the LAN. From the internet the account needs a password of at least 12 characters (coordinator default, owner may veto, question Q109); the page answers with the same sentence as a wrong password and the account's owner sees the reason on the next LAN sign-in or in `ragon-admin user list` ("not allowed from the internet: password too short"). Password change is available from the internet once signed in, and enforces the same minimum.
- **PW-5. An account with the must-change flag** (AUTH §9) signs in and is taken to the change page only; no thread opens until the password is changed.
- **PW-6. Per-account switch.** An admin can bar an account from the internet (`ragon-admin web public deny <user>`) while it stays valid on the LAN. Default: every account with a long enough password may sign in.
- **PW-7. Admin accounts** sign in and use every admin action of `policy.json` (`adminActions`) from the internet as on the LAN page: user administration, node and server control, model and adapter changes (owner answer Q114 of 2026-12-07; §7). §7.1 states what this means if an admin's password is learned or guessed.

---

## 3. How it is exposed

The relay box already runs haproxy in TCP mode on port 443, passing a connection whose TLS server name is the control plane's name to a reverse tunnel into the node (REMOTE_ACCESS §2). The public web UI adds a second route of the same kind.

- **PW-8. TLS ends on the node, not on the box; the box only forwards** (owner answer Q107 of 2026-12-07). haproxy routes by server name: the public name goes to a second loopback port of the reverse tunnel (the `ragon-tunnel` account may listen on a second port), the node's `ragon web` terminates TLS there with its own public certificate. The box therefore sees only TLS records, the server name and the byte counts, as it does for the control plane (REMOTE_ACCESS §1). A box that is taken over cannot read a prompt, a reply or a password, and cannot present a forged page because it holds no key of the name.
- **PW-9. The node opens no port.** The tunnel is outbound, kept by a user unit like `ragon-remote-tunnel.service` on Linux, a Windows service on Windows and a launchd agent on macOS (PW-65, PW-66); `ragon web` binds the public listener to loopback only (a port distinct from 3100), and the box's tunnel account reaches only that port. A test scans the node's listening sockets with the public listener on and finds nothing on a non-loopback address that was not there before.
- **PW-10. The client's address reaches the node** through the PROXY protocol (version 2) that haproxy prepends on this route. The listener accepts it only from the tunnel's loopback connection and refuses a connection without it; without it every visitor would look like the box and no per-address limit would work (§8).
- **PW-11. The same box serves both uses.** The public name and the control plane's name are two server names on one port 443; one box, one tunnel unit pair. A user without remote access set up runs `ragon-admin web public setup`, which does the box half (the second route, the second tunnel port) exactly as `remote setup` does the first, over the same SSH alias (coordinator default, owner may veto, question Q108).
- **PW-12. Port 80** passes through too (TCP, to the node's loopback) for the certificate's HTTP challenge (§5) and answers a redirect to HTTPS and nothing else.
- **PW-13. TLS profile:** version 1.2 and 1.3 only, modern cipher suites, HSTS with a one-year lifetime on the public name once a certificate has been issued, `Strict-Transport-Security` without `includeSubDomains` (the project's subdomain service hosts other users' names). The external scan (PW12) checks it. With HSTS set, a browser that has visited the page before offers no click-through on a certificate error, so an expired certificate (PW-24) blocks returning visitors rather than warning them; §7.1 says so.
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
- **PW-21.** Nothing is sent to the project. The certificate is issued by the HTTP challenge through the box's port 80 route (PW-12). A DNS-challenge issuance (for a user whose box has no port 80) is not offered in 0.9.11 (lead default, no answer in the 12-07 round, owner may veto, question Q111).
- **PW-22.** A user may have the project's name and their own name at the same time; the node then serves both, each with its own certificate and `Host` check.

---

## 5. Certificates

- **PW-23. Automatic.** The node obtains a certificate for each served name from a public ACME certificate authority (the same family of authority REMOTE_ACCESS §15 uses for the control plane), keeps the private key on the node (mode 0600 in `~/.config/dreamference/web-public/`, never on the box, never written to the repository), renews at one third of the lifetime remaining, and reloads `ragon web` without dropping open sessions.
- **PW-24. Which challenge:** HTTP-01 through the box's port 80 route, a request that the node answers itself; the box needs no ACME client. A failed renewal raises a warning in `ragon web public status` and in the page's admin banner 14 days before expiry. **An expired certificate keeps serving** (owner answer Q110 of 2026-12-07, the owner's choice): the listener stays open with the expired certificate and keeps trying to renew, and the admin gets a loud notice in three places, repeated until a valid certificate is in use: `ragon-admin web public status` (an "expired" line at the top), the page's admin banner (red, on every page for every admin account) and the node's notice channel (the monitor notices of `policy.json`), once at expiry and once a day after. The risk, stated plainly: every visitor's browser warns about the certificate, and a returning visitor whose browser holds the HSTS entry (PW-13) cannot click through at all; a lapsed renewal is not forced to be fixed, so a page can keep running on an expired certificate for as long as nobody acts on the notice, and visitors are taught to click past certificate warnings.
- **PW-25. Rate limits of the authority.** The project's domain is listed on the public suffix list (owner step, §13) so that each user's name has its own certificate quota; a test cannot check this, the acceptance row PW3 records the listing.
- **PW-26. Staging first.** `web public enable --staging` obtains a certificate from the authority's staging service and serves it, so the route can be checked without spending the production quota (as `remote certificate issue --staging` does).
- **PW-27. Egress.** The ACME exchange is one declared outbound connection of `ragon-admin`, listed in the egress audit's declared exceptions beside the tunnel's (REMOTE_ACCESS §6); at `/airgapped on` it is refused (§10).

---

## 6. Sign-in and sessions

- **PW-28. Password only** (W0.5). The sign-in form posts the username and password to the node's page; the page runs the primary's password grant (AUTH §5.4) as the LAN page does and receives the token set. A second factor is not part of 0.9.11 (§14); the session record has a field for the method used (`password`), so a later factor adds a value, not a migration.
- **PW-29. Cookies.** One session cookie, `HttpOnly`, `Secure`, `SameSite=Strict`, host-only (no `Domain` attribute), the `__Host-` prefix, path `/`. The tokens stay on the node: the cookie holds a random session id (at least 128 bits) and the node maps it to the token set, so a stolen cookie can be revoked at the node and no token ever reaches the browser's storage from the internet. (The LAN page keeps its current behaviour, ASK §4.3.) A request that carries two different valid sessions gets neither of them, because the node cannot tell which one the user meant. A request restarts the idle time only when the primary has let it in.
- **PW-30. Lifetimes** (coordinator default, owner may veto, question Q112): idle timeout 12 hours, absolute lifetime 14 days, then sign in again. "Stay signed in" is not offered on the internet page. The primary's refresh token (which does not expire, AUTH §1) is held by the node and never given to a browser; the node ends the session when either lifetime passes and revokes the refresh token it holds.
- **PW-31. Revocation.** A user sees and ends their internet sessions in Settings, Devices, or with `ragon-admin user sessions` (AUTH §5.6, `GET`, `DELETE /ragon/v1/users/me/sessions`); a password change, an admin's reset and a `deny` (PW-6) end every internet session of the account at once.
- **PW-32. CSRF and same-origin.** `SameSite=Strict` is the first layer; every state-changing request and every WebSocket upgrade also checks `Origin` equal to the public name and `Host` equal to it (ASK §4.3), and carries a per-session token in a request header (a double-submit value the page reads from a non-cookie response) so that a cross-site form post or a sibling subdomain cannot act. A request that fails any check gets status 403 and a log line (§9) and no detail.
- **PW-33. Content security.** The page is served with a strict `Content-Security-Policy` (own origin only, no inline script, `frame-ancestors 'none'`), `X-Content-Type-Options: nosniff`, `Referrer-Policy: no-referrer` and `Cache-Control: no-store` on API answers. The model's output is rendered by the page as it is on the LAN; the review row (PW13) names the rendering of untrusted Markdown, images and links as a review target.
- **PW-34. The sign-in page leaks nothing before sign-in:** it shows the primary's display name only if the admin set one for the public page; no version, no node id, no model name, no counts. `/healthz` and every other route answer status 401 without a session, and the listener serves nothing from the sidecar routes (`/images/`, `/forge/`, `/api/transcribe`) before sign-in.

---

## 7. What Ask and Work may do from the internet

The same two thread kinds as the desktop app, run on the node under the same sandbox and approvals (W0.3). **Nothing is refused to a signed-in user by reason of coming from the internet** (owner answer Q114 of 2026-12-07, W0.16): the public listener enforces the same `policy.json` as the LAN listener, with no list of its own, and the same conformance cases run against both. The only differences between the two listeners are at the transport and sign-in level (PW-10, PW-14, PW-28 to PW-34, PW-59, §8); none of them refuses an action to a signed-in user.

- **PW-35. Same sandbox and approvals.** An Ask thread is read-only in its scratch folder; a Work thread runs in the sandbox the thread opener fixes (`repoThreadParams`) with the approval policy the desktop app uses, including the Full Access and "never ask" choices where the desktop app offers them; an approval request goes to the person on the page and nowhere else, and a command the sandbox would ask about waits for that person's answer. The public listener applies the same rules as the LAN listener, no looser and no tighter.
- **PW-36. Same policy as the LAN listener.** `policy.json` gains no internet list: there is no `internetRefusedRequests` and no internet refusal reason. A signed-in user does from the public page what the same account does on the LAN page, and in particular:
  - an admin uses every `adminActions` request (user administration, node and server control, model and adapter changes) and writes `config` (the model's host, the sandbox mode, the approvals) as on the LAN page;
  - the Full Access and "never ask" choices on a thread are offered as in the desktop app;
  - device pairing and the Devices page's pair and revoke-others actions work: a signed-in internet session can pair a new device, which then holds its long-lived cookie for the LAN and the overlay (PW-59);
  - the Apps page's connect actions work from the public page: the connector's sign-in opens in the visitor's own browser and its callback returns through the public name to the node, so it no longer needs the node's own browser (ASK §4.3 changes when this lands, row PW8);
  - the air-gap level is set from the page as on the LAN page; setting it to `on` closes the public listener at once (PW-55), so the page cannot be used to set it back to `off`. This follows from the switch; it is not a refusal.
- **PW-37. A refusal is the LAN page's refusal.** A request the policy refuses (to a non-admin, or at a sandbox rule) is refused with the same reason on both listeners and logged (§9). Enforcement stays in `policy.rs`, not in the page.
- **PW-38. Same limits for the model gate.** A request from the internet counts against the signed-in account's usage and rate limits at the gate like one from the LAN; the public listener adds the per-account caps of §8, which limit volume, not actions.
- **PW-39. Ask is open to every signed-in account; Work starts in the project's checkout** that `ragon web` made under `$CODEX_HOME/chat-repos/` (the phone Work thread, `repoPrompts`), as on the LAN page; the public page offers the same folders the LAN page offers. Files are reached through the page's file views, not by path.
- **PW-40. Uploads** are limited as in §8 and are screened as the LAN page does (type, size); the node never executes an upload.
- **PW-41. Voice** works from the internet page because it is a secure context (ASK §19.2 limits the microphone to secure contexts); the 25 MB audio limit and the speech sidecar's loopback route are unchanged.
- **PW-42. What a sandboxed command can do is unchanged:** it still reaches loopback at `/airgapped off`. The public listener therefore requires the session cookie and its token on every route, loopback included, as ASK §4.3 requires; a sandboxed command that connects to the public listener on loopback has no session.

### 7.1 Risk the owner accepted

With password-only sign-in and nothing refused from the internet, anyone who learns or guesses one admin's password from anywhere on the internet gets the admin pages and Full Access on the node (arbitrary commands as the node's user, the user's files and connected Apps). The only guards are the password length, the rate limits and lockout of §8, the logging, and the hard security review gate row; there is no second factor.

- **PW-67. The risk is told in those words.** The user page on which the admin turns the public page on carries the paragraph above word for word (row PW14), and `ragon-admin web public enable` prints it and asks for a typed confirmation before it opens the listener (PW-54).
- **PW-68. The certificate risk is told too.** The same page and the same notice say that an expired certificate keeps serving (PW-24): every visitor's browser warns, a returning visitor cannot click through because of HSTS (PW-13), and nothing forces a lapsed renewal to be fixed.

---

## 8. Abuse limits

The table below is a coordinator default, the owner may veto it (W0.8, W0.11; coordinator default, owner may veto, question Q109). Since nothing is refused from the internet to a signed-in user (§7.1), these limits, the lockout and the logging are, with the password, the guards of the admin pages.

All numbers are starting values in `~/.config/dreamference/web-public.toml` (set by an admin) and enforced on the node, which knows the real client address (PW-10).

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
| Slow requests (headers or body) | 15 seconds to the headers, 60 seconds to a body (signed in: 60 seconds without a further piece of it) | closed |

The numbers are set in a `[limits]` table, read once when `ragon web serve` starts:

```toml
[limits]
conns_per_addr = 40
header_secs = 30
```

| Keys | Default |
|---|---|
| `window_secs` (the time in which failed sign-ins are counted) | 900 |
| `pair_failures`, `pair_delay_start_secs`, `pair_delay_max_secs` | 5, 30, 900 |
| `addr_failures`, `addr_refuse_secs` | 20, 900 |
| `account_failures`, `lockout_start_secs`, `lockout_max_secs` | 10, 900, 86400 |
| `signin_per_addr_per_min`, `api_per_session_per_min` | 30, 120 |
| `conns_per_addr`, `unauth_conns_total` (PW-46) | 20, 200 |
| `ws_per_account`, `ws_frame_max` (bytes) | 5, 1048576 |
| `header_secs`, `body_secs` | 15, 60 |

A key that is unknown, a number out of range or one that contradicts another keeps the page closed, and the service says which. The running turns, the request body and the uploads of the table above are not enforced yet: their keys (`turns_per_account`, `body_max`, `upload_file_max`, `upload_account_day_max`) are refused the same way. `enable`, `disable` and `/airgapped on` keep the table.

- **PW-43. Lockout is a denial of service the attacker can cause** (anyone can lock a known account's internet sign-in). Three things limit the harm: the lockout covers the internet only; the account's owner is told on the next sign-in anywhere ("12 failed internet sign-ins, locked out 15 minutes"); the failures are counted per address first, so an address that guesses many names is refused before it locks them (the 20-per-address row fires first when one address tries many accounts). An admin clears a lockout with `ragon-admin web public unlock <user>`.
- **PW-44. Uniform answers and timing.** A wrong password, an unknown name, a barred account (PW-6), a short password (PW-4) and a locked account give the same answer and about the same time (the node does the password check against a dummy record when the name does not exist).
- **PW-45. Limits are clock-driven pure code** in the style of `ragon-rs/web/src/limits.rs` (the caller passes the time), so tests run without waiting. The table of sign-in rates per address has a fixed size; when it is full its oldest entries make room, so a flood from many addresses never closes the sign-in to everyone else.
- **PW-46. Global cap.** With more than the configured number of unauthenticated connections at once (default 200), the listener closes new unauthenticated connections and keeps the signed-in ones, so a flood from many addresses cannot starve the sessions in use. The box's haproxy adds a connection-rate limit per source address on the route (default 100 per 10 seconds) so a flood is stopped before it crosses the tunnel.
- **PW-46a. Slow visitors.** The 15 seconds to the headers also bound a connection that waits for its next request. A stranger's body that is still arriving after 60 seconds is answered 408 and the connection closes. A signed-in visitor's body may take longer as long as it keeps arriving: it is cut the same way once nothing of it has come for 60 seconds, and the answer says so. A cut upload leaves no file. An answer the visitor takes nothing of for 60 seconds is given up. An open WebSocket, a streaming answer with pauses and a request the node is still working on are not cut. Port 80 has the same limits. When the page is stopped, running requests have 2 seconds to finish and then every connection is closed, so no visitor can hold up a stop.

---

## 9. Logging and what the box sees

- **PW-47. The node's access log** (`~/.local/state/dreamference/web-public/`, mode 0600, rotated, 30 days by default): time, client address, route, status, the account name for a signed-in request, the result and reason of each sign-in attempt, each refusal (§8, and a policy refusal as on the LAN, PW-37), and each admin action and each Full Access or "never ask" choice made from the internet (§7.1). It never holds a password, a cookie, a token, a prompt or a reply. A failed attempt logs the name as typed, truncated to 64 characters.
- **PW-48. The box sees:** the TCP connection (time, source address, bytes each way, duration), the TLS server name, and nothing inside it. haproxy's TCP log on the box keeps these for 7 days by default and `web public setup` says so; `web public setup --no-box-log` turns it off. The box cannot see a path, a header, a status, an account or any content (PW-8).
- **PW-49. The project sees** only what §4.1 lists (DNS queries for the name).
- **PW-50. The admin sees** sign-in failures and lockouts in `ragon-admin web public status` and `... log`, and the Admin page on the LAN shows the same; a lockout or a burst of failures from one address is also a notice through the node's existing notice channel (the monitor notices of `policy.json`).
- **PW-51. The egress audit** (`audit egress`) lists the public listener's tunnel and the ACME exchange as declared exceptions while enabled, and fails if anything else new leaves.

---

## 10. How it is turned on and off

- **PW-52. Off by default,** on every install and every upgrade to 0.9.11, and after a reinstall. The listener, the tunnel route and the certificate do not exist until an admin runs the enabling command.
- **PW-53. Commands** (admin on the primary, run at the node):
  - `ragon-admin web public setup` (the box half, PW-11),
  - `ragon-admin web public enable [--staging]` (needs setup and a name, claims or checks it, obtains the certificate, starts the listener and the tunnel route, prints the address),
  - `ragon-admin web public disable` (closes the listener, stops the tunnel route, ends every internet session; keeps the certificate and the key unless `--forget`),
  - `status`, `log`, `deny <user>`, `allow <user>`, `unlock <user>`, `name claim|update|release`, `domain <name>`.
  - `enable` refuses when no account has a password that passes PW-4, and says so, because a page nobody can sign in to is a configuration error.
- **PW-54. The first enabling shows a notice** that lists what it exposes (the sign-in page, the node's chat and work threads, the admin pages and Full Access, to anyone who knows or guesses the address and a password), prints the paragraph of §7.1 word for word, says what the box and the project see (§9), and requires a typed confirmation. A second notice is shown in the page's admin banner while it is on. As built: `GET nodes` gives an admin `publicPage` (the name) while the listeners are open, read live so `/airgapped on` ends it without a restart, and every Admin page shows the name, what is exposed and the command that closes it.
- **PW-55. `/airgapped on`:** the public listener is closed and the tunnel route is stopped at once; every internet session ends; the sign-in page is not served. `enable` refuses with the air-gap sentence while the level is `on`, the ACME exchange and the name service are refused (PW-18, PW-27), and `ragon web` on the LAN is unchanged. Going back to `off` does not turn the public page on again by itself: an admin runs `enable` (a user who relied on it sees the notice at the next `ragon-admin` command). The reason: the page is a network entrance, and the level exists to close the entrances.
- **PW-56. The setting is the node's, not the repository's:** `web-public.toml` lives in `~/.config/dreamference/` and is not read from a checkout or written by the agent (AGENTS.md: the user's choices are never written where a clone could write them). The strictest of the repository's and the user's air-gap settings wins, as for `/airgapped`.
- **PW-57. A reboot** brings the listener back if it was on; a power cut that leaves no network keeps it closed (the tunnel is the only way in).

---

## 11. The phone page

- **PW-58. The phone page is the public page.** REMOTE_SESSIONS requirement RS-3 ("the phone page is reachable on the LAN and the user's overlay only, never from the internet") is replaced: the page remote control uses is also reachable from the internet through the user's relay box, **with sign-in** (W0.7), under the same switch (§10), name, certificate, policy and limits as everything above. There is no second public listener and no second switch.
- **PW-59.** The pairing code of ASK §4.3 stays for the LAN and overlay. From the internet the account's password is the only way in (PW-28); a paired device's long-lived cookie is never honoured on the public listener, because it would bypass the lockout and the session lifetimes. This is a sign-in rule, not a refusal of an action: a signed-in internet session pairs a new device as on the LAN page (PW-36), and that device uses its cookie on the LAN and the overlay, and signs in with the password on the public name.
- **PW-60.** The remote-session actions the phone page offers (list, attach, approve, interrupt) run under the same policy as on the LAN page (PW-36) and under the same per-account caps. Approvals from the phone are the person's own on their own session.
- **PW-61.** REMOTE_SESSIONS §14.2 RS-3 and its answer line change when this document lands; row PW10 makes the edit.

---

## 12. Platforms and clients

| | DGX Spark | Linux AMD | Windows AMD | Windows RTX | Linux RTX | macOS |
|---|---|---|---|---|---|---|
| Serves the public page (when it is the primary) | yes | yes | yes | yes | yes | yes |
| Tunnel unit and loopback listener kept by | a systemd user unit | a systemd user unit | a Windows service | a Windows service | a systemd user unit | a launchd agent |
| Serving path tested by | PW9 on the DGX Spark gate box | PW9 (the same systemd path) | PW15 on the Windows AMD box | PW15 (the same Windows path) | PW9 (the same systemd path) | PW16 on the Mac Studio |
| Hosts the relay box's route | n/a (the box is a rented Linux machine) | n/a | n/a | n/a | n/a | n/a |
| Browser client of the page | any (this is a browser matter) | any | any | any | any | any |

- **PW-62. Every node platform serves the page when it is the primary** (owner answer Q113 of 2026-12-07): DGX Spark, Linux AMD, Windows AMD, Windows RTX, Linux RTX and macOS. A secondary, whatever its platform, does not serve the page; its sessions are reached through the primary's page (REMOTE_SESSIONS §6). SIDECARS S0.5 (the control plane and the tunnel not hosted on Windows or Mac nodes) changes when this document lands, as far as the public page's tunnel and listener go; row PW15 makes the edit. A Windows or macOS node serves the page only as a primary, and the primary's own services (accounts, placement, the fleet hub) on those platforms are a new 0.9.11 item of RELEASE_0911_PLAN §1, sized there; PW15 and PW16 build only the page's tunnel and listener on top of it.
- **PW-65. Windows serving path.** On a Windows primary the reverse tunnel and the loopback listener run as a Windows service under a dedicated local account with no interactive sign-in, started at boot; the listener binds loopback only, the private key file is readable by that account and the admins only, and the PW-9 socket scan runs with the Windows tool for listening sockets. The install script creates the state directory closed, and refuses one that is there already when anyone else owns it or a file in it, or has access: it never takes one over. An install that fails undoes what that run made and nothing older. The uninstall keeps the key; the purge also deletes the key, the known hosts and the configuration, by name, and only from a closed directory whose configuration is this service's. The install and the purge are generated only while `[features] public_web = true` is set in the node's `config.toml` (default off); the uninstall always works. The service runs `ragon server public-service`. **Not in 0.9.11.**
- **PW-66. macOS serving path.** On a macOS primary the reverse tunnel and the loopback listener run as a launchd agent of the node's user, kept alive by launchd and started at sign-in; the listener binds loopback only, the private key file has mode 0600, and the PW-9 socket scan runs with the macOS tool for listening sockets. A Mac that sleeps closes the tunnel; the page answers again on wake, and the status command says the page is unreachable while the Mac sleeps. After a reboot the listener returns only once the node's user signs in, because a launchd agent starts at sign-in, not at boot; on macOS PW-57 holds from sign-in on, and `ragon web public status` says so.
- **PW-63. Clients tested** (current stable release of each, on the day of the gate): Chrome and Edge on Windows and Linux, Chrome on Android, Safari on macOS and iOS, Firefox on Windows and Linux. The page needs a secure context, cookies with `SameSite=Strict` and WebSocket; a browser without them gets a short "this browser cannot sign in safely" page. Acceptance row PW11 runs the matrix with a real browser on the Mac gate box for Safari and a real phone for Android and iOS.
- **PW-64. The relay box** is any Linux machine the REMOTE_ACCESS spec supports (a small cloud machine with a static address, with haproxy 2.2 or newer for the PROXY protocol v2 option on a TCP route).

---

## 13. The project-run subdomain service, and the owner's steps

**The service** (rows PW3, PW4): a small server the project runs at one name under the project's domain.

- It answers one API (claim, update, release; PW-15 to PW-17) and the project's authoritative DNS for the subdomain zone. Records are the box's address only, with a short lifetime so an address change takes effect quickly.
- It holds no user data beyond PW-15, keeps no request log beyond the abuse counters (per address, 24 hours), has its own rate limit per address and per key, and rejects names on the reserved list.
- Its source is a Rust crate in `ragon-rs/` (coordinator default, owner may veto, question Q115), tested with a stand-in DNS server.
- **Where it runs:** on the owner's existing relay box (owner, 2026-12-07). The owner's own services on that box are never touched: no edit of their units, configuration, users, ports or firewall rules beyond opening the new service's ports. The service runs as its own units under its own system user, on ports no existing service uses, with its own data directory. Deploying there is a step the owner sees first: the deploy plan (units, user, ports, firewall change, files written) is shown to the owner and nothing is installed on the box before the owner's go.

**Owner steps** (none can be done by an agent):

1. **The domain:** choose and register the project's domain for the names, or a subdomain of an existing project domain.
2. **Its DNS hosting:** an authoritative DNS provider with an API (or a server the project runs) for the subdomain zone; an API credential for the service, stored only on the machine that runs it, never in the repository.
3. **The service's host:** the owner's existing relay box (owner, 2026-12-07); the owner reads the deploy plan (separate units, own user, own ports, the firewall change) and gives the go before anything is installed there, and arranges backups of the claim store.
4. **The public suffix list:** a request to list the project's domain, so each name has its own certificate quota and its own cookie scope (PW-25); this takes the list's maintainers some days or weeks, so it is filed first.
5. **A relay box** with a static public address, and the provider's firewall opened for port 80 and port 443 (the REMOTE_ACCESS steps already open port 443 for the control plane's name).
6. **The gate evidence:** an outside machine on another network for the scan (PW12), and the owner's veto or acceptance of the coordinator defaults (Q108, Q109, Q112, Q115) and the lead default (Q111) of §16.
7. **The review's go:** the release is held until the hard security review (PW13) reports no open high or medium finding.

---

## 14. Out of scope

- **A second factor** (authenticator code, passkey, hardware key) in this release (W0.5). The session record and the sign-in handler keep a place for one (PW-28), and the lockout of §8 is its stand-in.
- **Open sign-up** and any account that is not an account of the primary (W0.2).
- **Sign-in with another provider** (a social login, single sign-on).
- **Serving from a secondary node,** or a page served by the relay box's own process (the box stays a blind pass-through, PW-8).
- **Terminating TLS on the box** (owner answer Q107 of 2026-12-07: TLS ends on the node).
- **An internet-only list of refused actions** (owner answer Q114 of 2026-12-07: the public listener applies the LAN listener's policy).
- **Closing the listener when the certificate expires** (owner answer Q110 of 2026-12-07: it keeps serving, with the admin notice of PW-24).
- **A DNS-challenge certificate** for the user's own domain (PW-21; lead default, question Q111).
- **A content delivery network or a web application firewall** in front of the box.
- **Password recovery by email:** an admin resets the password at the node (AUTH §5.6); the page has no "forgot password" mail.
- **Hosting other people's chats:** this is one user's or one team's node reached from the internet, not a multi-tenant service.
- **A public API for tools** (the page's own routes are not a supported API; the model API stays on the gate).
- **IPv6 specifics:** the box's address may be IPv6; the listener works with what haproxy passes, and nothing is tested beyond that.

---

## 15. Rows

Sizes are agent-days **[E]**. Box classes: *none*, *Linux build host*, *DGX Spark gate box*, *Windows AMD box*, *Mac Studio*, *Mac gate box*. Model class: *strongest* for the security rows, *mid* for the rest, *cheapest* where the work is mechanical.

| Row | What | Depends on | Size | Box | Model |
|---|---|---|---|---|---|
| PW1 | The box's second route: haproxy SNI route for the public name, the second tunnel port, PROXY protocol v2, port 80 pass-through; `web public setup` and the box half's scripts (`bash -n`, a stand-in haproxy) | REMOTE_ACCESS (built) | 3 | Linux build host | mid |
| PW2 | The public listener in `ragon-rs/web`: loopback bind, TLS termination, PROXY protocol accepted only from the tunnel, `Host` and `Origin` checks, the CSP and cache headers | PW1 | 4 | Linux build host | mid |
| PW3 | Certificates: the ACME client (HTTP-01 through the box), storage, renewal, staging, the expiry rules and warnings | PW2 | 4 | Linux build host | mid |
| PW4 | The project subdomain service (API, DNS zone, abuse counters, reserved list) and the node's `name claim|update|release` | – | 4 | Linux build host | mid |
| PW5 | The user's own domain option: resolution check, certificate, two names at once | PW3 | 2 | Linux build host | mid |
| PW6 | Internet sign-in: password policy (PW-4), uniform answers and timing, the cookie and session store on the node, lifetimes, revocation, CSRF token | PW2 | 5 | Linux build host | strongest |
| PW7 | Rate limits and lockout (`limits`-style pure code), per-address and per-account counters, the global cap, the box's rate limit, `unlock` | PW6 | 3 | Linux build host | mid |
| PW8 | Same policy on both listeners: the public listener wired to the LAN listener's `policy.json` and `policy.rs` with no internet list, the conformance cases run against both listeners (admin actions, Full Access and "never ask", pairing a new device, connecting an App, a non-admin's refusal), the Apps connect callback through the public name and the edit of ASK §4.3 | PW2 | 4 | Linux build host | strongest |
| PW9 | The admin commands, the switch, `/airgapped on` closing the listener, the first-enable notice, the egress audit's declared exceptions, a node reboot test | PW3, PW6 | 4 | DGX Spark gate box | mid |
| PW10 | The phone page on the internet: the paired-device cookie not honoured on the public listener (a sign-in rule), pairing a new device from a signed-in internet session, the remote-session actions under the same policy as the LAN page, the edit of REMOTE_SESSIONS RS-3 | PW8 | 1.5 | Linux build host | mid |
| PW11 | The client matrix: the page in each tested browser (sign-in, an Ask turn, a Work approval, the microphone, an admin action) against a staging name | PW9 | 3 | Mac gate box | mid |
| PW12 | **External scan and penetration-style test:** from a machine on another network, against the real route with a staging certificate: a port scan (only 80 and 443 on the box, nothing on the node's address), a TLS scan (protocols, ciphers, certificate chain, HSTS), a web scanner pass of the page, a scripted password-guessing run that must hit the limits and the lockout, and a replay of a stolen cookie after revocation | PW9 | 3 | DGX Spark gate box | strongest |
| PW13 | **Hard security review on the strongest model, a gate for the release:** the whole internet path read end to end (the box's route, the TLS and PROXY handling, the sign-in, the session store, the same policy on both listeners with the admin pages and Full Access reachable from the internet (§7.1), the expired-certificate behaviour, the rendering of untrusted model output, the subdomain service and its units on the owner's relay box, the lockout as a denial of service, the Windows service and the launchd agent, what a sandboxed command on the node can reach); each finding fixed or recorded before 0.9.11 ships; the review's report is in `docs/dev/` | PW2 to PW10, PW15, PW16 | 5 | none | strongest |
| PW14 | Docs: the user page, `docs/dev/public-web.md`, the owner's steps, `ragon-admin` help, the spec's README line; the site's FAQ line on what is exposed. **Required line:** the page on which the admin turns the public page on carries the risk paragraph of §7.1 word for word ("With password-only sign-in and nothing refused from the internet, anyone who learns or guesses one admin's password from anywhere on the internet gets the admin pages and Full Access on the node (arbitrary commands as the node's user, the user's files and connected Apps). The only guards are the password length, the rate limits and lockout of §8, the logging, and the hard security review gate row; there is no second factor."), and the expired-certificate risk of PW-68; the Windows and macOS serving paths | PW9, PW15, PW16 | 2 | none | cheapest |
| PW15 | Windows serving path (PW-65): the reverse tunnel and the loopback listener as a Windows service under its own account, the key file's access rules, the socket scan, `web public setup` and `enable` on Windows, the edit of SIDECARS S0.5 | PW2, PW3, PW9 | 3 | Windows AMD box | mid |
| PW16 | macOS serving path (PW-66): the reverse tunnel and the loopback listener as a launchd agent, the key file's mode, the socket scan, the sleep and wake behaviour, `web public setup` and `enable` on macOS | PW2, PW3, PW9 | 2.5 | Mac Studio | mid |

Total about 53 agent-days (45 before the owner's answers of 2026-12-07; PW8 grew by 1 agent-day for the Apps callback, PW13 by 1 agent-day and PW14 by 0.5 agent-days for the wider review and the risk text, and rows PW15 and PW16 add 5.5 agent-days for the Windows and macOS serving paths). PW4 and PW5's service half run in parallel with PW1 to PW3; PW15 and PW16 run in parallel after PW9; PW6 and PW7 are the long pole.

### 15.1 Acceptance, one line per row

| Row | Accepted when |
|---|---|
| PW1 | On a real box with a staging setup, 443 with the public name reaches the node's loopback listener with the client's real address in the PROXY header, a connection without the header is refused, other names are still handled as before, and port 80 passes through |
| PW2 | The listener answers only on loopback; a scan of the node's sockets finds no new non-loopback listener; a wrong `Host` or `Origin` is closed or answered 403; the headers of PW-33 are present on every route |
| PW3 | A staging certificate is issued through the box and served; a renewal succeeds without dropping a session; an expired certificate keeps the page serving (owner answer Q110 of 2026-12-07) and raises the admin notice in `status`, in the page's admin banner and through the node's notice channel, repeated daily until a valid certificate is in use |
| PW4 | A name is claimed, updated and released against a stand-in DNS; a reserved or malformed name is refused; the service stores nothing beyond PW-15 (a test reads its store); a claim without the key is refused |
| PW5 | A name that does not resolve to the box is refused; a name that does gets a certificate; two names are served at once |
| PW6 | An empty or short password cannot sign in from the internet and gets the same answer as a wrong one in about the same time; the cookie has every attribute of PW-29; a cookie after logout, a password change or `deny` is refused; the lifetimes end a session; a cross-site POST is refused |
| PW7 | The table of §8 holds under a scripted run (a clock stand-in): the thresholds, the delays, the lockout, the doubling, the reset, the LAN sign-in untouched; one address trying many names is refused before the accounts lock |
| PW8 | Every conformance case gives the same result on the public listener as on the LAN listener (same policy as LAN); `policy.json` has no internet list; from the public listener a signed-in admin runs an admin action, a Work thread takes Full Access and "never ask", an App is connected through the public name and a new device is paired; a non-admin's admin request is refused with the LAN page's reason; the desktop app's cases still pass unchanged |
| PW9 | `enable` is refused with no eligible account, at `/airgapped on` and without `setup`; `disable` ends every session; going to `/airgapped on` closes the listener and the route at once and `off` does not reopen it; the egress audit passes with the declared exceptions and fails on anything else; the first-enable notice prints the §7.1 paragraph word for word and the listener does not open without the typed confirmation |
| PW10 | A paired-device cookie is not honoured on the public listener (the password sign-in is asked instead); a signed-in internet session pairs a new device that then works on the LAN; a phone remote-session list, attach and approve work through the public name under the same policy as the LAN page; RS-3 is edited |
| PW11 | Each browser of PW-63 signs in, runs an Ask turn, answers a Work approval, records a voice message and runs an admin action as an admin; the unsupported-browser page appears where a feature is missing |
| PW12 | The report shows only ports 80 and 443 open on the box and none new on the node's address; the TLS scan has no protocol below version 1.2 and no weak suite; the guessing run is stopped by the limits; a revoked cookie fails; every finding is fixed or recorded with a reason |
| PW13 | The report names no open high or medium finding; each fixed finding has a test; the owner reads the report before the release (an owner step); the release does not ship while PW13 is open |
| PW14 | The docs build, every command in them is in `ragon-admin --help`, the user page lists what is exposed in the words of PW-54, and the page on which the admin turns the public page on carries the §7.1 risk paragraph word for word and the expired-certificate risk (a test compares the text) |
| PW15 | On the Windows AMD box the service starts at boot, keeps the tunnel, binds only loopback (the socket scan finds nothing new off loopback), the key file is readable by the service account and the admins only, and a sign-in, an Ask turn and an admin action work through a staging name |
| PW16 | On the Mac Studio the launchd agent keeps the tunnel, binds only loopback (the socket scan finds nothing new off loopback), the key file has mode 0600, the page answers again after a sleep and wake, and a sign-in, an Ask turn and an admin action work through a staging name |

### 15.2 Tests that every requirement names

- Rust: `ragon-rs/web` tests for the listener, the PROXY protocol parser, the limits and the session store; the shared vectors in `ragon-rs/web/vectors/` run against both listeners with the same expected results, run by the web crate and the desktop app's tests so the three hosts cannot drift.
- Python: the admin commands, the box scripts, the egress audit's declared exceptions, the name service client, with every network, ACME and DNS call stood in (the test rules of AGENTS.md: nothing touches the real machine).
- Real-network checks (PW1, PW3, PW11, PW12, PW15, PW16) run once, by the owner's request, on the gate boxes with the owner's relay box; no automated test connects to the internet.

---

## 16. Open points for the owner

P1 to P9 were questions Q107 to Q115 of the 0.9.11 owner questions. The owner's answers of 2026-12-07 settle them as follows; a coordinator default stands until the owner vetoes it.

- **P1 (Q107). ANSWERED:** TLS ends on the node; the relay box only forwards (owner answer Q107 of 2026-12-07; PW-8).
- **P2 (Q108). Coordinator default:** one relay box for remote access and the public page (coordinator default, owner may veto, question Q108; PW-11).
- **P3 (Q109). Coordinator default:** the sign-in numbers as proposed: a password of at least 12 characters, 5 failures per account and address, 10 per account, lockout from 15 minutes doubling to 24 hours (coordinator default, owner may veto, question Q109; §8, PW-4).
- **P4 (Q110). ANSWERED:** an expired certificate keeps serving, with a loud notice to the admin; the risk is stated in PW-24 and PW-68 (owner answer Q110 of 2026-12-07).
- **P5 (Q111). Not answered:** a certificate by DNS challenge for a user's own domain is not offered in 0.9.11 (lead default, no answer in the 12-07 round, owner may veto, question Q111; PW-21).
- **P6 (Q112). Coordinator default:** sessions end after 12 hours idle and 14 days at most (coordinator default, owner may veto, question Q112; PW-30).
- **P7 (Q113). ANSWERED:** every node platform serves the page when it is the primary: DGX Spark, Linux AMD, Windows AMD, Windows RTX, Linux RTX and macOS (owner answer Q113 of 2026-12-07; PW-1, PW-62, PW-65, PW-66).
- **P8 (Q114). ANSWERED:** nothing is refused from the internet to a signed-in user by reason of coming from the internet; the public listener applies the LAN listener's policy (owner answer Q114 of 2026-12-07; PW-7, PW-36, §7.1).
- **P9 (Q115). Coordinator default:** the free-name service is a Rust crate in `ragon-rs/` (coordinator default, owner may veto, question Q115; §13).
