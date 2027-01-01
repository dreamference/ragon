# The public door: the page and the API at your domain name

*Proposed 2027-01-01 for 0.9.13, where it is a gate of the release (tracker #7182); the API: nothing built; the page: built, being finished.* A browser at `https://node.example` gets the Ragon page. A terminal, an app, an editor or the vendor's own unmodified Codex, anywhere on the internet, works with your primary when you give it the same name. It signs in and asks the model over port 443, as Codex does with its vendor. Your relay box passes the encrypted traffic on and cannot read it. The page and the API have a switch each. Both are off until an admin turns them on, and the air gap closes both.

The page is specified in [RAGON_PUBLIC_WEB](./DREAMFERENCE_RAGON_PUBLIC_WEB.md) and is not designed a second time here. This text says what the two share and what changes for the page (§8.1), and specifies the API.

**Builds on:** [RAGON_PUBLIC_WEB](./DREAMFERENCE_RAGON_PUBLIC_WEB.md) (the same box, name, listener and limits), [RAGON_REMOTE_ACCESS](./DREAMFERENCE_RAGON_REMOTE_ACCESS.md) (the box is untrusted), [FRONTDOOR](./DREAMFERENCE_FRONTDOOR.md) (the door on the home network), [AUTH](./DREAMFERENCE_AUTH.md) (accounts, keys, device code), [RAGON_AIRGAPPED](./DREAMFERENCE_RAGON_AIRGAPPED.md).

**How to read this.** `PD-n` is a requirement, `T-n` a test (§12), `S-n` a build step (§13), `O-n` a point for the owner (§15). Numbers of points that were answered are not used again. A requirement marked `[O-n]` is written as proposed and waits for that answer; the step that builds it says what changes with the other answer. File and line numbers are those of `next/0.9.13` at `70dcf3da63`; paths starting `codex-rs/` are the vendor's source at the pin `064c6b8c73`. "The public name" is your domain, written `node.example` here. "The page" is the web page of PUBLIC_WEB; "the door" is the API at the same name, which Admin calls "API on the internet".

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
| D6 | **Everything is open, as on the public page.** A signed-in client or key does from the internet what the same account does at home: model requests, Work with its sandbox and approvals, Admin. The documentation carries the risk sentence. | PD-13, PD-14, PD-56, PD-69 | T-20, T-29, T-33, T-43 |
| D7 | **Keys can be limited.** A key can be made "model requests only", can carry an end date, and can be ended in Admin at any time. A full key stays possible. This adds to R15 and does not replace it. | PD-41, PD-42 | T-23, T-24 |
| D8 | **The relay run by Dreamference is priced first** and planned as free for users. The owner decides from that table. Nothing is bought now, and nothing of it is in 0.9.13. | PD-3, §14 | T-7 shows that 0.9.13 offers no such relay. The priced table and the owner's decision are the work of §14, not of a test |
| D9 | **Test machines** are on an always-free cloud account that the owner opens: a test relay, an outside test point, and a network that lets out port 443 only. No sign-in, token or key of ours is on it, and the real relay box is not touched. | PD-61 | T-41 |
| D10 | **The existing public page is finished and is one gate with the API in 0.9.13.** Its open faults are fixed, and a test signs in and works through the public name from a network that lets out port 443 only. No second design. An App is connected by copying a code back into the page, with the built-in client (the owner's answer on tracker #4795). | PD-62 to PD-66 | T-34, T-36, T-37, T-38 |
| D11 | **One name for both.** `https://NAME` serves the page to a browser and the API to programs, on port 443, with one certificate. Forge is the exception of D14. | PD-4, PD-8 | T-3, T-5, T-22, T-34 |
| D12 | **Two switches,** "page on the internet" and "API on the internet", both off by default, each with its own risk sentence. | PD-17, PD-49, PD-50, PD-56, PD-74 | T-22, T-30, T-33, T-44 |
| D13 | **The page's sign-in stays the password alone in 0.9.13.** A second factor is its own feature in 0.9.14 (tracker #7189) and not part of this gate. | PD-67 | T-34, T-35 |
| D14 | **Forge gets a subdomain of the public name,** written `forge.node.example` here (tracker #5399). The page and the API stay on one name, and the page keeps its safety rules. | PD-65, PD-70 to PD-72 | T-37, T-46, T-47 |
| D15 | **A certificate renewal that fails is tried again the same day, as a plain new order.** After that the admin is warned daily from 21 days before the end, and hourly in the last 3 (tracker #5708). The rule is the same for every certificate of the product and is specified once, for tracker #7206. | PD-11 | T-4, and the tests of #7206 |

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
3 personal API keys can do everything their user can do and have no end date. They will work from
the internet. Review them first in Admin, API keys.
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
                                                            │ page requests  │ program requests
                                                            ▼                ▼
                                                          the page       the gate's door socket,
                                                                         the Admin API in ragon web
```

What exists today and is reused:

| Part | Where | State |
|---|---|---|
| haproxy on the box in TCP mode: port 443 by server name, unknown names refused; port 80 always to the primary's challenge listener | `dreamference/remote/remote_public_route.py:263`, `:324-334` | reuse; a second server name for Forge (PD-70) |
| The reverse tunnel and its ports | `remote_public_route.py:62-71`, key line `:358` | reuse unchanged |
| The client's address as the box reports it, by PROXY v2. The route secret proves that the box sent it, not that it is true | `ragon-rs/web/src/public.rs:183` | reuse; what it may be used for is in PD-5 |
| The TLS listener on the primary, HTTP/1.1 | `ragon-rs/web/src/public_serve.rs:283` | reuse; HTTP/1.1 is enough for Codex |
| Host and Origin checks, cookie sign-in | `ragon-rs/web/src/public.rs:636-673`, `:531-561` | the Host check and the removal of forwarding headers stay for every path. The Origin check refuses a program's POST without `Origin`, and the cookie step removes `Authorization` (`:537`); both become the page's own (PD-68) |
| Which requests are the gate's, by method, path and upgrade | `dreamference/node/cluster_door.py:59`, `:118-131` | reuse the idea; the public table is closed by default (§3) |
| The gate's door socket, which takes a greeting with the client's address | `dreamference/vllm_server/model_gate_door.py:37`, `:83` | extend (PD-5) |
| Limits and counters | `ragon-rs/web/src/public_limits.rs:538` | extend (§7) |
| The air-gap check of the listener, asked every 5 seconds | `ragon-rs/web/src/public_wiring.rs:92` | extend; asking every 5 seconds does not yet prove an end within 5 seconds, so T-31 measures it from outside (PD-53) |

- **PD-1. The box only forwards.** The public door uses the box's route for the public name. A box that was set up for remote access alone has no such route yet; the first `enable` of either switch adds it (PD-74). The route is configuration of the haproxy and the tunnel account that are there. No key, certificate, account or password is written to the box for it. *Proof: T-1, T-3.*
- **PD-2. TLS opens on the primary only,** in the public listener, with the public name's certificate. *Proof: T-1, T-2.*
- **PD-3. The user's box and the user's domain.** `enable` takes a domain the user owns. It refuses without a relay box set up by `ragon-admin remote setup`. The user's own relay box is the only way in this release. [O-14] *Proof: T-7.*
- **PD-4. One name, one port.** The page and the public door share the public name and port 443. The client needs no other port for its traffic, and no VPN. (Port 80 of the box serves only the challenge of PD-9 and a redirect; the relay of the VPN and its credentials are not used.) Method, path and upgrade together decide which of the two answers: a plain `GET /` is the page, a WebSocket upgrade on `/` is a Work session. *Proof: T-5, T-22, T-34.*
- **PD-5. A request from the internet is marked by the listener, and every service obeys the mark.** The listener that received the connection hands the gate, the accounts service and the Admin API the public name, the reported address and the mark "public". For the gate this is a new form of the greeting of the door socket. The greeting has exactly six fields and at most 256 bytes today (`dreamference/vllm_server/model_gate_door.py:36`, `:83-110`), and a name alone may have 253. Never a request header. A greeting that is malformed, too long or of an unknown form closes the connection.
  - The mark decides, not the address. Today the gate tells "this machine" by comparing addresses (`dreamference/vllm_server/model_gate_service.py:4098`), and the box could report loopback, a home address or the primary's own. A marked request never counts as local, whatever address it reports, and the closed routes of PD-14 stay closed for it.
  - The reported address is used for the log and for limits, and for nothing else.
  - The gate removes the marks a client sends. Today it removes a named set of headers (`:4165-4172`), not every `X-Ragon-*` header; for a marked request it removes them all.

  *Proof: T-8.*
- **PD-6. Answers stream.** The listener passes each piece of an answer on at once and does not collect it. An answer may be silent for 5 minutes without being cut, which is how long stock Codex waits (`codex-rs/model-provider-info/src/lib.rs:63-72`). When the client goes away, the turn stops on the node as it does at home, in the engine too. *Proof: T-9.*
- **PD-7. Only the primary.** The public door opens on a primary only. A node that follows another primary refuses `enable`. In the first release the primary must run Linux. This is a limit of the first stage, not of the technique. [O-12] *Proof: T-7.*

---

## 3. What is reachable from the internet

- **PD-13. What an account can do at home, it can do here** (D6). That holds for a signed-in client and for a full key: the model, Work on the node with its sandbox and approvals, and Admin for those who have it. The rights are those of PD-69. *Proof: T-20, T-29.*

| Path | Who | Used for |
|---|---|---|
| `METERED_PATHS` (`model_gate_service.py:304`: `/v1/responses` and the other model calls), `GET /v1/models`, `POST /v1/embeddings`, `POST /v1/audio/transcriptions`, `POST /v1/audio/speech` (`:182-186`; these three only while the node offers them, as at home) | any key that may use the model at home, or a session | the model |
| The handlers below `/backend-api/` and `/cloud/`, the WebSocket upgrade on `/`, and the read-only paths such as `/health` and `/metrics` | full key or session, as at home | Ragon's clients, Work |
| `/ragon/v1/*`: the user's own account and keys, usage, bindings, plugins, info, version, installers and app downloads | full key or session, as at home | Ragon's clients |
| The [Admin API](./DREAMFERENCE_RAGON_ADMIN_REST_API.md), which `ragon web` answers at `/api/admin/v1` and not the gate, and the admin forms of `/ragon/v1/users` | an admin key, or an admin's sign-in of the kind Admin takes at home (PD-69) | Admin in the apps and by program |
| `POST /oauth/token`: refresh token, authorization code and device code; the password grant answers 400 (PD-21) | the code or token itself | sign-in |
| `POST /oauth/revoke`, `GET /oauth/userinfo` | the token | sign out, who am I |
| `GET /oauth/authorize` with its sign-in and consent pages, `GET /codex/device`, and the submissions `POST /api/auth/login`, `POST /api/auth/authorize` and `POST /api/auth/device` of these pages (PD-25); `POST /api/accounts/deviceauth/usercode`, `…/token` | anyone may open them; approving needs the sign-in of §6 | sign-in |
| `GET /ragon/v1/door-proof` | anyone | PD-12 |

- **PD-14. What is not in the table stays closed,** with 404. Closed on purpose are things that no signed-in account does; at home they rest on being at home: [O-3]
  - making the first account (`/ragon/v1/setup`), and `POST /ragon/v1/users` without an admin's sign-in (PW-2);
  - the requests of other nodes to their primary, pairing included (R16). An admin can still approve a node from outside;
  - engine paths that the home door refuses too, `/ragon/v1/ca.pem` and `/.well-known/*`, which describe the home address.

  The table in the code has one entry per handler, not per prefix: method, normalized path, kind of upgrade, the service that answers, the switch it belongs to (page or API), the kind of credential and the right it needs. It names the browser's form posts, the device approval and the OAuth exchanges one by one. A request that matches no entry is answered 404 before anything is forwarded, also below a known prefix. A test compares the table with the real routers of every service behind the name: the gate (`cluster_door.py:59`, `model_gate_service.py:182`, `:233`, `:247`, `:266`), the accounts service, `ragon web` and its Admin register (`ragon-rs/web/src/admin/registry.rs:12`). So a handler added later is closed until someone decides about it. *Proof: T-20.*
- **PD-15. Nothing without a credential.** On the public name every entry of the table that needs a key or a session answers 401 without one. This is a check of its own for marked requests and does not depend on any setting of the home network. At home a request can pass before its credential is looked at: when the path is open, or when `auth_enforce` is off (`dreamference/vllm_server/model_gate_auth.py:132`, `:503-504`). `/v1/models`, which is open at home (`:62`), needs a credential here too. [O-7] *Proof: T-21.*
- **PD-16. Nothing is told before sign-in.** Answers before sign-in carry no version, node name, model name, account name or count. `door-proof` shows the cluster's authority, which is public by nature. *Proof: T-21.*
- **PD-17. The page keeps its own switch.** With the public door open and the page off, the name serves the sign-in, consent and device pages and no other web page; Admin and Work are then reached by programs, with their own credential. With the page on and the door closed, the program requests answer 404. *Proof: T-22.*
- **PD-68. Three kinds of credential, and none works in another's place.** The Host check and the removal of forwarding headers apply to all.
  - *Page:* the page's session cookie, with the page's Origin check and session value on every change and every upgrade, as today (PW-32).
  - *Consent:* the sign-in made on the consent or device page. It is bound to one transaction and can do nothing but allow or refuse that transaction (PD-27, PD-30).
  - *Program:* a key or access token in `Authorization` or `api-key`. A native program sends no `Origin`, and its request is accepted without one where the table says so. A request with an `Origin` is accepted only from the addresses of PD-40. This is checked on the request itself, not only on the browser's question before it.

  A page cookie alone opens no program request, and a key or token alone opens no page request. On a page request the listener removes `Authorization`, as today (`public.rs:537`). A program request that also carries the page's cookie, two values of one credential, or a key beside a different token is refused with 401 and uses none of them. The Admin API keeps its own rule for keys and cookies (ADMIN_REST_API, Authentication and confirmation). A refused request has no effect. *Proof: T-42.*
- **PD-69. Coming through the door gives nobody new rights.** Each request is judged by the same account, role, kind of key, grants, audience, confirmation and session rules as at home, at the place that judges them there.
  - *Full* and *model requests only* (PD-41) are upper limits on what a personal key may already do. They add nothing.
  - An admin's ordinary key does not open Admin. A scoped admin key keeps its list of actions and its end date (`dreamference/accounts/accounts_store.py:139-141`, `:1117-1135`) and does not open the model or Work. A bridge's binding key and a node's service account keep their own restrictions.
  - Admin takes a sign-in only when it was made for the page (`ragon-rs/web/src/admin/mod.rs:1364`). A terminal's sign-in is refused there, at home and here. How an app signs in to Admin from outside without sending a password is the owner's point O-25. [O-25]
  - Second confirmation and typed targets for risky Admin actions hold as they do for the public page; a marked request counts as public there (`:1449`).

  *Proof: T-43.*

---

## 4. The certificate

- **PD-8. The primary holds it.** Key, certificate and the ACME account stay on the primary, readable by their owner only, as the page's do today (`dreamference/remote/remote_public_acme.py:1-16`, `:331`). The page and the door use the same certificate; Forge's name has its own (PD-70). *Proof: T-3.*
- **PD-9. How it is issued.** By the HTTP challenge through the box's port 80, which the primary answers itself (`dreamference/remote/remote_public_acme.py:47`, `:228`). The primary needs no DNS password. Any DNS host will do that offers CAA records (PD-10, O-8). *Proof: T-4.*
- **PD-10. Only this node may get a new one.** The domain carries two CAA records: one names the certificate authority, the HTTP challenge and this node's ACME account; the other forbids wildcards. `enable` prints them and does not open the door until every name server of the domain returns exactly these. The control plane does the same for its own name, with another challenge and its own accounts (`dreamference/remote/remote_public_certificate.py:531-545`); the page's setup has no such step today (`dreamference/remote/remote_public_web_domain.py:124` checks the address only). The check is added for the page too; its absence there is tracker #7188. [O-8] *Proof: T-4.*

  What this rests on, and the documentation says so: the certificate authority obeys the records, and nobody else controls the domain's DNS. The records stop new certificates. They do not end one that somebody obtained before they were there; such a certificate works until it expires, for up to 90 days.
- **PD-11. Renewal, and when each surface closes.** When a certificate is renewed, how a failed renewal is tried again, who is warned and when, and how the running listener takes the new one without dropping connections: for the public name and for Forge's name this is a row of the table of every certificate (tracker #7206, `DREAMFERENCE_CERTIFICATES.md`, being written) and is not repeated here (D15). Three things are the door's own:
  - Each run of the page's timer (`dreamference/remote/remote_public_web_timer.py:75`: every 6 hours, up to 15 minutes late) and each `enable` and `status` checks the CAA records. The first check that finds them missing or different says so in status and in the admin notices. The primary keeps the time of the last good check over a restart. When that is 72 hours ago or more, the door closes; the page stays open with the notice. So for up to 72 hours plus one timer run the door is open without that protection. No answer from a name server counts as "not checked": it raises the notice, and it does not count as good.
  - A missing or different record stops `enable` at once, without the 72 hours. A renewal is not asked for while the records are wrong.
  - An expired certificate closes the door, because programs refuse it anyway; the page keeps its own rule (W0.12). [O-9]

  *Proof: T-4.*
- **PD-12. A Ragon client checks the cluster as well.** `GET /ragon/v1/door-proof?nonce=…` answers with the cluster's certificate chain and a signature over the nonce, the public name and the fingerprint of the public certificate's key. The signature is made with the key of the home door's certificate, which the cluster's own authority signs today (`dreamference/node/cluster_authority.py:61`, `dreamference/node/node_certificate.py:365`). A Ragon client compares the fingerprint with the key that was presented **on the connection it is about to use**. So a certificate issued to someone else for the name is refused even if a public authority signed it.
  - The check belongs to the connection that carries the credential, not to an earlier one. Every Ragon program that sends a key, token, code or prompt applies it to each new connection, before the first such byte: the launcher, the Codex process it starts (HTTP and WebSocket), the desktop app, the IDE extensions. The same rule is in force for the VPN, where the launcher's proof and Codex's own handshake are two checks (REMOTE_ACCESS §16.1).
  - A key that was proven is remembered for the name. A connection that presents another key, after a renewal or a reconnect, is proven again before anything is sent.
  - A new client has nothing to compare the cluster with. It shows the fingerprint, and the person compares it with what Admin shows on the primary, which they see at home or over a connection proven earlier, never on a page at this same name.
  - The browser in which a person signs in, and stock Codex, cannot do this. They trust the public authorities, and rely on PD-10.

  *Proof: T-2.*

---

## 5. What the box sees, and can do

| | |
|---|---|
| **Sees** | each client's address; the public name; when a connection starts and ends; how many bytes go each way and when. From that it can guess that someone is working and roughly how long the answers are |
| **Does not see** | passwords, codes, tokens, keys, account names, paths, prompts, answers, files |
| **Can do** | drop or slow traffic; close the door to the outside by stopping; tell the primary a false client address, a local one too, because it knows the route secret |
| **Cannot do** | open the traffic, sign in, turn a request from outside into a local one (PD-5), or obtain a new certificate for the name while the CAA records stand and the authority obeys them |
| **Could have done** | obtain a certificate for the name before the records were there. Ragon's own programs refuse it (PD-12); a browser and stock Codex accept it until it expires |

- **PD-18. Limits do not rest on the box's word alone.** Limits per address depend on the address the box reports. So each account, each key and the whole door have limits of their own (§7). The documentation says this. *Proof: T-25.*
- **PD-19. The documentation carries the table above.** *Proof: T-33.*

---

## 6. Sign-in

### 6.1 Rules for all three ways

- **PD-20. Our accounts.** Every account of the primary that is not barred from the internet and is not a service account can use the door. The bar applies to every sign-in, every exchange of a code, every refresh, every key and every token that exists already. The page's rule of one served account (`ragon-rs/web/src/public_front.rs:7`, `:155`) does not apply to the door. [O-2]

  | Kind of account | Browser | Device code | API key |
  |---|---|---|---|
  | With a password of 12 characters or more | yes | yes | yes |
  | With a shorter or empty password | no | only when approved at home | yes |
  | Company account without a password | no [O-26] | only when approved at home | yes |
  | Service account, barred account | no | no | no |

  *Proof: T-10, T-15.*
- **PD-21. No program sends a bare password.** The password grant answers 400 `unsupported_grant_type` on the public name, and no Ragon program offers username and password fields for a public name. Today the terminal's sign-in screen uses that grant (`ragon-rs/src/auth/screen.rs:205`), and so does the app-server request `account/ragon/signIn` (`ragon-rs/src/auth/signin_rpc.rs:1`), which the IDE extension calls. Both keep it for the home network. A person types the password in one place only: the sign-in page on the public name, in a browser. [O-1] *Proof: T-16.*
- **PD-22. Password rules from the internet.** At least 12 characters, as PW-4 has it; an account with a shorter or empty password gets the same answer as a wrong password. *Proof: T-15.*
- **PD-23. One issuer.** Tokens keep the issuer they have today (`dreamference/accounts/accounts_service.py:68`). The public name is a second address of the same primary, not a second issuer. So a token from home works outside and the other way round. Every link the primary sends to an internet client is built from the public name in the greeting (PD-5), never from the `Host` header. *Proof: T-12, T-19.*
- **PD-24. Sessions.** Tokens from the public name live as at home: an hour for the access token, and a refresh token that lasts until sign-out (AUTH §1). They are listed with "from the internet", the program's name and the last address, and the user or an admin can end each one. A password change, a reset and a bar end them all. [O-6] *Proof: T-14.*

### 6.2 Browser

- **PD-25.** The primary offers Codex's own browser flow: `/oauth/authorize` with an authorization code, PKCE (S256, required) and `state`, then `/oauth/token`. Codex's form is `codex-rs/login/src/server.rs:603`, returning to `http://127.0.0.1:<port>/auth/callback` (`:193`), port 1455 (`:77`). Today the accounts service sends `GET /oauth/authorize` on to the home page's address (`dreamference/accounts/accounts_oauth.py:932-936`) and recognises Forge's client only (`:938-947`); the code exchange exists (`:806`). Three things are new: Codex's client, a page on the public name, and the form post with which that page allows or refuses (PD-27). The current web router accepts `POST /api/auth/login`, `POST /api/auth/authorize` and `POST /api/auth/device`; the consent handler forwards approval internally to `POST /oauth/authorize/approve` (`ragon-rs/web/src/server.rs:1176-1180`, `:3059`). List each public sign-in, approval and refusal submission with its credential context in the dispatch inventory and use those public paths in T-11/T-13. [O-10] *Proof: T-10.*
- **PD-26.** Allowed return addresses are exactly `http://127.0.0.1:<any port>/auth/callback` and `http://localhost:<any port>/auth/callback`. A code works once, for 60 seconds, for the client, the return address and the PKCE value it was made for. A second use ends the session that the first made. The client refuses an answer whose `state` is not the one it sent, and then exchanges no code. *Proof: T-11.*
- **PD-27.** After the password the page shows "Ragon on <computer> wants to sign in as <user>", with Allow and Cancel. Allow is a form post from the page itself, with the page's Origin and a value made for this one transaction. The browser's sign-in is good for this consent only: it opens neither the page, nor a program request, nor another consent. *Proof: T-11, T-42.*
- **PD-28.** The client starts the return listener on loopback only. When there is no browser, or the session is over SSH, it offers the device code instead. *Proof: T-10, T-12.*

### 6.3 Device code

- **PD-29.** The flow of AUTH §5.5 works at the public name, and the page to open is on the public name. Today the primary builds the return address from its home name (`dreamference/accounts/accounts_device.py:273`) and compares it on exchange (`:402`), while the client sends the address it used (`ragon-rs/src/auth/login.rs:396`). So this needs the fix of tracker #6951 first. *Proof: T-12.*
- **PD-30. Starting grants nothing.** Anyone can start a device request, and so can a stranger who sends the code to a user. Starting it, polling it and opening its page give no session, whoever does it.
  - The device page needs a sign-in. It shows the program's name, the reported address it asks from and the time, and warns: "Only continue if you started this yourself."
  - The request is granted only by Allow on that page: a form post from the page itself, with the page's Origin and a value tied to this sign-in and this request. A value from another request or another sign-in is refused.
  - The session is made for the account that pressed Allow, and is given once, to the program that holds the secret half of the request. Until then the program hears "pending".
  - Refuse, 15 minutes without an answer, five wrong attempts on a request (as today, `dreamference/accounts/accounts_device.py:119`) and a second collection all end it without a session.

  *Proof: T-13.*

### 6.4 API key

- **PD-31.** A key in `Authorization: Bearer` or `api-key` works on the paths that §3 gives it. Keys are made in Admin or with `ragon-admin`, shown once and stored as a hash, as today (`dreamference/accounts/accounts_store.py:116-130`, `:1029`, `:1117`). A key in the address is refused and the address is not logged, as today (`dreamference/vllm_server/model_gate_auth.py:195`, `:505`), and here also when sign-in is not enforced at home. *Proof: T-6, T-16.*

---

## 7. What a key may do, limits, lockout and logging

- **PD-41. Two kinds of personal key, and an end date** (D7). When a key is made, the admin chooses *everything its user can do* (R15) or *model requests only*, and may set an end date. A "model requests only" key gets the first row of §3 and nothing else, at home too, and opens no WebSocket. A key past its end date is refused like a revoked one.
  - Today a personal key has neither; scoped admin keys already have an end date in a table of their own (`dreamference/accounts/accounts_store.py:116-119`, `:139-141`). The update adds the two fields to personal keys only. A personal key made before the update stays a full key without an end date. Scoped admin keys, bridges' binding keys and keys of service accounts keep their kind, their limits and their end date, and get no wider.
  - Admin lists each key with its kind, end date, last use and last address, and ends it with one click. Admin proposes *model requests only* when it shows the Codex settings of §1.3.

  *Proof: T-23, T-43.*
- **PD-48. Opening the door shows the keys it affects.** Every personal key that works at home starts to work from the internet when the door opens, which follows from D6. So `enable` and Admin say how many full personal keys without an end date there are, before the admin confirms. Revoked and expired keys, keys of barred, removed or service accounts, binding keys and scoped admin keys are not in that number. [O-5] *Proof: T-23.*
- **PD-42. Ending works at once.** For a marked request every service asks the accounts service itself, each time. The gate does not use its 60-second memory (`dreamference/vllm_server/model_gate_auth.py:29`, `:434`); the Admin API asks each time already (`ragon-rs/web/src/admin/mod.rs:1058-1064`). A revoked or expired key, an ended session and a barred user are refused on the next request.
  - Open answers and WebSockets, model and Work alike, are ended within 5 seconds of the key's or session's end, the account's bar, or the end date passing.
  - If the accounts service cannot be asked, new requests get 503 and open connections end after 30 seconds without an answer.

  [O-11] *Proof: T-24.*
- **PD-43. Limits.** Set in `[limits]` of `web-public.toml` beside the page's, and changeable there. Counters are the page's (`public_limits.rs`); an address is one IPv4 address or one IPv6 /64.

| Limit | Default | Effect |
|---|---|---|
| Connections per address, on the box (today: `remote_public_route.py:91-98`) | 50 open, 100 new in 10 s | closed |
| Wrong, unknown, revoked or expired keys and tokens per address | 20 in 15 minutes | each one is still checked; a further failure answers 429 instead of 401, a valid key from that address works |
| Use of a revoked or expired key | each use | counted for that key and shown in Admin |
| Failed passwords, per account, per address and for the whole listener | the page's table (PUBLIC_WEB §8), one count for page and door together | wait, then lockout of the account's internet sign-in |
| Device codes started per address | 10 in 15 minutes | 429 with `Retry-After` |
| Device requests waiting for an answer, whole door | 200 | 429 with `Retry-After`; the ones already waiting go on |
| Device requests one account allowed and no program collected | 5 | a further Allow is refused until one is collected or ends |
| Wrong device codes per account and per address | 10 in 15 minutes | 429 |
| Requests per key or session | 120 a minute | 429 with `Retry-After` |
| Model turns at once per key or session | 4, and never more than the user's own cap at home | 429 |
| Failed checks on the whole door | 600 a minute | further failures answer 429; valid keys still work |
| Credential checks at the same time | 32 for credentials accepted in the last 24 hours, 32 for all others; 2 seconds of waiting | 503 with `Retry-After`: overload, not a refusal |
| Connections that have not signed in yet | the page's limit for the whole listener (`public_limits.rs:3`) | closed; signed-in ones stay |
| Body before the credential is checked | the listener passes no byte of the body on to a service; 16 KB on the sign-in paths | without a credential 401, whatever the size; 413 on the sign-in paths above 16 KB |
| Body of a model request | 64 MiB on every path of the first row of §3, sent whole or in pieces. Today's 64 MiB in the gate covers only bodies it reads whole (`model_gate_service.py:340-341`), so the listener counts | 413, and nothing reaches the engine after the limit [O-13] |
| Headers, and a pause in a body | 15 s, 60 s | closed |

  *Proof: T-25, T-26.*
- **PD-44. A credential is checked before an address is refused.** Whether an unfamiliar key is wrong is known only after the check. So the order is: count the connection, read the head, check the credential, then decide between serving, 401 and 429. One misconfigured tool, or a stranger behind the same router, cannot shut out the office.
  - The number of checks at once is bounded, in two halves, so that a flood of wrong keys does not take the places of those who worked here before. The memory of accepted credentials only chooses the half; it admits nobody.
  - A lockout touches the internet sign-in only, never the home network.

  *Proof: T-25.*
- **PD-45. Uniform answers.** An unknown, wrong, revoked or expired key gets the same answer, code `invalid_api_key`, in about the same time. The difference is in the log only. The accounts service today returns nothing at all for a revoked key (`dreamference/accounts/accounts_store.py:1124-1134`). It learns to say, inside the primary only, "refused, and this was its reference", so that the use can be counted. A "model requests only" key on another path gets 403 with its own text. *Proof: T-23, T-24.*
- **PD-46. The log.** One line per sign-in, refusal, lockout, revoked-key use and open or close of the door, and one line per model request: time, address, user, key reference, path, status, bytes, duration. Never a key, token, code, password, prompt, answer or query string. Kept where and as long as the page's log (PUBLIC_WEB §9). Admin shows per key: last use, last address, requests, refusals. *Proof: T-27.*
- **PD-47. Restart.** Counters per address and for the whole door, and device requests that wait, are lost when their service restarts; a waiting program is told that its code has expired. Lockouts of accounts, counts of revoked keys and the time of the last good CAA check are kept. *Proof: T-26.*

---

## 8. Clients

- **PD-32. Stock Codex works** with the settings of §1.3: a plain turn, a turn with a tool call, a long session that compacts, and a resumed session. The binary is the vendor's release, unmodified: the release of tag `rust-v0.158.0`, which is the commit this repository pins (`codex/` at `064c6b8c73`). The test takes that released file and compares its checksum with the one the vendor publishes, so the source read here and the program run there belong together. *Proof: T-6.*
- **PD-33. Ragon's terminal** takes `https://<name>` in `ragon login --primary`, and a bare domain that is not a `.local` name. *Proof: T-5, T-10.*
- **PD-34. The desktop app and the IDE extension** take the same address and offer the same three ways. They use the same code of the launcher, not their own. *Proof: T-17, T-18.*
- **PD-35. Trust.** At a public name the client checks the public certificate against the operating system's authorities, and then PD-12 on the same connection. Today it fetches the cluster's authority and trusts only that (`ragon-rs/src/auth/prove.rs:27`), which cannot succeed at a public certificate. A client that already knows the cluster compares and asks nothing. A new client shows the fingerprint and asks once. Without a terminal it needs `--fingerprint`, as at home. The Codex process gets its rule from the launcher per host, as it does for the VPN today (`codex-patches/0047-ragon-pin-only-overlay-host.patch`); for the public name the rule is "a public certificate, and a proven key". *Proof: T-2, T-19.*
- **PD-36. Home and away.** A signed-in client learns the public name from `/ragon/v1/info` and stores it with the cluster's record. It tries the addresses in this order: one named by the user, the home network, the VPN, the public name. It moves between them without a new sign-in and says once which one it uses. It takes a name, or a changed name, only over a connection on which the cluster is proven already, and every use of it passes PD-12. So a wrong name can lead to "not your cluster" and never to a credential sent elsewhere. When the name changes the client says so once and forgets the old one. [O-23] *Proof: T-19.*
- **PD-37. Proxies.** A system proxy may be used for the public name, since the connection is checked end to end. At home and over the VPN the node's address stays excluded from proxies (`NO_PROXY`, REMOTE_ACCESS §16.4). A proxy that replaces certificates is refused with the text of §11, by the launcher and by the Codex process alike. [O-24] *Proof: T-2.*
- **PD-38. An air-gapped client does not dial the public name.** With `/airgapped on` the client uses the home network only and says so. It neither looks the name up nor uses an address of it that it remembers, and it ends a connection to it that is open. *Proof: T-31.*
- **PD-39. No vendor requests from Ragon's clients,** as at home. What stock Codex sends to its vendor is the vendor's program's business. The documentation says so, lists it and gives the vendor's own switches: update check (`check_for_update_on_startup = false`), usage events (`[analytics] enabled = false`), metrics (`[otel] metrics_exporter = "none"`) and plugin lists (`[features] plugins = false`, `remote_plugin = false`, `apps = false`). Reading the pinned source found no single switch for all of them; each of these places has its own (`codex-rs/core/src/config/mod.rs:4052`, `:4392-4394`, `codex-rs/config/src/types.rs:572-586`, `codex-rs/core-plugins/src/startup_sync.rs:23-30`). *Proof: T-17, T-33.*
- **PD-40. Websites.** A page of another site cannot use the door. As at home, the gate answers a browser's cross-site question only for its own page's addresses and the desktop app (AUTH §10; `dreamference/vllm_server/model_gate_service.py:3667`), here with the public name among them, and never with a wildcard. *Proof: T-21.*

### 8.1 The page: what is finished and what changes

PUBLIC_WEB holds for the page in every point not named here.

- **PD-62. What changes for the page.** The CAA records (PD-10), Forge's own name (PD-70), and that its name also serves the door when that is on (PD-4). Its sign-in, sessions, limits, platforms and the rule for an expired certificate stay. *Proof: T-4, T-22, T-36.*
- **PD-63. Its open faults are fixed before the release:** tracker #7188 (certificate), #5400 and #5380 (access log), #4930, #809, and #5399 and #4795 below. Each has its own failing test on its issue, which passes on the release build. A closed issue alone does not count. *Proof: T-38.*
- **PD-64. It works from a network that lets out port 443 only:** sign-in, a question in Ask, a Work task with an approval. *Proof: T-34.*
- **PD-65. Forge works from the internet, on a name of its own** (D14, tracker #5399). A signed-in visitor of the page opens Forge with one click, in a tab of its own, and reads, comments and changes things there as at home. On the public name `/forge/` leads to Forge's name. A page that is on already when this update arrives has no DNS record for that name, no certificate, and no second name on the box. The admin runs `ragon-admin web public enable` once more: it prints the record, checks it, adds the name on the box and asks for the certificate, while the page stays open. Until then `/forge/` says: "Forge is not set up on the internet yet. Your admin does it with: ragon-admin web public enable", and status says which part is missing. *Proof: T-37.*
- **PD-70. Forge's name, its records and its certificate.** The name is `forge.` before the public name and is not a setting.
  - *DNS:* one address record for it, pointing at the same box. `web public enable` prints it with the CAA records and checks that it points there.
  - *CAA:* a certificate authority that finds no CAA record at `forge.node.example` uses those of `node.example`. So the two records of PD-10 cover both names, as long as Forge's name has none of its own and is not an alias for another domain. `enable` and the later checks ask for the records that count for each of the two names, and refuse when they differ from PD-10.
  - *Certificate:* each name has a certificate of its own, from the same ACME account, as the listener does for two names today (`ragon-rs/web/src/public_names.rs:1-11`; an order carries one name, `dreamference/remote/remote_public_acme.py:248`). So a lost record of Forge's name cannot stop the renewal for the page and the API. Forge's certificate follows PD-11, and when it has expired, the page's rule. The owner's words are "the certificate must cover the subdomain"; whether one certificate must carry both names is O-29. [O-29]
  - *Route:* haproxy on the box gets a second server name that leads to the same tunnel port as the public name (one name today, `dreamference/remote/remote_public_route.py:325`); port 80 already passes every name on. The listener on the primary answers requests whose Host is Forge's name with Forge only, and on every other name Forge never answers.
  - Without Forge's record the page and the API open all the same, and status says what is missing.

  *Proof: T-46.*
- **PD-71. Forge cannot act as the page, nor the page as Forge.** Forge's pages carry scripts of their own, which is why they get another origin and the page keeps PW-32 and PW-33 unchanged.
  - *Separate sessions.* The page's cookie belongs to its host alone and is never sent to Forge's name. Forge's name has its own cookie, also with the `__Host-` prefix. A cookie for a wider domain that Forge sends in an answer is removed there. One that a script on Forge's name sets in the browser cannot be prevented: the page and the API ignore it, and the `__Host-` prefix keeps it from replacing the page's session. Keys and access tokens do not work on Forge's name, and Forge's cookie works on neither the page nor the API.
  - *The way in.* Forge's name shows nothing before sign-in and sends the visitor to the page. There a click makes a code for this browser, which works once and for 60 seconds, and Forge's name exchanges it for its own session. That session ends with the page's session, and with everything that ends that one (PD-42, PW-31).
  - *Who the visitor is.* In Forge they are the same person as at home, by their own account. The shortcut that signs a paired device in as Forge's `owner` (`ragon-rs/web/src/forge.rs:49`) is not used here.
  - *Changes on Forge's name* need an `Origin` of exactly that name. Because the two names belong to one domain, a browser counts them as the same site; so the page and the API refuse a request with Forge's `Origin`, give it no cross-site permission, and answer with a header that keeps other origins from loading them (`Cross-Origin-Resource-Policy: same-origin`).
  - *Framing.* Forge's pages may be framed by their own origin only, and the page is not framed by Forge.
  - *Addresses.* Forge writes its links from one root address, the home one (`dreamference/forge/forge_app_ini.py:133`), and its sign-in accepts only return addresses that are registered exactly (`dreamference/accounts/accounts_forgejo_client.py:57`). On Forge's name no link, redirect or form leads to the home name; the home addresses go on working.
  - Strict transport security is set for Forge's name by itself, not through the public name (PW-13 stays).

  *Proof: T-47.*
- **PD-72. Forge follows the page's switch.** [O-27]

  | Page | API | Forge's name |
  |---|---|---|
  | on | off | open to the page's signed-in visitors |
  | on | on | the same |
  | off | on | closed: no certificate is shown, the connection ends |
  | off | off | closed, and the box has no route for it |

  The air gap closes it with the page. The home network's Forge is not touched. `git` over the internet is not offered, as today: the page refuses it behind any proxy (`ragon-rs/web/src/server.rs:1236`). [O-28] *Proof: T-22, T-46.*
- **PD-66. Connecting an App from the page** (tracker #4795, the owner's answer). An account connects Gmail, Drive and Calendar from the public page with the built-in client, by copying a code back:
  1. The person presses Connect. The page opens the vendor's sign-in in a new tab.
  2. After consent the vendor sends the browser to an address on the person's own computer, where nothing answers. The page has said so beforehand and shows a field.
  3. The person copies that address, or the code in it, into the field. The node checks that it belongs to the request this very session started, exchanges it once, and the App is connected.

  The Google service has this field on its own page today, which answers on the node only (`dreamference/chat/gmail_search_service.py:1890`, `:1724`). The public page has the routes but no service behind them (`ragon-rs/web/src/apps_connect.rs:47`, `ragon-rs/web/src/public.rs:575`), so step 1 answers 404. What was pasted is not logged. The started request lives 10 minutes, for one session and one App. The air gap refuses it. No page says "do it at home" in place of this. *Proof: T-37.*
- **PD-67. Sign-in on the page** is the account's password alone, as W0.5 and PW-28 say. *Proof: T-34, T-35.*

---

## 9. The switches

- **PD-49. Two switches.** "Page on the internet" is `ragon-admin web public`, as today. "API on the internet" is `ragon-admin node door public`. Admin, Network shows both, one below the other. Each can be on without the other, each asks for its own confirmation, and turning one off leaves the other as it is, its open connections included. Each switch decides per request about the requests that belong to it, so a connection that a browser or a program keeps open and uses again does not carry an old decision. What follows here is the API's; the page's is PUBLIC_WEB §10, except where PD-74 says both. *Proof: T-22, T-30, T-44.*
- **PD-50. Off by default.** A new or updated node has the door closed: its requests answer 404 where the page is on, and without the page there is no listener and no route. A page that was on before the update stays on; an update opens neither. *Proof: T-30.*
- **PD-51. Opening** needs an admin, at the primary or in Admin; the checks of §1.1; the risk text; and the typed name. The state is one setting beside the page's in the node's own settings (`web-public.toml`, PW-56), which the listener and `ragon-admin` both read. (`[features] public_web` is another thing: it says whether the page's service may be set up on Windows, `dreamference/node/node_settings.py:536`.) *Proof: T-30.*
- **PD-52. Closing.** `disable` takes effect within 5 seconds, measured from outside: no new connection is served, and running answers, WebSockets, unfinished sign-ins and the next request on a connection kept open all end. Sessions made through the door end unless `--keep-sessions` is given; kept sessions work at home and not from outside until the door opens again. The page's open connections, answers and WebSockets go on. Today closing the page removes the tunnel and may restart the listener (`dreamference/remote/remote_public_web_switch.py:61-79`), which would cut the other surface; that is done only when the last of the two closes (PD-74). *Proof: T-32, T-44.*
- **PD-53. Air gap.** `/airgapped on` stands above both switches. Within 5 seconds it closes the door and the page, ends every connection and every internet session of both (also with `--keep-sessions`), and stops the tunnel, renewals, CAA checks and their name lookups. It is written down, so a restart or a reboot opens nothing. `enable` refuses while it is on. Turning the air gap off reopens neither; an admin does that, for each. This is the page's rule PW-55. *Proof: T-31.*
- **PD-54. The egress audit** names the open door as a declared exception, as it does for the page (`dreamference/audit/egress_audit.py:1198`), with the certificate authority and the name servers asked for the CAA records. *Proof: T-31.*
- **PD-55. Removal.** Uninstalling the node closes both and removes the box's routes for the public name and Forge's, the tunnel, the certificates and their account. `disable` of the last switch stops the routes and the tunnel and keeps certificate and account, so that opening again asks for no new one; `--forget` deletes them too, as the page's does (`remote_public_web_switch.py:82-100`). Remote access of the same box goes on through all of this. *Proof: T-32.*
- **PD-74. What the two switches share.** Route, tunnel, listener and certificate belong to "at least one of them is on".
  - *First `enable`, of either:* it sets up what is missing, with both surfaces closed: the route on the box (also when the box was set up for remote access alone, PUBLIC_WEB PW-11), the tunnel, the listener and the certificate. Only when all checks have passed and the admin has confirmed does its own surface open. If a step fails or is interrupted, both stay as they were, what was set up is removed or finished by the next run, and status says which.
  - *Second `enable`:* the shared parts are checked and left running.
  - *`disable`:* closes its own surface. Only the last one stops the shared parts.
  - Two switch commands at once run one after the other. A crash between two steps leads to the more closed state at the next start.
  - The control plane's route for the VPN on the same box is never changed by any of this.

  *Proof: T-44.*
- **PD-73. An unfinished door cannot be opened.** Until every step that decides who gets in and how it closes is in (S-1 and S-3 to S-9), no setting, command or file opens the door on a product build, not even one written by hand: a constant in the code says "not finished", and the listener and `enable` obey it. Before S-9 only the rig builds with the constant changed, and the release check refuses such a build. S-9 turns it over as its last change, when its own tests are green; from then on product and rig are built alike, and what keeps the door closed is its switch (PD-50). *Proof: T-45.*

---

## 10. The risk texts

- **PD-56. Each switch has its own.** The page keeps its text of PUBLIC_WEB §7.1 (PW-67, PW-68). The documentation, `enable` and Admin show the following for the API, word for word. *Proof: T-33.*

> With the API on the internet, anyone can try to sign in to your primary from anywhere. Nothing is refused for coming from the internet. Someone who gets a user's password, a signed-in computer or a full API key can do everything that user can do at home: use the model, and have Full Access on the node (arbitrary commands as the node's user, the user's files and connected Apps). That includes the Work sessions of every other user on the node, which each user can open at home too. With an admin's password or an admin key that includes everything in Admin. A "model requests only" key can use the model and nothing else. There is no second factor. What protects you is long passwords, the limits and lockouts, the log, end dates on keys, and ending keys and sessions you no longer need.
>
> Your relay box cannot read the traffic. It can see who connects, when and how much, and it can stop the traffic.
>
> The CAA records in your domain's DNS keep others from getting a new certificate for its name. A certificate someone got before the records were there works until it expires. Anyone who controls your domain's DNS can remove the records. Protect that account with a second factor.

---

## 11. Failure texts

- **PD-57.** Each case shows exactly this text, in the program or answer named in the second column. Messages of the door to programs are in the `error.message` of the gate's usual error body, with a fixed `error.code`. The HTTP rows below give the expected status, literal `error.code` and `error.message` used by T-28. What stock Codex makes of them on the screen is the vendor's program: T-28 records it for the cases it can meet (a wrong key, too many requests, a body too large, no answer, a certificate that is not valid) and requires only that it stops and shows an error. *Proof: T-28.*

| Case | Where | Text |
|---|---|---|
| No credential | 401 `invalid_api_key`, any client | `Sign in, or set an API key.` |
| Wrong, unknown, revoked or expired key | 401 `invalid_api_key`, any client | `This API key was not accepted. It may be wrong, ended or past its end date. Ask your admin for a new one.` |
| "Model requests only" key on another path | 403 `permission_denied`, any client | `This API key is for model requests only.` |
| Session ended | 401 `invalid_api_key`, Ragon | `Your sign-in has ended. Run: ragon login --primary https://node.example` |
| Too many failures | 429 `rate_limited` | `Too many failed attempts from this network. Try again in 15 minutes.` |
| Too many requests | 429 `rate_limited` | `Too many requests with this key. Try again in <n> seconds.` |
| The key cannot be checked now | 503 `service_unavailable` | `Ragon cannot check your sign-in right now. Try again in a moment.` |
| Body too large | 413 `request_too_large` | `This request is larger than 64 MiB.` |
| Path not offered | 404 `unknown_url` | `Not available from the internet.` |
| Wrong name or password, locked, barred, too short | sign-in page | `That did not work. Check the name and password, or try again later. From the internet a password needs at least 12 characters.` |
| Company account without a password | sign-in page | the same text as above; Admin and the documentation say which ways these accounts have |
| Code expired | client | `The code has expired. Run the sign-in again for a new one.` |
| Browser did not return | client, after 5 minutes | `The browser did not come back. Try again, or sign in with a code.` |
| Name does not resolve | client | `node.example was not found. Check the name and your internet connection.` |
| No answer on 443 | client | `node.example does not answer. The relay box or the primary may be off, or its API is not on the internet.` |
| Certificate not valid for the name, or expired | client | `node.example does not show a valid certificate. Nothing was sent. Ask your admin to check: ragon-admin node door public status` |
| Certificate fine, cluster wrong, or not proven on this connection | client | `node.example is not your cluster (its identity is <fingerprint>). Nothing was sent.` |
| Air gap on, client | client | `The air gap is on, so Ragon does not use node.example. It works on your home network only.` |
| Air gap on, primary | `enable` | `The air gap is on. Turn it off first: type /airgapped off in ragon` |
| No relay box | `enable` | `The API on the internet needs your relay box. Set it up first: ragon-admin remote setup <box>` |
| Name points elsewhere | `enable` | `node.example points to <address>, not to your relay box <address>. Change the DNS record and run this again.` |
| CAA records missing or different | `enable` | `node.example does not have the two CAA records yet. Add them and run this again:` and the records |
| CAA records gone while open | `status`, admin notice | `node.example no longer has the two CAA records. Add them again before <time>, or the API closes:` and the records |
| Forge's record missing | `web public enable`, `status` | `Forge is not reachable from the internet yet. Add this record:  forge.node.example.  A  <address>` |
| Not the primary | `enable` | `Only the primary can put its API on the internet. Run this on <primary>.` |
| Not Linux | `enable` | `The API on the internet needs a primary on Linux in this release.` |

While the door is closed and the page is off, the box has no route for the name and closes the connection. A client then shows "does not answer".

---

## 12. Tests

Two levels. **Rig:** the test suite on a Linux build host, in containers: a box with the real haproxy and sshd, a primary with a stand-in model, a local certificate authority (`scripts/remote_acceptance/public-certificate-pebble.sh` is a start, `tests/test_remote_public_route_real_haproxy.py` runs the real haproxy), and a client whose firewall lets out TCP 443 and name lookups only. **Box:** the same checks once on machines on the internet: a test relay and an outside client on the cloud account of D9, a test domain, and a primary with a real model (`scripts/remote_acceptance/run.sh` is where they go). The real relay box is never used. Today's state is measured: on a network that lets out port 443 only, a client signs in to the VPN and then has no way to the node (tracker #7186). T-5 starts from that reproduction. Every test fails when the function is broken: none replaces the thing it tests by a stand-in. "Refused" in a test always means two things: the answer is the stated one, and nothing happened on the node. "Suite" in the level column is the repository's ordinary test suite.

| # | Test | Level | Proves |
|---|---|---|---|
| T-1 | Record all traffic on the box during a sign-in and a turn with a known marker in the prompt, the answer, the password and the key. None of the markers appears; on port 443 only TLS records do, on port 80 only the challenge. The same search on the primary's side of TLS finds them, so the search works. | Rig, Box | D1, PD-1, PD-2 |
| T-2 | A second certificate for the name, signed by the rig's trusted authority, is put on the box, which opens the traffic itself. Ragon's client refuses it, sends no credential and shows the text. Same with a proxy that replaces certificates. **Then the swap:** the launcher's proof succeeds, and the box presents the second certificate only to the next connection: that of the Codex process, its WebSocket, and a reconnect in the middle of a session. None sends a key, token or prompt. After an honest renewal the same connections are proven again and go on. | Rig | D1, PD-2, PD-12, PD-35, PD-37 |
| T-3 | **The box holds no key that opens the traffic.** List every file, process environment and agent on the box that its administrator can read after setup. Compare the public half of every private key found with the key of the live certificate of each name and with the ACME account's: none is the same. The list names each key that is there and what it is for (the box's own host key, the relay's own certificate). A planted copy of the certificate's key is found, so the search works. During one deployment, without a renewal between observations, record the leaf presented to the T-34 browser and T-5 API client for NAME:443 and assert their DER digests match. | Rig, Box | D1, D11, PD-1, PD-8 |
| T-4 | Certificates, with one name server of the test that the local authority asks too. `enable` refuses with no CAA record, another account's, or a missing wildcard record; opens with the right ones. With them, the authority gives this node its certificate and refuses an order for the name from the box with the box's own account; without them it grants that order, so the record is what stops it. First `enable`, update of a page that is on, and renewal are three runs. Records removed: notice at the first check, `enable` refused, door closed after 72 hours (clock moved, also over a restart), page open. A name server that does not answer: notice, not counted as good. Expired: door closed, page follows its own rule. | Rig | D1, D15, PD-9, PD-10, PD-11, PD-62 |
| T-5 | **A client that can reach port 443 only gets a model answer:** Ragon's terminal signs in and completes a turn. A second check shows that the firewall works: a connection to the relay's port fails. | Rig, Box | D3, D11, PD-4, PD-33 |
| T-6 | **The real stock Codex.** The vendor's released file of PD-32 for the client's system, checksum compared with the vendor's published one, version as printed recorded, with the settings of §1.3 and nothing else: a turn, a tool call with its result, a compaction, a resume. It runs on the client of T-5. With a wrong key the turn stops with an error and no answer. | Rig, Box | D3, PD-31, PD-32 |
| T-7 | `enable` refuses without a relay box, on a node that is not the primary, on a system that is not Linux, and with a name that points elsewhere. Help, settings and documentation of this release offer the user's own relay box only: no project name, no project relay, no service of a third company. | Rig, Suite | D4, D8, PD-3, PD-7 |
| T-8 | **A false inside address.** A public request that claims every `X-Ragon-*` mark and a forged forwarding header gets no rights of this machine. Then the rig's box itself lies in the PROXY header: loopback, the primary's own address, a home address. Each time the request still needs a credential, the closed routes of PD-14 answer 404, Admin treats it as public, and the log has the reported address beside the mark "public". The same three lies against the gate, the accounts service and the Admin API. A malformed greeting, an old one on the public path and one that is too long are refused. | Rig | PD-5 |
| T-9 | The first piece of an answer arrives before the last is made. A stream that is silent for 301 seconds goes on; the test's own client waits 360. A client that leaves stops the turn on the node. An engine that breaks off ends the client's answer with an error instead of silence. | Rig | PD-6 |
| T-10 | **Browser sign-in** with a real browser driven by the test: terminal, page, consent, return, a turn. For two different accounts. Each line of the table in PD-20 gives what it says. | Rig, Box | D2, PD-20, PD-25, PD-28, PD-33 |
| T-11 | Browser sign-in refuses: no or plain PKCE, another return address, a late code, Cancel, an Allow without the page's Origin or with another transaction's value. The client refuses a wrong `state` and sends no code on. A second use of a code is refused and ends the session the first one made. The browser's sign-in does not open the page, a program request or a second consent. | Rig | D2, PD-26, PD-27 |
| T-12 | **Device-code sign-in** on a client without a browser, approved on the public name from another machine; a turn. Every address shown is on the public name, also with a forged `Host`. | Rig, Box | D2, PD-23, PD-28, PD-29 |
| T-13 | **Somebody else's device request.** The test starts a request and does nothing: polling stays "pending" and then "expired", and no session exists. Opening its page without a sign-in, with one but without Allow, and pressing Refuse give none either. An Allow with a value from another request, from another sign-in, or from another site is refused. Allow by the right person gives one session, for that account, to the program that started it; a second collection gives nothing. A late code and five guesses are refused. The page shows program, address, time and warning. | Rig | D2, PD-30 |
| T-14 | Sessions from the internet are listed as such; ending one, a password change and a bar each stop it, its next refresh included. | Rig | D2, PD-24 |
| T-15 | An 11-character, an empty, a wrong and a barred account's password, a company account without one, and an unknown name, give the same answer. A barred account's key, token and refresh token that exist already are refused too. | Rig | D2, PD-20, PD-22 |
| T-16 | **No bare password.** The password grant is refused on the public name and works at home. A recording proxy around every Ragon client during all three sign-ins finds no password sent by a program. API-key sign-in works. | Rig | D2, PD-21, PD-31 |
| T-17 | The desktop app: each of the three ways, then a turn, by its public address. It contacts no other name. | Rig | D3, PD-34, PD-39 |
| T-18 | The IDE extension: the same. | Rig | D3, PD-34 |
| T-19 | A client signed in at home moves to the client network of T-5 and back; no new sign-in, no question; the address order is kept. A new client is asked for the fingerprint once; without a terminal it needs `--fingerprint`. On a fresh client give a different independently obtained expected fingerprint, then the correct one; the first attempt stops before credential delivery and stores no enrollment, and the second succeeds. | Rig | D3, PD-23, PD-35, PD-36 |
| T-20 | The table against the real routers of all four services (PD-14): every handler, with its method and upgrade, has an entry, and answers as it says. A handler added in the test **below a known prefix** makes the test fail and answers 404 from outside. Each closed item of PD-14 answers 404, also with an admin's sign-in where the item says so; the password grant answers 400. | Suite | D6, PD-13, PD-14 |
| T-21 | Without a credential every entry answers as the table says, with `auth_enforce` off and on, for the handlers of the gate, the accounts service and `ragon web`, the upgrade on `/` included, and nothing is done; no answer carries a version or a name; another site gets no cross-site permission, the desktop app does. | Suite | PD-15, PD-16, PD-40 |
| T-22 | The four states of page and door, each with its open and closed requests. In each: `GET /`, the upgrade on `/`, the page's own WebSocket, `POST /` and every path that two entries share; and Forge's name as in PD-72. | Suite | D11, D12, PD-4, PD-17, PD-49, PD-62, PD-72 |
| T-23 | **Limited keys.** A "model requests only" key gets a model answer and 403 on every other request and upgrade, at home and outside; a full key does not. A key works before its end date and is refused after it (clock moved). Ending a key in Admin works. A personal key from a database of the previous release still works as a full key: refused from outside before `enable`, accepted after it, refused after `disable`, and at home all the time. `enable` names the right number in a database that also has revoked, expired, binding, service and admin keys. | Rig | D7, PD-41, PD-45, PD-48 |
| T-24 | **A revoked key** is refused on the next request, and its use is counted under its reference. For each of revoked key, ended session, barred account and passed end date (clock moved): a running model answer, an idle Work WebSocket and a busy one end within 5 seconds. With the accounts service stopped: new requests 503, open ones ended after 30 seconds, none served. | Rig | D7, PD-42, PD-45 |
| T-25 | **A wrong key** is refused and counted; the 21st gets 429. From that same address a valid key **that was never seen before** works, and so do 30 at once while wrong keys keep coming. With the slow check of the test all places are taken: 503, not 401. Many addresses against one account lock that account from the internet and not at home; the limit of the whole door holds when the box reports a new address each time. The answers for wrong, unknown, revoked and expired are the same byte for byte. | Rig | PD-18, PD-43, PD-44 |
| T-26 | Each row of the limits table at its edge, among them the waiting device requests. A large body without a credential gets 401 and no byte of it reaches a service; a body above 64 MiB gets 413 on every path of the first row of §3, with a stated length and in pieces. What survives a restart is as PD-47 says. | Suite | PD-43, PD-47 |
| T-27 | After T-5 to T-25 the logs are searched for every key, token, code, password and prompt used. None is there; each refusal has its line. | Rig | PD-46 |
| T-28 | Every row of §11 is produced where its second column says and compared word for word, with status and `error.code` for the answers to programs. For stock Codex: the cases named in PD-57 are produced, its output is recorded with its version, and it stops with an error each time. | Rig | PD-57 |
| T-29 | **The same as at home.** One account does a list of actions at home and then outside: a turn, a Work task on the node with an approval, its own keys and sessions; an admin also makes a user and a key. The results are the same. A second user tries in both places what their own rights do not allow: another's keys, another's paired computer, an Admin action. They are refused in both. In both places they can attach to the first user's session on the node, which is the rule today (O-4); with the other answer to O-4 this line turns round for the outside. | Rig, Box | D6, PD-13 |
| T-30 | A new install and an update from 0.9.12 have the door closed; a page that was open stays open, one that was closed stays closed. Opening one does not open the other, and needs an admin and the typed name. | Rig | D12, PD-49, PD-50, PD-51 |
| T-31 | **The air gap closes both:** with a model stream, a Work WebSocket, a page session and Forge open, `/airgapped on` ends each within 5 seconds, measured outside. Internet sessions are gone. `enable` of either refuses, also after a restart; off reopens neither. No renewal, CAA check or name lookup is tried. The audit names the door while it is open. A client with its air gap on makes no lookup of the name, and no connection to the address it remembers. | Rig, Box | PD-38, PD-53, PD-54 |
| T-32 | `disable`: within 5 seconds, measured outside, a running answer, a WebSocket, a waiting sign-in and the next request on a kept connection end; the same again with `--keep-sessions`, where the session still works at home. With the page on, its stream and WebSocket go on without a break. After the last `disable` the name is closed on the box and certificate and account are kept; after `--forget` and after uninstall no certificate, account, route or tunnel is left, and remote access still works. | Rig | PD-52, PD-55 |
| T-33 | The documentation has the API's risk text, the page's, the table of §5 and the vendor note word for word; each `enable` prints its own risk text. | Suite | D6, D12, PD-19, PD-39, PD-56 |
| T-34 | **The page from a network with port 443 only.** On the client of T-5 a real browser opens `https://NAME`, signs in with a password, gets an answer in Ask and finishes a Work task with an approval. | Rig, Box | D10, D11, D13, PD-4, PD-64, PD-67 |
| T-35 | The page's sign-in asks for a name and a password and nothing more, and an account has no setting for a second factor. | Suite | D13, PD-67 |
| T-36 | The existing tests of the public page (`ragon-rs/web/tests/public.rs` and the files beside it) pass with the door on and off. | Suite | D10, PD-62 |
| T-37 | From a signed-in public page, each to its end. **Forge:** open it with one click, read a repository, write a comment, change a setting. **Apps:** For each of Gmail, Drive and Calendar, complete the paste-back flow and verify an Ask result from that App. The flow is: start, consent at a stand-in for the vendor, paste the address back. Refused: a code of another session, of another App, a used and a late one, and with the air gap on. Never a blocked page, a 404 or a sentence in place of the function. | Rig, Box | D10, D14, PD-65, PD-66 |
| T-38 | The release check for 0.9.13 stops while one of the issues of PD-63 is open, or while its named test has no pass on the release build. | Suite | D10, PD-63 |
| T-42 | **Credentials crossed over,** each way: the page's cookie alone on a program's read, write and upgrade; a good key, and a good token, alone on a page read, change and upgrade; the consent's sign-in on both; a good key with another site's `Origin` on a real POST, without a question before it. All refused, and nothing was done. **Mixed.** On a program's request: a good key with the page's cookie, a key beside a different token, and one credential given twice are each 401, and nothing was done. On a page's request: a good key beside the page's cookie is removed and gives nothing, so the answer is the one the cookie alone gets, and a key beside an ended cookie is refused. A native program's POST without `Origin` and with a good key works. | Suite | PD-27, PD-68 |
| T-43 | **No new rights.** A database of the previous release with one key of each kind (personal, an admin's personal, scoped admin, expired scoped admin, binding, service), and sign-ins made for the terminal and for the page. Each tries a model request, a Work session, a listed Admin action, one not on its list and a risky one, at home and outside. The two results are the same for each, and as PD-69 says. A barred account's and a removed account's keys are refused. | Rig | D6, PD-41, PD-69 |
| T-44 | **The switches in motion.** First `enable` of each switch on a box that has remote access alone. Broken off after each step in turn, and the primary restarted there: nothing is open, and the next run finishes. Page on, then door, then off in both orders, with a stream and a WebSocket open on the other each time: they are not cut. With both switches on, disable the page alone and measure from the client that its stream, WebSocket and next page request on a reused connection stop within five seconds while the API stream and upgrade continue. Two commands at once. The VPN's control plane answers all the time. | Rig | D12, PD-49, PD-52, PD-74 |
| T-45 | A product build with the constant of PD-73 unset: `enable` refuses, and with the setting written by hand, alone and beside an open page, every program request answers 404 from outside. The release check refuses a build made with the rig's constant. So it stands until S-9. S-9 changes the test in the same commit: a product build says "finished", and with no setting written every program request still answers 404. | Suite | PD-73 |
| T-46 | **Forge's name.** `web public enable` prints its record, sees a missing and a wrong one, and opens the page without it. Under the current O-29 assumption the authority issues a separate certificate for each name to the node's account. It refuses the box's own account for both. A CAA record put on Forge's name that allows more is noticed. Renewal of one name goes on while the other's fails. The box passes both names on and no third. With a page that was on before the update: `/forge/` shows its sentence, a second `enable` adds record, name on the box and certificate, and a stream open on the page runs on through it. In the four states of PD-72, under the air gap and after `disable`, Forge's name answers as the table says. `git clone` from outside is refused. | Rig | D14, PD-70, PD-72 |
| T-47 | **Forge kept apart,** in a real browser. A script planted in a page on Forge's name tries to read the page, to post to it, to open its WebSocket, to call the API and to frame the page: each fails. It also sets cookies for the whole domain, with the names of the page's own among them: the page's session and its session value stay what they were, and no answer of the page or the API changes. The page's cookie, a key and a token do not open Forge's name; Forge's cookie opens neither page nor API. The way-in code works once, in the browser that asked, for 60 seconds. Ending the page's session ends Forge's. Visitor A is A in Forge and never `owner`. No link, redirect or form on the pages visited leads to the home name. | Rig | D14, PD-71 |
| T-41 | The Box run keeps a written list: every machine, account, key and file it put there and took away, made by the script that did it. Before, during and after the run the cloud machines are searched: what is there is on the list, and the list has only what PD-61 allows. A search for every account name of the team's primary finds nothing. The machines and addresses the run contacted are recorded at the test network's edge, and the real relay box is not among them. The test account and its keys are ended. | Box | D9, PD-61 |
| T-40 | The release check for 0.9.13 stops when a test of this table has no passing receipt at a level it is listed for, Suite, Rig or Box. A receipt names the test, the SHA-256 of the Ragon release file, that of the client's file, the machines' roles and the time. The check is tried with one receipt missing, one of an earlier build, one that failed and one for another client file: it stops each time. The checker accepts a complete green fixture set for this release, including a fixture for T-40; each negative case starts with that set and changes one item. | Suite | D5, PD-60 |

- **PD-60. Gate.** 0.9.13 is not released until every test of this table has passed on the release build at each level it is listed for, and no issue of PD-63 is open. Passing on the machines at the cloud account does not stand in for a failed or missing Rig or Suite test. *Proof: T-40.*
- **PD-61. Test machines** (D9). The account is the owner's, for these tests alone. On it may be: the machines' own host keys; what every relay box holds for its service (the tunnel's public key, the relay's own certificate and key), made for this test deployment; and on the outside client one throw-away account with its key on a test primary, ended the same day. Nothing of a person's or of the team's is put there, and the script that sets the machines up can reach no such secret: it runs without the team's sign-ins in its environment. The real relay box is not in its list of addresses. [O-19] *Proof: T-41.*

Every step adds `runs/<issue>.sh` for its tests, which needs no person.

---

## 13. The build, in steps that land alone

Sizes are agent-days, estimated and not measured, and include the tests. Nothing opens the door on a product build before S-9 (PD-73), so each step can land without changing anything for users. Forge and the connecting of Apps (S-12, S-13) belong to the page's switch and reach users when they land.

| Step | What | Requirements | Tests | Needs | Size |
|---|---|---|---|---|---|
| S-1 | CAA records: print, check at `enable` and by the timer, 72 hours; for the page too | PD-8 to PD-11 | T-4 | – | 1.5 |
| S-2 | The rig: box, primary, local authority with its name server, client with 443 only, a box that lies | – | the firewall check of T-5 | – | 2 |
| S-3 | The way through: the table of requests and its dispatch; the mark and the new greeting in gate, accounts service and Admin; a credential always; the Admin API and the Work WebSocket with a program's credential; the proof endpoint of PD-12; the constant | PD-1, PD-2, PD-4 to PD-6, PD-13 to PD-17, PD-40, PD-68, PD-69, PD-73 | T-1, T-3, T-8, T-9, T-20, T-21, T-42, T-45 | S-2; O-25 for the Admin part | 5 |
| S-4 | API keys: "model requests only", end date, every kind of old key kept as it is, immediate ending, Admin and the Codex settings text; **stock Codex works from here, on the rig** | PD-31, PD-32, PD-41, PD-42, PD-45, PD-48 | T-6, T-23, T-24, T-43 | S-3 | 3.5 |
| S-5 | Limits, order of checks, lockout, log | PD-18, PD-43, PD-44, PD-46, PD-47 | T-25 to T-27 | S-4 | 2.5 |
| S-6 | Ragon's terminal by domain: trust and proof on each connection, the Codex process included; order of addresses; API-key sign-in | PD-12, PD-23, PD-33, PD-35 to PD-38 | T-2, T-5, T-19 | S-3 | 4 |
| S-7 | The sign-in page for every account; device code at the public name | PD-20 to PD-22, PD-24, PD-29, PD-30 | T-12 to T-15 | S-5, S-6, tracker #6951 | 2.5 |
| S-8 | Browser sign-in: authorize, consent, the client's return listener | PD-25 to PD-28 | T-10, T-11, T-16 | S-7 | 3 |
| S-9 | The two switches and what they share: `enable`, `status`, `disable`, Admin, air gap, audit, removal, risk and failure texts, documentation; last of all the constant | PD-3, PD-7, PD-19, PD-39, PD-49 to PD-57, PD-74 | T-7, T-22, T-28, T-30 to T-33, T-44 | S-1, S-3 to S-8, S-13 | 4 |
| S-10 | Desktop app and IDE extension: address field and the three ways | PD-34 | T-17, T-18 | S-8 | 3 |
| S-11 | The Box tests on the machines of D9, the receipts and the release check, a security review by someone who wrote none of it | PD-60, PD-61 | every "Box" test, T-29, T-40, T-41 | S-1 to S-10, S-12, S-13 | 3 |
| S-12 | The page: its open faults, connecting Apps, and its test from a network with port 443 only | PD-62 to PD-64, PD-66, PD-67 | T-34 to T-36, T-38, the App part of T-37 | S-1 for #7188; S-2 for T-34 | 4 |
| S-13 | Forge on its own name: records, certificate, route, sessions, way in | PD-65, PD-70 to PD-72 | T-46, T-47, the Forge part of T-37 | S-1, S-2, S-3 | 3.5 |

S-9 is the only step that lets a user open the door, and it needs every step that decides who gets in.

**Which step owns which file.** Several steps change the same files. They do it in the order given, one after the other; a step does not begin on a shared file before the one ahead has landed. Files found later are added here by the step that finds them.

| Files | Order |
|---|---|
| `dreamference/remote/remote_public_web_domain.py`, `remote_public_web_timer.py`, `remote_public_web_enable.py`, `remote_public_acme.py` and their fixtures | S-1, then the warnings of tracker #7206, then S-13, then S-9 |
| `dreamference/remote/remote_public_route.py`, `remote_public_web_tunnel.py` | S-13 (second name), then S-9 (route from a box with remote access alone) |
| `dreamference/remote/remote_public_web_switch.py`, `remote_public_web_settings.py`, `dreamference/audit/egress_audit.py` | S-9 |
| `ragon-rs/web/src/public.rs`, `public_serve.rs` | S-3, then S-13, then S-9 |
| `ragon-rs/web/src/public_wiring.rs`, `public_names.rs` | S-3, then S-13, then S-9 |
| `ragon-rs/web/src/public_front.rs`, `public_signin.rs` | S-12 (Apps), then S-13 (way in), then S-7, then S-8 |
| `ragon-rs/web/src/public_limits.rs`, `public_log.rs`, `public_journal.rs` | S-12 (#5400, #5380), then S-5 |
| `ragon-rs/web/src/admin/mod.rs` | S-3, then S-4 (the key pages), then S-9 (the switch) |
| `ragon-rs/web/src/forge.rs`, `dreamference/forge/*` | S-13 |
| `ragon-rs/web/src/apps_connect.rs`, `dreamference/chat/gmail_search_service.py` | S-12 |
| `dreamference/vllm_server/model_gate_door.py`, `model_gate_service.py` | S-3, then S-4, then S-5 |
| `dreamference/vllm_server/model_gate_auth.py`, `dreamference/accounts/accounts_store.py` | S-3 (the check for marked requests), then S-4 (kinds of key, ending), then S-5 (order of checks, counting) |
| `dreamference/accounts/accounts_oauth.py`, `accounts_device.py`, `accounts_service.py` | S-3 (the mark), then S-7, then S-8 |
| `ragon-rs/src/auth/prove.rs`, `pin.rs`, `login.rs`, `screen.rs`, `signin_rpc.rs`; `codex-patches/` | S-6, then S-7, then S-8 |
| `desktop/shared/login.ts`, `desktop/electron/src/primary.ts`, `primary-trust.ts`, `account.ts`, `admin-connection.ts`; `ide/vscode/src/account.ts`; `ide/jetbrains/…/ide/AppServerSession.kt` | S-10 |

S-3 begins by writing down, in one commit, what the others build on: the form of the greeting, the entry of the table, the answer of the proof endpoint, and the fields of a checked credential (account, kind of key, upper limit, end date, reference). After that commit a change to one of them is agreed with the steps that use it.

Some tests run in parts, so that each step lands with what exists then. The step in the table above owns the whole test; the parts are:

- T-4 uses the page's `enable` in S-1; its part about the door closing runs in S-9.
- T-1 signs in with an API key in S-3, and with a password in S-8.
- T-19 moves between the networks with an API key in S-6, and with a sign-in in S-8.
- T-22 is a test of the dispatch alone in S-3, with Forge in S-13, and of the real switches in S-9.
- T-23 uses the rig's build until S-9; there it checks the number `enable` shows and "before, after, disabled".
- T-27 searches the logs of the tests that exist in S-5, and all of them in S-11.
- T-28 checks each client text in the step that builds it (S-6 to S-8, S-10), and the primary's in S-9.
- T-29 compares with API keys in S-3; the whole list runs in S-11.
- T-42 tries the page's cookie against keys in S-3; the consent's sign-in is added in S-7 and S-8.
- S-3 runs T-43 on current credential classes; S-4 owns the final T-43 and runs the same matrix after migrating a previous-release database.
- T-16 covers the terminal in S-8, the desktop app and the IDE extension in S-10.
- T-31 and T-32 include Forge because S-13 lands before S-9.

**If time is short,** the order is: the page (S-1, S-12, S-13) and the API with keys and stock Codex (S-2 to S-5) first, then Ragon's clients by domain (S-6 to S-8, S-10). The door stays closed until S-9, and S-9 waits for the sign-in steps. Opening it with API keys alone, or leaving a client out of 0.9.13, is the owner's decision and needs a shorter S-9.

Together 41.5 agent-days. The version before the review said 31.5; what came on top is Forge on its own name, the table per handler, the mark in three services, the proof on each connection, old kinds of key, and the switches in motion. S-1, S-2 and then S-4 beside S-6 can run at the same time, and S-12 beside all of them. The longest chain is S-2, S-3, S-4, S-5, S-7, S-8, S-9, S-11: 25.5 agent-days.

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

Every place where this text differs from an earlier spec or ruling, or where the rulings leave a choice. **None is decided here.** The last column is what this text assumes until the owner answers. O-20 (Forge) and O-21 (connecting Apps) were answered on 2027-01-01 and are D14 and part of D10 now; how a failed renewal is handled is D15.

| # | The earlier text | This text | Assumed until answered |
|---|---|---|---|
| O-1 | W0.5: "Sign-in in the first release is password only, no second factor". PW-59: "From the internet the account's password is the only way in (PW-28)". AUTH §5.4: the terminal's answer "goes to the primary as an OAuth2 password grant". | D2: browser, device code and API key; "No program sends a bare password" (PD-21). A person still types the password, on the sign-in page in the browser. There is still no second factor; it comes in 0.9.14 (D13). | The page keeps W0.5. Programs follow D2. |
| O-2 | The page today serves one account (`ragon-rs/web/src/public_front.rs:7`, `docs/nodes/public-page.md:71`). W0.2: "Users are the accounts on the primary node." | Every account that is not barred can use the door (PD-20). The page goes on serving its one account. | Every account at the door. An admin can bar each one. |
| O-3 | W0.16: "Nothing is refused from the internet to a signed-in user by reason of coming from the internet: the admin pages, Full Access and "never ask", connecting Apps and pairing new devices all work from the public page". D6 says the same for the door. | A few things stay closed: the password grant, the first account, creating an account without an admin, and the requests of other nodes (PD-14). AUTH §5.6 gives `POST /ragon/v1/users` to "anyone" at home; PW-2 already closes it on the page. None of them is an action of a signed-in account, so this text reads D6 and W0.16 as kept. | Closed. |
| O-4 | W0.3: "Scope is chat and work". PUBLIC_WEB §14 puts out of scope: "A public API for tools (the page's own routes are not a supported API; the model API stays on the gate)". REMOTE_SESSIONS §6: "Every signed-in user may attach to every session. A per-owner rule is a 3.0 item." | **Today, at home,** anyone with a valid sign-in or key can attach to the node's shared server, whose sessions are open to every user (`model_gate_service.py:31-35`, `REMOTE_SESSIONS:476-477`); a computer that is paired with the primary can be driven only by the account it belongs to (`model_gate_control_access.py:143-149`). **With the door open,** somebody outside who holds one eligible full personal key, or one user's sign-in, reaches the sessions of every user on that node, those where commands run included, under the same approvals and the same rule for paired computers. | As D6 says: the same as at home. Other answer: from outside only one's own sessions, which would bring the 3.0 item forward; not in the sizes of §13. |
| O-5 | R15: "Other tools use the same door with an API key made in Admin. [A37] A key can do everything its user can do. [A94]" | D7 adds limited keys and keeps R15. **What is left:** a personal key that somebody made earlier for use at home works from the internet, with all its user's rights and without an end date, from the moment the door opens, without anyone having chosen that for this key. This holds for personal keys only: scoped admin keys, binding keys and keys of service accounts get nothing new (PD-69). `enable` says how many it concerns (PD-48). | They work, as D6 says. Other answer: old keys stay home keys until an admin allows each one; about half a day more in S-4. |
| O-6 | W0.14: "12 hours idle, 14 days at most (PW-30)" for sessions from the internet. AUTH §1: "the refresh token never expires". | A program signed in from outside stays signed in until sign-out, as at home and as Codex does (PD-24). | As at home. Other answer: 14 days, then sign in again. |
| O-7 | OP23: the key "stays optional while there are no nodes". AUTH §10: without a credential in 0.9.9's mode "served, logged as `user=-`". PW-34: before sign-in "every other route answer[s] status 401". | On the public name a credential is always needed, also for the list of models (PD-15). A few sign-in paths and the cluster proof must be open, which PW-34 does not foresee. At home nothing changes. | Always needed. |
| O-8 | PW-8: a box that is taken over "cannot present a forged page because it holds no key of the name". PW-21: "The certificate is issued by the HTTP challenge through the box's port 80 route". W0.13: no DNS challenge. | The HTTP challenge stays. The user must also add two CAA records by hand, for the page too, because holding no key is not enough by itself: the box could get a certificate of its own (PD-10). The records stop new certificates only, and while they are missing the door stays open for up to 72 hours (PD-11). Some DNS hosts do not offer CAA; such a domain cannot be used for the door. | Required for the door, closed after 72 hours without them. A page that is already on gets a notice, and is not closed. |
| O-9 | W0.12: "An expired certificate keeps serving (the owner's choice)". | The door closes on an expired certificate. Programs refuse it in any case, and a closed door gives a clearer message (PD-11). The page keeps W0.12. | Door closes, page stays. |
| O-10 | AUTH §5.4: the authorization code is "For two callers only: the Forgejo client registered by `ragon-admin` (§14.2), and a code the device page approved for Codex's device client (§5.5)". AUTH §5.4 also calls Codex's browser flow "the replaced browser flow". | A third caller: Codex's browser flow comes back (PD-25). | It works at home as well, as one more choice. The terminal's username and password screen stays at home. |
| O-11 | AUTH §7 and §10: an answer about a key or token "is kept 60 s". | No such memory on the public name: a revoked key is refused at once (PD-42). At home it stays 60 seconds. | At once from outside. |
| O-12 | W0.15: "Every node platform serves the public page", primaries on Windows and macOS included (the later ruling that REMOTE_SESSIONS:487 names). R7: "In the MVP a cluster's primary runs on Linux (DGX Spark)." | The door needs a primary on Linux in 0.9.13 (PD-7). It hands connections over by a Unix socket, which the gate has on every system but Windows (`model_gate_door.py:13`); macOS is left out to keep the first stage small, not because it cannot work. | Linux. Windows and macOS later. |
| O-13 | PUBLIC_WEB §8: "Request body (JSON) 1 MB", "API requests per signed-in session 120 per minute". | 64 MiB for a model request, as at home, because pictures and long sessions are sent whole. The 120 a minute stay, now per key too (PD-43). | 64 MiB after the credential is checked. |
| O-14 | W0.6: "Both address kinds: a free name from the project … by default, the user's own domain as an option". | D4: the user's own domain only, in the first release. | D4 for the door. W0.6 stays for the page. |
| O-15 | REMOTE_ACCESS §2, "Why the relay is not on 443": "The relay would need a second DNS name to share the port". Since §15.5 the relay has a second name. | The VPN relay on 443 is not built; the public door takes its place in 0.9.13 (§14). | Not built, stays on the tracker. |
| O-16 | R16: "Remote access enters only at the primary. [A39]" REMOTE_ACCESS §1: "Enrolment happens on the trusted LAN, or not at all. A client is admitted to the overlay only while it stands next to the node". | R16 holds: only the primary is reachable. But a computer that was never at home can now start to use the primary by name and sign-in alone. It does not join the VPN. | As D3 says. |
| O-17 | R12: "The certificate comes from the primary's own authority." R13: "A client trusts the primary's certificate on first connect and remembers it. [A17] The MVP adds no further work or tests against impostors. [A55]" AUTH §6: Codex's HTTP clients "trust it alone through `CODEX_CA_CERTIFICATE`", it being the cluster's authority. | On the public name the certificate comes from a public authority, which the clients must trust there (PD-35), and Ragon's clients also check the cluster's identity, with tests against an impostor on every connection (PD-12, T-2). | As written; about 2 of the 41.5 days. |
| O-18 | AUTH §19 puts "rate limits on the token route, account creation, the device and pairing routes" on the 3.0 list (some came forward with company sign-in in 0.9.11). | The limits of §7 and a security review (S-11) are part of this gate in 0.9.13. | Part of the gate. |
| O-19 | D9: "No sign-in, token or key of ours on it" (the cloud test account). D3 and D6 need an outside client that signs in and gets an answer. | The outside client there uses a throw-away account on a test primary, ended the same day (PD-61). This text reads "of ours" as: of the team or of a person. A relay cannot run without a key and a certificate of its own; those are made for this test deployment. | Throw-away account, and the test relay's own service keys. Other answer: the outside client runs elsewhere, and the account holds the relay only. |
| O-22 | R14: "Other tools use the model API at `https://NAME/v1`. The old model port on the primary answers on loopback only. [A93]" | Kept. The public name is a second NAME for the same API; the old port stays as it is. NAME at home and NAME outside are two addresses with two certificates. | Kept. |
| O-23 | REMOTE_ACCESS §16.1: "The name used is always the remembered one, never the name a peer reports about itself in `/ragon/v1/info`". | A client learns the public name, and a change of it, from that very answer, because a person at home should not have to type it (PD-36). It believes it only from a cluster that is proven already, and proves the cluster again at the new name. | Taken from a proven cluster. Other answer: the person types or confirms the name on each computer. |
| O-24 | REMOTE_ACCESS §16.4: the launcher puts the node's address in `NO_PROXY`. | The public name may go through a system proxy, since many offices have no other way out (PD-37). The proxy then sees what the box sees: name, times and amounts. At home and over the VPN nothing changes. | Allowed. Other answer: direct connections only, and no use in such offices. |
| O-25 | Admin takes a sign-in only when it was made for the page (`ragon-rs/web/src/admin/mod.rs:1364`; ADMIN_REST_API: "live role and `ragon-web` audience"). The desktop app gets one by asking for the account's password on its Admin page (`desktop/electron/src/admin-connection.ts`). D2: no program sends a bare password. D6: Admin is open from outside. | The three cannot all hold for the desktop app from outside. Ways: (a) its Admin opens the browser sign-in of §6.2 and receives a sign-in made for Admin, which the consent page names; (b) Admin also takes the ordinary sign-in of a terminal or app, which a command in the sandbox may be able to read; (c) from outside only an admin key, or the page. | (a). An admin key works in any case. The Admin part of S-3 waits for the answer. |
| O-26 | D2 and PD-20: every account can sign in. ENTERPRISE_AUTH: a company account may have no password. PW-28: on the page "password only". | Such an account cannot use the browser sign-in of §6.2, and can allow a device code only at home. From outside it has API keys (PD-20). A way through the company's own sign-in page is a step of its own, without a size. | As written for 0.9.13. |
| O-27 | D12 names two switches, page and API. D14 gives Forge its own name and does not say which switch opens it. PW-36: what an account does on the page at home it does on the public page. | Forge is a part of the page and follows its switch; the API's switch alone does not open it (PD-72). | The page's switch. Other answers: either of the two, or a third switch. |
| O-28 | D6: "the same account does at home". At home `git` reaches Forge; from the public page it is refused today (`ragon-rs/web/src/server.rs:1236`). | `git clone`, `fetch` and `push` at Forge's public name stay closed (PD-72). Programs would send Forge's own password or token there, which D2 does not foresee. | Closed in 0.9.13. |
| O-29 | Tracker #5399: "The certificate must cover the subdomain." D11: "one certificate" for page and API. | It can be one certificate with both names, or one for each (PD-70). With one, a missing or wrong record of Forge's name stops issuing and renewal for the page and the API too. With two, Forge can fail alone; there are two to renew. | One for each name. Other answer: one certificate with both names; PD-8, PD-70 and T-46 change, and the order then carries two names. |

---

## 16. Still open, and who closes it

Facts and choices this text does not settle. None blocks S-1 to S-3. The Admin part of S-3 waits for O-25.

1. **What stock Codex sends to its vendor in practice.** The list in PD-39 comes from reading the pinned source, not from a recording. S-4 records a run and corrects the list.
2. **Whether every answer of our gate suits stock Codex.** By reading, the streamed `/v1/responses` fits and no further route is needed: Codex shortens long sessions with ordinary requests (`codex-rs/core/src/tasks/compact.rs:30-63`), and an explicit `base_url` skips the model list, so the model id must be in the settings. The gate has no WebSocket for `/v1/responses`; Codex does not use one unless told to. 429 is not retried (`codex-rs/model-provider-info/src/lib.rs:441-447`); what its screen then says does not follow from that and is recorded by T-28. Nothing of this has been run; T-6 does. A difference found there is fixed in the gate.
3. **Stock Codex with browser or device code.** D3 asks for an API key only. In the pinned version the browser sign-in always goes to the vendor; the device-code sign-in has a hidden option for another address (`codex-rs/cli/src/main.rs:524-534`). Not promised and not tested here.
4. **Company sign-in** (ENTERPRISE_AUTH) through the public name has no step and no size (O-26).
5. **The desktop app's and the IDE extensions' address field.** S-10 starts at the files named in §13: the app's primary is in `desktop/electron/src/primary.ts`. Nobody has yet followed each place where these programs open a connection of their own; PD-12 needs that list, and S-6 makes it before S-10 begins.
6. **Network addresses in the log** are personal data in some countries. The page's retention time is used; nobody has checked it for users who are not family or staff.
7. **Real traffic and the box's limit of 50 connections per address.** An office behind one address may reach it. S-11 measures; the number is a setting.
8. **A free project name** (W0.6) and Forge. PD-70 is written for the user's own domain. Whether a project name gets a second name under it is for the stage that builds project names.
9. **A test domain and the cloud account.** The Box tests need both, and only the owner can provide them (D9). Until then the other steps are proven on the rig, and S-11 waits.
10. **How Forge's sign-in is completed at its new name.** Forge builds the return address from its home address, and only registered addresses are accepted (PD-71). Either the new one is registered and the address is rewritten on the way, or the node completes that sign-in itself. S-13 begins by trying both on the rig; neither has been run.
11. **The vendor's sign-in and the built-in client.** That the vendor still sends the browser to an address on the person's own computer, so that it can be copied, is how the node's own page works today. It has not been tried from the public page. T-37 proves our side with a stand-in, with no person involved. A run with the vendor's real sign-in needs a person and an account at the vendor, which D9 keeps off the test machines; who does it, for which Apps, and whether the release waits for it is the owner's to say.
