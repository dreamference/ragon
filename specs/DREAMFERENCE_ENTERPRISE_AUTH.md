# Enterprise sign-in for Ragon 0.9.11

> **Part 2 (§10–§18)** adds SCIM provisioning and roles from directory groups for 0.9.13. Its §10 lists the sentences of Part 1 that it replaces.

**Decided by the owner on 16 December 2026; in 0.9.11, which it holds.** A customer can use its existing identity provider to sign people into Ragon. The primary still owns every account and issues every Ragon credential. The owner's ten rulings of 16 December are in §9; where they differ from the first proposal they win, and the text below is written to them. Where a ruling is looser than the security default first proposed, §9 states the consequence for a buyer's security team in one sentence. The build started on 16 December (§8).

## 1. Purchase decision and release scope

This first purchase fits a customer that can register an OpenID Connect (OIDC) web application, assign people to it, enforce its own multifactor policy and let the application keep a refresh token per person. A disconnected customer needs a provider and a browser reachable on its own network. Installations can continue using only local accounts.

1. **One customer OIDC provider per primary** (ruling 2). Web sign-in uses an authorization code and PKCE. The terminal, desktop and headless clients use their existing Ragon device sign-in with that same provider in a system browser. No SAML, LDAP or SCIM in 0.9.11.
2. Connect an assigned person to **one stable Ragon user ID**. People assigned to the application become regular users at their first sign-in; the admin role is a local decision (ruling 4). Linking an existing account needs fresh proof on both sides (ruling 5). Use the same ID for chats, home, phone bindings and keys.
3. **Optional** and **Required** company sign-in. Switching to Required keeps every session and key; only new sign-ins must use the provider (ruling 6). Local administrators keep signing in anywhere with their password (ruling 7).
4. **Offboarding by periodic re-check** (ruling 3). Every few hours the primary asks the provider about each linked person; when the provider says no, Ragon ends that person's sessions and refresh tokens and suspends their API keys and bridge bindings at once (§4.2). When the provider cannot be reached, nothing is ended and Admin shows a red line.
5. **Hardening brought forward from 3.0** (ruling 9): lockout and rate limits on sign-in, sign-up, device and pairing codes; refresh-token rotation on use and signing-key rollover; a local password policy when enterprise sign-in is on (§6). Node certificate rotation, fleet PKI and smart cards stay in 3.0.

| Candidate | What the buyer gains | Build and test cost | With no internet | 0.9.11 |
|---|---|---|---|---|
| OIDC code + PKCE, Ragon device flow | Company sign-in and provider MFA across clients | One relying party, callback, signed-claim validation, device approval and three-OS tests | Local issuer, keys and browser required | Built (ruling 2) |
| Periodic re-check with the provider | Leavers lose Ragon access within the re-check interval | Per-person provider refresh, protected token store, three outcomes, mass-refusal guard | Works against the internal provider | Built (ruling 3) |
| SAML 2.0 browser SSO | Access for estates offering only a custom SAML application | A second protocol stack, metadata, signed XML, replay, certificate rollover | Local identity provider and metadata work | Not in 0.9.11. A customer-operated broker can expose OIDC today |
| LDAP / Active Directory bind | Sign-in for directory-only sites | TLS trust, bind/search, schema, AD compatibility, password handling | Local directory works | Not in 0.9.11. A local OIDC provider can front the directory |
| SCIM 2.0 Users and Groups | Push-based joiners, movers and leavers | Separate authorized API, stable IDs, PATCH, retries, provisioning tests | Provisioner must reach the primary | Not in 0.9.11. The re-check covers leavers within its interval |
| X.509 client certificates or smart cards | Device or human proof at TLS | Certificate binding, revocation, OS/browser/card coverage | Requires local trust and revocation data | 3.0. A card used at the provider fits its MFA policy |
| Local time-based codes or passkeys | A second factor where there is no provider | Enrollment, recovery, clock and origin tests | Can work offline | Not in 0.9.11. The existing Admin second step stays |
| Provider groups to roles and quota groups | Centrally managed privileges and limits | Stable group IDs, missing claims, demotion tests | Claims in a locally signed token | Not in 0.9.11. Roles stay local (ruling 4) |

**Basis.** Microsoft Entra and Okta document customer-created OIDC applications, client registration and redirect configuration; both issue refresh tokens to a confidential web application that requests `offline_access`. Google Workspace documents custom SAML applications. SCIM specifies lifecycle operations separately from authentication. The CAIQ gives buyers a way to ask for evidence of controls. For a first assessment give the buyer the provider assignment/MFA test, the local role and key inventory, the timed re-check test and the lockout test. The fit criteria above are a purchasing inference, not a certification. [Microsoft Entra app registration](https://learn.microsoft.com/en-us/entra/identity-platform/quickstart-register-app) · [Okta OIDC app integration](https://help.okta.com/oie/en-us/content/topics/apps/apps_app_integration_wizard_oidc.htm) · [Google Workspace custom SAML apps](https://support.google.com/a/answer/6087519?hl=en) · [OASIS SAML profiles, §4.1](https://docs.oasis-open.org/security/saml/v2.0/saml-profiles-2.0-os.pdf) · [SCIM schema](https://www.rfc-editor.org/rfc/rfc7643.html) and [protocol](https://www.rfc-editor.org/rfc/rfc7644.html) · [CSA CAIQ](https://cloudsecurityalliance.org/artifacts/cloud-controls-matrix-v4-1)

## 2. Configure and test one provider

A Linux primary runs the accounts service. Supported Linux, Windows and macOS clients and secondary nodes use the primary through their existing gate. Only the primary holds the external identity links, provider settings, transaction state, the client credential and the per-person provider refresh tokens. A secondary has its existing CA pins, the primary's public key set and its bounded answer cache. Provider setup is optional. No discovery, software download, vendor account or telemetry is part of installation.

**Admin → Accounts → Enterprise sign-in** shows Off, Optional or Required, provider label, issuer, last test result and time, callback URI to copy, whether a secret is configured, the re-check interval and its last round, and the active revision. A human with a live Admin web session stages settings and passes the existing Admin second step for changes to trust, links, secrets, the re-check or enforcement (ruling 8). Ordinary API keys, phone and device credentials, a secondary and accounts-off mode cannot configure federation. The operations are registered in the official Admin API (§5).

| Input | Meaning and validation |
|---|---|
| Provider label and exact issuer | One fixed, tenant-specific HTTPS issuer, including its path. Require exact discovery issuer match. Reject wildcards, user-supplied issuers, URL credentials and fragments. |
| Web client ID and secret | Register a confidential web application with the provider. Use the exact HTTPS callback path `/auth/enterprise/callback` on the configured primary web origin. Code flow, S256 and client-secret basic authentication. Show the secret once on entry; replace it without reading it back. |
| Allowed endpoints and trust | Show the authorization, token, userinfo and signing-key endpoints discovered from the issuer. Review and approve exact origins and paths before contacting them. Require TLS name, chain and validity checks. Permit an operator-imported customer CA scoped to this provider. The node CA pin stays separate. |
| Assignment and attributes | The customer restricts the application to assigned workforce identities and sets its MFA rules. Request `openid`, `offline_access` (for the re-check, §4.2) and only the profile claims needed for a suggested local name. Require a stable subject. The provider's refresh-token lifetime and idle timeout must exceed twice the re-check interval; the configuration test checks one refresh. No directory read permission, email match or group privilege claim is required. |
| Local state | Settings and identity links live in the primary's protected state. The client secret and the per-person provider refresh tokens are encrypted at rest with a key held in a primary service-only secret file (or an OS secret store with an equivalent ACL); settings hold only a write-only reference. Backups carry them encrypted or not at all. They never appear in account exports, examples, diagnostics, the repository, URLs or logs. |

The administrator copies the callback, assigns a test user, enters the credential, runs a real browser round trip and sees masked identity and issuer confirmation, then a provider refresh for that test user. A test transaction has its own purpose and cannot create an account, change a role or open a session. Save a tested revision atomically; keep the active revision if an edit or test fails. A changed issuer or client registration requires explicit link review and a new test. Never silently reinterpret existing links under a new issuer or application.

**Replacement primary.** A backup restore and a live move carry company sign-in with the accounts.
The backup encrypts the credential key with the same protection as the primary's identity. The
live move carries it over the authenticated node pairing. The replacement installs the account
store and key together and puts both back if that transfer fails. Admin confirms when company
sign-in setup was carried over. A backup from before this change restores the existing accounts
and settings and tells the administrator to set up company sign-in again. The SCIM resync rule
for restores still applies (§11.6).

**Disconnected installation.** The same setup works with an internal provider, local DNS and time and an offline CA import. Its exact approved endpoints join the egress audit beside the pinned gates. Browser redirects are traced separately from the service's discovery, code exchange, key fetch and re-check calls. Validate each destination before connection, including redirects and name resolution. Block unexpected origins and public destinations in air-gap mode. Changing the allowlist is a separate reviewed operator action. [OIDC Discovery](https://openid.net/specs/openid-connect-discovery-1_0.html)

## 3. From browser proof to a local session

1. The initiating web session posts a same-origin request to start sign-in. The primary creates a five-minute server-side transaction with purpose, provider revision, expected browser and session, a locally selected return target, random state, nonce and S256 verifier, and binds a random browser handle in a Secure, HttpOnly, SameSite=Lax cookie. Only registered return targets are accepted. A headless client's device transaction keeps its own lifetime.
2. Redirect the system browser to the provider with code, exact redirect URI, state, nonce and S256 challenge. At the callback bind the state to the initiating browser, purpose and revision, and consume it once, also on failure. Exchange the code server-to-server with the verifier and client credential.
3. Verify the ID token's signature against the configured issuer's keys with a pinned algorithm allowlist (RS256 first), reusing the primary's own RS256 verification code on the `cryptography` package; a new JOSE dependency needs a security review first. Check exact issuer, client audience, authorized party where applicable, subject, nonce, issue and expiry times. Allow at most 60 seconds of clock tolerance. Ignore token-supplied key locations. On an unknown key ID refresh once from the configured key endpoint, with a bounded cache and fetch rate. Reject unverifiable results.
4. Resolve the local user (§4.1), check active status and complete only the initiating purpose. A web login issues the primary's ordinary Ragon token set. Device approval and account linking have their own completion paths. Keep the provider refresh token for the re-check (§4.2) and discard the provider's ID and access tokens after validation. The browser returns to a clean local URL. Suppress callback query logging at proxy, gate and app; answer with no-store and no-referrer; never put Ragon tokens in a redirect. [OIDC Core, §§3.1 and 8](https://openid.net/specs/openid-connect-core-1_0.html) · [PKCE, RFC 7636](https://www.rfc-editor.org/rfc/rfc7636.html)

| Surface | User action and completion |
|---|---|
| Web UI and per-account homes | Choose **Sign in with company account** on the login page. For the primary's web origin the server completes the transaction into its existing web sign-in handoff. A different served home uses a device transaction bound to that home's server-side session and origin, completed in the primary browser. Match the live user ID to the served account before setting the session. Preserve the first-home ownership rules. A new identity alone creates no OS user, web home or access to anyone's threads. |
| Terminal agent and headless node | `ragon login --device-auth` shows the primary's verification page and user code. The person opens it in a trusted browser, signs in with the provider, checks the code and requesting client, then approves or denies. Codex keeps its existing poll and exchange; RFC 8628 callers keep their grant. The provider needs no device endpoint. Unattended commands and service jobs never prompt. [RFC 8628](https://www.rfc-editor.org/rfc/rfc8628.html) |
| Desktop | The company-account choice starts the existing app-server device-code login, opens the primary verification page in the system browser and shows the code. Completion is bound to the originating request, with cancel and timeout and the usual login-completed and account-updated notifications. Local password and create keep the existing sign-in RPC. |
| Signal and chat bridges | Start pairing on an authenticated user's machine. A person with a local password re-enters it as today. A person who signs in only with the company account pairs from a live Ragon session with no further step (ruling 8). The code stays one-time, short-lived and rate limited (§6.1). Existing devices, including migrated Signal stores, keep their bindings and threads. |
| Admin web and official Admin API | The human signs in to the Admin web audience and passes the normal live-role, reach, existing second step, idle-lock and action checks (ruling 8). The existing second step is local password re-entry; every local admin keeps a local password (rulings 4 and 7), so promotion to admin requires one that meets §6.3. A minted Admin key is shown once, scoped, tied to the issuing admin, capped at 90 days and revoked on disable or demotion. Provider tokens, ordinary model keys, phone credentials and service accounts confer no Admin authority. |
| Forgejo, local tools and service jobs | Forgejo keeps its registered downstream client and explicit approval; the primary web page can now authenticate the person upstream before issuing the existing Forgejo code. IDE tools use the same active local account entry. The node service account keeps its key, service flag and no interactive login. |

## 4. Local identity, re-check and removal

### 4.1 Links, first sign-in and linking

**Links.** Key the external identity by the exact pair `(iss, sub)`, compared exactly, including case. Store a unique link to one active human user ID with provider revision, creation time, the last re-check result and the encrypted provider refresh token. One external link per user. Display name, email and suggested username are mutable labels; a repeated login or provider-side rename returns the original local ID. Reject a subject already linked elsewhere, service and forwarder identities. Link, user creation and admission happen in one transaction under a uniqueness constraint, so a simultaneous or retried first login cannot create two accounts.

* **First sign-in (ruling 4).** A successful provider login by an assigned person with no link shows the issuer label and a proposed local name, requires an available username under today's rules, and creates one regular user with no local password, then issues the ordinary token set. "No password credential" is represented separately from today's valid empty password. A work account cannot bootstrap the first admin; promotion is a local admin action.
* **Linking an existing account (ruling 5).** In Account → Sign-in methods the person proves the local account (a non-empty password that meets §6.3) and the provider identity (a round trip with `max_age=0`, `auth_time` checked against the transaction start) inside one bound transaction. A name collision, including a case-insensitive match, stops the new-account path and offers linking. Never link by name or email. An account with an empty password or no password cannot prove its local side: an admin first sets a temporary password (existing second step, audited, must be changed at next sign-in), and the person then links with fresh proof on both sides.
* **Chats and authority.** A link adds a sign-in method to the same user; chats, keys, bindings, sessions, limits, home ownership and history keep that ID. Roles `user` and `admin` and the single quota group stay local; external role and group claims are ignored. Live role is rechecked at Admin admission and key use. Provider reassignment never resurrects a removed account.
* **Unlink and restore.** Unlinking needs fresh proof and a remaining sign-in method, with the last-admin safeguards; it revokes that identity's federated sessions, cancels outstanding approvals, deletes the stored provider refresh token and is audited. A protected deny record (a keyed digest of issuer and subject) blocks first sign-in for a removed identity until an admin clears it with the second step. On primary replacement restore links under the original local IDs from protected backup, reconfigure the secret and callback, test, then re-enable. A missing link store or secret while Required puts federation in a failed state, never Optional.

### 4.2 Periodic re-check with the provider (ruling 3)

Without SCIM the primary asks the provider itself, once per linked person per interval.

* **What is asked.** A refresh-token grant at the provider's token endpoint with the person's stored provider refresh token and the client credential. A rotated provider refresh token in the answer replaces the stored one atomically, before anything else is done. If the answer carries an ID token it is validated as in §3 and must name the same issuer and subject. Where the provider answers the refresh without an ID token, a userinfo call with the new access token must return the same subject.
* **Interval.** Default every **4 hours**, setting `enterprise.recheck_hours` from 1 to 24, changed with the Admin second step. Calls are spread evenly over the interval, at most four at a time, 10 seconds each. Admin also has **Re-check now** for one person or for everyone.
* **Three outcomes.**
  * *Yes*: the refresh succeeds and the subject matches. The link records the time.
  * *No*: the provider answers `invalid_grant` (refresh token revoked or expired, person disabled or unassigned), or a validated answer names another subject. At once Ragon ends the person's sessions and refresh tokens (web, terminal, desktop, Forgejo grants) and pending device and pairing approvals, and **suspends** their API keys (ordinary model keys and scoped Admin keys) and bridge bindings (per-binding keys): a suspended key or binding is refused everywhere from that moment, and the account is marked **suspended by the provider**. Data are kept. Several providers also answer `invalid_grant` after a password reset or an administrator's revoke-sessions action, so a successful company sign-in within 30 days lifts the suspension and the keys and bindings work again; a leaver cannot pass that sign-in. After 30 days, or on local removal, suspended keys and bindings are revoked for good, and the link stays suspended: a later company sign-in is refused until an admin clears it with the second step. Gate caches age out within 60 seconds.
  * *Unknown*: a network or TLS error, a timeout, an HTTP 5xx or 429, a malformed answer, or an error that points at our own side (`invalid_client`, `unauthorized_client`, a rotated client secret, a changed endpoint). **Nothing is ended.** Admin and node health show a red line naming the failing step after the first failed round, and the round is retried at the next interval.
* **What makes a provider say no.** Providers differ. In the reference test provider (Keycloak 26) disabling the person, revoking their consent for the application or a realm-wide logout makes the refresh fail; removing an application role, a password reset or a per-user logout does not, because the offline token survives them. Other providers revoke on unassignment or password reset. The operator guide therefore tells each customer which directory action offboards (always: disable the person), and the configuration test reports it.
* **Assignment claim (optional).** A claim name and required value (for example a role the application assigns) checked in the ID token or userinfo answer of every sign-in and every re-check; when configured, its absence is a *No*. It decides access only, never a Ragon role. Set with the Admin second step; off by default.
* **Mass-refusal guard.** When one round returns *No* for more than 20 % of links and at least three people, the endings of that round are held and Admin shows a red line asking an admin to confirm (with the second step) or to fix the provider application. A removed application assignment or a too-short provider token lifetime then cannot end everyone's keys at once.
* **Links without a stored token** (signed in before 0.9.11, or a provider that issued none) are listed as **unchecked** in Admin with an amber line; nothing is ended for them, and the next company sign-in stores a token.
* **Local administrators.** For a linked admin the *No* outcome ends all sessions, keys and bindings and suspends the link, but password sign-in stays (rulings 4 and 7); Admin shows a red line "administrator refused by the provider" until the admin is demoted or removed locally.
* **Time bound.** A person the provider refuses loses Ragon access within one interval plus 60 seconds after the provider starts refusing (4 hours 1 minute by default), plus the provider's own propagation time, which Ragon does not control.
* **Air-gapped sites.** The re-check calls only the approved internal provider endpoints (§2); no public egress. If the internal provider is down, nothing is ended and the red line stays until it answers.
* **Turning it off.** The re-check can be switched off only with the second step and an audited reason; Admin then shows a permanent amber line, and the buyer-facing offboarding statement falls back to local removal.

### 4.3 Sessions and removal

| Event | Buyer-visible effect and time bound |
|---|---|
| Session issued or refreshed | Ragon ID and access tokens use the primary's current RS256 signing key (§6.2), the existing claims and a 3,600-second lifetime. The opaque refresh token rotates on each use (§6.2). Ordinary model keys have no expiry. No provider token is issued to a Ragon client. The session records its sign-in method (local or company) server-side; refresh never turns a local session into a company one. |
| Sign out | Revoke the current Ragon session. "All sessions" revokes the person's sessions and leaves keys under their own rules. The provider browser session can remain active; the action is labelled "Sign out of Ragon". |
| Provider refuses the person | §4.2: sessions end and keys and bindings are suspended within the interval plus 60 seconds. |
| Operator offboards locally | Admin → Accounts identifies the linked user, reviews retained data and runs the existing account removal (30-day restore and export policy). Sessions, keys and bindings are revoked, device approval and future first sign-in for that identity are denied. New live checks are refused at once; gate cache entries expire within 60 seconds. The last-admin guard holds. A restore never revives a revoked secret. |
| Provider fails or its signing keys change | New sign-in shows a retryable failure if discovery, exchange or validation cannot finish; no implicit downgrade. Established Ragon credentials follow their usual lifetime and the re-check reports *Unknown* (§4.2). Provider key rollover under the same issuer is followed by a validated JWKS refresh. |

**Audit evidence.** Reuse the primary's four-field accounts journal and the Admin audit. Examples: `user=- event=oidc-signin client=web result=wrong-audience`, `user=<account> event=oidc-recheck client=- result=refused`. Record sign-in success and refusal, test and configuration changes, link and unlink, first-sign-in creation, collisions, every re-check result other than *Yes* (and a per-round count of *Yes*), endings with what was ended, the mass-refusal hold and its confirmation, device approve and deny, pairing, enforcement changes, lockouts and rate-limit refusals, refresh-token reuse, signing-key rollover, removal and restore, and key mint and revoke. A short correlation ID and the configuration revision join records to the Admin action. Log only allowlisted reason codes and local labels; never provider payloads, group lists, secrets, cookies, passwords, codes, callback queries or tokens. [Accounts implementation notes](../docs/dev/accounts.md) · [Local account lifecycle](../dreamference/accounts/lifecycle.py) · [Quota groups](../dreamference/accounts/groups.py)

## 5. Optional and Required, upgrade and Admin

**Off** is the install and upgrade default. **Optional** adds company sign-in beside local sign-in. **Required** is an explicit primary policy for new sign-ins.

1. **Activation preview.** Admin → Enterprise sign-in → Enforcement shows local-only users with live sessions or keys (they keep them), accounts with an empty or below-policy password (§6.3), unchecked links (§4.2), the local admins, the fleet's gate versions and members that cannot enforce the policy. Activation needs a tested provider revision, at least one company sign-in that succeeded, at least one local admin whose password meets §6.3, and every member able to enforce Required; it is refused while an exposed member serves anonymous model work.
2. **Switching to Required keeps everything (ruling 6).** No session, refresh token, key, binding or pending approval is ended. From the new policy revision on, the primary refuses for non-admin humans: the password grant, account creation, invite redemption into a password account, password reset completion, and device or Forgejo approval from a password session. Refresh of existing sessions continues. Clients see the normal protocol refusal; aware clients show "Use company sign-in". Stale caches age out within 60 seconds.
3. **Local administrators (ruling 7).** Accounts holding the local `admin` role keep signing in anywhere with their password in every mode, under the lockout and rate limits of §6.1 and the policy of §6.3. There is no separate console-only emergency account. Last-admin protections still apply.
4. **Back to Optional or Off** needs the Admin second step and an acknowledgement that local sign-in becomes available again; old transactions are cancelled and the change is audited. A company-only user has no password fallback while the provider is down.

**What an upgrade does.** Add optional state idempotently and transactionally. Every configured account, node pairing, CA pin, service credential, phone pairing, Forgejo registration, API key and local session works on its original path. No migration of chats, ownership, keys or passwords and no re-pair prompt. Refresh tokens issued before the upgrade keep working and rotate from their next use by a client that stores the successor (§6.2). An old client with device support signs in through the upgraded approval page; an old password-only client works in Off and Optional and receives the normal refusal under Required. A secondary that does not understand Required, key rollover or the re-check's endings prevents activation of the feature that needs it. Refuse a downgrade that would drop an active enforcement policy.

**Terminal wire contract.** Patches 0038–0042 (picker, account commands, issuer, sign-in bound to its primary, desktop password RPC) and patch 0046, loopback origin, keep their contracts. Preserve AUTH §5 discovery, grants, revocation, headers, status codes, claims, token fields, the sign-in of the one bound primary and SDK key behaviour, the Codex device endpoints (string interval, pending 403, one-time code and verifier) and the RFC 8628 endpoint (numeric interval, slow-down, 15-minute codes). The one intended change is that a refresh answer carries a new `refresh_token`, which every 0.9.11 client stores (§6.2). No new terminal grant, callback listener or client-facing provider JWT. [AUTH §§5–7, 11, 13–16](./DREAMFERENCE_AUTH.md) · [Launcher auth](../ragon-rs/src/auth/mod.rs) · [Web sign-in](../ragon-rs/web/src/web_login.rs) · [Admin admission](../ragon-rs/web/src/admin/mod.rs)

**Admin screens and API.** Every enterprise operation is a named action in the official Admin API's registry and the Admin UI calls only that API ([Admin REST API](./DREAMFERENCE_RAGON_ADMIN_REST_API.md)): stage, test and save provider settings; replace the secret (write-only); set the mode; set the re-check interval, run it now, confirm or release a mass-refusal hold; review links and set a temporary password; clear a deny record; unlock an account (§6.1); rotate the signing key (§6.2); show the password policy report (§6.3). Changes need an admin-scoped key or session plus the existing second step; reads need the read scope. The Accounts detail page shows local ID, sign-in methods, masked external identity, last re-check, role and group, last sign-in, lock state and the key and binding inventory. Labels come in the existing five languages; flows are keyboard accessible. No additional public listener; callbacks and setup status cannot enumerate accounts.

## 6. Hardening brought forward from 3.0 (ruling 9)

### 6.1 Lockout and rate limits

One limiter in the primary's accounts service counts failures by account and by source. The accounts service sits behind the node's own gate, so the source is the client address the gate forwards (the gate strips any such header arriving from outside); a secondary forwards the client address it saw, which the primary uses only when the request carries the live service key of a node it has paired, otherwise it counts the secondary itself as one source; a forwarded loopback never counts as local. The gate strips header copies sent by clients (including bare CR or LF line breaks) and marks requests from the node's own loopback; a call with no gate stamp at all comes from the primary's own console. Counters live in memory and reset on restart; every refusal is audited.

| Entry point | Per source | Per account or code | Answer |
|---|---|---|---|
| Password grant and web sign-in | 10 failures in 10 min block that source for 15 min | 5 consecutive failures lock password sign-in for that account from remote sources for 15 min, doubling on repeat to at most 4 h; success resets | OAuth `invalid_grant` with a generic message and `Retry-After`; Admin shows the lock |
| Account creation (sign-up) | 5 per hour | 30 per hour for the primary | 429 with `Retry-After` |
| Device user-code entry and approval (both device protocols) | 10 wrong codes in 10 min block the source for 15 min | 5 wrong attempts against one pending request cancel it; existing `slow_down` and five-second polling kept | protocol errors unchanged in shape |
| Bridge pairing and binding-code redemption | 10 failures in 10 min | 5 wrong attempts burn the code | generic refusal |
| Enterprise sign-in start and callback | 30 starts per minute | — | 429 |

The existing Admin step-up lock (five wrong passwords in ten minutes lock step-up for ten minutes) stays as it is. **Local administrators cannot be locked out everywhere**: the account lock applies to remote sources only; sign-in from the primary's own loopback or console is never locked, and `ragon-admin accounts unlock <user>` or the Admin action clears a lock. A lock never ends existing sessions or keys.

### 6.2 Refresh-token rotation and signing-key rollover

**Rotation on use.** Each refresh grant returns a new opaque refresh token and marks the presented one used. The used token is still accepted for 30 seconds and returns the same successor, so two concurrent refreshes by one client do not fail. A used token presented after that is a reuse: the whole session is revoked and the event audited. Every 0.9.11 client stores the successor: the launcher (today it keeps only the ID and access tokens on refresh), the web sign-in handoff, the desktop app, and Codex's account mode (verified against the vendored client before rotation is switched on; a patch counts against the 0.9.11 patch budget). A session whose client never sent a successor back, such as a pre-0.9.11 launcher, keeps a reusable token; Admin counts these legacy sessions and can end them.

**Signing-key rollover.** The primary keeps a current key and at most one next and one retiring key. A rollover publishes the next key in the JWKS at least one hour before it signs anything, then signs with it, and keeps the retiring key published for the access-token lifetime plus five minutes before its private part is deleted. Secondaries re-read the primary's JWKS on an unknown key ID (at most once a minute) and every hour, instead of fetching it once. Automatic rollover every 90 days by default (setting 30 to 365 days, or off with an audited reason); **Rotate now** in Admin; **Rotate and retire now** for a suspected compromise invalidates outstanding access tokens at once, which clients replace transparently with their refresh tokens. Rollover is refused while a member that cannot re-read the key set is in the fleet. Provider JWKS rollover is handled by §3.

### 6.3 Local password policy

**When enterprise sign-in is Optional or Required**, every new local password (creation, change, reset, invite, admin-set temporary password) must be non-empty, at least 12 characters, differ from the username and the primary's name, and not appear in a bundled offline list of the 100,000 most common passwords; no composition rules. In Off, today's rules (including the valid empty password) are unchanged.

* An account with an **empty password** cannot sign in with it while enterprise sign-in is on; its existing sessions and keys continue (ruling 6). It signs in with the company account if linked, or an admin sets a temporary password.
* An existing **below-policy password** keeps working and is flagged in Admin; it must be changed at the next password change. A local admin with a below-policy password must change it at the next sign-in before Admin opens.
* The activation preview (§5) lists both groups.

## 7. Conformance and release gate

Use an isolated, opt-in integration suite (a pytest marker the land queue does not select) with a disposable Linux primary, a secondary, separate account homes and a mocked inference backend. Ordinary unit tests use deterministic clocks, keys and HTTP fixtures. Container images are digest-pinned and packaged ahead of the disconnected run; test credentials are generated per run. No image fetch at test time and no vendor login.

* **Keycloak** (Apache License 2.0) is the containerised OIDC test provider: a confidential application with PKCE and offline access in two isolated realms, a third realm federating SAML through a broker that exposes OIDC to Ragon. Direct SAML assertions presented to Ragon must be refused. [Keycloak containers](https://www.keycloak.org/server/containers) · [Keycloak licence](https://github.com/keycloak/keycloak/blob/main/LICENSE.txt) · [Keycloak identity brokering](https://www.keycloak.org/docs/latest/server_admin/#_identity_broker)
* **OpenLDAP slapd** (OpenLDAP Public License 2.8) as Keycloak's LDAP user source, to exercise sign-in and leaver scenarios through OIDC. No Ragon process sends a bind or sees a directory password. [OpenLDAP licence](https://www.openldap.org/software/release/license.html) · [OpenLDAP administrator guide](https://www.openldap.org/doc/admin26/)

| Gate | Required evidence |
|---|---|
| Protocol and trust | A browser login with code + S256. Reject replayed code, transaction or assertion; wrong issuer, audience, authorized party, nonce, state, verifier or browser; expired or future token, invalid signature, missing subject, unapproved endpoint, callback mismatch. Provider key rollover, untrusted certificate, the 60-second skew boundary, cancellation, provider outage and primary restart. |
| Identity | An assigned user signs in twice and simultaneously from two clients and has one local ID. Unassigned and disabled users cannot sign in. Claim changes, case collisions, a second issuer with the same subject, service and removed accounts, first-admin refusal, restore. Linking with fresh proof on both sides; refused with an empty password until an admin sets a temporary one. Group and admin claims grant nothing. |
| Re-check | With a controlled clock: disable and unassign at the provider; within one interval plus 60 s every session, refresh token, model key, Admin key and binding of that person fails and the account is suspended; a password reset at the provider followed by a company sign-in within 30 days restores keys and bindings; after 30 days they are revoked for good. Provider down, 5xx, 429, TLS failure and a rotated client secret end nothing and raise the red line. The mass-refusal guard holds a round. A linked admin keeps password sign-in. Rotated provider refresh tokens are stored. Air-gapped run against the internal provider. |
| Clients and isolation | Browser login and logout on the correct home, refusal across homes, desktop login, cancel and update, terminal Codex and RFC 8628 device traces, refresh with rotation, revoke and primary switching. Linux, Windows and macOS clients; secondary forwarding and pin checks on each node platform. SDK model access, scripts, Forgejo approval, key-only service jobs and accounts-off startup. |
| Phone and Admin | Pairing from a live company session and with a password, one-time redemption, upgrade keeps chats and bindings, a removed binding is refused on its next request. Admin: live role, web audience, the existing second step, idle unlock, ordinary-key refusal, scoped Admin mint, use, expiry, revoke and demotion, through the official API suite. |
| Enforcement | Every grant, create, reset, invite and approval entry point, directly and through a secondary, in Off, Optional and Required. Switching to Required ends nothing. Local admins sign in with their password in Required from remote and local sources. Concurrent mode changes and last-admin protection. |
| Hardening | Lockout and every rate-limit row of §6.1, including that a remote attacker cannot lock an admin out of the primary's console. Refresh rotation with concurrency grace and reuse detection; legacy-session count. Signing-key rollover with a secondary mid-rollover, rotate-and-retire, refusal with an old member. Password policy in all three modes, empty-password refusal when on, admin change at next sign-in. |
| Disconnected run, audit, upgrade | Deny internet routing and DNS forwarding: install from local media, import trust, test, sign in, re-check, approve a device, pair a bridge, mint and revoke a key, sign out; compare all destinations with the allowlist. Journal and Admin records carry actor, outcome and correlation; per-run secret canaries never appear in responses, logs, traces or diagnostics. Upgrade a populated prior-release fixture twice and compare IDs, pins, keys, chats, roles and quotas. |

**Ship bar.** All rows pass on the release candidate with reproducible fixture versions. An independent security review accepts linking, the re-check, lockout, rotation and rollover. Admin API and UI owners sign off on the same admission vectors. Keep the redacted air-gap trace, the measured re-check latency and the upgrade evidence for procurement. A missing platform, failed isolation test, a re-check that ends access on *Unknown* or misses a *No*, or unbounded access after local removal holds the feature.

## 8. Build plan and date

One agent-day is one focused day of one worker. The estimate covers the ruled scope including tests and excludes the Admin REST API itself. It grew from 31 to 37.5 agent-days: the re-check and the three hardening pieces add 13.5; the console-only emergency admin, fresh provider proof for sensitive actions and ending sessions on Required, all ruled out, remove 7. Day 1 is 17 December 2026; worker days include weekends and holidays, reviews do not wait for weekdays.

| Row | Work | Agent-days | Days | Needs | Owner |
|---|---|---:|---|---|---|
| EA1 | Lane 1: provider configuration, secret store (out of logs and repository), browser code flow with PKCE, ID-token validation, containerised Keycloak test provider | 5 | 1–5 (12-17 – 12-21) | — | ent-auth-l1, started 12-16 |
| EA2 | Lane 2a: link store, first sign-in as regular user, linking with fresh proof on both sides, unlink, deny record, local removal | 4 | 4–7 (12-20 – 12-23) | EA1 interfaces by day 3 | waits for capacity |
| EA3 | Lane 2b: periodic re-check (§4.2), endings, mass-refusal guard, red lines | 4 | 8–11 (12-24 – 12-27) | EA1, EA2 | waits for capacity |
| EA4 | Lane 3: web homes, terminal and desktop device completion, bridge pairing | 4 | 6–9 (12-22 – 12-25) | EA1 | waits for capacity |
| EA5 | Lane 4: Off/Optional/Required, audit, Admin API actions and Admin screens, translations, operator guide | 5 | 9–13 (12-25 – 12-29) | Admin API registry and UI components (§8 below) | waits for capacity |
| EA6 | Hardening: lockout and rate limits (§6.1) | 3 | 1–3 (12-17 – 12-19) | — | ent-auth-h1, started 12-16 |
| EA7 | Hardening: refresh-token rotation on use, all clients store the successor (§6.2) | 3 | 2–4 (12-18 – 12-20) | — | ent-auth-h2, scheduled 12-17 |
| EA8 | Hardening: signing-key rollover, secondaries re-read the key set (§6.2) | 2 | 5–6 (12-21 – 12-22) | EA7 (same files) | waits for capacity |
| EA9 | Hardening: local password policy (§6.3) | 1.5 | 6–7 (12-22 – 12-23) | EA1 mode setting | waits for capacity |
| EA10 | Offline image bundle, SAML and LDAP broker fixtures, opt-in suite skeleton | 2 | 6–7 (12-22 – 12-23) | EA1 fixture | waits for capacity |
| EA11 | Joint integration: three platforms, air-gap, upgrade, security review, gate of §7 | 4 | 14–17 (12-30 – 2027-01-02) | all rows, real Admin API | waits for capacity |
| | **Total** | **37.5** | **17 days** | Longest chain EA1 → EA2 → EA3 → EA11 | |

**Reviews.** Every row is reviewed by an independent reviewer who did not build it. A row is done when its review accepts and it has landed on `next/0.9.11`.

**Needs from the Admin API** (branch `spec/admin-rest-api`, pull request #599, jobs adm-rest-api and rel11-api-*): the registry contract accepted by 22 December; registration of the enterprise actions of §5 by 24 December; admission, the existing second step, scoped key mint and the Accounts and Keys screen components on `next/0.9.11` by 28 December for EA5; the real end-to-end path by 30 December for EA11.

**Date.** The joint gate is planned for **2 January 2027**, assuming up to six rows in parallel from 21 December, with a week of margin for review queues and capacity: **feature complete by 9 January 2027**, ahead of the 22 January demo. If the Admin API dates slip, EA5 and EA11 slip with them day for day. [Admin UI specification](./DREAMFERENCE_RAGON_ADMIN_UI.md) · [0.9.11 release plan](./DREAMFERENCE_RELEASE_0911_PLAN.md)

## 9. Owner rulings of 16 December 2026

| # | Ruling | Consequence for a buyer's security team, where looser than the proposal |
|---|---|---|
| 1 | This specification may be published in the public repository. | — |
| 2 | One OpenID Connect provider per primary; no SAML, LDAP or SCIM in 0.9.11. | — |
| 3 | Offboarding by a periodic re-check with the provider every few hours, ending a person's sessions and keys when the provider says no (§4.2; keys and bindings are suspended for 30 days, then revoked, so a password reset at the provider does not destroy them). | A leaver keeps Ragon access for up to one re-check interval (4 hours by default) after the provider stops them, and for longer while the provider cannot be reached. |
| 4 | People assigned to the application become regular users at first sign-in; the admin role stays a local decision. | — |
| 5 | Linking an existing account only with fresh proof on both sides. | — |
| 6 | Switching to Required keeps everything: no sessions or keys are ended, only new sign-ins must use the provider. | Sessions and keys that people obtained with a local password before Required stay valid until they are revoked, the person is removed locally, or (for linked people) the re-check refuses them. |
| 7 | Local administrators keep signing in anywhere with their password; no console-only emergency administrator. | An administrator's password works from any network location in every mode, protected by lockout and the password policy but not by the provider's multifactor policy. |
| 8 | Sensitive actions need only the existing Admin second step (password re-entry), no fresh provider sign-in. | A stolen live session of a company-only user can pair a phone, and an Admin action is protected by the local password rather than a fresh provider sign-in. |
| 9 | Brought forward into 0.9.11: lockout and rate limits; refresh-token rotation and signing-key rollover; a local password policy when enterprise sign-in is on (§6). Kept in 3.0: node certificate rotation, fleet PKI, smart cards. | With enterprise sign-in Off, local passwords may still be empty. |
| 10 | Enterprise sign-in is in 0.9.11 and holds it; the build starts now on the capacity there is. | — |

# Part 2: directory provisioning (SCIM) and roles from directory groups, for 0.9.13

**Decided by the owner on 24 December 2026; specification only, nothing built.** Part 1 (§1–§9) describes 0.9.11 and stays as it is. This part adds a SCIM 2.0 service, a third role (viewer) and roles that follow the customer's directory groups. The four rulings are in §18, the questions still open in §17, each with the default this text is written to. Tracker: [#2232](https://github.com/dreamference/ragon-tracker/issues/2232) (SCIM) and [#2233](https://github.com/dreamference/ragon-tracker/issues/2233) (roles).

In §11 and §12 a rule has a number (S for SCIM, R for roles; the numbers are names, not an order) and one MUST; §15 names one test for each. A SHOULD has no gate test.

## 10. What changes and what was decided

| Where in Part 1 | From 0.9.13 |
|---|---|
| §1 item 1, the SCIM row of §1, ruling 2 of §9 | Users and Groups are pushed over SCIM (§11). One provider per primary, no SAML and no LDAP stay. |
| §1 item 2, the groups row of §1, §4.1 "external role and group claims are ignored", ruling 4 of §9 | A mapping set by an admin gives the roles admin, user and viewer from the groups in the sign-in token (§12). Quota groups stay local. With no active mapping, Part 1 applies unchanged. |
| §2 "no … group privilege claim is required", §7 "Group and admin claims grant nothing" | True while no mapping is active. With one, only the mapped values count. |
| §3 and §5, who may sign in with a password, approve a device or use the Forge | The exemption in Required is for local administrators (R3), no longer for every admin. A viewer approves no device and gets no Forge grant (R2). |
| §4.1, first sign-in and linking | A pushed person's account is made before the first sign-in and joined by the identifier claim (§11.4). For every account that a push did not make, proof on both sides stays. |
| §4.2, one suspension, its lifting and its guard | Two separate marks (S25). A sign-in lifts only the provider's own. The guard for rounds stays; S26 and R17 add one for pushes and one for roles. |
| §4.2 "Local administrators", ruling 7 of §9 | Means an admin whose role was given in Ragon (R3). An admin made by a group is not a local administrator. |
| §5, last paragraph: admin-scoped keys may make changes | Not for the SCIM connection and the mapping: only a person may (S3, R9). |
| §4.3 "Log only … never … group lists" | Stays. The journal names only the mapped group that decided a role. |

**The one idea to keep in mind.** SCIM says *who exists and who is switched off*. The token says *what a person may do*. A push takes access away at once; it never raises a role.

| # | Decision | Why |
|---|---|---|
| D1 | The role comes only from the token, at sign-in and at each re-check. Pushed groups are stored, shown in Admin and cause an immediate re-check when a person leaves a mapped group. | Ruling 2, and question 1 of §17. A stolen SCIM token then cannot make an admin. |
| D2 | A provisioned person and a sign-in are joined by one immutable identifier the customer's provider puts in both places, never by name or mail. | Names and addresses are reused. Microsoft says not to identify a person by them ([ID token claims](https://learn.microsoft.com/en-us/entra/identity-platform/id-token-claims-reference)). |
| D3 | A push never attaches to an account that already exists in Ragon, except one already linked to the same identifier. | Ruling 5 of §9: linking needs proof on both sides. |
| D4 | An answer that cannot be read is not "no groups". It changes nothing. | Demotion revokes scoped Admin keys for good; a wrong one cannot be undone. |
| D5 | SCIM comes in through the existing web origin. No new listener, port or certificate. | §5 of Part 1. |
| D6 | SCIM does not replace the re-check. | Pushes stop without a word when a job is paused, quarantined or cut off. |
| D7 | A person who signs in before being provisioned is still let in, as in 0.9.11. A person whom the directory has switched off or deleted is not (S32). | Pushes arrive minutes later; assignment at the provider stays the gate. |
| D8 | No call to Microsoft Graph or to the Okta API. | It would need a directory-read permission and, for a disconnected site, an outside address. |
| D9 | The numbers in S5, S24, S26, S27 and R17 are first choices, not measurements. | They are constants in one place and can change after the tenant tests of §15.3. |

## 11. SCIM 2.0 service on the primary

### 11.1 Address, connection and token

The base address is `https://<primary web origin>/scim/v2`. `ragon web` owns the route and passes each request to the accounts service on loopback, as it does for the enterprise sign-in; it strips every inner header a client sends. **Admin → Accounts → Directory** shows the address to copy, the provider kind (Entra ID, Okta, other), the identifier in use (§11.4), the token's age, the last push and its result, counts of people and groups, and people who need attention. There is one connection, because there is one provider (ruling 2 of §9). It belongs to one issuer and one client ID: changing either ends the connection, and its records are not carried over to the next.

* **S1.** Only the primary MUST serve `/scim/v2`; a secondary, and a primary with accounts off or with no connection, answers 404 before anything else is looked at.
* **S2.** Every request, discovery included, MUST carry the connection's bearer token over HTTPS; anything else gets 401 with `WWW-Authenticate: Bearer` and no other detail. A session, a model key and an Admin key are refused here. The token is checked again when a change is committed, so a revoked one finishes nothing.
* **S3.** Creating, rotating and revoking a token MUST need a live human Admin session and the second step, and is audited. A connection cannot be made while no local administrator exists (R4).
* **S4.** The token MUST be at least 256 random bits, shown once and stored only as a SHA-256 digest.
* **S5.** Rotation MUST keep the old token working for a chosen overlap of 0 to 72 hours (24 by default); revoking ends it at once. A second rotation ends the oldest token, so at most two work.
* **S6.** The token MUST open `/scim/v2` and nothing else: no model, no Admin, no account page.

A token has no automatic end date: an expired one would quietly stop deactivations. Admin SHOULD show an amber line when it is older than 12 months. The web origin has to offer TLS 1.2, the only version Entra ID's guide accepts, next to 1.3 ([Entra SCIM guide](https://learn.microsoft.com/en-us/entra/identity/app-provisioning/use-scim-to-provision-users-and-groups)).

### 11.2 Endpoints

| Path under `/scim/v2` | Methods | Notes |
|---|---|---|
| `/ServiceProviderConfig` | GET | `patch` true; `bulk`, `sort`, `etag` and `changePassword` false; `filter` true, 200 results at most; scheme `oauthbearertoken` |
| `/ResourceTypes`, `/Schemas` (and one by ID) | GET | User and Group; only the attributes of §11.3 |
| `/Users` | GET, POST | list, filter, page; create |
| `/Users/{id}` | GET, PUT, PATCH, DELETE | |
| `/Groups` | GET, POST | as above |
| `/Groups/{id}` | GET, PUT, PATCH, DELETE | |

* **S7.** Answers and errors MUST follow RFC 7644: `application/scim+json`; the list, error and patch envelopes; `scimType` where the RFC names one; the common `id`, `schemas` and `meta` with `resourceType` and `location`; 201 with the full resource and a `Location` header on create; 200 with zero results for no match, also when the value could never be valid (Entra ID's connection test asks for a random one). A PATCH answers 200 with the resource, and 204 for a group unless `attributes` was asked for. `application/json` is accepted in requests; attribute names, schema URNs and operators are read without case. [RFC 7644](https://datatracker.ietf.org/doc/html/rfc7644) · [RFC 7643](https://www.rfc-editor.org/rfc/rfc7643.html)
* **S8.** A request MUST see only what this connection created. Local accounts, service accounts and people who signed in without being provisioned are never listed, counted or named, and a conflict with one of them is not told to the client.
* **S9.** `/Bulk`, `/Me`, `/.search` and an unknown path MUST answer 404 or 501 and change nothing. An unknown query parameter is ignored (Entra ID's `aadOptscim062020` arrives as one).

**A narrower profile than the RFC.** `/Schemas` says what this service really takes. `externalId` is required for a person and fixed once joined (the RFC has it optional and writable); a group's members are people only (the RFC allows groups); `userName` and a group's `displayName` are unique within the connection. The enterprise extension is not advertised: its fields are accepted and dropped. A SCIM client that cannot send a stable `externalId` is not supported.

### 11.3 What the two providers send

Only what these pages document is claimed here; §15.3 checks the rest on real tenants.

| | Entra ID | Okta |
|---|---|---|
| Finds a person | `filter=userName eq "…"` or `externalId eq "…"`; operators `eq` and `and` | `filter=userName eq "…"`; pages with `startIndex` and `count` |
| Changes a person | PATCH; `op` as `Add`, `Replace`, `Remove` | custom app: PUT of the whole person; catalogue app: PATCH for active and inactive, PUT for the rest |
| Switches off | PATCH `active`; without the compatibility flag its value is the text `"False"` | PUT with `active: false`, or PATCH `{"op":"replace","value":{"active":false}}` with no `path` |
| Deletes a person | DELETE after the directory's own hard delete | never; suspending a person in Okta sends nothing either |
| Finds a group | `filter=displayName eq "…"` with `excludedAttributes=members` | `filter=displayName eq "…"` |
| Changes members | PATCH; removal as `path: "members"` with a `value` list, or with the flag as `members[value eq "…"]` | PATCH add, `members[value eq "…"]` removal or full `replace`; PUT with every member |
| Nested groups | not provisioned | — |
| Also | with the flag, a `replace` with no `path` and keys such as `"name.givenName"`; its guide shows 204 for a group PATCH | sends a placeholder `password`; after 429 waits the whole number of seconds in `Retry-After`, and five minutes without a valid one |
| Source | [guide](https://learn.microsoft.com/en-us/entra/identity/app-provisioning/use-scim-to-provision-users-and-groups) · [known differences](https://learn.microsoft.com/en-us/entra/identity/app-provisioning/application-provisioning-config-problem-scim-compatibility) · [how it works](https://learn.microsoft.com/en-us/entra/identity/app-provisioning/how-provisioning-works) | [SCIM 2.0 reference](https://developer.okta.com/docs/api/openapi/okta-scim/guides/scim-20/) · [concepts](https://developer.okta.com/docs/concepts/scim/) |

**Stored for a person:** `id` (made by Ragon), `externalId`, `userName`, `displayName`, `name.givenName`, `name.familyName`, the work mail address, `active`. **For a group:** `id`, `externalId`, `displayName`, `members`. Everything else is accepted and dropped, so the customer SHOULD remove other attribute mappings. Stored apart from `users`: a SCIM `userName` is often a mail address, which a Ragon username cannot be.

* **S10.** Filters MUST support `eq` on `userName`, `externalId`, `id` and `emails[type eq "work"].value` for people, and on `displayName`, `externalId`, `id` and `members.value` (also written `members[value eq "…"]`) for groups, joined by `and`; any other filter gets 400 `invalidFilter`, never an unfiltered list. `userName` and `displayName` compare without case, identifiers exactly.
* **S11.** PATCH MUST accept every form in the table: `op` in any case, a missing `path`, dotted keys, `emails[type eq "work"].value`, the URN paths of the enterprise extension, both member removals, and `active` as a boolean or as the text `"True"` or `"False"` in any case. Another value for `active` is 400 `invalidValue`.
* **S12.** One PATCH MUST apply completely or not at all, with at most 1,000 operations. `remove` without a `path` is 400 `noTarget`; a `path` to `id`, `meta` or `schemas` is 400 `mutability`; an attribute this service does not store is ignored; `remove` of `members` with neither a value nor a filter empties the group.
* **S13.** A PUT that leaves out `externalId`, `active` or `members` MUST keep the stored value: a missing field never switches anybody on or off. An empty `members` list empties the group. An empty or null `userName`, `externalId` or group `displayName` is 400 `invalidValue`. A person created without `active` is active.
* **S14.** `password` MUST be dropped before anything is stored, logged or echoed.
* **S15.** Paging MUST use integers and a stable order, 100 results by default and 200 at most; `startIndex` below 1 counts as 1, `count=0` gives only the total and a negative `count` counts as 0. Inactive people are listed; deleted ones are not. `attributes` and `excludedAttributes` are honoured.
* **S16.** Repeating a request MUST give the same state: a second deactivation or member removal succeeds and does nothing. A create or a rename that would give two live records the same `externalId`, `userName` or group `displayName` is 409 `uniqueness`. Two simultaneous POSTs make one record, by a constraint in the database.
* **S17.** A member **added** by any request that is not a live person of this connection, a group included, MUST be refused with 400 `invalidValue`, and the member list stays as it was. Removing a member who is already gone succeeds.

### 11.4 Joining a provisioned person to a sign-in

A link stays keyed by `(iss, sub)` (§4.1). The connection adds one claim name, the **identifier claim**, whose value must equal the pushed `externalId`.

| Provider | Identifier claim | `externalId` has to be | What the admin sets |
|---|---|---|---|
| Entra ID | `oid`. It is the same for every application, while `sub` differs per application. `oid` needs the `profile` scope, which Ragon already asks for | the object ID | In the user mapping, map `objectId` to `externalId` and make it the matching attribute. The guide's example maps `mailNickname`, which does not work here. In the group mapping, check that `objectId` goes to `externalId` |
| Okta | `sub` | the same value. Okta's examples show its user ID in both places, but no page promises it for every issuer and app, so the test below decides | SCIM needs an app that offers it: an OIDC app made in the new integration wizard, or a second app with a bearer token beside the OIDC app, assigned to the same people ([wizard](https://help.okta.com/en-us/content/topics/apps/apps_app_integration_wizard_scim.htm)) |
| Other | `sub`, or another claim the admin names | the same value | Checked by the test below |

* **S18.** The join MUST be an exact comparison of that claim with `externalId`, under the configured issuer and client. The same mail address or name with another identifier joins nothing and shows an amber line with both records.
* **S31.** Until *Test the directory* (below) has matched one real sign-in with one pushed person, pushes MUST only store records: no account is made. After the match Admin lists the accounts that would be made and an admin starts it. Changing the identifier claim needs a new test.
* **S32.** At a first sign-in the identifier MUST be looked up in the same transaction that makes or joins the account: a live record joins its account, or gets one now if it has none yet; a switched-off, deleted or denied one refuses the sign-in; no record means the ordinary first sign-in (D7). If the token lacks the claim, a first sign-in is refused with a setup error, because a second account could not be ruled out; people already linked go on. The same holds for browser, device and Forge sign-in.
* **S19.** A person created without `externalId`, or for Entra ID with one that is not a GUID, MUST be refused with 400 `invalidValue` and a sentence naming the mapping to correct. Otherwise every person would arrive and nobody would match.
* **S20.** Once a sign-in has joined a record, its `externalId` MUST NOT change (400 `mutability`); before that a correction is accepted.
* **S21.** A push MUST NOT attach to an existing account by name or mail. It attaches by itself only when an existing link already carries the same identifier. Links from 0.9.11 have none stored: the next sign-in or re-check adds it. As long as one link has none, a push for a person nobody matches stores the record and **leaves the account to the first sign-in**, so that no second account appears; Admin names those links.

**Creating the account.** The POST stores the directory record and, in the same transaction, reserves a user for it, with no local password. The reserved account belongs to the identifier: the person who signs in with it takes it over without a second proof, because nobody has used it before. The local username is derived from the part of `userName` before `@` under today's rules (32 characters, letters, digits, `.`, `_`, `-`). If the name is taken or nothing usable is left, the record waits as **needs a name** and the POST still succeeds; at first sign-in the person chooses a name or links the existing account with proof on both sides (§4.1). Later changes of name or mail change labels only, never the Ragon username, which homes and history use.

* **S22.** A push MUST NOT create an admin, a second account for a joined identifier, or an account for an identity that was removed or denied in Ragon (§4.1); the record is stored and Admin shows it. A deny record keeps a digest of the identifier next to that of `(iss, sub)`. An older one has only `(iss, sub)`, which the first sign-in checks as today.

**Test in Admin.** *Test the directory* pairs one real sign-in with one pushed person and says "match", or shows both identifiers and the setting to correct. It turns green only after a match. The guide says to do this before provisioning is started for everyone.

### 11.5 Switching off, switching on, deleting

* **S23.** `active: false` and DELETE MUST be in force before the 2xx is sent. One transaction sets the mark **switched off by the directory** and applies the endings of a refused re-check (§4.2: sessions, refresh tokens and pending approvals end; keys and bindings are suspended). It also works for a person who has never signed in and so has no link. A sign-in, a refresh, a key or a pairing under way at that moment looks at the mark again before it is completed. Gate caches age out within 60 seconds; an answer already being written may finish, the next request is refused.
* **S24.** The primary MUST then re-check that person at once, and again after 15 minutes when the first answer was *Yes* or *Unknown*. The same happens when a push removes a person from a mapped group, replaces the member list without them, or deletes the group. When one push concerns three people or more, the checks run as a round, under that round's guard (§4.2). A *Yes* never lifts the directory's mark.
* **S25.** Only `active: true` from the directory, or an admin with the second step, MUST lift that mark. A company sign-in does not, unlike the provider's own suspension (§4.2). The two marks are stored apart, either one refuses everything (§12.2 has the one exception, local administrators), and a person needs both gone and a new sign-in. After 30 days suspended keys and bindings are revoked for good, as in §4.2; switching on later gives the account back, not the keys.

**Password sign-in.** A person suspended by either mark must also be refused with a local password, unless they are a local administrator (R3). On the 0.9.12 code this is not so; [#2236](https://github.com/dreamference/ragon-tracker/issues/2236) comes first in §16.

**DELETE** is a deactivation that also hides the record: later requests for that ID get 404 and its `userName` is free again. The account, chats, usage and history stay until an admin removes the account (§4.3). A POST with the same `externalId` makes a new record with a new ID for the same account and switches it on. An account removed in Ragon stays removed (S22).

**Mass switch-off.** One wrong assignment rule can switch off a whole company. Ruling 1 says at once, so access stops at once here too. What waits is everything that cannot be taken back.

* **S26.** When pushes within 60 minutes switch off more than 20 % of the people who were active at the start of that hour and at least three, that push and later ones MUST refuse access at once like any other, but only by the mark: sessions are refused rather than revoked, approvals wait, and the 30 days do not start. Admin and node health show a red line. An admin with the second step confirms (the endings are applied) or releases (the mark goes, and sessions and keys work as before), for all or for one person. While such an hour or hold is open, a *No* from a re-check that a push caused (S24) for a person the directory switched off waits with it, so that a release is complete; for anybody else a *No* follows §4.2. The SCIM answers show what the directory sent. The hold survives a restart and a change of mode, and an `active: true` takes that person out of it.

### 11.6 Limits, audit and modes

* **S27.** Limits MUST be enforced as follows: 20 requests a second with a burst of 100 per connection, then 429 with a whole number of seconds in `Retry-After`; ten wrong tokens in ten minutes block that source for 15 minutes (429); 4 MiB per body, for this path only (the accounts service's limit of 64 KiB stays elsewhere); 10,000 members in a group, 20,000 people and 2,000 groups in a connection. Over a size limit: 413, nothing stored.

The connection's burst is not touched by wrong tokens. The source is the client address of §6.1. `ragon web` reads the body up to the limit and passes it on with its length; a compressed body gets 415. A limit on the number of records never refuses a change to a record that exists.

* **S28.** Every change MUST write one journal line with the connection, the operation, the record ID, the local username if there is one and the result. Refused tokens, limits, holds, conflicts and token changes are recorded too. Never a token, a mail address, an attribute value, a body or a member list. Reads are counted, not listed, and query strings stay out of every log, because a filter holds a name.

| Mode (§5) | A push creates | A push switches off or deletes | Roles (§12) |
|---|---|---|---|
| Off | Records only. Accounts are made for them when the mode changes, after a preview | In full, at once | Nobody's role changes |
| Optional | Accounts | In full, at once | Followed |
| Required | Accounts | In full, at once | Followed |

* **S29.** The mode MUST have exactly the effects of this table; changing the mode never switches a person on. A primary whose federation has failed (§4.1) still accepts deactivations.
* **S30.** After a restore from backup the connection MUST be marked **resync needed**: the restored token is refused, everyone is re-checked at once, and a person with a directory record is refused until a re-check says *Yes* or an admin lets them in with the second step. The admin makes a new token, restarts provisioning at the provider, and ends the state with the second step.

One case remains after a restore: a person switched off only over SCIM after the backup was made, whom the provider still lets sign in. The guide therefore tells the admin to compare the list of active people with the directory before ending the state, and to restrict the application to assigned people (§2).

### 11.7 When nothing is pushed

Entra ID runs about every 40 minutes ([guide](https://learn.microsoft.com/en-us/entra/identity/app-provisioning/use-scim-to-provision-users-and-groups)). A job that keeps failing is quarantined, slowed down to once a day and stopped after about four weeks ([how it works](https://learn.microsoft.com/en-us/entra/identity/app-provisioning/how-provisioning-works)); "at once" starts when the push arrives. Admin therefore shows the time of the last push, and the operator guide says that disabling the person at the provider remains the way to offboard (§4.2).

A site with no way in from the internet has two choices. An agent inside the network, [Entra's](https://learn.microsoft.com/en-us/entra/identity/app-provisioning/on-premises-scim-provisioning) or [Okta's](https://help.okta.com/en-us/content/topics/provisioning/opp/opp-main.htm), carries the pushes: it calls out to the provider and reaches the primary locally, and must trust the primary's CA. Neither has been tried with a private CA and a bearer token; until §15.3 has, the guide says so. A site with no internet at all needs a directory product inside that pushes SCIM; without one there is no provisioning, and first sign-in, the re-check and §12 work as they do with it. Keycloak does not push as shipped: the SCIM API it documents receives ([Keycloak release notes](https://www.keycloak.org/docs/latest/release_notes/index.html)). Ragon opens no connection of its own for SCIM.

## 12. Roles from directory groups

### 12.1 Three roles

The roles are `admin`, `user` and `viewer`. They can also be given by hand, with enterprise sign-in Off too.

| May | admin | user | viewer | Checked today at |
|---|---|---|---|---|
| Sign in to the web page; see and sign out own sessions; export or delete own account (not the last local administrator, R4) | yes | yes | yes | accounts service |
| Use a model: `/v1/*`, chat, terminal, desktop, jobs, remote control | yes | yes | **no** | model gate, `ragon web` |
| Make a model key; pair a phone, bridge or device | yes | yes | **no** | accounts service |
| Use the Forge | yes | yes | **no** | Forgejo sign-in |
| See own usage | yes | yes | yes | accounts service |
| See everyone's usage (counts), the overview and its history | yes | no | **yes** | Admin admission |
| See the list of people, their role and their sign-in sessions (kind of client, time) | yes | no | **yes** | Admin admission |
| See the sign-in journal and the Admin audit | yes | no | **yes** | Admin admission |
| Export the audit; read node logs, settings, traces, mail or diagnostics | yes | no | **no** | Admin admission |
| Change anything in Admin; make a scoped Admin key | yes | no | **no** | Admin admission, second step |
| Read another person's conversation | no | no | **no** | not offered anywhere in Admin: counts only |

The viewer's Admin is a **list of allowed actions**, not "everything marked read": `gmail.read`, `node.logs`, `settings.get` and `diag.bundle` are reads as well. The list is `dashboard.summary`, `metrics.history` (counts and load only, not every kind it knows), `node.user.list` with its `sessions` input, `node.user.usage`, `node.user.log` and `audit.search`. When a list of running model sessions exists it joins with IDs, person, times and counts only.

* **R1.** A viewer MUST be admitted only to those actions, their own account pages and sign-in; any other Admin action answers 403, and a new action is closed to viewers until it is added. Both places that ask for an admin today apply the same list: `ragon web` and the Python Admin backend. Each listed action names the inputs a viewer may use and the fields a viewer gets; phone numbers, channels, key labels, network addresses, audit input texts and links to conversations are not among them.
* **R2.** The primary MUST refuse a viewer's credentials for work, whenever they were issued, and an older member must not let them through. "Work" is model use, making a key, approving a device, pairing, remote control, jobs and a Forge grant.

**How an older member refuses.** Two questions reach the primary today, and every 200 is taken as leave to work, with no role looked at: the primary's own gate asks `/oauth/userinfo`, and a secondary asks `/ragon/v1/users/me` for its gate (`accounts_secondary.py`, `live_check`). From 0.9.13 both take a **mark in the query** that says the asker knows roles. With it the answer holds the role, and a gate then refuses a viewer with 403 `viewer_no_work`. Without it the primary answers 403 for a viewer on both paths, and the gate of an earlier release turns that into a refusal. The mark is never read from a header: an earlier gate and an earlier secondary ask with a fixed path and drop a client's query, so a viewer cannot add it through them, while a header might pass. A secondary of 0.9.13 keeps the role with its cached answer and applies the same rule to its own askers. `ragon web` asks with the mark, so a viewer's own pages work. The 60-second cache stays the bound after a change. Where a node allows work without any credential, no role applies.

When a user becomes a viewer, their terminal and desktop sessions stay but can do no work, waiting approvals are cancelled and Forge grants are revoked. The Forge keeps a login of its own; W4 ends it, or, if that cannot be done, states how long it lasts.

A viewer's existing keys and bindings are suspended, not revoked, and work again when the person becomes a user. Their chats are kept. The role in the access token (`chatgpt_plan_type`) can be an hour old: it is a label and never decides anything. A viewer has no second step and needs none; after 30 idle minutes the viewer pages ask for a new sign-in instead of a password.

### 12.2 Local administrators

* **R3.** Every account MUST record where its role came from, `local` or `directory`. A **local administrator** is an active human admin with a local role and a password that meets §6.3. At the upgrade every role is `local`.
* **R4.** Once a local administrator exists, at least one MUST remain. Removing, demoting, handing to the directory or taking the password of the last one is refused on every path: Admin, command line, own-account deletion, mapping, import. The check and the change are one transaction. An admin made by a group does not count.
* **R5.** A mapping or a push MUST change only roles whose source is `directory`. Activating a mapping hands over every linked user and viewer, as the preview shows; admins stay `local` until another admin chooses *Let the directory decide*, subject to R4. A role set by hand becomes `local` and stays so until the same choice.
* **R6.** A person whose admin role came from a group MUST be refused password sign-in in every mode, also with a password from before. In Required only local administrators and service accounts may use a password.
* **R7.** The password of the last local administrator MUST be changeable only by that person or at the primary's console.

**An upgrade may find no local administrator**, because 0.9.12 allows an admin with an empty or weak password while enterprise sign-in is Off. Nothing is locked then: the old last-admin check goes on, Admin and the console ask for a proper password, and neither a SCIM connection nor a mapping can be activated until one exists (S3, R12). The same is checked after a restore.

A SCIM deactivation is not refused for the last local administrator, but it can never lock Ragon: for a local administrator it ends sessions, keys and bindings, and keeps password sign-in with the red line of §4.2. On a local administrator either mark refuses keys, bindings and the company sign-in, but not the password sign-in and its sessions, so they still count in R4.

**An admin made by a group has no local password**, and the second step is a password (ruling 8 of §9).

* **R8.** Such an admin MUST be limited to reading Admin until they have set a new password that meets §6.3, in the same browser session as a company sign-in with `max_age=0`, whose issuer, subject and `auth_time` are checked as in §4.1 and whose role is still admin when the password is saved. A password from before, or one somebody else set, does not count.

This password serves only the second step (R6). The company sign-in proves who sets it and does not replace the second step, so ruling 8 of §9 stands.

### 12.3 The mapping

**Admin → Accounts → Roles.** One active mapping per primary: `role_mapping(claim, default_role, extra_scope, absent_means_none, revision, state)` and rows `role_mapping_rows(revision, value, label, role)`, state `staged` or `active`. `users` gets `role_source`; `enterprise_role_readings(user_id, revision, matched_values, asked_at, result)` keeps the last reading.

| Provider | Claim | A row's value | Setup | Joined to a pushed group by |
|---|---|---|---|---|
| Entra ID | `groups` | the group's object ID | Choose **Groups assigned to the application** ([group claims](https://learn.microsoft.com/en-us/entra/identity/hybrid/connect/how-to-connect-fed-group-claims)). Nested groups do not count then | `externalId`, when the group mapping sends `objectId` there |
| Entra ID, app roles | `roles` | the role's value | Works without group IDs | not joined: a push causes no re-check |
| Okta | `groups` | the group's name | Add a groups claim whose filter matches only the groups for Ragon; some set-ups need the scope `groups` ([groups claim](https://developer.okta.com/docs/guides/customize-tokens-groups-claim/)) | `displayName` |
| Keycloak | any name | name or full path, as its mapper is set | A [group membership mapper](https://www.keycloak.org/docs-api/latest/javadocs/org/keycloak/protocol/oidc/mappers/GroupMembershipMapper.html) that adds the claim to the ID token | no pushes |

* **R9.** Changing the claim, scope, rows or default role MUST need a live human Admin session and the second step, and is audited with the old and new rows. An Admin key cannot do it.
* **R10.** The highest role among the matching rows MUST win: admin, then user, then viewer. With no match the default role applies: `user`, or `viewer` if chosen, never `admin`. Values compare exactly, case included. No role means "no access"; that is the assignment claim of §4.2.
* **R11.** Of the groups in a **token**, only the mapped values that matched MUST be stored, shown or logged, never the person's other groups. (Groups pushed over SCIM are stored as §11.3 says and shown to admins, not to viewers.)

**Preview.** A mapping starts staged. *Preview* re-checks everyone against it and lists who would become admin, user or viewer, who stays, who could not be read and who is local.

* **R12.** Activation MUST be refused unless the preview belongs to the same mapping and provider revision and is under an hour old, the claim was read for at least one person, and a local administrator exists. It applies exactly the shown changes, which count as confirmed for R17; a person whose reading, role or suspension has changed since is left for the next re-check. A preview changes no role, but keeps every new refresh token it receives and handles a refusal as an ordinary round does.

### 12.4 Reading the claim

The claim is read from the validated ID token, and from the userinfo answer when the ID token lacks it. Both must name the same subject (§3). Today the userinfo answer is asked only when there is no ID token or for the assignment claim; that changes. The assignment claim of §4.2 is judged first: a *No* there ends access and no role is read.

| The answer has | Read as | Effect |
|---|---|---|
| the claim, a list or one text, also empty | known | the mapping applies |
| no claim, and the overage mark (`_claim_names` with `groups`, or `hasgroups`) in the ID token | not readable, whatever userinfo says | nothing changes; amber line on the person |
| no claim, no mark | not readable until R14 decides | |
| any other type | not readable | nothing changes; amber line |
| *Unknown* in the sense of §4.2 | not readable | nothing changes; red line as today |

* **R13.** A claim that is not readable MUST change no role. A person who signs in for the first time with one gets the default role.
* **R14.** A missing claim with no mark MUST count as "no groups" only when the mapping says that this provider leaves the claim out for such a person, **and** the claim has since been delivered for somebody else under the same revision. The first is off by default; Admin offers it after a test sign-in of a person without a group has shown it. Until the second is true the decision waits. If nobody gets the claim any more, the provider has stopped sending it: nothing changes and a red line says so. An admin can confirm with the second step that a named person really has no group.
* **R15.** Readings MUST be ordered by the moment Ragon began the request: one begun earlier never replaces one begun later, and one made for an older mapping or provider revision is dropped. This needs no time from the token, which a userinfo answer does not have. The checks of §3 on the ID token stay, 60 seconds of skew included.

**Entra ID above 200 groups.** The token then has no group list, only a pointer to Microsoft Graph ([token claims](https://learn.microsoft.com/en-us/entra/identity-platform/access-token-claims-reference)). Ragon does not follow it (D8). *Groups assigned to the application* makes it unlikely; the limit still applies. **Okta above 100 matching groups** fails the whole request ([OAuth overview](https://developer.okta.com/docs/api/openapi/okta-oauth/guides/overview/)). Which error arrives at a refresh is not documented. If it is `invalid_grant`, Ragon cannot tell it from a refused person and §4.2 ends their access; hence the narrow filter, and a line in §15.3 to record the real error.

### 12.5 When a role changes

* **R16.** For every account whose role the directory decides, the role MUST be decided at each company sign-in, before the session is issued, and at each re-check. In a round, changes are applied when the round closes, together with its endings; checks outside a round apply theirs at once. A password sign-in reads no claim and changes no role.
* **R17.** When the role changes of one re-check interval, counted as different people over rounds, single checks, pushes and sign-ins together, would pass 20 % of the linked people at its start and at least three, or would demote every admin made by a group when there are two or more, the changes from then on MUST be held, up or down, until an admin confirms or drops them with the second step. A first sign-in that would make a new admin counts, and gives the default role while a hold is open. Confirming applies only what the latest reading still says.
* **R22.** An admin whose demotion is held MUST only read Admin, and their Admin keys are refused without being revoked, until the hold is decided. A hold protects against a wrong mapping; it does not leave power with somebody whose token no longer gives it.
* **R18.** A new role MUST take effect on live sessions: in Admin at the next request, at every gate within 60 seconds. Nobody is signed out for it.
* **R19.** Demotion from admin MUST revoke that person's scoped Admin keys for good, as today, and cancel every second step already passed and every change prepared or queued but not begun. Model keys stay for a user and are suspended for a viewer. Promotion brings back suspended model keys, never Admin keys.
* **R20.** Every role change MUST be audited with the old and new role, the deciding row's label, the mapping revision and the cause (sign-in, round, push, admin), and shown to admins on the person's page.

**Mode and removal.** In Off no claim is read and roles stand; admins made by a group cannot sign in then (R6), so the local administrator is the way in. Turning the mapping off, or removing the provider, lists the people whose role came from it.

* **R21.** Turning the mapping off or removing the provider MUST make each listed admin a user, unless the acting admin keeps that person as a local administrator, which needs a password that meets §6.3. Users and viewers keep their role as a local one.

## 13. What is not in the first version

| Left out | Why |
|---|---|
| Custom roles and single permissions | Three roles answer the request. A permission editor needs its own model, screens and tests for each action. |
| Directory groups to quota groups | Nobody asked; limits stay local (§4.1). The mapping rows leave room for it. |
| SAML | As in §1: a second protocol. A customer's broker can offer OIDC. |
| LDAP and Active Directory bind | As in §1: Ragon would handle directory passwords. A local OIDC provider can front the directory. |
| Several providers or connections | One provider per primary stands. Precedence between two directories is an open problem of its own. |
| SCIM for devices and service accounts | Nodes and devices pair with their own keys; no provider above pushes them. |
| Nested groups, `/Bulk`, sorting, ETags, password changes, SCIM `roles` | Neither provider needs them here, and a pushed role would break D1. |
| Following Entra's overage pointer | D8. |
| Ragon as a SCIM client | Ragon is not a source of people for other systems. |

## 14. Threats and failure cases

| Case | What happens | Rule |
|---|---|---|
| The SCIM token is stolen | The thief can read the pushed names and mail addresses, switch people off, switch on again those whom only the directory had switched off, and create plain users. A person the provider refuses stays out: the provider's own mark and the sign-in itself do not depend on the token. They cannot raise a role, sign in as anyone, or see local accounts. Mass deactivation stops access, but can be released as it was. Rotate, then restart provisioning. | S2, S6, S8, S22, S26, S28 |
| Token guessing | 256 bits; blocked after ten wrong ones | S4, S27 |
| A small wrong assignment rule removes a group of hundreds | The re-checks run as one guarded round | S24 |
| Someone in the directory changes their mail to a colleague's | Nothing joins by mail or name | S18, S21 |
| A person's name is given to a new employee | New identifier, new account; the old one is untouched | S16, S18, S20 |
| The provider maps the wrong attribute to `externalId` | Refused with the correction named (Entra ID), or found by the test before use | S19 |
| A mapping would demote every admin | Preview shows it, the hold keeps it reversible, the local administrator is not governed by it | R4, R5, R12, R17, R22 |
| A mapping would make everyone an admin | Preview and hold work in both directions; a new admin without a password only reads | R8, R12, R17 |
| Whoever runs the directory puts themselves in the admin group | They become an admin. This is what ruling 3 allows: the mapped group is as powerful as Ragon's admin, and the customer has to guard it so. The change is audited, and the last local administrator stays out of reach. | R4, R7, R20 |
| The provider stops sending the claim, or sends the overage mark | Nothing changes; amber or red line | R13, R14 |
| An Okta group is renamed, or another gets the old name | The row stops matching, or matches the wrong group. Admin shows an amber line when a mapped name disappears from the pushed groups. Give the group a protected name. | R17, R20 |
| The provider cannot be reached | Roles and access stay (§4.2). A deactivation still works, because it is a push. | R13, S23 |
| A push is lost, late or repeated | State is set, not counted; the re-check finds a leaver within its interval | S16, S24 |
| An old token or answer is replayed | Nonce and code rules of §3; a reading begun earlier never wins | R15 |
| The primary's clock is wrong | 60 seconds are tolerated; beyond that sign-in fails and roles stay | R13, R15 |
| A re-check runs before the provider has noticed the change | A second check after 15 minutes, then the normal round | S24 |
| Two admins demote each other at the same moment | One transaction wins; one local administrator remains | R4 |
| A push and the first sign-in of an old linked person cross | The push makes no account while an old link has no identifier; one transaction decides | S16, S21, S32 |
| A colleague resets the password of a new admin from the directory | It does not count as their second step | R8 |
| A leaver keeps an old local password | Refused while suspended | #2236, S25 |
| A backup brings a leaver back | New token, no entry before a *Yes*, restart of provisioning; one case is left to the admin (§11.6) | S30 |
| One member of the fleet is not updated | It refuses viewers | R2 |
| Very large or malformed bodies | Refused at the limit; nothing stored | S12, S27 |

## 15. Tests

### 15.1 One test for each rule

A test covers every sentence of its rule, both sides of each number and, where two requests can cross, both orders. Files: `tests/test_accounts_scim.py` (S), `tests/test_accounts_roles.py` (R), with a controlled clock and a fake provider. R1 also has a Rust test in `ragon-rs/web`, and R2 one in the gate's tests against the gate and the secondary of the previous release, under the same name.

| Rule | Test |
|---|---|
| S1 | `test_only_the_primary_with_a_connection_serves_scim` |
| S2 | `test_every_request_needs_the_connection_token` |
| S3 | `test_token_changes_need_a_human_admin_and_the_second_step` |
| S4 | `test_token_is_shown_once_and_stored_as_a_digest` |
| S5 | `test_rotation_overlap_ends_and_revoke_is_immediate` |
| S6 | `test_scim_token_opens_nothing_else` |
| S7 | `test_answers_follow_the_rfc_envelopes_and_codes` |
| S8 | `test_only_records_of_the_connection_are_visible` |
| S9 | `test_unsupported_paths_change_nothing_and_unknown_parameters_are_ignored` |
| S10 | `test_filters_supported_and_refused` |
| S11 | `test_patch_accepts_every_documented_form` |
| S12 | `test_patch_is_all_or_nothing` |
| S13 | `test_missing_external_id_or_active_keeps_the_stored_value` |
| S14 | `test_password_is_never_stored_logged_or_echoed` |
| S15 | `test_paging_is_stable_and_capped` |
| S16 | `test_repeated_and_simultaneous_requests_give_one_state` |
| S17 | `test_unknown_or_nested_members_are_refused` |
| S18 | `test_join_is_exact_on_the_identifier_claim` |
| S19 | `test_unusable_external_id_is_refused_with_the_correction` |
| S20 | `test_external_id_is_fixed_after_the_join` |
| S21 | `test_push_never_attaches_by_name_or_mail` |
| S22 | `test_push_creates_no_admin_no_double_and_no_denied_account` |
| S23 | `test_deactivate_and_delete_end_access_before_the_answer` |
| S24 | `test_leaving_a_mapped_group_or_deactivation_rechecks_at_once` |
| S25 | `test_company_sign_in_does_not_lift_the_directory_mark` |
| S26 | `test_mass_deactivation_stops_access_and_can_be_released` |
| S27 | `test_scim_limits` |
| S28 | `test_journal_lines_hold_no_personal_values` |
| S29 | `test_each_mode_has_the_effects_of_the_table` |
| S30 | `test_restore_requires_a_new_token_and_a_full_recheck` |
| S31 | `test_no_accounts_before_the_directory_test_has_matched` |
| S32 | `test_first_sign_in_looks_up_the_directory_record` |
| R1 | `test_viewer_sees_only_the_listed_actions` |
| R2 | `test_viewer_is_refused_by_new_and_old_gates` |
| R3 | `test_role_source_and_upgrade` |
| R4 | `test_one_local_administrator_remains_on_every_path` |
| R5 | `test_mapping_and_push_change_only_directory_roles` |
| R6 | `test_directory_admin_never_signs_in_with_a_password` |
| R7 | `test_last_local_administrators_password_is_protected` |
| R8 | `test_directory_admin_reads_only_until_a_password_is_set` |
| R9 | `test_mapping_changes_need_a_human_admin_and_the_second_step` |
| R10 | `test_highest_role_wins_and_the_default_is_never_admin` |
| R11 | `test_unmapped_groups_are_not_stored_or_logged` |
| R12 | `test_activation_needs_a_fresh_preview` |
| R13 | `test_unreadable_claim_changes_no_role` |
| R14 | `test_missing_claim_counts_only_when_others_have_it` |
| R15 | `test_earlier_request_never_replaces_a_later_reading` |
| R16 | `test_role_is_decided_at_sign_in_and_recheck` |
| R17 | `test_mass_role_change_is_held_both_ways` |
| R18 | `test_role_change_reaches_admin_and_gates_in_time` |
| R19 | `test_demotion_revokes_admin_keys_and_promotion_does_not_restore_them` |
| R20 | `test_role_changes_are_audited_with_their_cause` |
| R21 | `test_turning_the_mapping_off_leaves_no_directory_admin` |
| R22 | `test_admin_with_a_held_demotion_only_reads` |

### 15.2 In CI

The release run already starts Keycloak for company sign-in (`scripts/release_check_suites.py --only keycloak`). The suite list there names only today's file, so the new one is added to it. It gets two more cases, with no vendor login and no outside address.

1. **Roles against real Keycloak**, `tests/test_accounts_enterprise_keycloak.py`: a group membership mapper; sign-in as admin, user and viewer; move a person between groups and re-check; remove the mapper (nothing changes); a refresh answer with and without the claim.
2. **SCIM fed from real Keycloak**, `tests/test_accounts_scim_keycloak.py`: Keycloak does not push, so a small test client reads people and groups from Keycloak's admin interface and pushes them twice, in the forms of Entra ID and of Okta, taken from the documented examples of §11.3. The same people then sign in through Keycloak. Joins, deactivation and the re-check are thus tested with real tokens; the pushes are only as true as the vendors' documents, which is why §15.3 exists.

### 15.3 By hand, on real tenants

**Owner steps:** an Entra ID test tenant whose licence allows group assignment to applications, an Okta test organisation, and an address at which each can reach a test primary, and a Windows Server or other host for the provider's agent. Nobody else can create these. For each provider record the date, the settings, a redacted trace and the result.

| # | Entra ID | Okta |
|---|---|---|
| 1 | *Test connection* passes and the attribute mapping saves, with and without `aadOptscim062020` | The connector test passes, for an app from the new wizard and for a separate SCIM app |
| 2 | Assign, rename, unassign, disable, delete: note each request and the time until Ragon refuses the person | The same; also suspend a person in Okta and note what is sent |
| 3 | `objectId` as `externalId` equals `oid` in the ID token | `externalId` equals `sub` |
| 4 | Groups: create, rename, add, remove, more than 100 members, remove the group | The same with Group Push |
| 5 | The ID token has the group IDs, at sign-in **and in the refresh answer**; what a person with no group gets: an empty claim or none | The same, with and without the scope `groups` |
| 6 | A person above the overage limit: which mark arrives | More than 100 matching groups: which error arrives at sign-in and at refresh |
| 7 | Remove a person from a mapped group: how long until a refresh shows it (S24 assumes 15 minutes) | The same |
| 8 | Return 429 and 500 on purpose; watch the retry and the quarantine | The same |
| 9 | The on-premises agent with a bearer token and a primary whose CA is private | The same |

A documented form that turns out different becomes a fixture of case 2 and a correction in §11.3.

**Ship bar.** All tests of §15.1 and §15.2 pass on the release candidate; an independent security review accepts §11.4, §11.5, R4 and R8. A provider whose column of §15.3 has not been done is named in the release notes as "built to the vendor's documents, not yet tested with a real tenant".

## 16. Work breakdown

In build order. Each row is one issue, three days at most (S: up to one day, M: up to three). The acceptance test of a row is the tests of its rules, plus what is named. Rows W2–W14 go under #2233, W15–W28 under #2232, W29–W31 under both.

| Row | Issue | Size | Needs | Acceptance |
|---|---|---|---|---|
| W1 | A suspended person is refused password sign-in (#2236) | S | — | The failing test on #2236 passes; a local administrator still signs in |
| W2 | Role source, the role `viewer` in the store, the local administrator and its guard, upgrade of a filled database, also one with no local administrator | M | W1 | R3, R4, R6, R7 |
| W3 | The role-aware question between gate and primary; viewers refused model use | M | W2 | R2 for model use; the gate and the secondary of the previous release refuse a viewer, also one who sends the mark |
| W4 | Viewers refused at keys, device approval, pairing, remote control, jobs and the Forge; existing credentials suspended | M | W2 | R2 for the rest, with credentials from before the change |
| W5 | Viewer list with inputs and fields in `ragon web` and the Python Admin backend | M | W2 | R1; every action in `admin_actions.json` tried as a viewer at both |
| W6 | Viewer's Admin pages: no buttons, idle rule | S | W5 | page tests in both themes and all languages |
| W7 | Mapping: storage, actions with the second step, extra scope, who is governed | M | W2 | R5, R9, R10, R11 |
| W8 | Reading the claim: ID token, userinfo, overage, missing, order of readings | M | W7 | R13, R14, R15 |
| W9 | Deciding the role at sign-in, round and single check; audit | M | W8 | R16, R20 |
| W10 | Effects on sessions, keys and open changes; turning the mapping off | M | W3, W4, W9 | R18, R19, R21 |
| W11 | Role hold over all paths | M | W10 | R17, R22 |
| W12 | Second-step password of an admin made by a group | M | W9 | R8 |
| W13 | Admin → Roles: preview, activation, hold, page | M | W6, W11, W12 | R12; page tests |
| W14 | Roles against Keycloak in CI | S | W10 | case 1 of §15.2 |
| W15 | Two separate suspension marks; endings in one transaction, also with no link | M | W1, W2 | S25 |
| W16 | Connection and token: storage, actions, rotation, journal | M | W2 | S3, S4, S5, S6, S28 |
| W17 | `/scim/v2` through `ragon web`: route, discovery, own body limit, rate limits | M | W16 | S1, S2, S7, S9, S27 |
| W18 | Users: storage, create, read, PUT, paging | M | W17 | S8, S13, S14, S15, S16 |
| W19 | Filters and PATCH in both forms | M | W18 | S10, S11, S12 |
| W20 | Groups and members | M | W19 | S17; 10,000 members replaced in one request |
| W21 | Identifier claim: test, join, backfill of 0.9.11 links | M | W15, W19 | S18, S19, S20, S31 |
| W22 | Accounts from pushes, names, first sign-in on every client, deny list | M | W21 | S21, S22, S32; pushes and sign-ins crossing in both orders |
| W23 | Switch off and delete; the immediate re-check | M | W9, W20, W22 | S23, S24 |
| W24 | Mass switch-off: confirm and release | M | W23 | S26 |
| W25 | The three modes | S | W23 | S29 |
| W26 | Restore and resync | M | W24, W25 | S30 |
| W27 | Admin → Directory: page, attention list, last push | M | W24 | page tests; the test finds a wrong mapping |
| W28 | SCIM fed from Keycloak in CI; the suite added to the release run | M | W24 | case 2 of §15.2 |
| W29 | Operator guide (`docs/nodes/enterprise-sign-in.md`): set-up for Entra ID and Okta, what offboards, disconnected sites | S | W13, W27 | links test; a second person follows it |
| W30 | Independent security review and its corrections | M | W14, W26, W28 | the ship bar of §15 |
| W31a | Real tenants: set-up and guided runs | M | W28, W29, owner steps | rows 1–6, 8 and 9 of §15.3 |
| W31b | Real tenants: timed observations (quarantine, hard delete, token lag); the work is short, the waiting is weeks | S | W31a | row 7 and the late requests of row 2 |

W1 comes first; after W2 the roles (W3–W14) and SCIM (W15–W22) can go in parallel. The roles are usable without SCIM after W14.

## 17. Open questions for the owner

The text is written to the default. Changing one changes the named rules only.

| # | Question | Default | Rules |
|---|---|---|---|
| 1 | Pushed groups give no role by themselves: they are shown, and leaving a mapped group causes a re-check at once. Is that the intended reading of rulings 1 and 2? | Yes | D1, S24 |
| 2 | "At once" against a mistake that switches off a whole company. Access always stops at once; above 20 % and at least three people in an hour, sessions and keys are only blocked until an admin confirms, so a mistake can be released as if nothing had happened. The other way: a mass change waits for an admin before anybody loses access. | Stop at once, keep it reversible | S26 |
| 3 | An admin made by a group has no password, and the second step is one. Set a password after a fresh company sign-in, or accept a fresh company sign-in as the second step? The latter changes ruling 8 of §9. | Set a password; read-only until then | R8 |
| 4 | While a person's groups cannot be read (overage, provider down), do they keep the role without a time limit? A time limit would demote such admins, and revoke their Admin keys, after a long outage. | Keep, with a red or amber line | R13 |
| 5 | Is a person with no mapped group a user or a viewer? | User, as today; the admin can choose viewer | R10 |
| 6 | May a person who has not been provisioned yet still sign in, if the provider lets them? | Yes | D7 |
| 7 | Keycloak cannot push SCIM. Is a test client that reads Keycloak and pushes in the two vendors' documented forms enough for CI, with real tenants by hand? | Yes | §15.2, §15.3 |
| 8 | May a viewer export the audit, or only read it? An export is a file of personal data that leaves Ragon. | Only read | R1 |

## 18. Owner rulings of 24 December 2026

| # | Ruling | Consequence for a buyer's security team |
|---|---|---|
| 1 | SCIM's first version covers users (create, update, deactivate at once) and groups (the directory pushes groups and members). | A leaver loses access when the push arrives, not at the next re-check. How soon the provider pushes is outside Ragon. |
| 2 | The groups that decide a role are read from the sign-in token and read again at each re-check. | A changed group takes effect at the next sign-in or re-check, or at once when a push reports the removal. |
| 3 | A directory group may make someone an administrator, by a mapping an admin sets with the second step and that is audited; at least one local administrator with a password always remains. Replaces "the admin role stays a local decision". | Whoever controls the mapped group controls who is an admin in Ragon. |
| 4 | Three roles: admin, user, and a read-only viewer who sees sessions, usage and audit and can neither run work nor change settings. | An auditor needs no admin account. A viewer sees names, sign-in times and counts of everyone, never conversations. |
