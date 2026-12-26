# Official Admin REST API for 0.9.11

**Release gate, design preview.** Every node function exposed by the shipped Admin UI and its Ask Ragon box goes through the documented API. An alternative UI gets the same operations, policy decisions and outcomes for the same caller and target. The target node runs the local `ragon-admin` command behind each administrative operation. The CLI remains the single implementation. Every node-to-node command uses the target node's official Admin API and a node-to-node Admin key, with SSH retained as a fallback under the rules below. Local CLI use keeps its current behaviour.

**Decisions of 16 December.** Ship on the existing Admin listener wherever Admin is enabled. Reuse existing keys with read, operate and admin scopes. Permit destructive calls with an admin-scoped key and explicit target confirmation, and audit the key's name. Publish English documentation and two tested five-function examples. The contract is explicitly **unstable until after 1.0**. The 09:39 UTC rulings require plain read resources plus catalogue-generated named actions, one warm read-only worker per node, a fresh process for every change, and working Windows and macOS Admin runners. A runner gap on either platform holds 0.9.11. The remaining owner questions below have proposed defaults.

### What changes for a client

A caller selects a stable node ID, makes a typed request, and receives JSON, an operation receipt or a documented download. For example, on a configured backup destination, `POST /api/admin/v1/nodes/{nodeId}/backups:now` with `{"nodes":["node-a"]}` and an idempotency key starts one backup. Its caller can disconnect, recover the same operation ID, read progress and request cancellation. An alternative UI never needs the shipped JavaScript, the primary's filesystem, SSH, a local helper or a command-string endpoint. [English reference and runnable clients](../docs/reference/admin-rest.md) · [OpenAPI design preview](../docs/reference/admin-rest-v1.openapi.json).

### Audit evidence and boundaries

The capture inventory has 71 screen sets and 284 pictures. Each row below identifies a control's code path, including failed, grey and local-only controls. The capture is of the 0.9.10 surface and records 190 check failures across the pictures. Unwired-component and stylesheet fixes have separate owners; the route gate rechecks their final controls before the cut. The source baseline for this design is main at `d70a21816`; the 0.9.11 comparison at `a252f18ad` adds primary feedback and six owner-only messenger group forms. Do not infer a working server function from a screenshot, mock fixture or catalogue entry. The register covers all 230 main entries plus those six release entries. A consumer queries the selected node's capabilities to discover what is actually implemented there.

| Evidence | What it establishes |
|---|---|
| [Shared shell](../desktop/ui/src/admin/AdminShell.tsx), [browser transport](../desktop/ui/src/admin/production.ts), [role probe](../desktop/ui/src/admin/transport.ts) | The area registry, mounted components and disabled fallbacks, browser POST aliases, per-session job map and source capability probe. The mock transport can present actions that production does not register. |
| [Area implementations](../desktop/ui/src/admin/pages), [confirmation](../desktop/ui/src/admin/ActionForm.tsx), [desktop forwarder](../desktop/electron/src/admin-forward.ts) | Where each button, picker and view sends its data. Electron's pinned main process uses GET aliases for reads and a bounded binary bridge for bundles. Browser code uses same-origin POST to carry Origin. |
| [Static account script](../ragon-rs/web/static/account.js), [login script](../ragon-rs/web/static/login.js), [web routes](../ragon-rs/web/src/server.rs), [device forms](../ragon-rs/web/src/devices.rs) | Separate self-service identity, owner-device, HTML, and role-bearing administrative actions. For example the older personal account page can reset another account through the accounts proxy. Its admin controls must migrate too. |
| [Admin dispatch](../ragon-rs/web/src/admin/mod.rs), [job routes](../ragon-rs/web/src/admin/jobs.rs), [policy](../ragon-rs/web/policy.json), [vectors](../ragon-rs/web/vectors) | Which transport messages reach admission, input vetting, risk resolution, replay, step-up, node-job receipts, and audit. Fixed reads and access bootstrap have dedicated checks. Passing the renderer policy alone cannot authorize an HTTP caller. |
| [Current developer reference](../docs/dev/admin-api.md), [runner](../dreamference/admin/runner.py), [accounts design](../docs/dev/accounts.md), [AUTH](DREAMFERENCE_AUTH.md) | Today's key restrictions and the distinction between local command readers, live primary accounts, force-command hops and durable jobs. |
| [CLI reference generator](../scripts/gen_admin_reference.py), [command list](../docs/dev/cli.md), [generated CLI reference](../docs/reference/admin.md) | The generator walks argparse. It proves which commands exist; the UI shell and policy establish which ones the page can call. Preserve CLI-only and manual exclusions in adminActions.noPage. |

0.9.11 needs two fixes to preserve the intended views on independent clients. Jobs and the drawer must read durable node receipts after reload. Audit must implement the vetted search/export operation and return the filtered records. Keep the existing unavailable, empty, offline, refusal and one-time-result states, with the approved reason, next step and retry behaviour. The reference contract also keeps access/owner routes separate in authority, so implementing the 13 entry screens never turns a pairing credential into an Admin credential.

### Screen and action audit

**146 audit entries.** 94 clean HTTP (H), 25 page-shaped HTTP (P), 27 without a node route of their own (N). Counts are table rows: one dispatch per catalogue action per area, or one named control family where variants share the same mechanism. Repeated dialogs, locales, window sizes and colours do not multiply counts. Seven entries marked release delta are present on the release branch only. The 236 policy functions in the resource register have a different denominator.

IDs refer to the 71 captured screen sets. Screens 01–13 cover access and node pages and 14–55 cover the shell and 25 areas. Screens 56–63 and 64–71 repeat sign-in, Dashboard, Jobs, Server, Accounts, Sidecars, Keys and Audit in Arabic and Japanese. An open confirmation is evidence of a control; it does not establish that the write succeeded.

**Wire notation.** R(action; fields) means POST /api/admin/run with JSON {node,action,inputs:{listed fields},nonce,stepUp?}. The resource register gives types, optionality and limits. ∅ means an empty object. HTTP is clean when a client can use the typed call independently of the page, including a generic dispatcher with a reusable contract. P means HTML, a composite assembled for the page, or a read tied to page state. N includes presentation controls and unavailable actions as well as manual node commands. Only node work needs a resource.

**Vetting.** A = web Admin admission, same-origin check, method/body validation and applicable adminActions message/input/risk checks, live pick lists, runner and target admission. List discovery has its own fixed query/empty-object checks. I = web auth adapter or accounts proxy, grant, role and self/primary ownership checks at accounts service. W = web session/device/route checks; pre-auth entry routes admit only their bootstrap operation. Browser presentation is never a credential.

| Screens | Area | Class | Action or control | Current method, route and payload / effect | Vets it |
| --- | --- | --- | --- | --- | --- |
| 01 | Access | P | Open locked landing / follow pairing link | GET / → locked HTML; GET /pair → form | W |
| 01 | Access | N | Open this browser or mint a pairing code at the node | Operator runs ragon web open or ragon web pair; no browser execution. | UI / local prerequisite |
| 02–05,56,64 | Sign-in | P | Open sign-in, approval or signed-in view | GET /signin, /device, /codex/device or /oauth/authorize; HTML + same script | W |
| 02–05,56,64 | Sign-in | H | Sign in / create account | POST /api/auth/login {username,password,create} | I |
| 02–05,56,64 | Sign-in | H | Refresh signed-in state | POST /api/auth/refresh {refresh_token} | I |
| 02–05,56,64 | Sign-in | H | Establish browser session | POST /api/auth/session {refresh_token} with access bearer | I |
| 02–05,56,64 | Sign-in | H | Sign out | DELETE /api/auth/session with access bearer | I |
| 02–05,56,64 | Sign-in | H | Approve device code | POST /api/auth/device {user_code} with access bearer | I |
| 02–05,56,64 | Sign-in | H | Allow authorization request | POST /api/auth/authorize {authorization query fields} with access bearer | I |
| 06 | Access | P | Consume one-time open link / show used-link error | GET /login?code=…[&bridge=1] → cookie + redirect or failure HTML | W, single-use code store |
| 07,08 | Pairing | P | Enter code and name, submit, show result | GET /pair[?code=…]; POST /pair form {code,name} → redirect/refusal | W, pairing store, attempts and Origin |
| 09,10 | Account | P | Open personal account page | GET /account → HTML | W |
| 09,10 | Account | H | Account sign-in | POST /oauth/token form {grant_type=password,username,password} | I (self or admin per operation) |
| 09,10 | Account | H | Account sign-out | POST /oauth/revoke form {token} | I (self or admin per operation) |
| 09,10 | Account | H | Profile / delete own account | GET or DELETE /ragon/v1/users/me | I (self or admin per operation) |
| 09,10 | Account | H | Machines / sign out one or all | GET or DELETE /ragon/v1/users/me/sessions; DELETE …/sessions/{id} | I (self or admin per operation) |
| 09,10 | Account | H | List / mint / revoke personal keys | GET or POST /ragon/v1/users/me/keys {name} on mint; DELETE …/keys/{name} | I (self or admin per operation) |
| 09,10 | Account | H | List / create / unlink bindings | GET or POST /ragon/v1/bindings ({} on create); DELETE …/bindings/{id} | I (self or admin per operation) |
| 09,10 | Account | H | Change own password | POST /ragon/v1/users/me/password {current,new} | I (self or admin per operation) |
| 09,10 | Account | H | See usage | GET /ragon/v1/users/me/usage or /ragon/v1/usage for an admin | I (self or admin per operation) |
| 09,10 | Account | H | List people / remove account | GET /ragon/v1/users; DELETE /ragon/v1/users/{user} | I (self or admin per operation) |
| 09,10 | Account | H | Reset / promote / demote another person | POST /ragon/v1/users/{user}/{reset,promote,demote} (empty body) | I (self or admin per operation) |
| 09,10 | Account | N | Display one-time result, acknowledge deletion, clear sign-in state | DOM and browser storage; no independent request. | UI / local prerequisite |
| 11,12 | Devices | P | View paired devices or non-owner refusal | GET /devices → HTML from device store | W, owner cookie |
| 11 | Devices | P | Show pairing code | POST /devices/pair form {∅} → HTML/redirect | W, owner cookie + origin |
| 11 | Devices | P | Show phone QR | POST /devices/phone form {∅} → HTML/redirect | W, owner cookie + origin |
| 11 | Devices | P | Change watch/control | POST /devices/scope form {device,scope} → HTML/redirect | W, owner cookie + origin |
| 11 | Devices | P | Revoke device | POST /devices/revoke form {device} → HTML/redirect | W, owner cookie + origin |
| 13 | Status | P | Read script-free node health and history | GET /status → HTML; handler runs monitor status --json and history through cache; same snapshot available at GET /api/monitor/status | W, cached monitor |
| 14,54,55 | Shell | H | Discover signed-in role or local accounts-off state | GET /ragon/v1/users/me with bearer; otherwise GET /ragon/v1/info then /ragon/v1/setup | I plus canAdmin |
| 14–55,57–63,65–71 | Shell | H | Load catalogue | POST /api/admin/catalogue {} (desktop GET) | A, admission |
| 14–55,57–63,65–71 | Shell | H | Load nodes | POST /api/admin/nodes {} (desktop GET) | A, admission |
| 14–55,57–63,65–71 | Shell | H | Populate enumerated choices | POST /api/admin/pick {node,list} (desktop GET query); backup pick exceptions below | A, live selected-node lists |
| 19,24,33,40,42,44,53 | Shell | H | Confirm elevated action | POST /api/admin/stepUp {node,action,inputsHash,password}, then R with bound stepUp; accounts off sends typed node name in R | A, account proof / owner locality |
| 14–55,57–63,65–71 | Shell | N | Mode, menu, area, target, focus, back, close, cancel unsubmitted dialog | React state. Selecting a target re-reads that area; offline and missing-capability branches render a reason. | UI / local prerequisite |
| 15,16,54,57,65 | Dashboard | P | dashboard.summary | R(dashboard.summary; ∅) · per-node cards/history and problems composed in browser | A |
| 15,16,54,57,65 | Dashboard | P | metrics.history | R(metrics.history; node, period, kinds) · per-node cards/history and problems composed in browser | A |
| 15,16,54,57,65 | Dashboard | P | alerts.list | R(alerts.list; ∅) · per-node cards/history and problems composed in browser | A |
| 15,16,57,65 | Dashboard | N | Cards/table, phone menu, search, state/tag filters, selection, select all, tile/problem drilldown | Filters, view and selection in controller. Time-range changes fetch metrics.history. | UI / local prerequisite |
| 15,16 | Dashboard | N | Tag add/remove, fleet submit, suggested repair | Catalogue-gated: dashboard controller stages fleet.tag.set/remove, fleet.run or a fixed storage.clean/server.stop/backup.now/update.run repair only when presented. Production registers fleet.tag.set/remove, fleet.run, storage.clean, server.stop and backup.now among these; other missing entries have no submission; fleet actions are presented only when the node names which node is the primary. | UI / local prerequisite |
| 15,16 | Dashboard | H | backup.now | R(backup.now; nodes) · only when registered and the alert offers this repair | A |
| 17–19,58,66 | Jobs | N | List or open drawer, see state/log and close | Production reads session Map populated by run responses, with empty initial log. The server already offers jobs, job and log tickets. Opening the normal drawer does not call them. | UI / local prerequisite |
| 19 | Jobs | H | Cancel running job | POST /api/admin/cancel {job,nonce} | A, job ownership/lock |
| 20,59,67 | Server | H | status | R(status; ∅) | A |
| 20,59,67 | Server | H | server.logs | R(server.logs; port, lines) | A |
| 20,59,67 | Server | N | Start, stop, restart, copy/show command | Capability/port-gated forms: production registers server.start and server.stop. The retry of a failed start needs no status port; disabled controls send nothing. | UI / local prerequisite |
| 21 | Models | N | Open area / unavailable | No mounted production actions on capture baseline. Shell navigation and shared source probe only. See contract register for policy functions. | UI / local prerequisite |
| 22 | Nodes | N | Open area / unavailable | No mounted production actions on capture baseline. Shell navigation and shared source probe only. See contract register for policy functions. | UI / local prerequisite |
| 27 | Remote access | N | Open area / unavailable | No mounted production actions on capture baseline. Shell navigation and shared source probe only. See contract register for policy functions. | UI / local prerequisite |
| 28 | Messengers | N | Open area / unavailable | No mounted production actions on capture baseline. Shell navigation and shared source probe only. See contract register for policy functions. | UI / local prerequisite |
| 29 | Updates | N | Open area / unavailable | No mounted production actions on capture baseline. Shell navigation and shared source probe only. See contract register for policy functions. | UI / local prerequisite |
| 31 | Night Shift | N | Open area / unavailable | No mounted production actions on capture baseline. Shell navigation and shared source probe only. See contract register for policy functions. | UI / local prerequisite |
| 34 | Monitor | N | Open area / unavailable | No mounted production actions on capture baseline. Shell navigation and shared source probe only. See contract register for policy functions. | UI / local prerequisite |
| 35 | Services | N | Open area / unavailable | No mounted production actions on capture baseline. Shell navigation and shared source probe only. See contract register for policy functions. | UI / local prerequisite |
| 36 | Adapters | N | Open area / unavailable | No mounted production actions on capture baseline. Shell navigation and shared source probe only. See contract register for policy functions. | UI / local prerequisite |
| 37 | Mail and index | N | Open area / unavailable | No mounted production actions on capture baseline. Shell navigation and shared source probe only. See contract register for policy functions. | UI / local prerequisite |
| 38 | Storage | N | Open area / unavailable | No mounted production actions on capture baseline. Shell navigation and shared source probe only. See contract register for policy functions. | UI / local prerequisite |
| 23–26,60,68 | Accounts | P | node.user.list | R(node.user.list; sessions) · primary-only aggregate snapshot, list uses sessions=true | A |
| 23–26,60,68 | Accounts | P | node.user.invites | R(node.user.invites; ∅) · primary-only aggregate snapshot, list uses sessions=true | A |
| 23–26,60,68 | Accounts | P | node.group.list | R(node.group.list; ∅) · primary-only aggregate snapshot, list uses sessions=true | A |
| 23–26,60,68 | Accounts | H | node.user.invite | R(node.user.invite; role, expires, group, note) | A |
| 23–26,60,68 | Accounts | H | node.user.invite-revoke | R(node.user.invite-revoke; invite) | A |
| 23–26,60,68 | Accounts | H | node.user.reset | R(node.user.reset; name, channel, handOver) | A |
| 23–26,60,68 | Accounts | H | node.user.limits | R(node.user.limits; name, sessions, tokensPerDay) | A |
| 23–26,60,68 | Accounts | H | node.group.set | R(node.group.set; group, members, sessions, tokensPerDay) | A |
| 23–26,60,68 | Accounts | H | node.group.remove | R(node.group.remove; group) | A |
| 23–26,60,68 | Accounts | H | node.user.stop | R(node.user.stop; name, device, key, session) | A |
| 23–26,60,68 | Accounts | H | node.user.promote | R(node.user.promote; name) | A |
| 23–26,60,68 | Accounts | H | node.user.demote | R(node.user.demote; name) | A |
| 23–26,60,68 | Accounts | H | node.user.remove | R(node.user.remove; name) | A |
| 23–26,60,68 | Accounts | H | node.user.restore | R(node.user.restore; name) | A |
| 23–26,60,68 | Accounts | H | node.user.purge | R(node.user.purge; name) | A |
| 24–26 | Accounts | N | Choose invite role, channel or hand-over, stop device/session/key, copy once, close, select member | Local choices. Submit uses the actions above; member target disables the primary-only view. | UI / local prerequisite |
| 30 | Host | H | host.check | R(host.check; ∅) · helper install/remove return manual instructions; status fallback if check omits helper | A |
| 30 | Host | H | host.setup | R(host.setup; ∅) · helper install/remove return manual instructions; status fallback if check omits helper | A |
| 30 | Host | H | host.root-helper.status | R(host.root-helper.status; ∅) · helper install/remove return manual instructions; status fallback if check omits helper | A |
| 30 | Host | H | host.root-helper.install | R(host.root-helper.install; ∅) · helper install/remove return manual instructions; status fallback if check omits helper | A |
| 30 | Host | H | host.root-helper.remove | R(host.root-helper.remove; ∅) · helper install/remove return manual instructions; status fallback if check omits helper | A |
| 30 | Host | H | diag.bundle | R(diag.bundle; node) · helper install/remove return manual instructions; status fallback if check omits helper | A |
| 30 | Host | H | Check bundle readiness | POST /api/admin/job {job} | A, job receipt |
| 30 | Host | H | Download scrubbed support archive | POST /api/admin/jobs/{job}/download {node} → gzip attachment | A, target/job match + download checks |
| 30 | Host | N | Show/copy command, run manual root step, open Jobs, save archive | Reveal/copy only; operator executes printed command at node. Browser saves returned bytes. | UI / local prerequisite |
| 32,33 | Forge | P | forge.status | R(forge.status; ∅) · contains context-specific forge admin link | A |
| 32,33 | Forge | H | forge.storage | R(forge.storage; ∅) | A |
| 32,33 | Forge | H | forge.on | R(forge.on; ∅) | A |
| 32,33 | Forge | H | forge.off | R(forge.off; ∅) | A |
| 32 | Forge | P | Open Forge administration | GET returned Forge URL in separate tab; /forge/ proxy on eligible node | W, forge sign-in / link eligibility |
| 39,40 | Backups | P | backup.status | R(backup.status; ∅) · restore choices derived from backup.status; destinations read with selected node | A |
| 39,40 | Backups | P | backup.destinations | R(backup.destinations; node) · restore choices derived from backup.status; destinations read with selected node | A |
| 39,40 | Backups | H | backup.destination | R(backup.destination; destination, passphrase) | A |
| 39,40 | Backups | H | backup.set | R(backup.set; every, at) | A |
| 39,40 | Backups | H | backup.now | R(backup.now; nodes) | A |
| 39,40 | Backups | H | backup.restore | R(backup.restore; backup, passphrase) | A |
| 39,40 | Backups | N | Choose backup, verify passphrase, this node/all nodes, dismiss restore dialog | Client validation, chosen node list passed to backup.now; no arbitrary filename. All nodes is offered only when the node names which node is the primary. | UI / local prerequisite |
| 41,42,61,69 | Sidecars | P | airgap.status | R(airgap.status; ∅) · aggregate card states and most recent egress audit | A |
| 41,42,61,69 | Sidecars | H | searxng.status | R(searxng.status; ∅) | A |
| 41,42,61,69 | Sidecars | H | airgap.set | R(airgap.set; level) | A |
| 41,42,61,69 | Sidecars | H | searxng.start | R(searxng.start; ∅) | A |
| 41,42,61,69 | Sidecars | H | google.start | R(google.start; ∅) | A |
| 41,42,61,69 | Sidecars | H | google.stop | R(google.stop; ∅) | A |
| 41,42,61,69 | Sidecars | H | images.start | R(images.start; noSiglip) | A |
| 41,42,61,69 | Sidecars | H | images.stop | R(images.stop; ∅) | A |
| 41,42,61,69 | Sidecars | H | voice.start | R(voice.start; ∅) | A |
| 41,42,61,69 | Sidecars | H | voice.stop | R(voice.stop; ∅) | A |
| 41,42,61,69 | Sidecars | H | codex.start | R(codex.start; ∅) | A |
| 41,42,61,69 | Sidecars | H | codex.stop | R(codex.stop; ∅) | A |
| 41,42,61,69 | Sidecars | H | code.setup | R(code.setup; ∅) | A |
| 41,42,61,69 | Sidecars | H | docs.setup | R(docs.setup; ∅) | A |
| 41,42,61,69 | Sidecars | H | desktop.install | R(desktop.install; ∅) | A |
| 41,42,61,69 | Sidecars | N | Restart, job link, settings/grey reasons | Restart uses the registered start or stop→start sequence, each vetted. Navigation and disabled actions send nothing. | UI / local prerequisite |
| 43,44,62,70 | Keys and certificates | P | cert.list | R(cert.list; ∅) · one response combines certificate evidence, regular keys and Admin keys | A |
| 43,44,62,70 | Keys and certificates | H | node.user.stop | R(node.user.stop; name, device, key, session) | A |
| 43,44,62,70 | Keys and certificates | H | admin.key.revoke | R(admin.key.revoke; key) | A |
| 43,44 | Keys and certificates | N | Renew / revoke certificate, confirm or dismiss key revocation | Read-only certificate controls in capture. Revoking a regular key sends the account plus scoped key selector. | UI / local prerequisite |
| 45,46 | Settings | N | Toggle Developer area on source installation | Component state, enabled only when source capability is present. Release-only fallback has no settings editor. | UI / local prerequisite |
| 47,48 | Energy | H | energy.show | R(energy.show; node, period) | A |
| 47,48 | Energy | H | quiet-hours.set | R(quiet-hours.set; node, from, to) | A |
| 49 | Labs | H | labs.list | R(labs.list; ∅) | A |
| 49 | Labs | H | labs.set | R(labs.set; switch, on) | A |
| 50,51,63,71 | Audit | P | audit.search | R(audit.search; who, action, node, from, to, result) · GET audit is a separate 501 stub. Here search/export submit R; captured search shows runner unavailable. | A |
| 50,51,63,71 | Audit | P | audit.export | R(audit.export; from, to) · GET audit is a separate 501 stub. Here search/export submit R; captured search shows runner unavailable. | A |
| 50,51,63,71 | Audit | N | Edit filters / save NDJSON | Client creates a Blob and downloads after export. An unsubmitted filter change makes no request. | UI / local prerequisite |
| 52,53 | Developer | H | audit.egress | R(audit.egress; surface, prompt) | A |
| 52,53 | Developer | H | codex.build | R(codex.build; force, noAudit) | A |
| 52,53 | Developer | H | desktop.build | R(desktop.build; ∅) | A |
| 52,53 | Developer | H | codex.test | R(codex.test; filter, testThreads, jobs, memoryMax, acceptSnapshots) | A |
| 52,53 | Developer | H | swe-bench.status | R(swe-bench.status; ∅) | A |
| 52,53 | Developer | H | swe-bench.setup | R(swe-bench.setup; dataset, validate, instances, limit, force) | A |
| 52,53 | Developer | H | swe-bench.build-images | R(swe-bench.build-images; dataset, instances, subset, languages, limit, force, validate) | A |
| 52,53 | Developer | H | swe-bench.smoke | R(swe-bench.smoke; idleMinutes, ignoreOpenSessions) | A |
| 52,53 | Developer | H | swe-bench.run | R(swe-bench.run; dataset, instances, subset, limit, name, eval, codeIndex, prompt, mask, stripNames, refine, refineVersion, taskRules, hooks, until, idleMinutes, ignoreOpenSessions, label, restartAfterCompactions, turnEndCompaction, applyPatch, execTool, compat, dropOldOutputs, digestInside, hideOld, loopGuard, outputBudget, sampling, testGuard, finishCheck, reviewTurn, strategyHint, removeImages, imageChunk, shard) | A |
| 52,53 | Developer | H | swe-bench.eval | R(swe-bench.eval; run, dropTestHunks, removeImages, imageChunk) | A |
| 52,53 | Developer | H | swe-bench.report | R(swe-bench.report; run, against, dropTestHunks) | A |
| 52,53 | Developer | H | swe-bench.clean | R(swe-bench.clean; run, images) | A |
| 52,53 | Developer | H | swe-bench.pin-images | R(swe-bench.pin-images; accept, new) | A |
| 52,53 | Developer | H | swe-bench.shard | R(swe-bench.shard; list, shards, dataset, balanceBy) | A |
| 52,53 | Developer | H | swe-bench.merge | R(swe-bench.merge; name, runs) | A |
| 52,53 | Developer | N | Pick source tree/dataset/subset, expand command, submit smoke confirmation or close | Only registered source-capable operations submit. Per-action picks and form bounds apply. | UI / local prerequisite |
| 54,55 | Shell | N | Show offline member / connection failure | Failed node hop or failed catalogue/nodes bootstrap → fallback, no extra error route. | UI / local prerequisite |
| 23 (release delta) | Accounts | H | Newest / older primary feedback | GET /ragon/v1/feedback?offset=… with session bearer, skips API-key sessions | I, signed-in administrator |
| 28 (release delta) | Messengers | H | chat.group.allow | R(chat.group.allow; messenger,group) | A, primary home owner |
| 28 (release delta) | Messengers | H | chat.group.disallow | R(chat.group.disallow; messenger,group) | A, primary home owner |
| 28 (release delta) | Messengers | H | chat.group.list | R(chat.group.list; messenger) | A, primary home owner |
| 28 (release delta) | Messengers | H | chat.group.member-add | R(chat.group.member-add; messenger,group,user) | A, primary home owner |
| 28 (release delta) | Messengers | H | chat.group.member-remove | R(chat.group.member-remove; messenger,group,user) | A, primary home owner |
| 28 (release delta) | Messengers | H | chat.group.member-list | R(chat.group.member-list; messenger,group) | A, primary home owner |

## Contract

The primary serves `/api/admin/v1` on its existing HTTPS origin. A selected member can serve its own target-scoped resources. Authority remains with the primary for account, group and fleet policy. The public listener, LAN, overlay and accounts-off restrictions follow the existing Admin deployment exactly. Use the existing node discovery, certificate verification and pinning. An operation directed at a member binds the advertised stable ID to its verified node identity. User-supplied hostnames, file paths and executable names cannot select an execution destination.

### Resource reads and catalogue actions

Read the fleet at `GET /api/admin/v1/nodes`. Under a selected node, GET the `accounts`, `jobs`, `regular-keys`, `admin-keys`, `backups` and `models` collections. Jobs lists node work; the operations collection holds durable Admin receipts. The backups collection pages the archives from the authorized `backup.status` reader, while `backups/status` also reports schedule and destination. Commands use a named action on the resource, such as `POST backups:now` or `POST models:sync`. The registry generates each fixed action route and its input schema from the catalogue. Clients select an operation ID and never send a command string. Existing identity grants and personal-account adapters keep their protocol-specific methods.

### Resources outside the node action catalogue

| Resource under v1 | Request and result | Authority |
|---|---|---|
| `GET openapi.json` | Installed OpenAPI 3.1 file, relative server URL, no machine inventory or secrets. | Static on the existing listener. |
| `GET session`, `GET nodes` | Minimal live role/locality verdict, then paged authorized IDs, names, reachability, role and availability. | Same web admission as the current shell. Mask unauthorized items for scoped keys. |
| `GET nodes/{nodeId}/capabilities`, `GET …/choices/{list}` | Page of permitted operation IDs with resolved availability/reason, or IDs and display labels. Unknown/foreign pick values fail again on submit. | Intersect scopes and action allowlist with role, target and installation. |
| `GET …/feedback`, `…/regular-keys`, `…/removed-accounts`, `…/fleet-limits` | Feedback pages replace the direct accounts fetch. Split the old combined user/key/removed/limits payload into typed views. Key inventory contains metadata only. | Primary accounts rules. Preserve feedback's human-session check, the [release messenger policy](../docs/dev/admin-api-0.9.11.md) (all six calls are primary home-owner only and refuse keys) and individual inventory grants. |
| `GET …/forge/admin-link` | Eligible human receives a vetted navigation destination, otherwise a reason. Opening it leaves Admin for Forge. | Preserve device/control, target, proxy and session checks. The ordinary Forge status read for a key omits the privileged link. |
| `POST session/step-ups`, `POST session:unlock` | Bound proof and expiry, or unlocked state. See authentication below. | Existing interactive human/owner rules. |
| `GET …/operations`, `GET …/operations/{id}`, `GET …/operations/{id}/log`, `POST …/operations/{id}:cancel`, `GET …/operations/{id}/artifact` | Durable receipts, bounded log segments, cancel acknowledgement, scrubbed archive. | Re-authorize the target, original action and artifact access on every request. |
| `GET assistant/reference`, `POST assistant/answers` | Installed page/action/field references and a bounded answer with validated destinations or a review proposal. Follow-up turns use the authenticated session on the primary. | Interactive Admin only. Submit the approved proposal through the ordinary resource operation. |
| `access/*`, `account/*` and `account` | The OpenAPI paths describe login/create, refresh, attach/logout, approve a code/grant, redeem launch and pair codes, owner devices/phone QR, status, profile, sessions, bindings, personal keys, password, usage and deletion. | Adapt existing OAuth, self-account, web/device-owner and local-first-account rules separately, with the original content and error states. The access description grants no Admin authority. |

The old personal account page's cross-account list, role, reset and deletion controls use the same primary Admin account resources and confirmations as Accounts. Preserve the current AUTH/ADMIN distinction when presenting reset results. An admin-requested reset uses the account service's approved channel or the approved manual handover path. Never put a reset secret in an assistant answer or a repeatable HTTP response. Existing OAuth protocol endpoints may continue for other clients. Within the shipped Admin flow the v1 access adapter is the only programmatic entry. Navigation to trusted sign-in or another application is a document transition. Script-free pages can render the same typed result server-side; native forms post to documented v1 form operations with the same validation, then redirect to their existing page. Preserve owner pairing/monitor access and the non-owner refusal.

### Requests and responses

Every operation has one method, path template, operation ID, input schema, output schema, authority and risk resolver. The wire register below is normative for this draft. The OpenAPI description expands the compact field notation and declares response media types. Query lists use repeated values. JSON field names and values are case-sensitive. Unknown fields, duplicate scalar parameters, multiple targets where exactly one is required and inconsistent selectors fail with 400 before dispatch. A validation error identifies the field without echoing its value. Arrays retain order when it is semantically significant. Omitted booleans take the catalogue default. A caller supplies the path's stable target node ID. Some command inputs name other resources such as a fleet member or an audit filter. Only those documented inputs may differ from the execution target. For a diagnostic bundle, energy reading or backup destination lookup, a duplicated node must agree with the selected target.

Singleton reads return the named object. Collections return `{items:[...],nextPageToken:string|null}`. `Report` is the documented table result for commands that produce a variable inventory or human-readable report. It contains a summary and entries with stable IDs and named scalar attributes with optional units. Each adapter declares the attribute names/units it can emit in the generated reference and has at least one typed result fixture. Known page resources have named fields, including server health and holders, UTC energy samples, backup schedule and fingerprint, and certificate expiry and evidence. Clients can render a `Report` without terminal output parsing. Numbers use the units in the field name or the attribute unit. Missing observations are null. Instants are UTC RFC 3339; daily bins and time-of-day schedules declare their timezone.

An immediate successful mutation returns `200 Outcome {summary,changed,restartRequired?,once?}`. Creation can instead return an operation, as documented. A server may return a one-time field only for a policy-approved operation on its first successful delivery. Key, invite, reset and enrolment material is write-only or shown once. Responses containing identity or node data use `Cache-Control: no-store`. Binary success is explicitly negotiated, e.g. gzip for a completed support bundle and `application/x-ndjson` for audit export. Use bounded streaming with sanitized attachment names; never encode a secret in a URL. Preserve existing per-field file types and sizes and apply a compatible decoded/encoded transport cap before allocation. In particular reconcile the old 8 MiB HTTP cap with a 16 MiB catalogue upload before advertising that operation.

### Error, paging and retry contracts

An admitted caller receives `{"error":{"code":"step_up_required","message":"Confirm this operation.","requestId":"req-example","fields":[{"field":"confirm.target","reason":"required"}]}}` as an example shape. Each failure supplies one specific code. A 428 for missing proof and a 400 for malformed confirmation have separate fixtures. Request IDs are minted on the node and stay in the local audit. UI translations select a message by code.

| HTTP | Examples and client behaviour |
|---|---|
| 400, 413, 415 | Invalid field, cursor or confirmation, payload too large, or unsupported representation. Correct the request. |
| 401 / 404 | An access/bootstrap grant may require sign-in. Admin admission hides absent, expired, wrong-kind, wrong-role and unknown resources behind the same 404. The route and credential cannot be enumerated from error detail, timing-dependent bodies or headers. |
| 403, 423, 428 | Policy, reach, air-gap, scope or target denial; idle lock; bound step-up/confirmation required. Return no secret or privileged inventory. |
| 409 | Idempotency conflict, operation past its cancellation point, stale review or wrong current revision. Re-read state before a new intent. |
| 429 | Rate-limited. Return `Retry-After` in seconds. Keep the existing stricter pairing/password/public-login controls. |
| 502, 503 | Member unavailable, local command unavailable or temporarily busy. Show last good check separately. A retry of the same accepted intent uses the same ID. |

Collections accept `pageSize` (default 50, 1–200) and opaque `pageToken`. Bind tokens to caller, target, collection, normalized filters, ordering and snapshot upper bound. Sort newest first by (time, ID) for events/operations and by stable ID for other inventories; use a strict tie-breaker. End with null. An invalid, expired or changed-filter cursor yields 400 `invalid_page_token`. The client restarts at page one. Audit supports who/action/node/from/to/result, inclusive UTC dates. Operation filters are state and action, log has an exclusive monotonically increasing sequence cursor. Apply filtering and authorization before counting or paging. UI-only text/tag selection over the current fleet remains local; walk all pages when searching the whole fleet.

Send a UUID in `Idempotency-Key` for every submitted node command (including cancellation). For a non-mutating POST that prepares a view the descriptor specifies the same retry contract. Claim (authenticated principal **and credential identity**, execution node, UUID) atomically before enqueue. Compare method, operation ID, canonical typed input, target and confirmation digest. A changed intent under the same ID returns 409. Never hash/store plaintext passwords, proof tokens or low-entropy secrets in a public receipt; use a node-private keyed digest for secret inputs. Recheck live authority before any replay. A transport retry with identical input returns the same resource or outcome, without `once`. A simultaneous retry returns the existing operation or a retryable in-progress conflict. Link the receipt and job durably before spawn, recover on restart, and propagate the same execution identity to the local runner. Reconcile a lost acknowledgement against the job store before considering a retry. Keep completed synchronous receipts at least 24 hours (proposal); job receipts survive for the installed retention period, at least that retry interval. Publish expiry so a client re-reads state instead of blindly resubmitting after expiry.

An accepted long call returns `202`, `Location`, and `Operation {id,node,action,state,cancellable,submittedAt,startedAt,endedAt,result,error,children}`. This applies to jobs, backups/restores, updates, model downloads/sync and conditional long actions. Fleet receipts refer to per-target children so partial failure is visible. The same receipt is available after page reload, restart or reconnect. Report cancellation as queued/cancelling until the local command confirms the terminal status. Cancel an already cancelled operation idempotently; if the job finished, return its existing terminal record, or 409 with its reference if an irreversible phase has begun. Stop scheduling unstarted children, expose already completed children and never promise to undo their writes. Log polling and downloads share the same access checks as status. A secret-free persisted outcome remains available independently of log retention.

### Authentication and confirmation

Today an Admin key reaches only `POST /api/admin/run`. Its existing action set excludes `noKey`, conditional-danger, inherited-risk and danger actions. Keys have a maximum 90-day lifetime and are tied to the issuing account and credential hash; deleting, disabling or demoting that account revokes its keys. Current interactive admission requires the live admin role and web audience. With accounts off it requires the node-local owner session. Browser cookies alone with accounts on, shell/CLI audience tokens, regular keys, node service keys, bridge/binding keys, forwarders and tool-originating requests do not admit an Admin caller. The release changes the scoped-key contract below. [Accounts design](../docs/dev/accounts.md) · [Existing action-key behaviour](../docs/dev/admin-api.md).

| Existing credential | v1 mapping |
|---|---|
| Human administrator | Existing account sign-in, live role and `ragon-web` audience. The page and Ask share session idle lock, overlay/public second step and password re-entry. Native alternatives can use a scoped key; an approved same-origin alternative can use the interactive web flow. |
| Existing scoped Admin key | Keep expiry, minting account, revocation, exact allowlist and legacy `noKey`/risk exclusions. Never broaden already-issued keys. Derive a display ceiling of read or operate from their existing set. An admin grants new authority by explicitly issuing a new key. |
| Newly issued **read** key | Read allowed non-mutating resources, including scope-filtered discovery and choices. Private feedback, manual credentials and one-time secrets retain their separate restrictions. No job creation as a side effect of GET. |
| Newly issued **operate** key | Read plus explicitly granted operational changes and jobs. Resolve conditional/inherited risk on the server. Current overlay step-up remains binding for risky actions unless an approved credential rule explicitly provides the equivalent. Operation status/log/cancel/artifact also require originating action, node and ownership entitlement. |
| Newly issued **admin** key | Explicit grants may include destructive functions. Require server-checked target confirmation and record the key name, account, node, action and outcome. Treat this as the approved programmatic equivalent for those destructive calls. Human-only/bootstrap/secret-issuance grants and root approvals have their own policy. A scope ceiling by itself grants no arbitrary command or blanket root approval. |
| Node-to-node Admin key | Identifies the calling node to the target Admin API on every remote command. Limit execution to the authenticated node relationship and delegated operation; retain the originating actor, target, resolved risk, confirmation, request ID and audit attribution. Human-session and primary-owner restrictions apply at the target. An ordinary node service key remains ineligible. |
| Other callers | Personal keys serve their existing self-account/model purpose; service, bridge, tool and pairing credentials keep their existing restricted roles. They cannot acquire Admin authority from a forged header or a route alias. With accounts off the node-local owner rule continues to apply. |

The two wire fields of a new Admin key grant are `scope` and the selected policy action IDs. The grantable set depends on both scope and action and never exceeds the issuing administrator's own authority. `admin.key.mint` retains interactive proof and single-delivery secret handling. Revoke and demote immediately sever access, including polling old receipts. Discovery returns only relevant controls/reasons and a key cannot discover other users' jobs through pagination. The server derives the principal, audience, name, reach and target; none are trusted body parameters.

A destructive **node action** requires the JSON field `confirm: {action,nodeId,target}`, e.g. `{"action":"node.user.remove","nodeId":"node-a","target":"account-7"}`. Resolve the target against the selected account or resource at execution; the submitted selector and confirmation must identify the same object. Use the stable node ID for whole-node operations. For multiple targets issue a reviewed server snapshot ID bound to the exact sorted member IDs and their revisions, never a mutable tag alone. The field is consumed by the admission layer before vetting the action's original inputs. For callers acting from Ask, the optional Admin-Review header binds the action to the server-held proposal and triggering words. A stale selection or missing confirmation fails before any command or audit success. Self-account/owner DELETE adapters use an explicit `Admin-Confirm-Target` precondition and their own authority. For an interactive destructive action the user's password and existing second step still apply; the key rule applies only to the scoped machine caller. `POST session/step-ups` accepts action, node, SHA-256 of canonical UTF-8 encoded typed inputs and password. Normalize keys recursively, preserve array order and fix optional defaults identically in all hosts. The returned single-use two-minute proof goes in `Admin-Step-Up` and is bound to the actor, action, node and digest. Accounts-off continues to require typing the node's displayed name in addition to the local owner session. Never send anyone's password over a member hop.

For cookie/session-backed writes retain the existing same-origin/CSRF checks. On v1 an explicitly presented scoped bearer with no ambient credentials may use a native request without an Origin header, subject to owner approval below. Reject foreign browser origins, mixed cookie/key requests and cross-origin redirects. Preserve the native application's existing authenticated transport and TLS pin. Every request on public access also passes existing public listener limits and account eligibility. Public-web controls apply only where public access was explicitly enabled.

**Rate limits (proposed defaults).** Per credential and node use token buckets for reads (600/minute, burst 100) and writes (30/minute, burst 5); unauthenticated access keeps the existing connection/peer and login limits. Bound active exports/downloads to two per credential and permit one conflicting operation per target through the current node lock. Charge actual replay lookup as a read without re-executing the work. Passive polling does not unlock or extend a human session's 30-minute idle timer. Return `Retry-After` on 429. Apply totals to web, alternative clients and Ask, with lower assistant bounds enforced separately. Ship local defaults, with no external service, registration, reporting or telemetry.

## Node resource register

Paths below are relative to `/api/admin/v1/nodes/{nodeId}/`. Each ID is also the policy/action scope. GET encodes inputs as query parameters; other methods accept the listed JSON fields. A trailing `?` means optional, omitted booleans default to false, and enums are closed on input. Picker IDs reference node-vetted inventories. The downloadable contract expands field kinds and shows the separate access, account, assistant and operation routes. See the [API reference](../docs/reference/admin-rest.md).

| Policy function | Method and resource | Inputs | Success body |
|---|---|---|---|
| `status` | `GET server` | — | Server |
| `endpoints` | `GET endpoints` | — | Report |
| `server.options` | `GET server/options` | — | Report |
| `server.start` | `POST server:start` | model model?, port port?, engine pick:server.engines?, noGate bool, draftModel model?, numSpeculativeTokens int:1..16?, hfToken secret?, apiKey secret?, tensorize bool, dockerImage pick:server.images?, diffusionModel model?, diffusionPort port?, noDiffusion bool, quantization pick:server.quantization?, attentionBackend pick:server.attention-backend?, kvCacheDtype pick:server.kv-cache-dtype?, moeBackend pick:server.moe-backend?, toolCallParser pick:server.tool-call-parser?, reasoningParser pick:server.reasoning-parser?, guidedDecodingBackend pick:server.guided-decoding-backend?, numSchedulerSteps int:1..64?, maxNumBatchedTokens int:256..1048576?, enableAutoToolChoice bool | Operation |
| `server.stop` | `POST server:stop` | port port?, diffusionPort port? | Operation |
| `server.remove` | `POST server:remove` | port port?, diffusionPort port? | Operation |
| `server.logs` | `GET server/logs` | port port?, lines int:10..5000 | Log |
| `logs` | `GET logs` | which server/mcp, port port?, lines int:10..5000 | Log |
| `model.list` | `GET models` | — | Report |
| `model.download` | `POST models:download` | model model?, all bool, tensorize bool | Operation |
| `main-model.set` | `POST main-model:set` | modelName pick:model.list | Outcome |
| `main-model.inspect` | `POST main-model:inspect` | deep bool | Report |
| `diffusion-model.set` | `POST diffusion-model:set` | name pick:model.list | Outcome |
| `clear.model-cache` | `POST caches:model-cache` | — | Operation |
| `clear.tensorize-cache` | `POST caches:tensorize-cache` | — | Operation |
| `node.list` | `GET membership` | — | Nodes |
| `node.status` | `GET membership/status` | name pick:node.list? | Report |
| `node.id` | `GET membership/id` | — | Report |
| `peer.info` | `GET peer/info` | — | PeerInfo |
| `peer.night-status` | `GET peer/night-status` | id id | PeerNightStatus |
| `peer.job-list` | `GET peer/job-list` | — | PeerJobs |
| `node.enable` | `POST membership:enable` | noWeb bool, noForge bool | Operation |
| `node.disable` | `POST membership:disable` | — | Operation |
| `node.add` | `POST membership:add` | — | Operation |
| `node.remove` | `POST membership:remove` | name pick:node.list, wipe bool | Operation |
| `node.reboot` | `POST membership:reboot` | name pick:node.list, force bool | Operation |
| `node.shutdown` | `POST membership:shutdown` | name pick:node.list, force bool | Operation |
| `node.set` | `POST membership:set` | name pick:node.list, model model | Outcome |
| `node.start` | `POST membership:start` | name pick:node.list | Operation |
| `node.stop` | `POST membership:stop` | name pick:node.list | Operation |
| `node.jobs` | `GET jobs` | name pick:node.list? | Report |
| `node.logs` | `GET membership/logs` | job pick:node.jobs | Report |
| `node.cancel` | `POST membership:cancel` | job pick:node.jobs | Outcome |
| `node.fetch` | `POST membership:fetch` | job pick:node.jobs | Operation |
| `node.sync-model` | `POST models:sync` | name pick:node.list, model pick:model.list | Operation |
| `node.power-cycle` | `POST membership:power-cycle` | name pick:node.list, offSeconds int:5..300, waitMinutes int:1..60, force bool | Operation |
| `node.power-config.plug` | `POST power-config:plug` | plug name, host pick:power.plugs, kind shelly, channel int:0..7, generation int:1..3 | Outcome |
| `node.power-config.node` | `POST power-config:node` | name pick:node.list, plug pick:power.plugs, via pick:node.list? | Outcome |
| `node.power-config.show` | `GET power-config/show` | — | Report |
| `node.provision` | `POST membership:provision` | nodes list:pick:node.list?, all bool, model model?, role one:night&#124;engine?, modelSource one:copy&#124;hf?, restart bool, osUpdate bool, noStart bool, noForge bool, web bool, mesh bool, dryRun bool | Report |
| `node.prepare` | `POST membership:prepare` | — | Report |
| `node.primary` | `POST membership:primary` | primaryId pick:node.list?, self bool | Operation |
| `node.migrate` | `POST membership:migrate` | secondary list:pick:node.list | Operation |
| `node.balancer.add` | `POST balancer:add` | name pick:node.list | Outcome |
| `node.balancer.remove` | `POST balancer:remove` | name pick:node.list | Outcome |
| `node.balancer.status` | `GET balancer/status` | — | Report |
| `node.balancer.sessions` | `GET balancer/sessions` | — | Report |
| `node.drain` | `POST membership:drain` | name pick:node.list | Operation |
| `node.undrain` | `POST membership:undrain` | name pick:node.list | Operation |
| `node.upgrade` | `POST membership:upgrade` | name pick:node.list | Operation |
| `node.service-key.rotate` | `POST service-key:rotate` | — | Outcome |
| `node.promote` | `POST membership:promote` | name pick:node.list | Operation |
| `node.user.list` | `GET accounts` | sessions bool | Accounts |
| `node.user.invite` | `POST accounts:invite` | role user/admin, expires duration, group pick:node.group.list?, note text? | Outcome |
| `node.user.invites` | `GET accounts/invites` | — | Invites |
| `node.user.invite-revoke` | `POST accounts:invite-revoke` | invite pick:node.user.invites | Outcome |
| `node.user.reset` | `POST accounts:reset` | name pick:node.user.list, channel pick:node.user.channels?, handOver bool? | Outcome |
| `node.user.channels` | `GET accounts/channels` | name pick:node.user.list | Report |
| `node.user.remove` | `POST accounts:remove` | name pick:node.user.list | Outcome |
| `node.user.restore` | `POST accounts:restore` | name pick:node.user.removed | Outcome |
| `node.user.purge` | `POST accounts:purge` | name pick:node.user.removed | Outcome |
| `node.user.stop` | `POST accounts:stop` | name pick:node.user.list, device pick:node.user.devices?, key pick:node.user.keys?, session pick:node.user.sessions? | Outcome |
| `node.user.limits` | `POST accounts:limits` | name pick:node.user.list, sessions int:0..64?, tokensPerDay int:0..100000000? | Outcome |
| `node.group.list` | `GET account-groups` | — | Groups |
| `node.group.set` | `POST account-groups:set` | group name, members list:pick:node.user.list?, sessions int:0..64?, tokensPerDay int:0..100000000? | Outcome |
| `node.group.remove` | `POST account-groups:remove` | group pick:node.group.list | Outcome |
| `node.user.promote` | `POST accounts:promote` | name pick:node.user.list | Outcome |
| `node.user.demote` | `POST accounts:demote` | name pick:node.user.list | Outcome |
| `second-step.status` | `GET second-step/status` | — | Report |
| `second-step.enrol` | `POST second-step:enrol` | — | Outcome |
| `second-step.confirm` | `POST second-step:confirm` | code secret | Outcome |
| `second-step.remove` | `POST second-step:remove` | — | Outcome |
| `node.user.second-step.reset` | `POST accounts:second-step-reset` | name pick:node.user.list | Outcome |
| `node.user.key` | `POST accounts:key` | name pick:node.user.list, keyName name?, revoke pick:node.user.keys? | Outcome |
| `node.user.log` | `GET accounts/log` | days int:1..90 | Report |
| `node.user.usage` | `GET accounts/usage` | from date, to date, by user/group/day | Report |
| `node.user.export` | `POST accounts:export` | — | Outcome |
| `node.user.import` | `POST accounts:import` | file upload:json:1048576 | Outcome |
| `remote.setup` | `POST remote-access:setup` | dnsName hostname, relayAddress hostPort?, relayKey secret?, staging bool | Operation |
| `remote.status` | `GET remote-access/status` | — | Report |
| `remote.peers` | `GET remote-access/peers` | — | Report |
| `remote.code` | `POST remote-access:code` | ttl duration, join bool, name name?, sshUser username? | Outcome |
| `remote.revoke` | `POST remote-access:revoke` | peer pick:remote.peers | Outcome |
| `remote.remove` | `POST remote-access:remove` | purge bool | Operation |
| `remote.certificate.issue` | `POST remote-certificates:issue` | staging bool | Operation |
| `remote.certificate.relay` | `POST remote-certificates:relay` | staging bool, name name? | Operation |
| `remote.certificate.relay-off` | `POST remote-certificates:relay-off` | — | Outcome |
| `remote.certificate.renew` | `POST remote-certificates:renew` | — | Operation |
| `remote.certificate.off` | `POST remote-certificates:off` | — | Outcome |
| `signal.status` | `GET messengers/signal/status` | — | Report |
| `signal.setup` | `POST messengers/signal:setup` | name name?, number phone?, voice bool, refresh bool, dryRun bool | Operation |
| `signal.start` | `POST messengers/signal:start` | name pick:signal.instances? | Outcome |
| `signal.stop` | `POST messengers/signal:stop` | name pick:signal.instances? | Outcome |
| `signal.trust` | `POST messengers/signal:trust` | name pick:signal.instances?, identity pick:signal.untrusted | Outcome |
| `signal.remove` | `POST messengers/signal:remove` | name pick:signal.instances? | Operation |
| `signal.delivery` | `POST messengers/signal:delivery` | name pick:signal.instances?, mode edit/messages | Outcome |
| `chat.status` | `GET messengers/chat/status` | — | Report |
| `chat.start` | `POST messengers/chat:start` | — | Outcome |
| `chat.stop` | `POST messengers/chat:stop` | — | Outcome |
| `chat.group.allow` | `POST messenger-groups:allow` | messenger telegram/discord/matrix/signal, group text:160 | Outcome |
| `chat.group.disallow` | `POST messenger-groups:disallow` | messenger telegram/discord/matrix/signal, group text:160 | Outcome |
| `chat.group.list` | `GET messenger-groups` | messenger telegram/discord/matrix/signal | Report |
| `chat.group.member-add` | `POST messenger-groups:member-add` | messenger telegram/discord/matrix/signal, group text:160, user text:160 | Outcome |
| `chat.group.member-remove` | `POST messenger-groups:member-remove` | messenger telegram/discord/matrix/signal, group text:160, user text:160 | Outcome |
| `chat.group.member-list` | `GET messenger-groups/member-list` | messenger telegram/discord/matrix/signal, group text:160 | Report |
| `chat.telegram.setup` | `POST messengers/telegram:setup` | botToken secret | Outcome |
| `chat.telegram.off` | `POST messengers/telegram:off` | — | Outcome |
| `chat.telegram.users` | `GET messengers/telegram/users` | — | Report |
| `chat.telegram.pair` | `POST messengers/telegram:pair` | — | Outcome |
| `signal.pair-code` | `POST messengers/signal:pair-code` | user pick:node.user.list, ttl duration:1h | Outcome |
| `chat.pair-code` | `POST messengers/chat:pair-code` | user pick:node.user.list, ttl duration:1h | Outcome |
| `chat.telegram.remove` | `POST messengers/telegram:remove` | id pick:chat.telegram.users | Outcome |
| `chat.discord.setup` | `POST messengers/discord:setup` | botToken secret | Outcome |
| `chat.discord.off` | `POST messengers/discord:off` | — | Outcome |
| `chat.repos.full-access` | `POST messenger-repositories:full-access` | on bool | Outcome |
| `matrix.status` | `GET messengers/matrix/status` | — | Report |
| `matrix.start` | `POST messengers/matrix:start` | network overlay/tailscale | Operation |
| `matrix.stop` | `POST messengers/matrix:stop` | — | Outcome |
| `matrix.add-user` | `POST messengers/matrix:add-user` | user pick:node.user.list | Outcome |
| `matrix.push` | `POST messengers/matrix:push` | on bool | Outcome |
| `matrix.remove` | `POST messengers/matrix:remove` | — | Operation |
| `update.check` | `POST updates:check` | — | Report |
| `update.run` | `POST updates:run` | — | Operation |
| `update.restart` | `POST updates:restart` | which server/web/bridges | Operation |
| `update.roll` | `POST updates:roll` | nodes list:pick:node.list? | Operation |
| `update.rollback` | `POST updates:rollback` | nodes list:pick:node.list? | Operation |
| `update.full` | `POST updates:full` | nodes list:pick:node.list?, all bool | Report |
| `host.check` | `GET host/check` | — | HostCheck |
| `host.setup` | `POST host:setup` | — | Operation |
| `host.root-helper.status` | `GET host/root-helper` | — | RootHelper |
| `host.root-helper.install` | `GET host/root-helper/install-instructions` | — | ManualStep |
| `host.root-helper.remove` | `GET host/root-helper/remove-instructions` | — | ManualStep |
| `night.status` | `GET night-shift/status` | — | Report |
| `night.enable` | `POST night-shift:enable` | window timeRange? | Outcome |
| `night.disable` | `POST night-shift:disable` | — | Outcome |
| `night.run` | `POST night-shift:run` | until time?, minutes int:1..720?, idleMinutes int:0..120?, ignoreOpenSessions bool | Operation |
| `night.every.add` | `POST night-shift/schedules:add` | daily bool, weekly one:mon&#124;tue&#124;wed&#124;thu&#124;fri&#124;sat&#124;sun?, days list:one:mon&#124;tue&#124;wed&#124;thu&#124;fri&#124;sat&#124;sun?, every int:1..365?, monthly int:1..28?, test bool, task text:4000 | Outcome |
| `night.every.list` | `GET night-shift/schedules` | — | Report |
| `night.every.drop` | `POST night-shift/schedules:drop` | id pick:night.every.list | Outcome |
| `night.archive` | `POST night-shift:archive` | weeks int:1..520 | Outcome |
| `night.autofill` | `POST night-shift:autofill` | dryRun bool, max int:1..5 | Outcome |
| `night.pause` | `POST night-shift:pause` | for duration | Outcome |
| `night.resume` | `POST night-shift:resume` | — | Outcome |
| `forge.status` | `GET forge` | — | Forge |
| `forge.on` | `POST forge:on` | — | Operation |
| `forge.off` | `POST forge:off` | — | Operation |
| `forge.move` | `POST forge:move` | node pick:node.list?, back bool | Operation |
| `forge.promote` | `POST forge:promote` | node pick:node.list? | Operation |
| `forge.backup` | `POST forge:backup` | — | Operation |
| `forge.restore` | `POST forge:restore` | check bool | Operation |
| `forge.password` | `POST forge:password` | — | Outcome |
| `forge.storage` | `GET forge/storage` | — | Storage |
| `monitor.status` | `GET monitor/status` | — | Report |
| `monitor.history` | `GET monitor/history` | window duration, item pick:monitor.items? | Report |
| `audit.egress` | `POST audit:egress` | surface tui/app/web/compat/docs/sync, prompt text? | Operation |
| `telemetry.export.status` | `GET telemetry-export` | — | Report |
| `telemetry.export.set` | `POST telemetry-export:set` | collector, token, authority?, ownCollector | Outcome |
| `telemetry.export.off` | `POST telemetry-export:off` | — | Outcome |
| `airgap.status` | `GET air-gap` | — | AirGap |
| `airgap.set` | `POST air-gap:set` | level off/on | Outcome |
| `searxng.start` | `POST sidecars/searxng:start` | — | Operation |
| `searxng.status` | `GET sidecars/searxng` | — | Sidecar |
| `google.start` | `POST sidecars/google:start` | — | Outcome |
| `google.stop` | `POST sidecars/google:stop` | — | Outcome |
| `google.status` | `GET sidecars/google` | — | Sidecar |
| `images.start` | `POST sidecars/images:start` | noSiglip bool | Operation |
| `images.stop` | `POST sidecars/images:stop` | — | Outcome |
| `images.status` | `GET sidecars/images` | — | Sidecar |
| `voice.start` | `POST sidecars/voice:start` | — | Operation |
| `voice.stop` | `POST sidecars/voice:stop` | — | Outcome |
| `voice.status` | `GET sidecars/voice` | — | Sidecar |
| `codex.build` | `POST sidecars/codex:build` | force bool, noAudit bool | Operation |
| `codex.start` | `POST sidecars/codex:start` | — | Outcome |
| `codex.stop` | `POST sidecars/codex:stop` | — | Outcome |
| `codex.test` | `POST sidecars/codex:test` | filter text?, testThreads int:1..64?, jobs int:1..64?, memoryMax memory?, acceptSnapshots bool | Operation |
| `code.setup` | `POST sidecars/code:setup` | — | Operation |
| `docs.setup` | `POST sidecars/docs:setup` | — | Operation |
| `desktop.status` | `GET sidecars/desktop` | — | Sidecar |
| `desktop.install` | `POST sidecars/desktop:install` | — | Operation |
| `desktop.build` | `POST sidecars/desktop:build` | — | Operation |
| `swe-bench.status` | `GET developer/swe-bench/status` | — | Report |
| `swe-bench.setup` | `POST developer/swe-bench:setup` | dataset one:verified&#124;lite&#124;full&#124;multilingual?, validate bool, instances list:sweInstance?, limit int:1..5000?, force bool | Operation |
| `swe-bench.build-images` | `POST developer/swe-bench:build-images` | dataset one:verified&#124;lite&#124;full&#124;multilingual?, instances list:sweInstance?, subset pick:swe-bench.lists?, languages list:one:c&#124;cpp&#124;rust&#124;go&#124;java&#124;js&#124;ruby&#124;php?, limit int:1..5000?, force bool, validate bool | Operation |
| `swe-bench.smoke` | `POST developer/swe-bench:smoke` | idleMinutes int:0..120?, ignoreOpenSessions bool | Operation |
| `swe-bench.run` | `POST developer/swe-bench:run` | dataset one:verified&#124;lite&#124;full&#124;multilingual?, instances list:sweInstance?, subset pick:swe-bench.lists?, limit int:1..5000?, name name?, eval bool, codeIndex one:off&#124;universal&#124;exact?, prompt pick:swe-bench.files?, mask one:off&#124;on?, stripNames bool, refine bool, refineVersion one:v1&#124;v2?, taskRules pick:swe-bench.files?, hooks pick:swe-bench.files?, until time?, idleMinutes int:0..120?, ignoreOpenSessions bool, label name?, restartAfterCompactions int:0..20?, turnEndCompaction one:on&#124;off?, applyPatch one:off&#124;freeform?, execTool one:function&#124;freeform?, compat bool, dropOldOutputs bool, digestInside bool, hideOld bool, loopGuard bool, outputBudget int:256..1000000?, sampling one:default&#124;nonthinking?, testGuard bool, finishCheck bool, reviewTurn bool, strategyHint int:0..16?, removeImages bool, imageChunk int:1..500?, shard shard? | Operation |
| `swe-bench.eval` | `POST developer/swe-bench:eval` | run pick:swe-bench.runs, dropTestHunks bool, removeImages bool, imageChunk int:1..500? | Operation |
| `swe-bench.report` | `POST developer/swe-bench:report` | run pick:swe-bench.runs, against pick:swe-bench.runs?, dropTestHunks bool | Report |
| `swe-bench.clean` | `POST developer/swe-bench:clean` | run pick:swe-bench.runs?, images bool | Operation |
| `swe-bench.pin-images` | `POST developer/swe-bench:pin-images` | accept list:pick:swe-bench.images?, new bool | Outcome |
| `swe-bench.shard` | `POST developer/swe-bench:shard` | list pick:swe-bench.lists, shards int:2..64, dataset one:verified&#124;lite&#124;full&#124;multilingual?, balanceBy list:pick:swe-bench.lists? | Outcome |
| `swe-bench.merge` | `POST developer/swe-bench:merge` | name name, runs list:pick:swe-bench.runs | Outcome |
| `adapter.list` | `POST adapters:list` | available bool | Report |
| `adapter.install` | `POST adapters:install` | name pick:adapter.available?, repo repo?, thirdParty bool, hfToken secret? | Operation |
| `adapter.remove` | `POST adapters:remove` | name pick:adapter.list | Outcome |
| `adapter.verify` | `POST adapters:verify` | name pick:adapter.list? | Operation |
| `adapter.train` | `POST adapters:train` | name name, repo pick:forge.local-repos, language one:python&#124;rust&#124;go&#124;c&#124;cpp&#124;java&#124;js&#124;ts&#124;ruby&#124;php?, trainer pick:adapter.trainers?, budgetHours int:1..72?, rank int:1..256?, epochs int:1..20?, stage one:data&#124;generate&#124;train&#124;eval&#124;install?, resume bool, dryRun bool | Operation |
| `gmail.status` | `GET mail/status` | — | Report |
| `gmail.search` | `POST mail:search` | query text, n int:1..100? | Report |
| `gmail.read` | `POST mail:read` | id id, maxChars int:100..50000? | Report |
| `index.status` | `GET index/status` | — | Report |
| `index` | `POST index:build` | dir pick:index.dirs?, force bool | Operation |
| `index.pause` | `POST index:pause` | — | Outcome |
| `index.resume` | `POST index:resume` | — | Outcome |
| `index.budget` | `POST index:budget` | memory int:256..65536? | Outcome |
| `init` | `POST setup:initialize` | — | Operation |
| `dashboard.summary` | `GET summary` | — | Card |
| `metrics.history` | `GET metrics/history` | node pick:node.list, period duration, kinds list:one:sessions&#124;speed&#124;memory&#124;temperature&#124;disk&#124;watts? | Metrics |
| `alerts.list` | `GET alerts` | — | Alerts |
| `alerts.set` | `POST alerts:set` | nodeDown one:dashboard&#124;dashboardAndPhone?, diskFull one:dashboard&#124;dashboardAndPhone?, memoryPressure one:dashboard&#124;dashboardAndPhone?, backupFailed one:dashboard&#124;dashboardAndPhone?, updateFailed one:dashboard&#124;dashboardAndPhone?, quietFrom time?, quietTo time? | Outcome |
| `fleet.tag.set` | `POST fleet-tags:set` | node pick:node.list, tag name | Outcome |
| `fleet.tag.remove` | `POST fleet-tags:remove` | node pick:node.list, tag name | Outcome |
| `fleet.run` | `POST fleet:run` | action action:fleet, inputs inputs, tag name?, nodes list:pick:node.list? | Operation |
| `fleet.nodes` | `GET fleet/nodes` | — | Report |
| `fleet.cap.set` | `POST fleet-caps:set` | node pick:node.list, cap int:1..1024? | Outcome |
| `fleet.user-cap.set` | `POST fleet-user-cap:set` | cap int:1..1024? | Outcome |
| `placement.show` | `GET placement/show` | — | Report |
| `placement.set` | `POST placement:set` | node pick:node.list, accepts bool, reservedGroup pick:node.group.list?, reservedUser username? | Outcome |
| `maintenance.on` | `POST maintenance:on` | message text, countdown duration:1d? | Outcome |
| `maintenance.off` | `POST maintenance:off` | — | Outcome |
| `audit.search` | `GET audit-events` | who username?, action action?, node pick:node.list?, from date, to date, result ok/failed/refused/any | AuditEvents |
| `audit.export` | `GET audit-export` | from date, to date | NDJSON |
| `admin.key.mint` | `POST admin-keys:mint` | name name, actions list:action:grantable, expires duration:90d, scope read/operate/admin | Outcome |
| `admin.key.list` | `GET admin-keys` | — | Keys |
| `admin.key.revoke` | `POST admin-keys:revoke` | key pick:admin.keys | Outcome |
| `backup.status` | `GET backups/status` | — | BackupStatus |
| `backup.destinations` | `GET backups/destinations` | node pick:node.list | Choices |
| `backup.destination` | `POST backups:set-destination` | destination pick:backup.destinations, passphrase secret | Outcome |
| `backup.set` | `POST backups:set-schedule` | every day/week, at time | Outcome |
| `backup.now` | `POST backups:now` | nodes list:pick:node.list? | Operation |
| `backup.restore` | `POST backups:restore` | backup pick:backup.list, passphrase secret? | Operation |
| `storage.usage` | `GET storage` | node pick:node.list | Storage |
| `storage.clean` | `POST storage:clean` | node pick:node.list, kind caches/rotatedLogs/unusedImages | Operation |
| `settings.get` | `GET settings` | section server/web/nightShift/indexes/sidecars | Report |
| `settings.set` | `POST settings:set` | section server/web/nightShift/indexes/sidecars, values settings | Outcome |
| `cert.list` | `GET certificates` | — | Certificates |
| `cert.renew` | `POST certificates:renew` | cert pick:cert.list | Outcome |
| `cert.revoke` | `POST certificates:revoke` | cert pick:cert.list | Outcome |
| `labs.list` | `GET experiments` | — | Switches |
| `labs.set` | `POST experiments:set` | switch pick:labs.list, on bool | Outcome |
| `energy.show` | `GET energy` | node pick:node.list, period duration | Energy |
| `quiet-hours.set` | `POST quiet-hours:set` | node pick:node.list, from time, to time | Outcome |
| `services.restart` | `POST services:restart` | node pick:node.list, service pick:node.services | Outcome |
| `diag.bundle` | `POST diagnostics:bundle` | node pick:node.list | Operation |
| `fleet.export` | `POST fleet:export` | passphrase secret, accounts bool | Outcome |
| `fleet.import` | `POST fleet:import` | file upload:json:16777216, passphrase secret | Operation |

## One implementation and one route source

1. On the **target**, add a structured local command/result mode to `ragon-admin` where a command only prints prose today. The local handler validates the existing catalogue action and calls the existing implementation for that subcommand. It alone accesses accounts, monitor data, archives, service managers and secret stores. Interactive CLI and HTTP use this same result producer. Put durable execution and restart recovery behind this boundary. Pass secrets by a private input channel. The API accepts typed resources and generates a fixed allowlisted local command, with the target already selected. Never accept executable names, shell fragments, arbitrary file paths, SSH or raw arguments from HTTP.
2. On the **primary**, map each HTTP operation to one fixed policy ID and a typed request. Validate envelope, content limits, actor, live role/scope, policy input schema, resolved risk (`when`, `inherit`, server facts), live allowed choices, target authority, air-gap, root restrictions, confirmation, locks, idempotency and audit. Preserve the existing runner-side recheck. For a member, send the constrained operation to the target Admin API using its node-to-node Admin key. The target checks the node identity and the authority delegated for this request, then invokes local mode exactly once. Keep the existing manual root step when a local human is required.
3. For **remote CLI and node-to-node automation**, inventory every remote command and bind it to a target API operation, including commands without an Admin page. Preserve existing CLI-only visibility and privilege boundaries. A missing mapping for a supported 0.9.11 remote command is a release defect. Preserve CLI flags, exit status, streaming and cancellation. A target-local invocation cannot recursively forward itself. Local CLI remains available offline when the web service is stopped.
4. Ship one typed, declarative HTTP route registry in the web crate. Each operation binds method, template, stable operation ID, local command/result type, authority, policy ID, data/media types, limits and examples. Link the existing action catalogue for input kinds, scopes, `noKey`, conditional risk, availability and lists. Generate Axum registrations, serialization schemas, OpenAPI 3.1, the offline English reference, and the typed UI request builders **from that registry**. Derive a fixed internal policy message from method and template, independent of any client-provided action name. Fixed access resources call their respective auth/device adapters, preserving those guards. The draft OpenAPI file on this branch is a design snapshot. At implementation replace it with the generator output, served byte-for-byte from the node and included with the release. No second route list or manually patched generated file may ship.
5. CI enumerates the registered HTTP methods/templates and operation IDs, resolves all schema references, compares them bijectively to the generated paths, verifies every eligible catalogue action has a route/result fixture or an explicit unavailable/manual capability, and regenerates docs in a clean tree. Verify required fields/enums and the CLI/HTTP mapping against the release branch's catalogue and examples. A documented method with no binding, undocumented binding, stale file or action without a vetting decision fails the build. Bundle all descriptions, fixtures and reference assets locally. There are no CDN or remote schema dependencies at runtime.

### Target processes and platform qualification

The target supervisor owns **one warm read-only `ragon-admin` worker per node**. Use it for bounded reads that the local command implementation declares side-effect-free after input/risk resolution. A GET label or a catalogue base risk of read is insufficient for an operation that can enqueue work or change state. Validate each request independently, bound the queue and execution time, and discard caller-specific state after the response. A worker crash may be retried for a confirmed read; its replacement starts only after the old worker exits. Every change and every job launch runs in its **own fresh local process**, through the same receipt and authorization boundary. Idle capacity in the read worker never makes a write eligible for reuse.

The runner ships on **Linux, Windows and macOS nodes**. Resolve the installed local command and use each platform's native process supervision, service identity, protected input channel, timeouts and child cleanup. The same typed request and result must work on a release install without the source tree. On each OS qualify repeated reads against the same worker, concurrent reads during a change, distinct child processes for consecutive changes, worker restart, cancellation, and durable receipt recovery after a supervisor restart. Compare a local CLI call with the same API operation. Platform-specific capabilities can carry their documented availability reasons; a missing or broken Admin runner on Windows or Mac blocks 0.9.11.

### Node-to-node transport and SSH fallback

The sending node authenticates to the target's pinned HTTPS Admin API with the **node-to-node Admin key**. The target authorizes the originating actor or scheduled node operation and records the originating node, credential identity, actor, action, stable target, transport and receipt. Preserve existing key storage, rotation and revocation boundaries. The UI, Ask box and third-party clients never receive the node key or choose SSH.

| Outcome of the API attempt | Remote caller behaviour |
|---|---|
| Target accepted or returned a receipt | Use the API receipt for status, logs, cancellation or retry. |
| Target endpoint unavailable before dispatch, or trusted version discovery establishes a legacy target without the endpoint | SSH may carry the same registered operation to the target-local runner when the existing authenticated fallback can enforce equivalent target, grant, confirmation, audit and deduplication checks. Record the fallback reason. Otherwise return unavailable. |
| Target refused the credential, role, capability, policy, confirmation or rate limit; or target identity verification failed | Return that outcome. SSH cannot widen the caller's authority. A concealed 404 cannot establish that the API is absent. |
| Connection lost after a change may have started | Recover the receipt with the same request ID. If an authenticated fallback can look up that receipt, use the result. Dispatch by fallback only once the target can establish that execution did not start and atomically claim the same intent. Otherwise report an unknown outcome and retain the request ID for reconciliation. |

The UI renders every captured view with the labels, values, unavailable states and existing actions on that node. Map split resources back into the existing view models until consumers can read the typed objects directly. In particular, combine certificate inventory, user keys and Admin keys on Keys; fetch removed users, groups, invites and effective limits for Accounts; keep job and bundle actions scoped to the original target. The `planned` flag is evidence of a design entry, not proof of launchability. Preserve grey controls and a reason/next step until the actual handler is installed. Manual root commands remain human actions; clients display only the command furnished by the fixed local operation. Future Admin UI controls, including currently unmounted areas and policy gaps in ADMIN_UI §15.4, require an official operation and conformance fixture in the same change.

### Enforcing API-only clients

- Give the Admin UI and Ask box one generated transport. Deny direct imports of raw network transports, operating-system/filesystem APIs, main-process command bridges, unregistered service proxies and shell helpers from their modules. The desktop main-process transport may hold the credential/pin and forward a typed API call only. Credentials and private keys never cross into an assistant prompt.
- Instrument the **actual network and IPC boundary** in the production web and desktop bundles. Run all 71 screen IDs with supported/unsupported capabilities, local and member targets, all controls and terminal states. Attach to subframes, workers, forms, downloads and sockets as well as fetch/XHR. Compare (same origin, method, normalized route, operation ID, request and response shape) with the generated description; an arbitrary URL under the v1 prefix still fails. Allow only the immutable build asset manifest and exact document navigation destinations for static CSS, scripts, fonts and navigation. Treat programmatic reads, form submissions, download data and privileged navigation lookups as API requests. Test that legacy POST run, direct feedback/accounts reads, private WebSockets, direct child-process IPC or an unregistered path make the gate fail. Have script-free pages exercise the same descriptor internally on navigation and submit via official form operations.
- Ask uses only `assistant/reference`, `assistant/answers` and the normal resources for any facts it needs. Keep conversation in the authenticated session on the node. Bound and screen the input before inference or audit. The answer can point to any permitted control, including a destructive one. It cannot itself launch a command. Its proposed write carries an opaque review ID bound to actor, node, resource, action, typed inputs, expiry and sanitized triggering words. The trusted page shows its ordinary named confirmation, password and Cancel. Only the user's click submits the normal route, with the review ID and the ordinary confirmation. Record the verified source and words in the normal action audit. Target or privilege changes invalidate the proposal. Typing “yes” in the conversation, closing a dialog, retries and stale results must produce zero additional writes. This applies the 16 December ruling to the original [Ask box proposal](DREAMFERENCE_RAGON_ADMIN_UI.md); the initial PR's destructive exclusions and its earlier release assumption are superseded.
- Share the four accepted UI changes with the restyle lane. Supply reason/next step and last-good observation for unavailable/failed reads, pending/failed/complete states and a safe retry ID for operations. Separate permanent deletion from restore; request the real password and a named confirmation and Cancel for human destructive flows, including all-device sign-out as applicable. Grouped/searchable navigation, Back/reload selection, all 20 UI languages, RTL and the 390 px gate are UI work. Stable data, codes and reference IDs make them independent of English API documentation.

### Alternative-client conformance

Ship an offline runner, versioned vectors and a small CLI as a release asset alongside the OpenAPI file. Proposed invocation: `admin-api-conformance --origin "$RAGON_ADMIN_URL" --node "$NODE_ID" --suite read-only`. It discovers the node's contract and executes default read-only shape, auth, filtering, cursor, capability and error tests using a user-supplied test credential. A separately selected `--suite disposable` needs a seeded isolated node, two principals, primary and member, and temporary backup/operation data. It creates and removes only its own fixtures, exercises writes/cancel/replay and reports pass/fail/unavailable per operation. A missing required capability fails the release profile. Emit local JSON and a human-readable summary with no tokens, personal data or uploads. A third party can also point its UI at the reference fixture node, run its normal actions and compare captured requests with the same vectors.

| Gate | Required observation |
|---|---|
| Common policy | Rust HTTP and Electron consume all existing Admin/outgoing vectors. The local runner consumes the corresponding catalogue checks. Run valid/invalid inputs, unknown fields, actor kinds, expiry/demotion, locality, overlay/public, account-off, conditional risk, stale picks, node mismatch, air-gap and manual-root cases through the real HTTP entry. Assert the resulting decision and local invocation count. |
| Destruction and provenance | Read/operate keys fail. A newly authorized admin-scoped key succeeds only with the correct target confirmation; wrong or stale target fails before dispatch. Old keys retain previous restrictions. Human password and second-step flows, audit key name, Ask words/origin and secret scrubbing survive retries. Exercise owner/primary-only group policy and the alternate self-account path too. |
| Retry and concurrency | Duplicate concurrent intent, missing response, process restart, reusing an ID with changed body, stalled child, cancel-complete race, member disconnect and multi-node partial failure. Assert one command start, replayed receipt and no repeated once-only secret. |
| Target runner and remote routing | Run the same command-path suite on installed Linux, Windows and macOS nodes. Count one reusable read worker and a new process per change. For each remote command assert target-API dispatch with the node key. Exercise approved fallback on transport outage, zero fallback executions on refusal or wrong identity, and receipt recovery after acknowledgement loss. |
| UI and alternate clients | Exercise all 25 areas, including unavailable pages, account-off and both directions of text. Compare rendered values and command effects against the captured flow, including manual steps and artifact bytes. Compare the standalone Python and one-page samples on the same isolated node, five functions each. Compare scope denial, retry receipt and final operation against actual node state. Execute documentation examples against that fixture in CI. |
| No side channel | Disable external network and telemetry. Count outbound connections, audit entries, local command invocations, file accesses by clients and tool calls. The browser, desktop, box and examples must complete using only documented HTTPS operations. Count zero unintended actions in the Ask suite. Capture screenshots on both hosts and check phone layout separately. |

### Change and retirement policy

`v1` identifies this route family. It **does not carry a compatibility guarantee through 1.0**. Publish the installed OpenAPI document, its digest, machine-readable capability response and a change/migration entry with each release. Test a new client against the previous installed description and a new node against the older UI. Prefer additive optional fields and capability-gated additions. A rename, removed field, semantic change, new required input or changed risk rule must be documented, reviewed and represented in the conformance fixtures before cut. Older nodes remain visibly limited. Never fall back to a less restricted interface.

Mark a superseded operation or version `deprecated` in OpenAPI. Publish its replacement, affected scopes, migration example and intended removal release in the bundled reference. Expose standard Deprecation/Sunset headers once a date is set; keep legacy routes gated by their existing policy during migration. The shipped clients must stop using them at the 0.9.11 gate. Before removing a version, run the current UI, both examples and remote CLI against its successor, verify refusal/upgrade messaging and publish the exact retirement in release notes. No fixed support period or compatibility promise is made before the post-1.0 policy decision.

Design precedents are the resource/method and version index in Google's Service Usage reference, opaque page tokens, operation receipts and request IDs in Google's design guidance, and the typed errors, request identifiers and key metadata in Anthropic's API documentation. This design uses the node's own authority, naming and operational limits. There is no dependency on either service. [Cloud API design guide](https://cloud.google.com/apis/design) · [Service Usage REST](https://docs.cloud.google.com/service-usage/docs/reference/rest) · [Pagination](https://google.aip.dev/158) · [Request identification](https://google.aip.dev/155) · [Long-running operations](https://google.aip.dev/151) · [API errors](https://platform.claude.com/docs/en/api/errors) · [Key inventory](https://platform.claude.com/docs/en/api/admin/api_keys/list).

### Open owner decisions

The destructive-key rule, three scopes, listener reach, instability, English documentation, both examples, local-command implementation, resource/action shape, warm reads, per-change processes, node-key API routing with SSH fallback, and the Windows/Mac release gate are settled. The following defaults are proposals for the remaining choices. They confer no extra capability before approval.

- **Version name** — default to `/api/admin/v1` with the release-specific description version and explicit unstable label.
- **Legacy and secret-grant boundary** — preserve every existing key's exact grants; default to interactive-only minting/delegation of keys, one-time access grants and root approvals, while allowing explicitly granted destructive resource actions for new admin-scoped keys.
- **Native and browser alternatives** — default to no-Origin only for an explicitly supplied scoped bearer, no ambient credentials; same-origin or node-approved hosting for browser clients, no wildcard CORS or extra listener.
- **Key access to jobs and feedback** — default to receipts/logs/cancellation only for a key's own authorized target and action, and preserve feedback's interactive primary-admin restriction.
- **Retention and load** — default to 24-hour minimum retry receipts, current longer job/audit retention and the read/write/concurrent-transfer limits above; confirm after the fleet/phone polling fixture.
- **Accounts page reset compatibility** — default to the already approved account reset and handover flow for cross-account operations everywhere; confirm wording for the older personal-account reset result.
- **Retirement after 1.0** — default to a separate owner decision at that milestone, with migration instructions for every earlier break.
- **Node-key lifecycle and SSH fallback eligibility** — proposed default: reuse the existing node trust and scoped-key lifecycle; restrict fallback to a verified transport outage or known legacy endpoint, with equivalent live authorization and receipt checks. A failed identity check or policy refusal remains final.

### Build and release estimate

**Revised estimate: 50 agent-days and 17 elapsed working days. Allow 12 additional working days for 0.9.11** against the five-day parallel Admin/Ask baseline. The 09:39 rulings add 11 agent-days and five elapsed working days to the earlier 39/12 estimate. Day 1 is the four lanes' 09:45 UTC start on 16 December. This is a relative working-day estimate; actual release also depends on the other held gates and access to native Windows and Mac nodes.

| Active lane | Working days and pieces | Agent-days | Acceptance |
|---|---|---:|---|
| `rel11-api-registry` | 1–2 catalogue route/ID freeze; 3–6 scopes, confirm and audit; 7–9 Ask provenance; 10 node-key delegation and review of resource/action coverage | 10 | Freeze registry interfaces by day 2. Compare public methods and schemas to all registered operations. Verify the initiating actor and target on delegated calls. |
| `rel11-api-local` | 1–2 inventory; 3–6 local CLI adapters; 7–8 warm-read supervision and fresh writes; 9–11 Windows/Mac runner parity; 12–14 static access, account, device and status surfaces | 14 | Recover after worker loss, preserve manual steps, and execute the same command/result contract on native release installs. Fix platform gaps before qualification closes. |
| `rel11-api-ops` | 1–2 fixtures and request recorder; 3–6 durable operations, cancel, logs and downloads; 7–9 public reference, examples and portable conformance suite; 10 fallback/worker/platform fixtures | 10 | Assert receipt continuity across transport failure and process restart. Run the five-call clients against the frozen contract. |
| `rel11-api-remote` | 1–2 inventory all remote commands; 3–6 generated web/Electron transport; 7–9 remote CLI mapping; 10–11 node-key API routing and audited SSH fallback | 11 | Cover every remote-node command, including non-UI callers. Demonstrate fallback before dispatch and reconcile an ambiguous write without double execution. |
| Integrated qualification (ops with local) | 15–17 three days on the integrated matrix, plus two parallel agent-days on days 15–16 for native runner fixes and retests | 5 | Verify the actual Windows and Mac runners alongside Linux, UI-only transport, restyled screens, 20 locales/RTL, 390 px, mixed versions, remote CLI, air-gap and Ask. |
| **Total** | **14 days on the local runner lane, then 3 days for release qualification** | **50** | The other three lanes work in parallel. Restyling and Ask can use fixtures from day 2. |

The added effort comprises one day on catalogue/delegation coverage, two on the warm worker, three on native runners, one on the new conformance fixtures, two on complete remote routing/fallback, and two on integrated native retesting. Previously unshipped Admin pages retain their separate implementation estimates.

The branch is a design and offline examples. Live command parity, the generated server description, the UI-only gate, and full cross-platform qualification are implementation acceptance criteria for 0.9.11.
