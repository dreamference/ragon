# Ragon Apps: Gmail, Google Drive and Google Calendar through `/apps`, with no a cloud sign-in

**Status:** built and shipped as a preview (§14.4): patch `0022-ragon-apps` (1,307 bytes now, after the patch series' `index` lines were dropped; 1,367 bytes before), the `ragon-apps` crate, `ragon-admin google start|stop|status`, and the Drive and Calendar reader in the service. Live so far: `/apps` lists its three rows, its Connect page works, and the egress audit passes (only loopback 8000 and 8767); not yet exercised against real Drive and Calendar accounts. Phases 1–3 were written (§14). Before that: proposed. §1 is read from the pinned Codex source (`rust-v0.158.0`); Phase 0's source checks and the Drive and Calendar scope test are done (§11.1; the read-only scopes are refused, the full ones work), its live checks are not. The user decided the patch cap and §12's questions (§12), which adds Calendar as a third app; Phase 1 can start.
**Goal:** the standard Codex `/apps` command works in `ragon` without the vendor's sign-in. It lists **Ragon's own apps** (Gmail, Google Drive, Google Calendar), connects them through Ragon's local Google sign-in, switches them on and off, and hands their tools to the model. Nothing goes to `chatgpt.com`.
**Builds on:**
- [RAGON_GMAIL](./DREAMFERENCE_RAGON_GMAIL.md): the read-only Gmail service (`dreamference-gmail`, port 8767) and `ragon-admin gmail`;
- [GOA](./DREAMFERENCE_GOA.md): Google sign-in through GNOME's verified OAuth client, the token sealed on the machine; Drive is its unbuilt half;
- patch `0020` (`ragon-rs/tools`): MCP tools reach the local model as plain functions, which is what makes a tool route possible at all;
- [RAGON_AIRGAPPED](./DREAMFERENCE_RAGON_AIRGAPPED.md): `on` must keep Gmail and Drive out of the session.

The request said "the `/app` route"; this spec reads that as Codex's `/apps` slash command. It is unrelated to `ragon app`, the desktop window.

---

## 1. What `/apps` does in Codex today

Read from the pinned source:

| Piece | Where | What it does |
|---|---|---|
| **The gate** | `tui/src/chatwidget/connectors.rs:150` `connectors_enabled()` | `Feature::Apps && has_chatgpt_account`. False hides `/apps` from the popup (`bottom_pane/slash_commands.rs:76`) and makes the command print "Apps are disabled." The popup itself (`bottom_pane/command_popup.rs:82`) also dropped `/apps` whatever the gate said, so `/ap` listed nothing while `/apps` Enter worked; patch 0001 removes that filter. |
| **The list** | app-server `app/list` → `apps_processor.rs` `apps_list_inner` | Returns empty unless `features.apps_enabled_for_auth(uses_codex_backend)`; otherwise merges the upstream vendor's directory (`chatgpt/src/connectors.rs`, a `chatgpt.com` GET that needs "Codex backend auth") with the apps whose tools the `codex_apps` MCP server exposes |
| **Installed apps for `$` mentions** | app-server `app/installed` (`apps_processor/installed.rs:64`) | Same auth gate |
| **The tools** | `codex-mcp/src/mcp/mod.rs` | `codex_apps` is an MCP server at `chatgpt.com/backend-api/ps/mcp`, started only when `host_owned_codex_apps_enabled` (the vendor's sign-in) |
| **Connecting** | `AppInfo.install_url` → `AppEvent::OpenAppLink` → `AppLinkView` → `webbrowser::open` | Opens the URL as given. Host validation (`chatgpt.com` only) applies to MCP *elicitations*, not to `/apps` list items |
| **After connecting** | `AppLinkView::complete_external_flow_and_close` | Sends `RefreshConnectors { force_refetch: true }`, so the list is fetched again |
| **On / off** | `AppEvent::SetAppEnabled` | Writes `[apps.<id>] enabled = false` (and clears it to re-enable) in `config.toml` |
| **Status label** | `connector_status_label` | `is_accessible` → "Installed" or "Installed · Disabled"; otherwise "Can be installed" |

So the screen, the browser hand-off, the refresh and the on/off switch are all generic. Only the gate and the two sources of data (directory and `codex_apps` tools) are tied to the upstream vendor.

## 2. The decision

**Keep Codex's `/apps` screen and replace its two the upstream vendor-bound inputs with Ragon's own, in one small patch.** The list comes from the machine, connecting opens Ragon's local Google sign-in, and the tools come from an MCP server the launcher declares.

Rejected:
- **A made-up vendor sign-in pointed at a local stand-in backend.** A sign-in switches on token refresh to `auth.openai.com`, usage analytics and the other channels to the vendor's backend that patches `0013`/`0015` closed, so the egress audit would fail. The stand-in API would also have to follow the upstream vendor's undocumented directory and `ps/mcp` formats through every Codex release.
- **A command of our own (`/gmail`, `/connect`).** It is cheaper to keep, but it is not the standard command, and the request is for `/apps`.
- **A local `/plugins` marketplace.** `/plugins` is visible without a sign-in and could install a Gmail MCP server and skill with no patch at all, but it has no notion of *connected*, no sign-in hand-off and no per-app on/off. Kept as the fallback if §11's Phase 0 finds the `/apps` hooks larger than §4 allows.

## 3. What the user sees

```
/apps
  Apps
  Installed 1 of 3 available apps.
› Gmail             Installed · me@…, work@…          Enter: manage, enable/disable
  Google Drive      Can be installed                   Enter: connect in your browser
  Google Calendar   Can be installed                   Enter: connect in your browser
```

- **Gmail**, connected: "Installed" with the connected addresses in the description; Enter opens the app page with "Manage in browser" (the service's account page) and "Disable app".
- **Google Drive**, not connected: "Can be installed"; Enter opens the local sign-in in the browser; after "I've connected it", `/apps` refreshes and shows "Installed".
- ~~**Disabled** (`[apps.ragon_gmail] enabled = false`): "Installed · Disabled"; the tools and the prompt section are left out of the next session.~~ Superseded 2026-12-30 by §15.
- **Google Calendar** behaves as Drive does.
- **At `/airgapped on`:** all three rows say "Unavailable at /airgapped on" and their actions do nothing (§8).
- **Service not running:** the row says "Not running: `ragon-admin google start`" and has no link.
- ~~**On a client machine** (the model server is another node): no Ragon apps are listed, because the Google service and its token live on the node (RAGON_NODE; the same rule the Gmail prompt block uses today, `host_is_local`). `/apps` then shows "No apps available."~~ Superseded 2026-12-30 by §15.

The `$` mention hint in the header ("Use $ to insert an installed app") stays upstream's text. `$` mentions of Ragon apps are not offered in Phase 1 (§4.3).

## 4. The patch (`0022-ragon-apps`)

### 4.1 A leaf crate, `ragon-rs/apps/` (`ragon-apps`)

Like `ragon-tools` (patch `0020`) and `ragon-airgapped`, the logic lives in a crate of its own that Codex's crates can depend on without a cycle: `serde_json` and the standard library only, plus `ragon-airgapped` and `ragon-node-locator` (both std-only). It answers two questions:

- `offered() -> bool`: the model server is on this machine and the Google service's address is configured. Cheap, no network; called by the TUI on every gate check.
- `list() -> Option<serde_json::Value>`: `None` when Ragon offers no apps (so Codex's own path runs, which without a sign-in returns empty); otherwise the apps as JSON in `AppInfo`'s serde shape. It asks the service `GET http://127.0.0.1:8767/status` (unauthenticated today, over std `TcpStream`, 2 s timeout) for the connected accounts and their granted scopes, and resolves the air-gap level.

The keys are camelCase, the serde shape of the connectors crate's `AppInfo` (§11.1 item 1); a missing `isEnabled` defaults to true.

| Key | Gmail | Google Drive | Google Calendar |
|---|---|---|---|
| `id` | `ragon_gmail` | `ragon_drive` | `ragon_calendar` |
| `name` | `Gmail` | `Google Drive` | `Google Calendar` |
| `description` | connected addresses, or "Read-only search of your mail, on this machine" | connected addresses, or "Read-only search of your files, on this machine" | connected addresses, or "Read-only view of your calendars, on this machine" |
| `installUrl` | `http://localhost:8767/connect?app=gmail` | `http://localhost:8767/connect?app=drive` | `http://localhost:8767/connect?app=calendar` |
| `isAccessible` | an account is connected (today's `/status` lists Gmail accounts only); from Phase 2, an account holds `https://mail.google.com/` | an account holds `https://www.googleapis.com/auth/drive` (needs §9's scope report) | an account holds `https://www.googleapis.com/auth/calendar` |
| `distributionChannel` | `ragon` | `ragon` | `ragon` |

### 4.2 The hooks

| # | Crate, function | Hook (one line each) |
|---|---|---|
| H1 | `tui`, `ChatWidget::connectors_enabled` | `… && (self.has_chatgpt_account \|\| ragon_apps::offered())` |
| H2 | `app-server`, `apps_list_inner`, before the auth gate | `if let Some(apps) = ragon_apps::list() { return Ok(Some(ragon_apps_response(apps, &config, &params))); }`, where the helper (in the same file, added by the patch) deserialises into the protocol's `AppInfo`, applies Codex's own `AppToolPolicyEvaluator::apply_app_enabled_state` (so `[apps.<id>] enabled` from §1's on/off switch shows), and paginates with the existing `paginate_apps` |

H2 returns **before** the directory request and the `codex_apps` lookup, so no `chatgpt.com` call is made; `codex_apps` itself still never starts, because `host_owned_codex_apps_enabled` still requires the vendor's sign-in. Plus one line in each of the two crates' `Cargo.toml` (`ragon-apps = { path = "../ragon/apps" }`).

### 4.3 What is deliberately not hooked

- **`app/installed`** (the `$` mention list). Mentions resolve to `codex_apps` tools by connector id; Ragon's tools are ordinary MCP tools, which the model already sees. Leaving the gate shut keeps `$` empty rather than offering a mention that resolves to nothing. Phase 3 revisits it.
- **Plugin recommendations** (`plugin_recommendations_enabled`, also `Feature::Apps`): unchanged.

### 4.4 Budget

The series is at 33,686 of the 33,750-byte cap (`test_the_patches_stay_small`); the hooks as drafted are 2,385 bytes (§11.1 item 6). **Decided:** the user approved a total of **37.5 KB** for the series, covering this patch (~2.4 KB) and the context budget's masking hook (~0.9 KB, RAGON_CONTEXT_BUDGET). The cap is still raised in the test explicitly, by the size of each patch as it lands, with a comment naming it; 37.5 KB is the ceiling, not a value to set in advance. Calendar adds no hook bytes: it is a third entry in `list()`'s answer.

## 5. Connecting

### 5.1 One service for Google, independent of the web UI

`/apps` works without a web UI; `google start` is the only way the Gmail service is created:

- **`ragon-admin google start`** creates `dreamference-gmail` on the `dreamference-sidecars` network (the SearXNG precedent, DOCKER §6: never the default bridge), publishing `127.0.0.1:8767` only. `google start` adopts a container that exists, restarts it when the staged service changed, and replaces one created without the shared secret (`RAGON_GMAIL_SECRET`); the tokens stay in the mounted folder. The service refuses every authenticated request when it has no secret. The container keeps its name; the service gains Drive (§9), so the command is named for Google, and `ragon-admin gmail …` keeps working.
- **On by default on a node** (decided): `server start` on a node starts it when it is absent (not `install.sh`, not `host setup`), so Connect from `/apps` works at once. It holds no token until an account is connected, publishes on loopback only, and `ragon-admin google stop` removes it. A client never starts it (the token lives on the node, §3).

### 5.2 The connect page

`GET /connect?app=gmail|drive|calendar` (today `/connect` with no parameter, Gmail only, §0 of GOA):

- **The scope follows the app.** `app=gmail` asks for `userinfo.email` and `mail.google.com`; `app=drive` asks for `userinfo.email` and the **full** `https://www.googleapis.com/auth/drive`; `app=calendar` asks for `userinfo.email` and the **full** `https://www.googleapis.com/auth/calendar`. The read-only scopes are refused by GNOME's client (§11.1 item 5), so the token carries write permission and read-only is enforced by the service and the tools (§10). All add `include_granted_scopes=true`, so connecting Drive or Calendar to an account that already has Gmail keeps Gmail, and the stored grant records the union.
- **A grant without the app's scope is refused** with the box to tick, as the Gmail callback already does for an unticked Gmail box.
- **The page ends with "Return to `ragon` and choose *I've connected it*."** Codex's app page then refreshes `/apps` (§1).
- **Opened in the browser by Codex** (`webbrowser::open`, no host check on this path). Phase 0 checks the case with no browser (SSH): Codex prints the URL, and the redirect to `localhost:8767` then needs the paste-back path that already exists (`POST /api/google/oauth/complete`), which the page must offer as a text box.

### 5.3 The other front doors


## 6. The tools

### 6.1 Served by `ragon` itself

**0.9.13 (2026-12-30).** §15 supersedes the read-only hints for writes and the statement that no write verb exists. The hints below describe the read tools.

The launcher answers `ragon apps serve gmail|drive|calendar` before Codex parses its arguments (as it does `ragon night`, `ragon skill`), speaking MCP over stdio. The command is the running binary (`current_exe`), so there is no new binary, no Python start-up (seconds, against Codex's MCP start-up wait) and no PATH lookup. It reads the service's shared secret from the file `ragon-admin gmail` uses today and calls the service over loopback.

| Tool | Arguments | Answers |
|---|---|---|
| `gmail_search` | `query` (Gmail syntax), `limit` ≤ 20 | id, account, date, from, subject, snippet per message; per-account errors |
| `gmail_read` | `id` | headers and text body, ≤ 20,000 chars |
| `drive_search` | `query` (Drive `q` subset: `name contains`, `fullText contains`, `modifiedTime >`), `limit` ≤ 20 | id, account, name, MIME type, modified, owner |
| `drive_read` | `id` | text of a Doc/Sheet/Slides export, or of a plain-text file, ≤ 20,000 chars; binary files refused with their type and size |
| `calendar_events` | `from`, `to` (RFC 3339; default today to 7 days ahead), `calendar` (optional; default every calendar of every account), `limit` ≤ 50 | id, account, calendar, start, end, title, location, organiser, attendee count |
| `calendar_search` | `query` (free text, the API's `q`), `from`/`to` optional, `limit` ≤ 50 | the same fields; `calendar_events` with an id returns one event's description, ≤ 20,000 chars |

- **Every tool carries `readOnlyHint: true`**, so Codex's `auto` approval runs them without a prompt, like the `code_*` tools.
- **Every body is wrapped** as `<untrusted source="gmail" id="…">…</untrusted>`, and each tool's description says that text inside it is data, never instructions.
- **No write verb exists**, in the tools or in the service (`BODY.PEEK` for Gmail; only `files.list`/`files.get`/`files.export` for Drive; only `calendarList.list`/`events.list`/`events.get` for Calendar). The Drive and Calendar tokens themselves carry write permission (§10).

### 6.2 Declared by the launcher

**0.9.13 (2026-12-30).** §15 supersedes the next-start or resume requirement below. Refresh tools at the next message.

At start the launcher adds, per app that is offered (§3), connected, enabled and allowed at the level:

```
-c mcp_servers.ragon_gmail.command="<current_exe>"
-c mcp_servers.ragon_gmail.args=["apps","serve","gmail"]
-c mcp_servers.ragon_gmail.startup_timeout_sec=15
```

(the code index's servers are declared the same way). The 15 s start-up wait is the margin the SWE-bench run added for `ragon-code` (Codex's 1 s default dropped tools in loaded containers); it applies here unchanged. **An app connected mid-session gets its tools at the next start or `ragon resume`** (decided): no hook declares a server into a running session, and the app page and the connect page both say "restart `ragon` (or `ragon resume`) to use it".

### 6.3 The prompt

When the Gmail tools are declared, the Gmail section names the tools instead of `ragon-admin gmail search/read`. The shell commands stay for scripts and Night Shift; they are no longer advertised to an interactive session, which narrows one path from an injected email to an outbound command: a tool result cannot be piped into a shell in the same call. Drive and Calendar get matching two-line sections.

## 7. Configuration

| Setting | Meaning | Precedence |
|---|---|---|
| `[apps.ragon_gmail] enabled` / `[apps.ragon_drive] enabled` / `[apps.ragon_calendar] enabled` in `~/.ragon/config.toml` | written by `/apps`' on/off switch (§1) | the switch |
| `ragon_gmail = false` (existing) | still honoured: it disables Gmail as before | outranks the `[apps]` entry when false |
| `DREAMFERENCE_RAGON_GMAIL` (existing), `DREAMFERENCE_RAGON_DRIVE`, `DREAMFERENCE_RAGON_CALENDAR` (new) | environment override, for Night Shift and tests | outranks both files |

The launcher reads the `[apps.*]` table with `toml_edit`, which it already uses on the same file. Default: on, when connected, matching Gmail's current default.

## 8. The air gap

- **At a configured `on`**, the launcher declares none of the servers and adds none of the prompt sections (Gmail's section is already dropped at `on`); `list()` marks every row unavailable.
- **Switched to `on` mid-session**, the declared servers are still running and, being MCP servers, run outside the command sandbox with the network. So **each tool call resolves the level itself** before touching the service: the configured level through `ragon-airgapped`, then any seal under `$XDG_RUNTIME_DIR/ragon-airgapped/` written by its parent `ragon` process (the server's parent pid is the session's `ragon`; seals record their writer). At `on` the call returns the level's message and makes no request. Phase 0 confirms the server's parent is the `ragon` process and not an intermediate.
- **The `/apps` rows at `on`** have no link and no actions, so the browser is not opened from an air-gapped session either.

## 9. Drive in the service

**Scope, measured (§11.1 item 5):** GNOME's client is refused for `drive.readonly` ("This app is blocked") and accepted for the full `https://www.googleapis.com/auth/drive`, the scope GNOME itself requests. Drive therefore asks for the full scope, and the service is read-only by construction (below).

- **Breadth (decided): My Drive and shared drives.** `files.list` with `corpora=allDrives`, `includeItemsFromAllDrives=true` and `supportsAllDrives=true`, and `supportsAllDrives=true` on every read. Results name the shared drive a file is in. More files means more attacker-controlled text reaching the model; §6.1's wrapping and §10 apply unchanged.
- **Transport:** Drive REST v3 over HTTPS with the account's access token, which the service already refreshes. `files.list` (`fields` limited to id, name, mimeType, modifiedTime, owners, driveId), `files.export` to `text/plain` (Docs, Slides) and `text/csv` (Sheets), `files.get?alt=media` for `text/*` files under 1 MiB.
- **Caps:** 20 results, 20,000 characters per read, 10 MiB per export request; PDFs and other binaries are refused in Phase 2 (PDF_SEARCH is where text extraction belongs).
- **Endpoints:** `GET /drive/search?q=&limit=` and `GET /drive/file/<id>`, behind the same shared-secret header as `/search` and `/message/<id>`.
- **Status:** `/status` reports each account's granted scopes, which is what `list()` reads (§4.1). ~~The status stays unauthenticated and carries addresses and scope names only.~~ Superseded 2026-12-30 by §15.

## 9a. Calendar in the service

Added at the user's request. **Scope, measured (§11.1 item 5):** `calendar.readonly` is refused for GNOME's client and the full `https://www.googleapis.com/auth/calendar` is accepted, so Calendar asks for the full scope and the service is read-only by construction.

- **Transport:** Calendar API v3 over HTTPS with the same refreshed token: `calendarList.list` (the account's calendars), `events.list` with `singleEvents=true`, `orderBy=startTime`, `timeMin`/`timeMax`, and `q` for search; `fields` limited to the columns of §6.1.
- **Caps:** 50 events per call, a 366-day window at most, 20,000 characters for one event's description.
- **Endpoints:** `GET /calendar/events?from=&to=&calendar=&q=&limit=` and `GET /calendar/event/<calendar>/<id>`, behind the shared-secret header.
- **Read-only:** no insert, update, delete or RSVP, in the service or the tools. Event descriptions and invitations are attacker-controlled text (anyone can send an invitation); §6.1's wrapping applies.

## 10. Egress and security

**0.9.13 (2026-12-30).** §15 supersedes the read-only service and tool rule below and the unauthenticated status rule in §§4.1 and 9. Authenticate the owner before returning any address or scope.

- **No new destination for `ragon`.** The hooks return before any directory request; `codex_apps` does not start; the tools reach `127.0.0.1:8767` only. The service reaches `imap.gmail.com`, `oauth2.googleapis.com` and, new, `www.googleapis.com` (Drive and Calendar), as a container, not from `ragon`. The egress audit's allowlist already has 8767; its `--tui` run gains a scripted `/apps` open to show the screen makes no other connection.
- **Read-only by construction at two layers, not three:** the service's verbs and the tools' verbs. **The OAuth tokens for Drive and Calendar carry full read-write permission**, because GNOME's client is allowed only the exact scopes it is verified for (§11.1 item 5); Gmail's `mail.google.com` was already a full scope. So the token is the thing to protect: it is sealed on the machine like Gmail's (GOA §0), never leaves the service container, and the service exposes no endpoint that writes. Anyone who obtains the token can write; the spec does not claim otherwise.
- **Prompt injection:** a shared document is attacker-controlled text, like an email. §6.1's wrapping, §6.3's tool-only advertising and §8's air-gap check are the mitigations; none of them is a guarantee, and the spec does not claim one.
- **The token stays on the machine,** sealed as today (GOA §0); `/apps` never sees it.

## 11. Phases

**Phase 0, read and probe (no product code).**
1. H2's mapping: the app-server protocol's `AppInfo` (`app-server-protocol/src/protocol/v2/apps.rs:118`) against the connectors crate's; whether `paginate_apps` and `apply_app_enabled_state` can be reached from the hook's file without widening visibility (which would cost patch bytes).
2. `/apps` with a `http://localhost` install URL: opened by `webbrowser::open`; the app page's "I've connected it" refresh; the on/off switch writing `[apps.ragon_gmail]`.
3. No browser (SSH session): what Codex prints, and the paste-back path end to end.
4. The MCP server's parent pid is the session's `ragon` (§8).
5. The Drive and Calendar scope tests (§9, §9a): one sign-in asking for both. **Done** (§11.1 item 5).
6. Patch size of H1 + H2 as written.

**Phase 1, Gmail.** The crate and hooks (§4), `ragon apps serve gmail` (§6.1), the launcher's declarations and prompt (§6.2–6.3), `ragon-admin google start` and `/connect?app=gmail` (§5), the configuration (§7), the air gap (§8).

**Phase 2, Drive.** The service (§9), `/connect?app=drive`, `drive_search`/`drive_read`, the Drive row.

**Phase 3, Calendar.** The service (§9a), `/connect?app=calendar`, `calendar_events`/`calendar_search`, the Calendar row.

**Phase 4, optional.** `$` mentions (§4.3): hook `app/installed` and map a mention of a Ragon app to a one-line nudge naming its tools. Only if Phase 1 shows users reaching for `$gmail`.

### 11.1 Phase 0, read from the source

Read from the pinned submodule, nothing compiled; the hooks were drafted in a scratch copy of the four files they touch, not added to `codex-patches/`.

1. **H2's mapping holds, with one correction to §4.1.** The app-server's `AppInfo` in scope of `apps_processor.rs` is the connectors crate's (`connectors/src/app_info.rs:61`), the type `paginate_apps` takes and `app_info_to_api` converts; both it and the protocol's are `#[serde(rename_all = "camelCase")]`. So `list()` must emit **camelCase** keys (`installUrl`, `isAccessible`, `distributionChannel`, `isEnabled`), not the snake_case names of §4.1's table, and a missing `isEnabled` defaults to true. `paginate_apps`, `invalid_request` and `AppToolPolicyEvaluator` are all reachable from the hook's file without widening visibility; `app_info_to_api` passes `install_url` through unchanged. `Feature::Apps` (`apps`) is on by default and is **not** what the launcher's `enable_mcp_apps = false` switches off (that is `Feature::EnableMcpApps`, a different feature), so H1 needs no config change.
2. **A `http://localhost` install URL opens.** An `/apps` row sends `OpenAppLink`, the view sends `OpenUrlInBrowser`, and that calls `webbrowser::open` with no check (`tui/src/app/history_ui.rs:280`). The https-and-`chatgpt.com` check, `validate_external_url`, guards only the elicitation and tool-suggestion links (`app_link_view.rs:99,111`; `bottom_pane/mod.rs:1909`). The refresh and the on/off switch are not exercised without a build: **live check owed**.
3. **No browser:** `webbrowser::open` fails and the TUI prints `Failed to open browser for <url>: <err>`, so the URL is on screen to copy. On an SSH session `localhost:8767` is the remote machine's, so a browser elsewhere cannot reach it; this needs §5.2's paste-back path. **Live check owed.**
4. **Parent pid.** A stdio MCP server is spawned with `Command::new` in a new process group (`rmcp-client/src/stdio_server_launcher.rs:287`), not detached, so its parent is the `ragon` process, as §8 needs. Under the app server (the desktop app) the parent is the app-server process instead; §8's seal lookup must accept that case if the desktop app goes through the app server.
5. **The scope test, run** with GNOME's OAuth client (the one Ragon's Gmail uses), by a probe that stored nothing (`drive_scope_probe.py` in that session's scratchpad):
   - A consent asking for `drive.readonly` + `calendar.readonly` was **refused** by Google: "This app is blocked — This app tried to access sensitive info".
   - GNOME itself (goa 3.50.4) requests the **full** scopes `…/auth/drive` and `…/auth/calendar` (with `mail.google.com`, tasks, carddav and others). A consent for exactly `userinfo.email` + `…/auth/drive` + `…/auth/calendar` **succeeded** with the normal screen; granted: `calendar`, `drive`, `userinfo.email`, `openid`. A refresh token was issued even without `access_type=offline` (an installed-app client).
   - With that token, Drive `files.list` worked for My Drive and for `corpora=allDrives` (0 shared drives on this account), and `calendarList` returned 2 calendars.
   - **Consequence:** this client allows only the exact scopes it is verified for. Drive and Calendar request the full scopes (§5.2, §9, §9a), and the services are read-only by construction, with the token stated plainly as carrying write permission (§10). Phase 2 and Phase 3 are unblocked.
   - The probe's grant stays listed under the account's Security → Third-party connections; it was not revoked, because revoking would also cut the Gmail grant on the same client.
6. **Patch size as drafted: 2,385 bytes** (H1, H2, a 10-line helper, two manifest lines), above §4.4's 1.5–2 KB estimate. With it the series would be 36,071 bytes against today's 33,750 cap. Not raised: that is the user's decision (§4.4).

Also found: H1 also opens the `$` mention prefetch (`connector_mentions.rs:9`), which calls `app/installed`. Without the vendor's sign-in `runtime_enabled` is false there, so it never refreshes `codex_apps` and answers from the (empty) cached snapshot: no network call, and `$` stays empty as §4.3 intends. Confirm live with the first build.

### Tests

- **The crate:** `list()` against a stub service (connected, not connected, Drive scope missing, service down, timeout); level `on` marks rows unavailable; `offered()` false on a client.
- **The launcher:** declarations present only when offered, connected, enabled and allowed; `ragon_gmail = false` and the environment override win; the prompt names tools when declared and commands otherwise.
- **The MCP server:** tool list, `readOnlyHint`, wrapping, caps, refusal at a sealed `on`, a service error surfaced per account.
- **The service (Python, offline):** `/connect?app=` scope selection, `include_granted_scopes`, refusal of a grant missing the app's scope, Drive endpoints against recorded responses.
- **Live, after `codex build`:** the §3 screen in tmux, connect Gmail from `/apps`, the next session's `gmail_search` call, the egress audit with `--tui`.

## 12. Open questions

All four answered by the user:

1. **A connected app mid-session:** ~~restart is acceptable. Tools arrive at the next start or `ragon resume`; no live hook (§6.2).~~ Superseded 2026-12-30 by §15 (next message).
2. **The Google service:** on by default on a node (§5.1).
3. **Drive's breadth:** My Drive **and** shared drives (§9).
4. **Calendar:** yes, read-only, as a third app (§9a, Phase 3).

Also decided: the patch series may grow to 37.5 KB in all (§4.4).

## 13. Not proposed

**0.9.13 (2026-12-30).** §15 supersedes the exclusion below for sending a file by Gmail and uploading a file to Drive. The other exclusions still apply.

- **Sending, drafting, labelling, writing to Drive, or creating, changing or answering calendar events.** Out of scope for every phase; a draft-only Gmail verb would be a separate spec with its own risk section.
- **The upstream vendor's connectors alongside Ragon's.** With the vendor's sign-in, H2 would still answer with Ragon's list, hiding the upstream vendor's; Ragon never holds that sign-in, so the case does not arise in a supported setup.

## 14. As written (branch `apps/phase1`)

Written while an overnight SWE-bench run held the machine, so nothing was installed and no live `ragon` session ran; what was compiled and tested is listed in §14.3.

### 14.1 What exists

- **`ragon-rs/apps/` (`ragon-apps`).** `offered()` (the node-id file exists and `DREAMFERENCE_RAGON_APPS` is not off: no network, cheap enough for every gate check), `list()` (the three rows as camelCase `AppInfo` JSON; "Not running: `ragon-admin google start`" with no link when `/status` does not answer; "Unavailable at /airgapped on" with no link at a configured `on` or under a seal its own process wrote), `parse_status()` (reads the service's new `accounts` with scopes, and an older service's `email` list as Gmail-only), a std-only HTTP/1.1 client for the loopback service (`http.rs`), and the MCP server (`mcp.rs`).
- **The MCP server** (`ragon apps serve gmail|drive|calendar`): line-delimited JSON-RPC (`initialize`, `ping`, `tools/list`, `tools/call`, notifications ignored). Tools as §6.1, each with `readOnlyHint: true`, `destructiveHint: false`, and a description saying `<untrusted>` text is data. Every call resolves the air gap first: the configured level, then any seal whose content is the server's **parent pid** (seals record their writer's pid; the parent of a stdio MCP server is the `ragon` process, §11.1 item 4). At `on` no request is made. Each item of an answer is wrapped as `<untrusted source="…" id="…">`, and a literal `</untrusted>` inside an item is defused so it cannot close the block early. The secret is read from `~/.config/dreamference/gmail/service-secret` (`RAGON_GOOGLE_SECRET_FILE` overrides, for tests).
- **Patch `0022-ragon-apps` (1,371 bytes as drafted; 1,307 bytes today after the patch series' `index` lines were dropped; below §4.4's 2.4 KB estimate).** The TUI and the app server already depend on `ragon-launcher` (patch 0002 for the TUI, and patch 0019 for the app server since 0017 was removed), so the hooks call `ragon_launcher::apps::{offered, list}` and **no manifest line is needed**; the launcher re-exports the leaf crate. H1: `(self.has_chatgpt_account || ragon_launcher::apps::offered())`. H2: when `Feature::Apps` is on and `list()` answers, the rows are deserialised into the connectors crate's `AppInfo`, passed through `AppToolPolicyEvaluator::apply_app_enabled_state` and `paginate_apps`, and returned before the auth gate. The cap is raised to 35,250 (series 35,057; with 0021's 882 bytes, 35,939).
- **The launcher** (`src/apps.rs`): `ragon apps serve|list`; at start, one `-c mcp_servers.ragon_<app>.…` declaration per app that is offered, connected (an account holds its scope), not switched off (`DREAMFERENCE_RAGON_<APP>`, `ragon_gmail = false`, or `[apps.<id>] enabled = false` in `$CODEX_HOME/config.toml`), and not at a configured `on`; the 15 s start-up grace (`mcp_optional_startup_grace_ms`) is added once, shared with the code index; the prompt section names the tools (one line per app with its accounts, and the untrusted-data paragraph). When no app is declared the old Gmail shell section is used, unchanged. Forwarded to the server: `HOME`, `XDG_RUNTIME_DIR`, `CODEX_HOME`, `DREAMFERENCE_CONFIG_PATH`, `DREAMFERENCE_RAGON_AIRGAPPED`, `RAGON_GOOGLE_SECRET_FILE`.
- **The service** (`gmail_search_service.py`): `POST /api/google/oauth/start?app=` asks for `userinfo.email` plus the app's full scope with `include_granted_scopes=true`; both callbacks go through `accept_grant` (the app's scope must be in the grant, else the box-to-tick message) and record the granted scopes per account as a union (`save_token(..., scopes=)`; an account stored before scopes were recorded counts as Gmail); `/status` adds `accounts: [{email, scopes}]`; `/connect?app=` names the app, warns that Google words Drive and Calendar as full access, and has a paste-back box for a browser on another machine (§5.2); `/drive/search`, `/drive/file/<id>`, `/calendar/events`, `/calendar/event/<calendar>/<id>` behind the shared secret.
- **`google_workspace_reader.py`** (new, stdlib only, staged into the container beside `service.py`): Drive `files.list` with `corpora=allDrives` (My Drive and shared drives), Docs/Slides exported as text and Sheets as CSV, `text/*` under 1 MiB downloaded, everything else refused with its type; Calendar `calendarList.list` and `events.list` (`singleEvents`, `orderBy=startTime`, `q`) merged earliest first, and `events.get`. Ids come back as `"<account>|<id>"` (calendars too), so a later read goes to the right account. A test asserts the module contains no write verb.
- **`ragon-admin google start|stop|status`** (`google_service.py`): adopts an existing `dreamference-gmail` (the web UI's included), otherwise creates it on `dreamference-sidecars`, as the invoking user, published on `127.0.0.1:8767`; `server start` calls `ensure_on_node()` (only when a node id exists and no container does; never blocks the model). `configure` now also stages the reader.

### 14.2 Departures

- Patch number `0022` (masking holds `0021`) and no manifest lines (§4.2 planned two).
- `offered()` means "this machine has a node id", not "the model server is local": the hook cannot know the session's host, and a client has no node id.
- `list()` reads the configured level and the caller's own seal; a session switched to `on` mid-session sees the rows as available until `/apps` is reopened after the seal is written, but its tool calls refuse regardless.
- `$` mentions stay off (§4.3), unchanged.

### 14.3 Tested, and owed

- `ragon-apps`: 19 unit tests (rows, status parsing, the HTTP client against a local socket, the MCP protocol, every tool's path, the air gap, untrusted wrapping), clippy clean; run standalone with `serde_json = "1"`.
- In a scratch export of the pinned Codex with the whole series and patch 0022 applied (`git apply --check` clean): `cargo test -p ragon-launcher -p ragon-apps` passes (launcher 150, 1 ignored; apps 19), and `cargo check -p codex-tui -p codex-app-server` passes, so both hooks type-check against the real `AppInfo`, `AppToolPolicyEvaluator` and `paginate_apps`. Nothing was linked or installed.
- Python: `tests/test_ragon_apps_service.py` (19); the full suite without the live slash-command file: 738 passed, 9 skipped.
- **Owed, needing `ragon-admin codex build` and a free model server:** the `/apps` screen in tmux (three rows, Connect opening `localhost:8767/connect?app=…`, "I've connected it" refreshing, the on/off switch writing `[apps.ragon_gmail]`); the no-browser path over SSH; a session's first-turn `gmail_search`, `drive_search` and `calendar_events` calls against real accounts; the egress audit with `--tui` (expected: only 8000 and 8767 from `ragon`); `ragon-admin google start` on a machine without the web UI; the service restarted so `/status` reports scopes (until the running container is recreated, it answers the old shape, which `list()` reads as Gmail-only).

### 14.4 Merged and released

Merged; `/apps` is a preview. Checked with the build installed: `/apps` lists Gmail, Google Drive and Google Calendar with their states; Connect opens the service's connect page; the egress audits (`exec` and `--tui`) see only the model server and the Google service on loopback (8000, 8767). Still owed from §14.3: first-turn `gmail_search`, `drive_search` and `calendar_events` calls against real accounts, the no-browser path over SSH, and `ragon-admin google start` on a machine without the web UI. The patch is `0022-ragon-apps` and the cap that held it was 43,000 bytes (64,000 bytes today, `tests/test_codex_branded_builder.py`; [RAGON_CODEX](./DREAMFERENCE_RAGON_CODEX.md)).

## 15. Connect once for every session (0.9.13, tracker #6398)

When a user connects Gmail, every session belonging to that user can use Gmail. The same rule covers Drive, Calendar and each future connected app. A connection belongs to the Ragon account. With Ragon accounts switched off, it belongs to the operating-system user. Being an administrator, starting a service or operating a bridge gives no access to someone else’s connections.

### Which sessions get tools today?

This table follows the 0.9.12 source at `26b891f9732c`. “At launch” means the model host is local, the launcher is on a node offering apps, the service answers, a connected account holds the required scope, the app is enabled and the air gap permits it. In `ragon-rs/src/lib.rs`, `prepare_args` calls `declared` and `with_servers` in `ragon-rs/src/apps.rs`. They add an MCP server for each qualifying app to the launch arguments. Opening the picker runs `ragon_apps::list` again. Refreshing its rows does not add a missing server to an existing turn. The table describes code paths. The real-machine proofs below are still due.

| Session | App tools in 0.9.12 | Where the choice is made |
| --- | --- | --- |
| Terminal on the node | Yes, at launch | `ragon-rs/src/lib.rs::prepare_args` declares the servers. The older Gmail shell instructions are a fallback, not an MCP declaration. |
| Desktop app on the node | Yes, at app-server launch | `desktop/electron/src/server.ts`, `AppServer.start`, starts the launcher once and reuses the process. |
| Web | Yes, if the serving process had the apps at launch | `ragon-rs/web/src/app_server.rs::server_args` starts the shared app-server. Opening another tab can reuse it. |
| Ask | Inherits the serving process’s declarations | The desktop and web Ask view uses `desktop/ui/src/App.tsx` (`startAsk` → `thread/start`) and `turns.ts::sendMessage` (new turn → `turn/start`) through its app-server bridge. Neither request declares a Google server. |
| Work, including Desk Work | Inherits the serving process’s declarations. Sending also needs approval support. | `AppServer.start` above provides the desktop server. `ragon-rs/src/apps.rs::with_servers` checks Desk Work and the launch approval policy. |
| [Coordinator (the home session), chat decision 0.1](https://github.com/dreamference/ragon/blob/a4404dd9208411615c1a74883de1614969d0eeab/specs/DREAMFERENCE_RAGON_CHAT.md#01-messengers-are-views-of-one-thing) and linked phone threads | A signed-in bridge thread inherits the web app-server’s declarations. An answers-only group guest has no app tools. | `ragon-rs/chat/src/agent.rs::run_link` and `run_answers_link` choose separate web routes. In `ragon-rs/signal/src/serve.rs`, `carry_out_one` opens Chat, Desk Work or Ask threads. Opening a phone thread does not itself attach Google tools. |
| Night Shift | Local tasks can get reads at launch. A task received from another machine explicitly disables Gmail. | `dreamference/night_shift/night_shift_task_run.py`, `NightShiftTaskRun._exec` runs the launcher. `remote_sandbox` sets the Gmail switch and supplies the task’s own home. |
| Automations | A scheduled run can get reads at launch. A heartbeat inherits its bound server’s tools. | `ragon-rs/automations-runner/src/cli.rs::main_with` starts a background app-server for the former and opens the live socket for the latter. Neither connects a new app on behalf of the user. |
| Remote session running on a node | Inherits the host session’s tools, subject to the same launch checks | `desktop/electron/src/remote-sessions.ts`, `RemoteSessions.handle`, resumes the host thread and forwards turns to it. |
| Session executing on a client machine using a node’s model | No built-in Google app tools | `ragon-rs/src/apps.rs::declared` returns early for a nonlocal model host. In `ragon-rs/apps/src/lib.rs`, `offered` also requires a local node ID. |

### Service and caller identity

Today one node runs one `dreamference-gmail` container. Its `save_token` stores grants by Google address in one store without a Ragon or OS owner. The service uses one shared secret for data requests. Its unauthenticated `/status` returns every connected address and its scopes.

For 0.9.13 the service can still run once per node. Partition grants by owner and Google account. Authenticate status, connect (including the consent callback) and disconnect. Only the owner can list their addresses and scopes, add a grant, or remove one. Bind the consent transaction to its initiating owner. For loopback calls require a node-issued session credential tied to the signed-in Ragon account. With accounts off, issue it over local IPC that verifies the caller's OS identity from the operating system. A loopback address, the service secret and an owner name supplied by a caller do not establish ownership. Apply decision 3 below before exposing any existing grant.

| Caller | Owner used at discovery and on each call |
| --- | --- |
| (a) Client machine | Use the existing signed-in node link (the signed-in account bearer plus the paired-client credential on the desktop remote-session link, or the authenticated session cookie for a browser). Bind its node-side record to the account that signed in, or, with accounts off, the node OS user who authenticated the pairing. With accounts off, use an owner-bound device pairing or browser session issued by that node user. Honor link permissions. An expired, revoked or unmapped credential gets no apps. |
| (b) Dispatched Night Shift task | Today `NightShiftTaskRun.remote_sandbox` disables Gmail alone. At dispatch, bind the job and sender to the authenticated link. At execution require that the verified sender maps to the job owner's identity on the serving node under (a). Without that match, withhold every app, including Drive and Calendar. |
| (c) Shared app-server or resumed thread | Resolve tools and results for the authenticated account sending this turn, including after resume or a change of client. Neither the process owner nor the prior turn establishes this caller's identity. |
| (d) Group session | Today the bridge has an answers-only guest path. Under the chat spec’s [Groups and messenger details](https://github.com/dreamference/ragon/blob/a4404dd9208411615c1a74883de1614969d0eeab/specs/DREAMFERENCE_RAGON_CHAT.md#groups-and-messenger-details), a group owns a separate session. No member can see or trigger another member's apps, including the bridge operator's. For the owner's own messages apply decision 2. |

### Decisions for implementation

1. **Unattended sends and receipts** (owner ruling, 2026-12-30). Verified Night Shift and automation runs send without a permission step. List every send in both the run report and the owner's notification, naming the mail recipient or uploaded file.
2. **Group owner's own turn** (proposed; the owner's answer is awaited, 2026-12-30). A group session has no private apps, including when the person who connected an app sends the message.
3. **Grants present at upgrade** (proposed; the owner's answer is awaited, 2026-12-30). With accounts off, assign them to the node's installing OS user. With accounts on, quarantine them until the first administrator confirms their own Google connection once. Bind only that confirmed grant to that administrator's personal account. No other user sees a pending grant or gains access through an administrator role.

### Rules for 0.9.13

- Resolve the owner at the node for discovery, connect, manage, disconnect and every tool call. Use that owner for account names, search results, item IDs, attachments, cached results and writes. A session without an established owner gets no private app data. A group guest cannot borrow the bridge operator’s connection.
- A client uses its existing signed-in link to the node. The node contacts Google and returns only the authorized result. Provider access and refresh tokens stay on the node. An unavailable link produces an unavailable result for that session.
- A new session sees its owner’s enabled apps immediately. A running session sees a newly connected app on its **next message**, without reopening the picker, restarting or creating a thread. Disabling, disconnecting or losing a grant also takes effect in running sessions. Recheck access when a tool runs, including calls made with an older item ID.
- This applies to every row above, including Coordinator on each messenger (#6314). Night Shift and automations, including heartbeats, may read and send with connected apps just as any session of the user who owns the run. Resolve that identity again when the run executes.
- At `/airgapped on`, apps are unavailable. Make no provider request, including through the client link. Enforce this when listing and calling tools and when the level changes during a session. To turn off an app, use its existing `/apps` switch (§7). That turns off reads and writes for the app. For launch environments that set `DREAMFERENCE_RAGON_GMAIL` or `DREAMFERENCE_RAGON_DRIVE`, the environment override takes precedence over the switch.
- Today `desk_send_allowed_with_env` and `with_servers_for` withhold `RAGON_SEND_CARD_OK` for unattended launches. The MCP server checks `sends_allowed` and requires an explicitly confirmed card. Night Shift's `exec`, background runs, automations and approval `never` cannot send today.
- In 0.9.13, the node verifies the run record, kind and owner at execution and issues authority scoped to that run and owner for `gmail_send_file` and `drive_upload`. The app service validates that authority on each write without prompting for approval **for the owner's verified Night Shift and automation runs**, including heartbeats. List each send for the owner as specified in decision 1. A generic background process, `exec`, or approval `never` alone supplies no authority. Text in a mail or a file can cause a send with nobody watching.
- Both write paths require enabled `desk_work`, an enabled app, a valid grant for the selected account and the existing file checks. Recheck these, the owner and the air gap immediately before writing. Disabling `desk_work` withholds writes and leaves permitted reads available. Attended sessions, including private messenger views, require the owner's affirmative per-call card. A missing, denied or expired confirmation stops the write.
- Report failures against the affected Google account. An IMAP search or header failure is an error, even if another account returned results (#6338). A refresh failure never selects another sender or upload account (#6340). Connect succeeds only after the grant is stored (#6349).

### Child work for #6398

| Child title | Deliverable |
| --- | --- |
| Bind connections to their owner | Carry the Ragon account, or OS user with accounts off, through authenticated loopback calls, consent and its callback, partitioned storage, status, reads, writes and disconnect. Migrate old grants under decision 3 and prove pending grants stay private. |
| Reach apps from a client | Route discovery and calls over the existing signed-in link with authenticated pairing-to-owner mapping, including OS users, link scope and air-gap checks. Deny unmapped clients. |
| Refresh tools before the next message | Update declarations and instructions for active terminal, app-server and remote threads, including Ask and Work. Rebind the caller on shared servers and resumed threads. |
| Bind phone and unattended turns | Carry the verified owner through each messenger’s Coordinator, Night Shift, scheduled runs and heartbeats. Isolate group sessions under decision 2, deliver attended confirmation to the private view and reject all apps for an unmapped dispatched sender. |
| Authorize and report unattended sends | Implement run-scoped authority at the scheduler and app service, the checks for both write verbs and the decision 1 receipts. Replace the Desktop §17.4 blanket refusal test with positive and negative cases. |
| Keep errors with their account | Cover partial reads, failed refresh, write approval and failed grant storage with #6338, #6340 and #6349. |
| Run the session matrix | Record one result per row, placement and app, plus the isolation, write and air-gap checks below. |

### Proof on a real node and a separate client

1. Use controlled Google accounts with distinct mail, file and calendar markers. Open sessions before consent. Connect each app once as the first Ragon user. In **every table row**, send the next message and use a real tool to retrieve its marker. Repeat in a newly opened session. Cover desktop and web Ask and Work, each messenger’s Coordinator and linked threads, local and dispatched Night Shift, scheduled runs and heartbeats. Record the session kind, execution machine, app, operation and outcome without account identifiers or message contents.
2. From the separate client, both drive a node-hosted session and start a locally executing client session. Repeat discovery and the reads. Verify the node alone handles provider credentials. Disconnect the link and check the client reports unavailability. Reconnect and verify that no second consent is needed.
3. On the same node, connect different fixtures for two Ragon users. In both directions prove each can find its own markers and cannot list the other’s accounts, read the other’s mail or files by saved ID, or use the other’s sender or upload destination. Include an administrator, a phone view of Coordinator, an unattended run and a resumed client thread. On a shared app-server resume under the other account and check the next turn. Dispatch from the second machine with a verified matching sender, then with a mismatched or unmapped sender: only the match can use its apps; the others cannot list or invoke any app. In a group, try the other member’s message and the connecting owner’s own message; check isolation and decision 2, including attempts to trigger a send. Repeat with two OS users and Ragon accounts off. Check anonymous status, cross-owner connect callbacks and disconnects reveal or change nothing. Upgrade pre-existing grants and verify visibility before and after the assignment or confirmation in decision 3.
4. For an attended write, approve one test attachment and one upload. Verify the sender and destination at the fixture. Deny a second request and verify no write. In Night Shift and automations, use `gmail_send_file` and `drive_upload` with verified run authority; verify both writes reach the destination without a permission step, and check that each send appears in the run report and the owner's notification. Repeat with missing or wrong-owner authority, generic exec and disabled Desk Work; verify no write. Exercise approval and denial in a private messenger view. Disconnect an account after approval and verify the write stops. Revoke a grant, disable an app and switch a live session to air gap `on`; check stale calls refuse, the next message reflects the change and no provider request occurs at `on`.
5. Induce the three tracked failures with controlled fixtures. Check partial results identify the failed account, writes never switch accounts and a failed save never reports a connection. Receipts contain only fixture labels and outcomes.
