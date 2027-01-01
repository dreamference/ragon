# The public door: the page and the API at your domain name

*Proposed 2027-01-01 for 0.9.13, where it is a gate of the release (tracker #7182); the API: nothing built; the page: built, being finished.* A browser at `https://node.example` gets the Ragon page. A terminal, an app, an editor or the vendor's own unmodified Codex, anywhere on the internet, works with your primary when you give it the same name. It signs in and asks the model over port 443, as Codex does with its vendor. Your relay box passes the encrypted traffic on and cannot read it. The page and the API have a switch each. Both are off until an admin turns them on, and the air gap closes both.

The page is specified in [RAGON_PUBLIC_WEB](./DREAMFERENCE_RAGON_PUBLIC_WEB.md) and is not designed a second time here. This text says what the two share and what changes for the page (§8.1), and specifies the API.

**Builds on:** [RAGON_PUBLIC_WEB](./DREAMFERENCE_RAGON_PUBLIC_WEB.md) (the same box, name, listener and limits), [RAGON_REMOTE_ACCESS](./DREAMFERENCE_RAGON_REMOTE_ACCESS.md) (the box is untrusted), [FRONTDOOR](./DREAMFERENCE_FRONTDOOR.md) (the door on the home network), [AUTH](./DREAMFERENCE_AUTH.md) (accounts, keys, device code), [RAGON_AIRGAPPED](./DREAMFERENCE_RAGON_AIRGAPPED.md).

**How to read this.** `PD-n` is a requirement, `T-n` a test (§12), `S-n` a build step (§13), `O-n` a point for the owner (§15). A requirement marked `[O-n]` is written as proposed and waits for that answer; the step that builds it says what changes with the other answer. File and line numbers are those of `next/0.9.13` at `70dcf3da63`; paths starting `codex-rs/` are the vendor's source at the pin `064c6b8c73`. "The public name" is your domain, written `node.example` here. "The page" is the web page of PUBLIC_WEB; "the door" is the API at the same name, which Admin calls "API on the internet".

---

## 0. Owner decisions

All are rulings of 2027-01-01 (tracker #7182) and are not open.

| # | Decision | Requirements | Tests |
|---|---|---|---|
| D1 | **Sealed.** The rented box passes encrypted traffic on. Only the primary holds the certificate and opens the traffic. "The rented box reads nothing" stays. | PD-1, PD-2, PD-8 to PD-12 | T-1, T-2, T-3, T-4 |
| D2 | **Sign-in works all three ways Codex offers:** browser, device code, API key. Our accounts take the place of the vendor's. No program sends a bare password. | PD-20 to PD-31 | T-10 to T-16 |
| D3 | **Clients:** Ragon's own (terminal, desktop app, IDE extension), and an unmodified stock Codex given the domain and an API key in its settings. A test runs the real stock Codex against the public name. | PD-32 to PD-40 | T-5, T-6, T-17, T-18, T-19 |
| D4 | **The user's own box and own domain in the first release.** A relay run by Dreamference is a second stage, which the owner decides when its cost is known. | PD-3, §14 | T-7 |
| D5 | **Release 0.9.13, as a gate.** | PD-60 | T-40 |
| D6 | **Everything is open, as on the public page.** A signed-in client or key does from the internet what the same account does at home: model requests, Work with its sandbox and approvals, Admin. The documentation carries the risk sentence. | PD-13, PD-14, PD-56 | T-20, T-29, T-33 |
| D7 | **Keys can be limited.** A key can be made "model requests only", can carry an end date, and can be ended in Admin at any time. A full key stays possible. This adds to R15 and does not replace it. | PD-41, PD-42 | T-23, T-24 |
| D8 | **The relay run by Dreamference is priced first** and planned as free for users. The owner decides from that table. Nothing is bought now, and nothing of it is in 0.9.13. | PD-3, §14 | T-7 |
| D9 | **Test machines** are on an always-free cloud account that the owner opens: a test relay, an outside test point, and a network that lets out port 443 only. No sign-in, token or key of ours is on it, and the real relay box is not touched. | PD-61 | T-41 |
| D10 | **The existing public page is finished and is one gate with the API in 0.9.13.** Its open faults are fixed, and a test signs in and works through the public name from a network that lets out port 443 only. No second design. | PD-62 to PD-66 | T-34, T-36, T-37, T-38 |
| D11 | **One name for both.** `https://NAME` serves the page to a browser and the API to programs, on port 443, with one certificate. | PD-4, PD-8 | T-3, T-5, T-22, T-34 |
| D12 | **Two switches,** "page on the internet" and "API on the internet", both off by default, each with its own risk sentence. | PD-17, PD-49, PD-50, PD-56 | T-22, T-30, T-33 |
| D13 | **The page's sign-in stays the password alone in 0.9.13.** A second factor is its own feature in 0.9.14 (tracker #7189) and not part of this gate. | PD-67 | T-34, T-35 |

Fixed by the issue itself: off by default (PD-50, T-30) and closed while the air gap is on (PD-53, T-31).

---

## 1. What people see and type

### 1.1 On the primary, once

Before this: a relay box (`ragon-admin remote setup`), and a domain name whose DNS points at the box.

```
$ ragon-admin node door public enable --domain node.example
Checking node.example ... it points at your relay box.
Add these two records where you manage the domain's DNS, then run this command again:

  node.example.  CAA  0 issue "letsencrypt.org; validationmethods=http-01; accounturi=https://…/acct/…"
  node.example.  CAA  0 issuewild ";"

They allow only this node to get a certificate for the name.
```

The second run checks the records, gets the certificate, prints the risk text (§10) and asks the admin to type the name:

```
API on the internet: this opens node.example to programs anywhere on the internet.
…the text of §10…
3 API keys can do everything their user can do and have no end date. They will work from the
internet. Review them first in Admin, API keys.
Type node.example to open it: node.example
The API is on the internet.
  Ragon:        ragon login --primary https://node.example
  Other tools:  https://node.example/v1, with an API key made in Admin
```

- `ragon-admin node door public status` shows: open or closed and why; the name; the certificate's expiry; whether the DNS records are right; sign-ins, keys used, refusals and locked accounts of the last 24 hours.
- `ragon-admin node door public disable` closes it and says how many connections and sessions ended.
- Admin, Network has the same switch, status and risk text.

### 1.2 On a Ragon client

```
$ ragon login --primary https://node.example
node.example  ·  cluster BA78-16BF-8F01-CFEA-4141
Is this your cluster? Compare with Admin, Network on the primary. [y/N] y
Sign in:
  1. In the browser
  2. With a code on another device
  3. With an API key
```

- Choice 1 opens `https://node.example/oauth/authorize…`. The person signs in on that page and returns to the terminal signed in.
- Choice 2 prints `https://node.example/codex/device` and a code.
- Choice 3 reads the key without showing it.
- The desktop app and the IDE extension have one field, "Primary", which takes the same address, and the same three choices. None of them shows a username and password field for a public name.
- Afterwards `ragon` is used as at home. A client that signed in at home and then travels needs no new sign-in (PD-36).

### 1.3 In stock Codex

In `~/.codex/config.toml`:

```toml
model = "<the model's id, from Admin>"
model_provider = "node"

[model_providers.node]
name = "My node"
base_url = "https://node.example/v1"
env_key = "RAGON_API_KEY"
```

Then `RAGON_API_KEY=sk-ragon-… codex`. Nothing else: no certificate file and no patched program. Admin shows this text with the real name and model id filled in when it makes a key.

The form is what the pinned source reads: `base_url` and `env_key` (`codex-rs/model-provider-info/src/lib.rs:135-195`), `responses` as the only and default protocol (`:96-127`), and no vendor sign-in because `requires_openai_auth` is false by default (`:183-188`).

---

## 2. The path of a request

```
client ──TLS──▶ box :443 ──(same TLS bytes)──▶ reverse SSH tunnel ──▶ primary 127.0.0.1:3443
                                                                       │ TLS opens here
                                                                       ▼
                                                          the public listener (ragon web)
                                                            │ page paths     │ program paths
                                                            ▼                ▼
                                                          the page       the gate's door socket
```

What exists today and is reused:

| Part | Where | State |
|---|---|---|
| haproxy on the box in TCP mode, routed by server name, unknown names refused | `dreamference/remote/remote_public_route.py:263` | reuse unchanged |
| The reverse tunnel and its ports | `remote_public_route.py:62-71`, key line `:358` | reuse unchanged |
| The client's real address by PROXY v2 with a route secret | `ragon-rs/web/src/public.rs:183` | reuse unchanged |
| The TLS listener on the primary, HTTP/1.1 | `ragon-rs/web/src/public_serve.rs:283` | reuse; HTTP/1.1 is enough for Codex |
| Host and Origin checks, cookie sign-in | `ragon-rs/web/src/public.rs:669`, `:531` | page only; `:531` drops `Authorization`, so program paths must branch off before it |
| Which paths are the gate's | `dreamference/node/cluster_door.py:59`, `:118` | reuse the idea; the public list is shorter (§3) |
| The gate's door socket, which takes a greeting with the client's address | `dreamference/vllm_server/model_gate_door.py:37`, `:83` | extend (PD-5) |
| Limits and counters | `ragon-rs/web/src/public_limits.rs:538` | extend (§7) |
| The air-gap check of the listener, every 5 seconds | `ragon-rs/web/src/public_wiring.rs:92` | extend (PD-53) |

- **PD-1. The box only forwards.** The public door uses the box's existing route for the public name. Nothing is installed on the box for it, and no key, certificate, account or password is written there. *Proof: T-1, T-3.*
- **PD-2. TLS opens on the primary only,** in the public listener, with the public name's certificate. *Proof: T-1, T-2.*
- **PD-3. The user's box and the user's domain.** `enable` takes a domain the user owns. It refuses without a relay box set up by `ragon-admin remote setup`. The user's own relay box is the only way in this release. [O-14] *Proof: T-7.*
- **PD-4. One name, one port.** The page and the public door share the public name and port 443. The client needs no other port, and no VPN. A path decides which of the two answers. *Proof: T-5, T-22, T-34.*
- **PD-5. The gate knows that a request came from the internet.** The listener hands the gate the client's real address, the public name and a "public" mark in the greeting of the door socket, never in a request header. The gate drops every `X-Ragon-*` mark that a client sends, as it does today (`dreamference/vllm_server/model_gate_service.py:254-263`). It never treats such a request as coming from this machine, although the socket is local (`on_this_machine`, `:4098`). *Proof: T-8.*
- **PD-6. Answers stream.** The listener passes each piece of an answer on at once and does not collect it. An answer may be silent for 5 minutes without being cut, which is how long stock Codex waits (`codex-rs/model-provider-info/src/lib.rs:63-72`). When the client goes away, the turn stops on the node as it does at home. *Proof: T-9.*
- **PD-7. Only the primary.** The public door opens on a primary only. A node that follows another primary refuses `enable`. In the first release the primary must run Linux. [O-12] *Proof: T-7.*

---

## 3. What is reachable from the internet

- **PD-13. What an account can do at home, it can do here** (D6). That holds for a signed-in client and for a full key: the model, Work on the node with its sandbox and approvals, and Admin. Admin rights stay with admins: as at home, an ordinary key is refused on the admin routes (`ragon-rs/web/src/admin/mod.rs:1357`) and an admin key or an admin's sign-in is accepted. *Proof: T-20, T-29.*

| Path | Who | Used for |
|---|---|---|
| `METERED_PATHS` (`model_gate_service.py:304`: `/v1/responses` and the other model calls), `/v1/models`, `/v1/embeddings`, `/v1/audio/*` | any key, or a session | the model |
| `/backend-api/*`, `/cloud/*`, the session WebSocket, and the read-only paths such as `/health` and `/metrics` | full key or session, as at home | Ragon's clients, Work |
| `/ragon/v1/*`: the user's own account and keys, usage, bindings, plugins, info, version, installers and app downloads | full key or session, as at home | Ragon's clients |
| The [Admin API](./DREAMFERENCE_RAGON_ADMIN_REST_API.md) and the admin forms of `/ragon/v1/users` | an admin's session or an admin key, as at home | Admin in the apps and by program |
| `POST /oauth/token`: refresh token, authorization code and device code | the code or token itself | sign-in |
| `POST /oauth/revoke`, `GET /oauth/userinfo` | the token | sign out, who am I |
| `GET /oauth/authorize` with its sign-in and consent pages; `POST /api/accounts/deviceauth/usercode`, `…/token`; `GET /codex/device` | anyone | sign-in |
| `GET /ragon/v1/door-proof` | anyone | PD-12 |

- **PD-14. What stays closed,** with 404. These are things that no signed-in account does; at home they rest on being at home: [O-3]
  - the password grant (D2);
  - making the first account (`/ragon/v1/setup`), and `POST /ragon/v1/users` without an admin's sign-in (PW-2);
  - the requests of other nodes to their primary, pairing included (R16). An admin can still approve a node from outside;
  - engine paths that the home door refuses too, `/ragon/v1/ca.pem` and `/.well-known/*`, which describe the home address.

  Every route of the gate (`cluster_door.py:59`, `model_gate_service.py:233`, `:247`, `:266`) is in one table in the code as *open before sign-in*, *needs a credential* or *closed*. A test fails when a new route is missing from it, and until it is added the route answers 404. *Proof: T-20.*
- **PD-15. Nothing without a credential.** On the public name every path of the table that needs a key or a session answers 401 without one. This holds whatever `auth_enforce` says; at home its default lets a request without a credential through (`dreamference/vllm_server/model_gate_auth.py:132`, `:488`). `/v1/models`, which is open at home (`:62`), needs a credential here too. [O-7] *Proof: T-21.*
- **PD-16. Nothing is told before sign-in.** Answers before sign-in carry no version, node name, model name, account name or count. `door-proof` shows the cluster's authority, which is public by nature. *Proof: T-21.*
- **PD-17. The page keeps its own switch.** With the public door open and the page off, the name serves the sign-in, consent and device pages and no other web page; Admin and Work are then reached by programs, with their own credential. With the page on and the door closed, the program paths answer 404. *Proof: T-22.*

---

## 4. The certificate

- **PD-8. The primary holds it.** Key, certificate and the ACME account stay on the primary, readable by their owner only, as the page's do today (`dreamference/remote/remote_public_acme.py:1-16`, `:331`). The page and the door use the same certificate. *Proof: T-3.*
- **PD-9. How it is issued.** By the HTTP challenge through the box's port 80, which the primary answers itself (`dreamference/remote/remote_public_acme.py:47`, `:228`). The primary needs no DNS password and the user's DNS host does not matter. *Proof: T-4.*
- **PD-10. Only this node may get one.** The domain carries two CAA records: one names the certificate authority, the HTTP challenge and this node's ACME account; the other forbids wildcards. `enable` prints them and does not open the door until every name server of the domain returns exactly these. The control plane already does the same with its own name (`dreamference/remote/remote_public_certificate.py:531-545`); the page's setup has no such step today (`dreamference/remote/remote_public_web_domain.py:124` checks the address only). The check is added for the page too; its absence there is tracker #7188. [O-8] *Proof: T-4.*
- **PD-11. Renewal.** The existing timer runs every 6 hours and renews when a third of the lifetime is left (`dreamference/remote/remote_public_web_timer.py:75`, `dreamference/remote/remote_public_web_rules.py:42`). The running listener takes the new certificate without dropping connections. Each run also checks the CAA records. If they are missing or different, status and the admin notices say so at once; after 72 hours without repair the door closes. From 14 days before expiry the admin is warned. An expired certificate closes the public door, because programs refuse it anyway; the page keeps its own rule (W0.12). [O-9] *Proof: T-4.*
- **PD-12. A Ragon client checks the cluster as well.** `GET /ragon/v1/door-proof?nonce=…` answers with the cluster's certificate chain and a signature, made with the key of the home door's certificate, which the cluster's own authority signs today (`dreamference/node/cluster_authority.py:61`, `dreamference/node/node_certificate.py:365`), over the nonce, the public name and the fingerprint of the public certificate's key. A Ragon client compares the fingerprint with the connection it is on. So a certificate issued to someone else for the name is refused even if a public authority signed it. Stock Codex cannot do this and relies on the public certificate and PD-10. *Proof: T-2.*

---

## 5. What the box sees, and can do

| | |
|---|---|
| **Sees** | each client's address; the public name; when a connection starts and ends; how many bytes go each way and when. From that it can guess that someone is working and roughly how long the answers are |
| **Does not see** | passwords, codes, tokens, keys, account names, paths, prompts, answers, files |
| **Can do** | drop or slow traffic; close the door to the outside by stopping; tell the primary a false client address, because it knows the route secret |
| **Cannot do** | open the traffic, sign in, or obtain a certificate for the name while the CAA records stand |

- **PD-18. Limits do not rest on the box's word alone.** Limits per address depend on the address the box reports. So each account, each key and the whole door have limits of their own (§7). The documentation says this. *Proof: T-25.*
- **PD-19. The documentation carries the table above.** *Proof: T-33.*

---

## 6. Sign-in

### 6.1 Rules for all three ways

- **PD-20. Our accounts.** Every account of the primary that is not barred from the internet and is not a service account can sign in. The page's rule of one served account (`ragon-rs/web/src/public_front.rs:7`, `:155`) does not apply to the door. [O-2] *Proof: T-10.*
- **PD-21. No program sends a bare password.** The password grant answers 400 `unsupported_grant_type` on the public name, and no Ragon program offers username and password fields for a public name. Today the terminal's sign-in screen uses that grant (`ragon-rs/src/auth/screen.rs:205`), and so does the app-server request `account/ragon/signIn` (`ragon-rs/src/auth/signin_rpc.rs:1`), which the IDE extension calls. Both keep it for the home network. A person types the password in one place only: the sign-in page on the public name, in a browser. [O-1] *Proof: T-16.*
- **PD-22. Password rules from the internet.** At least 12 characters, as PW-4 has it; an account with a shorter or empty password gets the same answer as a wrong password. *Proof: T-15.*
- **PD-23. One issuer.** Tokens keep the issuer they have today (`dreamference/accounts/accounts_service.py:68`). The public name is a second address of the same primary, not a second issuer. So a token from home works outside and the other way round. Every link the primary sends to an internet client is built from the public name in the greeting (PD-5), never from the `Host` header. *Proof: T-12, T-19.*
- **PD-24. Sessions.** Tokens from the public name live as at home: an hour for the access token, and a refresh token that lasts until sign-out (AUTH §1). They are listed with "from the internet", the program's name and the last address, and the user or an admin can end each one. A password change, a reset and a bar end them all. [O-6] *Proof: T-14.*

### 6.2 Browser

- **PD-25.** The primary offers Codex's own browser flow: `/oauth/authorize` with an authorization code, PKCE (S256, required) and `state`, then `/oauth/token`. Codex's form is `codex-rs/login/src/server.rs:603`, returning to `http://127.0.0.1:<port>/auth/callback` (`:193`), port 1455 (`:77`). Today `/oauth/authorize` serves the forge's client only (`dreamference/accounts/accounts_oauth.py:932-946`); the code exchange exists (`:806`). [O-10] *Proof: T-10.*
- **PD-26.** Allowed return addresses are exactly `http://127.0.0.1:<any port>/auth/callback` and `http://localhost:<any port>/auth/callback`. A code works once, for 60 seconds, for the client, the return address and the PKCE value it was made for. A second use ends the session that the first made. *Proof: T-11.*
- **PD-27.** After the password the page shows "Ragon on <computer> wants to sign in as <user>", with Allow and Cancel. The browser's sign-in is good for this consent only: it opens neither the page nor another consent. *Proof: T-11.*
- **PD-28.** The client starts the return listener on loopback only. When there is no browser, or the session is over SSH, it offers the device code instead. *Proof: T-10, T-12.*

### 6.3 Device code

- **PD-29.** The flow of AUTH §5.5 works unchanged at the public name, and the page to open is on the public name. Today the primary builds the return address from its home name (`dreamference/accounts/accounts_device.py:273`) and compares it on exchange (`:402`), while the client sends the address it used (`ragon-rs/src/auth/login.rs:396`). So this needs the fix of tracker #6951 first. *Proof: T-12.*
- **PD-30.** The device page needs a sign-in, shows the program's name, the network address it asks from and the time, and warns: "Only continue if you started this yourself." A code lives 15 minutes and works once. *Proof: T-13.*

### 6.4 API key

- **PD-31.** A key in `Authorization: Bearer` or `api-key` works on the paths that §3 gives it. Keys are made in Admin or with `ragon-admin`, shown once and stored as a hash, as today (`dreamference/accounts/accounts_store.py:116-130`, `:1029`, `:1117`). A key in the address is refused and the address is not logged, as today (`dreamference/vllm_server/model_gate_auth.py:195`, `:505`). *Proof: T-6, T-16.*

---

## 7. What a key may do, limits, lockout and logging

- **PD-41. Two kinds of key, and an end date** (D7). When a key is made, the admin chooses *everything its user can do* (R15) or *model requests only*, and may set an end date. A "model requests only" key gets the first row of §3 and nothing else, at home too. A key past its end date is refused like a revoked one. Today a key has neither (`dreamference/accounts/accounts_store.py:116-119`); keys made before the update stay full keys without an end date. Admin lists each key with its kind, end date, last use and last address, and ends it with one click. Admin proposes *model requests only* when it shows the Codex settings of §1.3. *Proof: T-23.*
- **PD-48. Opening the door shows the keys it affects.** Every existing key starts to work from the internet when the door opens, which follows from D6. So `enable` and Admin say how many full keys without an end date there are, before the admin confirms. [O-5] *Proof: T-23.*
- **PD-42. Ending works at once.** On the public name the gate asks the accounts service for every request. It does not use its 60-second memory (`dreamference/vllm_server/model_gate_auth.py:29`, `:434`). A revoked key, an ended session and a barred user are refused on the next request. A running answer is ended within 5 seconds. [O-11] *Proof: T-24.*
- **PD-43. Limits.** Set in `[limits]` of `web-public.toml` beside the page's, and changeable there. Counters are the page's (`public_limits.rs`); an address is one IPv4 address or one IPv6 /64.

| Limit | Default | Effect |
|---|---|---|
| Connections per address, on the box (today: `remote_public_route.py:91-98`) | 50 open, 100 new in 10 s | closed |
| Wrong or unknown keys and tokens per address | 20 in 15 minutes | further failures from it answer 429 without a check in the store; a valid key from that address still works |
| Use of a revoked or expired key | each use | counted for that key and shown in Admin; also counts for the address |
| Failed passwords | the page's table (PUBLIC_WEB §8) | wait, then lockout of the account's internet sign-in |
| Device codes started per address | 10 in 15 minutes | 429 |
| Wrong device codes per account and per address | 10 in 15 minutes | 429 |
| Requests per key or session | 120 a minute | 429 with `Retry-After` |
| Model turns at once per key or session | 4, and never more than the user's own cap at home | 429 |
| Failed checks on the whole door | 600 a minute | further failures answer 429; valid keys still work |
| Body before the credential is checked | 0 bytes read; 16 KB on the sign-in paths | 413 |
| Body of a model request | 64 MiB, the gate's own limit (`model_gate_service.py:341`) | 413 [O-13] |
| Headers, and a pause in a body | 15 s, 60 s | closed |

  *Proof: T-25, T-26.*
- **PD-44. A valid key is checked before an address is refused.** So one misconfigured tool, or a stranger behind the same router, cannot shut out the office. A lockout touches the internet sign-in only, never the home network. *Proof: T-25.*
- **PD-45. Uniform answers.** An unknown, wrong, revoked or expired key gets the same answer, code `invalid_api_key`, in about the same time. The difference is in the log only. A "model requests only" key on another path gets 403 with its own text. *Proof: T-23, T-24.*
- **PD-46. The log.** One line per sign-in, refusal, lockout, revoked-key use and open or close of the door, and one line per model request: time, address, user, key reference, path, status, bytes, duration. Never a key, token, code, password, prompt, answer or query string. Kept where and as long as the page's log (PUBLIC_WEB §9). Admin shows per key: last use, last address, requests, refusals. *Proof: T-27.*
- **PD-47. Restart.** Counters per address are lost when the listener restarts. Lockouts of accounts and counts of revoked keys are kept. *Proof: T-26.*

---

## 8. Clients

- **PD-32. Stock Codex works** with the settings of §1.3: a plain turn, a turn with a tool call, a long session that compacts, and a resumed session. The binary is the vendor's release, unmodified. *Proof: T-6.*
- **PD-33. Ragon's terminal** takes `https://<name>` in `ragon login --primary`, and a bare domain that is not a `.local` name. *Proof: T-5, T-10.*
- **PD-34. The desktop app and the IDE extension** take the same address and offer the same three ways. They use the same code of the launcher, not their own. *Proof: T-17, T-18.*
- **PD-35. Trust.** At a public name the client checks the public certificate against the operating system's authorities, then PD-12. Today it fetches the cluster's authority and trusts only that (`ragon-rs/src/auth/prove.rs:27`), which cannot succeed at a public certificate. A client that already knows the cluster compares and asks nothing. A new client shows the fingerprint and asks once. Without a terminal it needs `--fingerprint`, as at home. The launcher does not point Codex at the cluster's authority for this address. *Proof: T-2, T-19.*
- **PD-36. Home and away.** A signed-in client learns the public name from `/ragon/v1/info` and stores it with the cluster's record. It tries the addresses in this order: one named by the user, the home network, the VPN, the public name. It moves between them without a new sign-in and says once which one it uses. *Proof: T-19.*
- **PD-37. Direct connection.** A system proxy may be used for the public name, since the connection is checked end to end. A proxy that replaces certificates is refused with the text of §11. *Proof: T-2.*
- **PD-38. An air-gapped client does not dial the public name.** With `/airgapped on` the client uses the home network only and says so. *Proof: T-31.*
- **PD-39. No vendor requests from Ragon's clients,** as at home. What stock Codex sends to its vendor is the vendor's program's business. The documentation says so, lists it and gives the vendor's own switches: update check (`check_for_update_on_startup = false`), usage events (`[analytics] enabled = false`), metrics (`[otel] metrics_exporter = "none"`) and plugin lists (`[features] plugins = false`, `remote_plugin = false`, `apps = false`). The pinned source has no single switch for all of them (`codex-rs/core/src/config/mod.rs:4052`, `:4392-4394`, `codex-rs/config/src/types.rs:572-586`, `codex-rs/core-plugins/src/startup_sync.rs:23-30`). *Proof: T-17, T-33.*
- **PD-40. Websites.** A page of another site cannot use the door. As at home, the gate answers a browser's cross-site question only for its own page's addresses and the desktop app (AUTH §10; `dreamference/vllm_server/model_gate_service.py:3667`), here with the public name among them, and never with a wildcard. *Proof: T-21.*

### 8.1 The page: what is finished and what changes

PUBLIC_WEB holds for the page in every point not named here.

- **PD-62. What changes for the page.** The CAA records (PD-10), and that its name also serves the door when that is on (PD-4). Its sign-in, sessions, limits, platforms and the rule for an expired certificate stay. *Proof: T-4, T-22, T-36.*
- **PD-63. Its open faults are fixed before the release:** tracker #7188 (certificate), #5400 and #5380 (access log), #4930, #809, and #5399 and #4795 below. Each has its own failing test on its issue. *Proof: T-38.*
- **PD-64. It works from a network that lets out port 443 only:** sign-in, a question in Ask, a Work task with an approval. *Proof: T-34.*
- **PD-65. Forge on the page** (tracker #5399). Nobody meets a broken Forge. Either it works there, or `/forge/` says that Forge opens on the home network. [O-20] *Proof: T-37.*
- **PD-66. Connecting an App from the page** (tracker #4795). Nobody meets a 404. Either an account connects Gmail, Drive or Calendar there, or the page says to do it at the node. [O-21] *Proof: T-37.*
- **PD-67. Sign-in on the page** is the account's password alone, as W0.5 and PW-28 say. *Proof: T-34, T-35.*

---

## 9. The switches

- **PD-49. Two switches.** "Page on the internet" is `ragon-admin web public`, as today. "API on the internet" is `ragon-admin node door public`. Admin, Network shows both, one below the other. Each can be on without the other, each asks for its own confirmation, and turning one off leaves the other as it is. What follows here is the API's; the page's is PUBLIC_WEB §10. *Proof: T-22, T-30.*
- **PD-50. Off by default.** A new or updated node has both closed. For the door this means: no listener for it, and its paths answer 404 where the page is on. An update never opens either. *Proof: T-30.*
- **PD-51. Opening** needs an admin, at the primary or in Admin; the checks of §1.1; the risk text; and the typed name. The state is one setting, `[features] public_door`, beside `public_web` (`dreamference/node/node_settings.py:536`). *Proof: T-30.*
- **PD-52. Closing.** `disable` takes effect within 5 seconds: no new connection, running ones ended. Sessions made from the internet end unless `--keep-sessions` is given. If the page is off too, the tunnel route and the box's route for the name are removed, as the page's `disable` does (`dreamference/remote/remote_public_web_switch.py:82`). *Proof: T-32.*
- **PD-53. Air gap.** `/airgapped on` closes the door within 5 seconds and ends every connection on it. `enable` refuses while it is on. Turning the air gap off does not reopen the door; an admin does that. Certificate renewal stops too. This is the page's rule PW-55. *Proof: T-31.*
- **PD-54. The egress audit** names the open door as a declared exception, as it does for the page (`dreamference/audit/egress_audit.py:1198`). *Proof: T-31.*
- **PD-55. Removal.** Uninstalling the node closes the door and removes the box's route, the certificate and its account. *Proof: T-32.*

---

## 10. The risk texts

- **PD-56. Each switch has its own.** The page keeps its text of PUBLIC_WEB §7.1 (PW-67, PW-68). The documentation, `enable` and Admin show the following for the API, word for word. *Proof: T-33.*

> With the API on the internet, anyone can try to sign in to your primary from anywhere. Nothing is refused for coming from the internet. Someone who gets a user's password, a signed-in computer or a full API key can do everything that user can do at home: use the model, and have Full Access on the node (arbitrary commands as the node's user, the user's files and connected Apps). With an admin's password or an admin key that includes everything in Admin. A "model requests only" key can use the model and nothing else. There is no second factor. What protects you is long passwords, the limits and lockouts, the log, end dates on keys, and ending keys and sessions you no longer need.
>
> Your relay box cannot read the traffic. It can see who connects, when and how much, and it can stop the traffic.
>
> The CAA records in your domain's DNS keep others from getting a certificate for its name. Anyone who controls your domain's DNS can remove them. Protect that account with a second factor.

---

## 11. Failure texts

- **PD-57.** Each case shows exactly this text. Messages of the door to programs are in the `error.message` of the gate's usual error body, so stock Codex shows them. *Proof: T-28.*

| Case | Where | Text |
|---|---|---|
| No credential | 401, any client | `Sign in, or set an API key.` |
| Wrong, unknown, revoked or expired key | 401, any client | `This API key was not accepted. It may be wrong, ended or past its end date. Ask your admin for a new one.` |
| "Model requests only" key on another path | 403, any client | `This API key is for model requests only.` |
| Session ended | 401, Ragon | `Your sign-in has ended. Run: ragon login --primary https://node.example` |
| Too many failures | 429 | `Too many failed attempts from this network. Try again in 15 minutes.` |
| Too many requests | 429 | `Too many requests with this key. Try again in <n> seconds.` |
| Body too large | 413 | `This request is larger than 64 MiB.` |
| Path not offered | 404 | `Not available from the internet.` |
| Wrong name or password, locked, barred, too short | sign-in page | `That did not work. Check the name and password, or try again later. From the internet a password needs at least 12 characters.` |
| Code expired | client | `The code has expired. Run the sign-in again for a new one.` |
| Browser did not return | client, after 5 minutes | `The browser did not come back. Try again, or sign in with a code.` |
| Name does not resolve | client | `node.example was not found. Check the name and your internet connection.` |
| No answer on 443 | client | `node.example does not answer. The relay box or the primary may be off, or its API is not on the internet.` |
| Certificate not valid for the name, or expired | client | `node.example does not show a valid certificate. Nothing was sent. Ask your admin to check: ragon-admin node door public status` |
| Certificate fine, cluster wrong | client | `node.example is not your cluster (its identity is <fingerprint>). Nothing was sent.` |
| Air gap on, client | client | `The air gap is on, so Ragon does not use node.example. It works on your home network only.` |
| Air gap on, primary | `enable` | `The air gap is on. Turn it off first: type /airgapped off in ragon` |
| No relay box | `enable` | `The API on the internet needs your relay box. Set it up first: ragon-admin remote setup <box>` |
| Name points elsewhere | `enable` | `node.example points to <address>, not to your relay box <address>. Change the DNS record and run this again.` |
| CAA records missing or different | `enable`, `status` | `node.example does not have the two CAA records yet. Add them and run this again:` and the records |
| Not the primary | `enable` | `Only the primary can put its API on the internet. Run this on <primary>.` |
| Not Linux | `enable` | `The API on the internet needs a primary on Linux in this release.` |

While the door is closed and the page is off, the box has no route for the name and closes the connection. A client then shows "does not answer".

---

## 12. Tests

Two levels. **Rig:** the test suite on a Linux build host, in containers: a box with the real haproxy and sshd, a primary with a stand-in model, a local certificate authority (`scripts/remote_acceptance/public-certificate-pebble.sh` is a start, `tests/test_remote_public_route_real_haproxy.py` runs the real haproxy), and a client whose firewall lets out TCP 443 and name lookups only. **Box:** the same checks once on machines on the internet: a test relay and an outside client on the cloud account of D9, a test domain, and a primary with a real model (`scripts/remote_acceptance/run.sh` is where they go). The real relay box is never used. Today's state is measured: on a network that lets out port 443 only, a client signs in to the VPN and then has no way to the node (tracker #7186). T-5 starts from that reproduction. Every test fails when the function is broken: none replaces the thing it tests by a stand-in.

| # | Test | Level | Proves |
|---|---|---|---|
| T-1 | Record all traffic on the box during a sign-in and a turn with a known marker in the prompt, the answer, the password and the key. None of the markers appears; only TLS records do. The same search on the primary's side of TLS finds them, so the search works. | Rig, Box | D1, PD-1, PD-2 |
| T-2 | A second certificate for the name, signed by the rig's trusted authority, is put on the box, which opens the traffic itself. Ragon's client refuses it, sends no credential and shows the text. Same with a proxy that replaces certificates. | Rig | D1, PD-2, PD-12, PD-35, PD-37 |
| T-3 | **The box holds no key that opens the traffic.** List every file, process environment and agent on the box after setup. No private key matches the public certificate; no ACME account key is there. Each private key found is tried against a recorded session and the live name and opens neither. | Rig, Box | D1, D11, PD-1, PD-8 |
| T-4 | Certificates. `enable` refuses with no CAA record, another account's, or a missing wildcard record; opens with the right ones. With them, the local authority refuses an order for the name from the box with its own account. Renewal swaps the certificate under an open stream. Records removed: notice at once, closed after 72 hours (clock moved). Expired: door closed, page follows its own rule. | Rig | D1, PD-9, PD-10, PD-11, PD-62 |
| T-5 | **A client that can reach port 443 only gets a model answer:** Ragon's terminal signs in and completes a turn. A second check shows that the firewall works: a connection to the relay's port fails. | Rig, Box | D3, D11, PD-4, PD-33 |
| T-6 | **The real stock Codex.** The vendor's released binary at the pinned version, checksum checked, with the settings of §1.3 and nothing else: a turn, a tool call with its result, a compaction, a resume. It runs on the client of T-5. With a wrong key it shows the text of §11. | Rig, Box | D3, PD-31, PD-32 |
| T-7 | `enable` refuses without a relay box, on a node that is not the primary, on a system that is not Linux, and with a name that points elsewhere. Its help offers no project name or relay. | Rig | D4, D8, PD-3, PD-7 |
| T-8 | A public request that claims every `X-Ragon-*` mark and a forged forwarding header is still logged with its real address, still needs a credential and gets no rights of this machine. | Rig | PD-5 |
| T-9 | The first piece of an answer arrives before the last is made; a stream that is silent for 290 seconds goes on; a client that leaves stops the turn on the node. | Rig | PD-6 |
| T-10 | **Browser sign-in** with a real browser driven by the test: terminal, page, consent, return, a turn. For two different accounts. | Rig, Box | D2, PD-20, PD-25, PD-28, PD-33 |
| T-11 | Browser sign-in refuses: no or plain PKCE, wrong `state`, another return address, a second use of a code, a late code, Cancel. The browser's sign-in does not open the page. | Rig | D2, PD-26, PD-27 |
| T-12 | **Device-code sign-in** on a client without a browser, approved on the public name from another machine; a turn. Every address shown is on the public name, also with a forged `Host`. | Rig, Box | D2, PD-23, PD-28, PD-29 |
| T-13 | A device code is refused when late, used twice or guessed; the page shows the warning. | Rig | D2, PD-30 |
| T-14 | Sessions from the internet are listed as such; ending one, a password change and a bar each stop it. | Rig | D2, PD-24 |
| T-15 | An 11-character, an empty, a wrong and a barred account's password, and an unknown name, give the same answer. | Rig | D2, PD-22 |
| T-16 | **No bare password.** The password grant is refused on the public name and works at home. A recording proxy around every Ragon client during all three sign-ins finds no password sent by a program. API-key sign-in works. | Rig | D2, PD-21, PD-31 |
| T-17 | The desktop app: each of the three ways, then a turn, by its public address. It contacts no other name. | Rig | D3, PD-34, PD-39 |
| T-18 | The IDE extension: the same. | Rig | D3, PD-34 |
| T-19 | A client signed in at home moves to the client network of T-5 and back; no new sign-in, no question; the address order is kept. A new client is asked for the fingerprint once; without a terminal it needs `--fingerprint`. | Rig | D3, PD-23, PD-35, PD-36 |
| T-20 | The table of routes against the gate's lists: each route is in it, and answers as it says. A route added to the gate in the test makes it fail and answers 404. Each closed item of PD-14 answers 404, also with an admin's sign-in where the item says so. | Suite | D6, PD-13, PD-14 |
| T-21 | Without a credential every listed path answers as the table says, with `auth_enforce` off and on; no answer carries a version or a name; another site gets no cross-site permission, the desktop app does. | Suite | PD-15, PD-16, PD-40 |
| T-22 | The four states of page and door, each with its open and closed paths. | Suite | D11, D12, PD-4, PD-17, PD-49, PD-62 |
| T-23 | **Limited keys.** A "model requests only" key gets a model answer and 403 on every other path, at home and outside; a full key does not. A key works before its end date and is refused after it (clock moved). Ending a key in Admin works. A key from a database of the previous release still works as a full key. `enable` names the right number of full keys without an end date. | Rig | D7, PD-41, PD-45, PD-48 |
| T-24 | **A revoked key** is refused on the next request, a running answer ends in 5 seconds, and its use is counted under its reference. | Rig | D7, PD-42, PD-45 |
| T-25 | **A wrong key** is refused and counted; the 21st gets 429; a valid key from the same address still works; many addresses against one account lock that account from the internet and not at home; the limit of the whole door holds when the box reports a new address each time. | Rig | PD-18, PD-43, PD-44 |
| T-26 | Each row of the limits table at its edge; a large body without a credential is refused before it is read; what survives a restart. | Suite | PD-43, PD-47 |
| T-27 | After T-5 to T-25 the logs are searched for every key, token, code, password and prompt used. None is there; each refusal has its line. | Rig | PD-46 |
| T-28 | Every row of §11 is produced and compared word for word, also as stock Codex shows it. | Rig | PD-57 |
| T-29 | **The same as at home.** One account does a list of actions at home and then outside: a turn, a Work task on the node with an approval, its own keys and sessions, and as an admin making a user and a key. The results are the same. A user who is not an admin is refused on the admin ones in both places. | Rig, Box | D6, PD-13 |
| T-30 | A new install and an update from 0.9.12 have page and door closed (a page that was open stays open). Opening one does not open the other, and needs an admin and the typed name. | Rig | D12, PD-49, PD-50, PD-51 |
| T-31 | **The air gap closes it:** with a stream running, `/airgapped on` ends it and the door within 5 seconds; `enable` refuses; off does not reopen; no renewal is tried; the audit names the door while it is open. A client with its air gap on makes no lookup of the name. | Rig, Box | PD-38, PD-53, PD-54 |
| T-32 | `disable` and uninstall: connections end, the name is closed on the box, no certificate or route is left. | Rig | PD-52, PD-55 |
| T-33 | The documentation has the API's risk text, the page's, the table of §5 and the vendor note word for word; each `enable` prints its own risk text. | Suite | D6, D12, PD-19, PD-39, PD-56 |
| T-34 | **The page from a network with port 443 only.** On the client of T-5 a real browser opens `https://NAME`, signs in with a password, gets an answer in Ask and finishes a Work task with an approval. | Rig, Box | D10, D11, D13, PD-4, PD-64, PD-67 |
| T-35 | The page's sign-in asks for a name and a password and nothing more, and an account has no setting for a second factor. | Suite | D13, PD-67 |
| T-36 | The existing tests of the public page (`ragon-rs/web/tests/public.rs` and the files beside it) pass with the door on and off. | Suite | D10, PD-62 |
| T-37 | Forge and the connecting of an App, opened from a signed-in public page: each works to its end, or shows its sentence. Never a blocked page or a 404. | Rig | D10, PD-65, PD-66 |
| T-38 | The release check for 0.9.13 stops while one of the issues of PD-63 is open. | Suite | D10, PD-63 |
| T-41 | After the Box tests the cloud account's machines are searched for every account name, key and token of the team, and for private keys other than the machines' own host keys. None is found. The test account and its keys are ended. | Box | D9, PD-61 |
| T-40 | The release check for 0.9.13 stops when a Box test of this table has no passing receipt for the release build. | Suite | D5, PD-60 |

- **PD-60. Gate.** 0.9.13 is not released until the Box tests T-1, T-3, T-5, T-6, T-10, T-12, T-29, T-31, T-34 and T-41 have passed on the release build. *Proof: T-40.*
- **PD-61. Test machines** (D9). The relay on the cloud account holds only what every relay box holds, which opens nothing (T-3). The outside client uses an account made for the run on a test primary, with a key that ends the same day. Nothing of a person's or of the team's is put there. [O-19] *Proof: T-41.*

Every step adds `runs/<issue>.sh` for its tests, which needs no person.

---

## 13. The build, in steps that land alone

Sizes are agent-days and include the tests. Until S-9 the door can be opened only with `[features] public_door = true` written by hand, so each step can land without changing anything for users.

| Step | What | Requirements | Tests | Needs | Size |
|---|---|---|---|---|---|
| S-1 | CAA records: print, check at `enable`, at each renewal; for the page too | PD-8 to PD-11 | T-4 | – | 1.5 |
| S-2 | The rig: box, primary, local authority, client with 443 only | – | the firewall check of T-5 | – | 2 |
| S-3 | The way through: table of routes, branch in the public listener, greeting with address, name and mark; the gate always asks for a credential; Work and the Admin API with a credential instead of the cookie | PD-1, PD-2, PD-4 to PD-6, PD-13 to PD-17, PD-40 | T-1, T-3, T-8, T-9, T-20 to T-22, T-29 | S-2 | 3.5 |
| S-4 | API keys: "model requests only", end date, immediate ending, Admin and the Codex settings text; **stock Codex works from here** | PD-31, PD-32, PD-41, PD-42, PD-45, PD-48 | T-6, T-23, T-24 | S-3 | 2.5 |
| S-5 | Limits, lockout, log | PD-18, PD-43, PD-44, PD-46, PD-47 | T-25 to T-27 | S-3, S-4 | 2 |
| S-6 | Ragon's terminal by domain: trust, proof of the cluster, order of addresses; API-key sign-in | PD-12, PD-23, PD-33, PD-35 to PD-38 | T-2, T-5, T-19 | S-3 | 3 |
| S-7 | The sign-in page for every account; device code at the public name | PD-20 to PD-22, PD-24, PD-29, PD-30 | T-12 to T-15 | S-6, tracker #6951 | 2 |
| S-8 | Browser sign-in: authorize, consent, the client's return listener | PD-25 to PD-28 | T-10, T-11, T-16 | S-6, S-7 | 3 |
| S-9 | The two switches: `enable`, `status`, `disable`, Admin, air gap, audit, removal, risk and failure texts, documentation | PD-3, PD-7, PD-19, PD-39, PD-49 to PD-57 | T-7, T-22, T-28, T-30 to T-33 | S-1, S-4, S-5 | 3 |
| S-10 | Desktop app and IDE extension: address field and the three ways | PD-34 | T-17, T-18 | S-6 to S-8 | 2.5 |
| S-11 | The Box tests on the machines of D9, the release check, a security review by someone who wrote none of it | PD-60, PD-61 | every "Box" test, T-40, T-41 | all | 2.5 |
| S-12 | The page: its open faults, and its test from a network with port 443 only | PD-62 to PD-67 | T-34 to T-38 | S-1 for #7188; S-2 for T-34; O-20 and O-21 for T-37 | 4 |

Some tests run in parts, so that each step lands with what exists then:

- T-4 uses the page's `enable` in S-1; its part about the door runs in S-9.
- T-1 signs in with an API key in S-3, and again with a password in S-8.
- T-23 checks the count shown by `enable` in S-9.
- T-27 searches the logs of the tests that exist in S-5, and all of them in S-11.
- T-28 checks the primary's texts in S-9; each client text is checked in the step that builds it (S-6 to S-8).
- T-16 covers the terminal in S-8, the desktop app and the IDE extension in S-10.

**If time is short,** the order is: the API with keys and stock Codex (S-1 to S-5, S-9) and the page (S-12) first, then Ragon's clients by domain (S-6 to S-8, S-10). All of them are in the gate; leaving one out of 0.9.13 is the owner's decision.

Together 31.5 agent-days; S-12 is an estimate that grows if Forge or Apps are to work on the page. S-1, S-2, S-12 and then S-4 beside S-6 can run at the same time; the longest chain is S-2, S-3, S-6, S-7, S-8, S-10, S-11, 18.5 agent-days.

---

## 14. The second stage: a relay run by Dreamference

Described, not built, and not decided (D4, D8). A user without a box or a domain would get a name from the project, and the project's machines would pass the traffic on.

What stays the same: the primary holds the certificate, the relay only forwards, and everything in §3 and §6 to §11. What is new:

- a service that gives out names and removes them, tied to a node and not to a person;
- the node connects out to the relay by a protocol that separates users from each other, since one SSH account per user on a shared machine does not grow;
- certificates for project names: the certificate authority's weekly limits per domain, and CAA records which the project would write. **The project would then control the DNS, so it could remove that protection.** The sentence "cannot obtain a certificate" would no longer hold against the project itself, only PD-12 for Ragon's own clients;
- handling of abuse reports, of traffic cost and limits per user, and a privacy text, because the project would see every user's addresses and times;
- at least two locations, monitoring, and someone on call.

The plan is that users pay nothing (D8). A separate job measures the real traffic of a user and prices low-cost hosts with current figures. The owner decides from that table, so this text names no cost. PUBLIC_WEB §13 plans a service for project names, which could share the first and third points.

**Not built: the relay of the VPN on port 443 under a second name.** The issue asks whether that is wanted beside the public door. Proposed: no, the public door replaces it for 0.9.13. On a network that lets out port 443 only, the VPN has no way to the node today (tracker #7186). With PD-36 a client there uses the public name instead. A relay on 443 helps only computers that are already in the VPN, and the public door serves those too, except for access to other ports of the node. The relay already has its own DNS name and public certificate (REMOTE_ACCESS §15.5), so it stays possible later. [O-15]

---

## 15. For the owner

Every place where this text differs from an earlier spec or ruling. **None is decided here.** The last column is what this text assumes until the owner answers.

| # | The earlier text | This text | Assumed until answered |
|---|---|---|---|
| O-1 | W0.5: "Sign-in in the first release is password only, no second factor". PW-59: "From the internet the account's password is the only way in (PW-28)". AUTH §5.4: the terminal's answer "goes to the primary as an OAuth2 password grant". | D2: browser, device code and API key; "No program sends a bare password" (PD-21). A person still types the password, on the sign-in page in the browser. There is still no second factor; it comes in 0.9.14 (D13). | The page keeps W0.5. Programs follow D2. |
| O-2 | The page today serves one account (`ragon-rs/web/src/public_front.rs:7`, `docs/nodes/public-page.md:71`). W0.2: "Users are the accounts on the primary node." | Every account that is not barred can use the door (PD-20). | Every account. An admin can bar each one. |
| O-3 | W0.16: "Nothing is refused from the internet to a signed-in user by reason of coming from the internet: the admin pages, Full Access and "never ask", connecting Apps and pairing new devices all work from the public page". D6 says the same for the door. | A few things stay closed: the password grant, the first account, creating an account without an admin, and the requests of other nodes (PD-14). AUTH §5.6 gives `POST /ragon/v1/users` to "anyone" at home; PW-2 already closes it on the page. None of them is an action of a signed-in account, so this text reads D6 and W0.16 as kept. | Closed. |
| O-4 | W0.3: "Scope is chat and work". PUBLIC_WEB §14 puts out of scope: "A public API for tools (the page's own routes are not a supported API; the model API stays on the gate)". REMOTE_SESSIONS: "Any signed-in user may attach to any session. A per-owner rule is a 3.0 item." | D6 replaces the first two: the model API and the Admin API are offered on the public name. Together with the third text it means: **any user who signs in from outside, or anyone with one full key, reaches the sessions of every user on the node, where commands run.** At home this is so today. | As D6 says. Other answer: from outside only one's own sessions, which would bring the 3.0 item forward; not in the sizes of §13. |
| O-5 | R15: "Other tools use the same door with an API key made in Admin. [A37] A key can do everything its user can do. [A94]" | D7 adds limited keys and keeps R15. What is left: all keys made earlier, for use at home, work from the internet the moment the door opens. `enable` says how many (PD-48). | They work, as D6 says. Other answer: old keys stay home keys until an admin allows each one. |
| O-6 | W0.14: "12 hours idle, 14 days at most (PW-30)" for sessions from the internet. AUTH §1: "the refresh token never expires". | A program signed in from outside stays signed in until sign-out, as at home and as Codex does (PD-24). | As at home. Other answer: 14 days, then sign in again. |
| O-7 | OP23: the key "stays optional while there are no nodes". AUTH §10: without a credential in 0.9.9's mode "served, logged as `user=-`". PW-34: before sign-in "every other route answer[s] status 401". | On the public name a credential is always needed, also for the list of models (PD-15). A few sign-in paths and the cluster proof must be open, which PW-34 does not foresee. At home nothing changes. | Always needed. |
| O-8 | PW-8: a box that is taken over "cannot present a forged page because it holds no key of the name". PW-21: "The certificate is issued by the HTTP challenge through the box's port 80 route". W0.13: no DNS challenge. | The HTTP challenge stays. The user must also add two CAA records by hand, for the page too, because holding no key is not enough by itself (PD-10). Some DNS hosts do not offer CAA; such a domain cannot be used. | Required for the door. A page that is already on gets a notice, and is not closed. |
| O-9 | W0.12: "An expired certificate keeps serving (the owner's choice)". | The door closes on an expired certificate. Programs refuse it in any case, and a closed door gives a clearer message (PD-11). The page keeps W0.12. | Door closes, page stays. |
| O-10 | AUTH §5.4: the authorization code is "For two callers only: the Forgejo client registered by `ragon-admin` (§14.2), and a code the device page approved for Codex's device client (§5.5)". AUTH §5.4 also calls Codex's browser flow "the replaced browser flow". | A third caller: Codex's browser flow comes back (PD-25). | It works at home as well, as one more choice. The terminal's username and password screen stays at home. |
| O-11 | AUTH §7 and §10: an answer about a key or token "is kept 60 s". | No such memory on the public name: a revoked key is refused at once (PD-42). At home it stays 60 seconds. | At once from outside. |
| O-12 | W0.15: "Every node platform serves the public page". R7: "In the MVP a cluster's primary runs on Linux (DGX Spark)." The gate's door socket exists on Linux only (`model_gate_door.py:13`). | The door needs a primary on Linux in 0.9.13 (PD-7). | Linux. Windows and macOS later. |
| O-13 | PUBLIC_WEB §8: "Request body (JSON) 1 MB", "API requests per signed-in session 120 per minute". | 64 MiB for a model request, as at home, because pictures and long sessions are sent whole. The 120 a minute stay, now per key too (PD-43). | 64 MiB after the credential is checked. |
| O-14 | W0.6: "Both address kinds: a free name from the project … by default, the user's own domain as an option". | D4: the user's own domain only, in the first release. | D4 for the door. W0.6 stays for the page. |
| O-15 | REMOTE_ACCESS §2, "Why the relay is not on 443": "The relay would need a second DNS name to share the port". Since §15.5 the relay has a second name. | The VPN relay on 443 is not built; the public door takes its place in 0.9.13 (§14). | Not built, stays on the tracker. |
| O-16 | R16: "Remote access enters only at the primary. [A39]" REMOTE_ACCESS §1: "Enrolment happens on the trusted LAN, or not at all. A client is admitted to the overlay only while it stands next to the node". | R16 holds: only the primary is reachable. But a computer that was never at home can now start to use the primary by name and sign-in alone. It does not join the VPN. | As D3 says. |
| O-17 | R12: "The certificate comes from the primary's own authority." R13: "A client trusts the primary's certificate on first connect and remembers it. [A17] The MVP adds no further work or tests against impostors. [A55]" AUTH §6: Codex's HTTP clients "trust it alone through `CODEX_CA_CERTIFICATE`", it being the cluster's authority. | On the public name the certificate comes from a public authority, which the clients must trust there (PD-35), and Ragon's clients also check the cluster's identity, with tests against an impostor (PD-12, T-2). | As written; 1 of the 31.5 days. |
| O-18 | AUTH §19 puts "rate limits on the token route, account creation, the device and pairing routes" on the 3.0 list (some came forward with company sign-in in 0.9.11). | The limits of §7 and a security review (S-11) are part of this gate in 0.9.13. | Part of the gate. |
| O-19 | D9: "No sign-in, token or key of ours on it" (the cloud test account). D3 and D6 need an outside client that signs in and gets an answer. | The outside client there uses a throw-away account on a test primary, ended the same day (PD-61). This text reads "of ours" as: of the team or of a person. | Throw-away account. Other answer: the outside client runs elsewhere, and the account holds the relay only. |
| O-20 | D10: the page's open faults are fixed, "among them #5399 Forge". PW-32: every change "carries a per-session token in a request header". PW-33: "own origin only, no inline script, `frame-ancestors 'none'`". PW-36: "A signed-in user does from the public page what the same account does on the LAN page". D11: "One name for both". | Forge's pages use inline scripts and frames and send no such token. The three texts cannot all hold. Ways: (a) Forge works there with exceptions to PW-32 and PW-33; a script fault in Forge could then act as the signed-in person on the whole page; (b) Forge gets a name of its own, which touches D11; (c) the page says that Forge opens at home, an exception to PW-36 and a narrow reading of D10. | Nothing. S-12 waits with this part. |
| O-21 | D10: among the faults "#4795 connecting Apps". PW-36 and W0.16: connecting Apps works from the public page. | The page has no service behind it today, and the vendor's sign-in for the built-in client returns to the user's own computer only. Ways: (a) the person copies a code back into the page, with the built-in client; (b) each node gets a client of its own at the vendor, with the public name as its return address, which the admin must set up; (c) the page says to connect it at the node, an exception to PW-36. | Nothing. S-12 waits with this part. |
| O-22 | R14: "Other tools use the model API at `https://NAME/v1`. The old model port on the primary answers on loopback only. [A93]" | Kept. The public name is a second NAME for the same API; the old port stays as it is. NAME at home and NAME outside are two addresses with two certificates. | Kept. |

---

## 16. Still open, and who closes it

Facts and choices this text does not settle. None blocks S-1 to S-3.

1. **What stock Codex sends to its vendor in practice.** The list in PD-39 comes from reading the pinned source, not from a recording. S-4 records a run and corrects the list.
2. **Whether every answer of our gate suits stock Codex.** By reading, the streamed `/v1/responses` fits and no further route is needed: Codex shortens long sessions with ordinary requests (`codex-rs/core/src/tasks/compact.rs:30-63`), and an explicit `base_url` skips the model list, so the model id must be in the settings. The gate has no WebSocket for `/v1/responses`; Codex does not use one unless told to. 429 is not retried (`codex-rs/model-provider-info/src/lib.rs:441-447`), so the text of §11 is shown at once. Nothing of this has been run; T-6 does. A difference found there is fixed in the gate.
3. **Stock Codex with browser or device code.** D3 asks for an API key only. In the pinned version the browser sign-in always goes to the vendor; the device-code sign-in has a hidden option for another address (`codex-rs/cli/src/main.rs:524-534`). Not promised and not tested here.
4. **Company sign-in** (ENTERPRISE_AUTH) through the public name. Those accounts may have no password, so the sign-in page of §6 cannot serve them. They can use an API key, or approve a device code at home. A step of its own, without a size yet.
5. **The first address field of the desktop app.** S-10 starts by finding where the app stores its primary; this text names no file for it.
6. **Network addresses in the log** are personal data in some countries. The page's retention time is used; nobody has checked it for users who are not family or staff.
7. **Real traffic and the box's limit of 50 connections per address.** An office behind one address may reach it. S-11 measures; the number is a setting.
8. **Programs that reach Forge by the public name,** such as `git`. Not in this text; it follows the answer to O-20.
9. **A test domain and the cloud account.** The Box tests need both, and only the owner can provide them (D9). Until then the other steps are proven on the rig, and S-11 waits.
