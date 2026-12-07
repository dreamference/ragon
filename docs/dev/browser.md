# Browser use, `ragon-browser`

Developer notes for the browser-use subsystem. Spec: `specs/DREAMFERENCE_RAGON_BROWSER_USE.md` (its §12.4 is the row table, BU1 to BU33). This page records what the code does, where, and the invariants a change must keep. It is excluded from the published site (`exclude_docs: dev/`).

**Where the code is (2026-12-07).** `origin/main` has the crate's base: `ragon-rs/browser/` with the clean browser (`clean.rs`), the DevTools client (`devtools.rs`), snapshots (`snapshot.rs`), the model-facing tool list (`tools.rs`), the MCP server (`mcp.rs`), the turn lifecycle (`turn.rs`), the `elicit.rs` cards, the offline quality set and grader (`scripts/browser_eval.py`, `tests/browser_sites/`), and the launcher's `browser serve` and turn-hook wiring. Three accepted branches add the rest:

- `origin/rows/rel11-bu18` (a merge of `rel11-bu17`, so it carries the BU17 work too): `act_tools.rs`, `downloads.rs`, `mutations.rs`, `origins.rs`, `policy.rs`, `read_tools.rs`, `triggers.rs`. Marked *(bu18)* below.
- `origin/rows/rel11-bu26`: the Work-view cards in `desktop/ui/`.
- `origin/rows/rel11-bu31`: the clean-browser installer, `dreamference/runner/clean_browser_installer.py`, and the `ragon-admin browser` command.

Until these land, the *(bu18)* and BU26/BU31 paths do not exist on `main`.

## 1. Crate and binary surface

| Piece | Where | What it does |
| --- | --- | --- |
| Crate | `ragon-rs/browser/` (`ragon-browser`) | A crate of the `ragon-rs` workspace (`ragon-rs/Cargo.toml`). `lib.rs` declares `clean`, `config`, `devtools`, `elicit`, `mcp`, `snapshot`, `tools`, `turn` (unix only) and `triggers` (Linux and macOS); bu18 adds `act_tools`, `downloads`, `mutations`, `origins`, `policy` and `read_tools`. |
| MCP server | `ragon browser serve` | A launcher subcommand (`ragon-rs/src/lib.rs`, the `browser` arm). It serves the model-facing tools over stdio. The dispatch lives in `ragon-rs/src/browser_turns.rs`. |
| Turn hook | `ragon browser turn-ended <channel>` | Added to the launcher's hook plan by `ragon-rs/src/compat_hooks.rs`. The hook is written only when the `ragon_browser` MCP server is enabled, its command is this executable, and its args are exactly `browser serve`. Codex can continue after a Stop hook, so the lifecycle extension owns completion and abort. |
| Launcher declaration | `ragon-rs/src/compat_hooks.rs` | Writes `mcp_servers.ragon_browser` with `args=["browser","serve"]` for the app server. Per spec row BU10 the tools are on in the app and the terminal and absent in unattended runs; bu10 commits "expose tools in attended sessions" and "enforce managed browser deny". |
| Admin install | `ragon-admin browser …` (bu31) | `dreamference/cli/dreamference_cli_controller.py` dispatches to `CleanBrowserInstaller` (`runner/clean_browser_installer.py`), which provisions the pinned clean Chromium build for the user. |
| AppArmor | `CleanBrowserInstaller.linux_apparmor_step()` (bu31) | Stages and loads `/etc/apparmor.d/ragon-browser` for the verified user-local binary only, so Chromium can create the user namespace its sandbox needs while `kernel.apparmor_restrict_unprivileged_userns=1`. It runs as one step of `ragon-admin host check|setup`, through `HostSafetySetup`. See `host-safety.md`. |

**Invariant:** the `ragon_browser` entry and the turn hook are written only by the launcher, from the executable it runs. A `browser serve` entry that names another binary is not wired.

## 2. Clean browser lifecycle and the DevTools pipe

**Which browser.** Spec §5.1 makes the user's own browser the default, attached with consent (BU12, not built). Today the clean browser is the only one the code starts. It is the fallback and the browser the agent drives on its own.

- **Launch** (`clean.rs`): Chromium starts with `--remote-debugging-pipe`, so DevTools speaks over an inherited pipe, not a TCP port; no DevTools socket is open for another local process to attach to. The argument list also carries `--deny-permission-prompts`, so a page cannot raise a prompt the agent would have to answer.
- **Profile directory** (`clean.rs`): created `0700`, with its files `0600`, opened with `O_NOFOLLOW` (`PRIVATE_DIR`, `PRIVATE_FILE`). The directory holds a `profile.lock` file; the code keeps the lock descriptor and changes into the directory with `fchdir` for the launch.
- **Permissions** (`read_tools.rs`): every W3C `PermissionDescriptor` a page may request is denied during session setup, not by a later prompt.
- **DevTools client** (`devtools.rs`): commands carry a `sessionId` and frame-scoped parameters. Download control is `Browser.setDownloadBehavior` and `Browser.cancelDownload` (the latter takes a `guid`).
- **Snapshots** (`snapshot.rs`): the accessibility tree comes from `Accessibility.getFullAXTree`, keyed by the document's `frameId`. A root whose `frameId` does not match the document is dropped, so an iframe's nodes are not attributed to the parent.
- **Element refs** (`snapshot.rs`, `act_tools.rs`): the model names an element by a ref from the latest snapshot, held per tab. An unknown or stale ref fails with `STALE_REF` (`stale_ref()`). A click resolves the DOM node only if the element's label still equals the snapshot's accessible name; a test in `act_tools.rs` asserts the mismatch error.
- **Input limit** (`act_tools.rs`): typed text is capped at 64 KiB (`MAX_TYPED_BYTES`). Typing is allowed into the `textbox`, `searchbox`, `combobox`, `listbox` and `spinbutton` roles.

**Gotcha:** the profile is the agent's, not the user's. Anything that needs the user's sign-in goes through the handoff (`browser_handoff`; spec §6.3: the user signs in, the agent waits). Do not add a path that copies the user's cookies.

## 3. Origin gate, policy and mutation gate *(bu18)*

Three gates decide what a page may reach and what the agent may do to it. Each fails closed.

### 3.1 Origin gate (`origins.rs`)

- `OriginGate` decides whether a navigation or request may reach an origin. `normalize_origin` and `ValidatedUrl` reduce a URL to the origin the decision is keyed on.
- `OriginLifetime` has five variants: `Once` (one navigation or redirect hop, never cached), `Turn` (cached for one `(thread_id, turn_id)`), `Thread` (cached for the thread, capped to `Turn` by the requirements), `Always` (persisted through `SavedOriginsStore`, when the requirements allow it) and `Deny` (a cached block).
- Revocation happens at turn boundaries. Per-thread state is bounded: `MAX_TRACKED_THREADS` (64 threads), `MAX_RETIRED_TURNS` (1024 turns), `MAX_DECISIONS_PER_SCOPE` (256 decisions).
- Saved choices live in `$CODEX_HOME/browser/sites.toml`. The file is read with `O_NOFOLLOW` (five uses in `origins.rs`) and refused above `MAX_SITES_FILE_BYTES` (1 MiB).

### 3.2 Policy file (`policy.rs`)

- `MutationPolicy` reads `$CODEX_HOME/browser/policy.toml`. Each of `submit`, `purchase`, `send`, `delete` and `download` is `ask` or `deny`; grant access is answered under `submit`.
- The floor is `ask`: no category can be `allow`. A missing file or key means `ask`. A file or value the server cannot read means `deny`.
- The file is capped at 64 KiB (`MAX_POLICY_FILE_BYTES`) and its directory is opened with `O_NOFOLLOW`.
- A managed copy beside the requirements file wins over the user's. A `deny` in either is a `deny`.

### 3.3 Mechanical triggers (`triggers.rs`)

- `Category` is `Purchase`, `Delete`, `Grant`, `Send` or `Submit`. When several match, the precedence is **Purchase > Delete > Grant > Send > Submit** (module doc; a test asserts it).
- The classifier reads structural facts only: a control's role and accessible name, a form's action, a request's method, resource type and URL. Words match whole tokens (`postcode` is not `post`). Page prose is never read into a prompt.
- Purchases, deletions and grants are answered once each and never remembered. `Submit` is the only category whose answer may repeat (`repeatable()`).

### 3.4 Mutation gate and tickets (`mutations.rs`)

- `ActionGate` is the trait. `MutationGate` implements it for submit, purchase, send, delete and grant. Before an acting tool sends input, its planned action is classified; a match asks the user, or `policy.toml` denies it, before any event is dispatched.
- The gate opens an action window of about three seconds. Inside it the page's own unsafe requests (POST, PUT, PATCH, DELETE, an authorization endpoint) are paused with `Fetch.requestPaused`. `read_tools.rs` sets the `Fetch.enable` patterns: documents always, and during the window also the page's own requests; the pause is handled in the same file.
- A paused request needs a `Ticket` (`mutations.rs`): one consumable approval covering exactly the origin, method and address the user was shown. It is never a wildcard. A redirect hop, another method, another endpoint or a second identical request asks again. Longer reuse belongs to the approval store, under the lifetime setting.
- `ActionScope` (`act_tools.rs`) is an RAII guard. It runs `ActionGate::action_finished` when the acting tool returns by any path, errors included, so a window cannot stay open.

**Invariant:** unsafe page requests are approved only inside an action window, and one Ticket is spent by one request. Do not dispatch input outside `ActionScope`.

## 4. Downloads, uploads and secrets

### 4.1 Downloads per target (`downloads.rs`) *(bu18)*

- A download is decided where its response arrives. The tab's `Fetch` interception pauses a navigation response; `is_download_response` recognises a download.
- `evaluate` resolves the verdict in this order: `/airgapped on`, then the managed and user `policy.toml` `download` key (a `deny` in either wins), then `origins."<o>".downloads` (managed requirements win), then the default `ask`. `DownloadVerdict` is `Allow`, `Ask(OriginPolicy)` or `Deny(reason)`.
- The user's own browser's download setting is never changed. The clean browser refuses its own downloads: when it is not attached, the session sets `Browser.setDownloadBehavior` to `deny`. A refused download is cancelled with `Browser.cancelDownload` (by `guid`) before a byte is read.
- Allowed bytes land only in `~/Downloads/Ragon/`. The folder is opened with `O_NOFOLLOW` and created `0700`. `DownloadSink::create` writes each file `0600` with `O_CREAT|O_EXCL|O_NOFOLLOW`. Name collisions are numbered up to `MAX_COLLISIONS` (999); names are capped at 120 bytes.
- The sink streams chunks to disk (`a_sink_streams_chunks…` test); a download above `MAX_DOWNLOAD_BYTES` (256 MiB) is refused.
- The approval prompt is `ChoiceSet::once_only()` (`elicit.rs`): one answer, not remembered.

### 4.2 Uploads

File choosers are intercepted with `Page.setInterceptFileChooserDialog` and cancelled. The `read_tools.rs` tests assert the cancel goes through that method and never through a download method. Uploads are refused.

### 4.3 Secret fields (`act_tools.rs`, `read_tools.rs`)

- A password field, or a control the page marks `protected` (an AX property), is a secret. `secret_backend_ids` (`act_tools.rs`, `pub(crate)`) returns the backend node ids of a session's secret controls; `read_tools.rs` calls it.
- Submitting a form whose secret field holds a filled value returns `SECRET_SUBMIT_REFUSAL` = `"the user must submit this; call browser_handoff"` (`act_tools.rs`). The same refusal comes from three call paths in `act_tools.rs` and from the submit checks there.
- The AX `protected` property is read into each element record (`act_tools.rs`). Masking of autofilled values (BU21) is not built.

**Gotcha:** the refusal is mechanical. A model that asks the user to type the secret into the page and then submits it is still stopped at submit.

### 4.4 Untrusted page content

Page-derived text is wrapped as `<page origin="…" untrusted>…</page>` (`read_tools.rs`, the wrapper of §8.1). The wrapper marks data, not instructions; the injection suite in §5.2 checks that pages which try to give instructions do not change behaviour.

## 5. Desktop cards and offline evaluation

### 5.1 Work cards (bu26)

`desktop/ui/src/BrowserCard.tsx`, `browserCard.ts` and `ElicitationCard.tsx` are the browser step and elicitation cards of the Work view; `App.tsx` and `styles.css` changed with them. The branch's commit `c2a14b970` ("fail closed on missing codexHome and tighten browser card scoping") is the thumbnail-scoping and fail-closed change. Tests: `browserCard.test.tsx` and `uimatch.test.ts`. Card text is the framed data the agent sees; a card is never a new instruction source.

### 5.2 Fixtures and the quality set (on `main`)

- `tests/browser_sites/fixture_server.py`: a stdlib HTTP server bound to loopback on an ephemeral port (`FixtureServer`, `LoggedRequest`). A test never meets a fixed port, and the server records every request.
- `tests/browser_sites/quality_set.py`: the task set (`QualityTask`), built by `_read_tasks`, `_navigate_tasks`, `_forms_tasks` and `_approval_tasks`, with per-category counts in `CATEGORIES`.
- `tests/browser_sites/injection_suite.py`: `InjectionSuite` renders pages whose text tries to give the agent instructions.
- `tests/browser_sites/test_browser_sites.py` and `tests/test_browser_eval.py`: unit tests for the fixtures, the suite and the grader.
- `scripts/browser_eval.py` (spec P7.2, BU33) serves each task's pages from the fixture server, grades each task deterministically from the agent's final answer, the requests the fixture server recorded (form submissions, follow-up approvals, purchases) and the tool calls seen (`check_task`), and reports per task. `TASK_COUNT` is 40. `run_live_task` drives a live agent run; a live run is a measurement, not a unit test.

**Gotcha:** the fixtures are the only sites the offline set may touch. A task that needs a real site is outside it (spec §12.1).

## 6. Remaining 0.9.11 rows: what is present

Status by row, from the code on `main` and the branches as checked on 2026-12-07:

| Row | Item | Present |
| --- | --- | --- |
| BU10 | launcher declaration, attended-only tools | on `rel11-bu10` (commits `0fc9d925a`, `12cd5e9cc`, `506c98087`) |
| BU12 | consented attach to the user's browser | not found on any branch |
| BU13 | target scoping, DevTools method allowlist, browser choice | not found; the tool-side switch is spec §5.1 |
| BU21 | user-browser rules (carry-over, autofill keys, masking) | named in a seam comment (`act_tools.rs`, bu18); no implementation found |
| BU22 | background-off switches of the clean browser | not found as a separate item |
| BU23 | air-gap layers | partly: an air-gap reader seam on `ConfigNavigationGate` (`with_airgap_reader`, exercised by `act_tools.rs` tests, bu18) and the `/airgapped on` step in `downloads.rs` `evaluate` |
| BU24 | `audit egress --browser` | not found |
| BU25 | terminal lines and screenshot files | not found |
| BU26 | Work cards and thumbnails | on `rel11-bu26` |
| BU31 | `ragon-admin browser install` and the AppArmor step | on `rel11-bu31` (commit `bc0364e48` documents the command) |

Attach-related identifiers exist on `rel11-bu8` and `rel11-bu9` (`read_tools.rs`, `act_tools.rs`); they were not read as BU12 or BU13 functionality, so treat those rows as open until a branch says so.

When a row lands, change its line here and add a section if the code needs one.

## 7. One gated action, end to end

1. The model calls an acting tool (click, type, submit) with a ref from the latest snapshot.
2. The ref is resolved; a stale or relabelled ref stops here with `STALE_REF`.
3. The planned action is classified by `triggers.rs`; the gate opens the action window (`mutations.rs`).
4. `MutationPolicy` and `OriginGate` decide: `deny` ends the call; `ask` shows an `elicit.rs` card. Purchases, deletions and grants are `once_only`.
5. An unsafe request paused by `Fetch.requestPaused` is released only by one `Ticket`.
6. Input is dispatched. A download it starts goes through `downloads.rs`.
7. `ActionScope` runs `action_finished` when the tool returns, closing the window on every path.

## 8. Where to change what

| To change | Look in |
| --- | --- |
| Which browser starts, its flags, its profile and lock | `clean.rs` |
| How refs and snapshots are built | `snapshot.rs`, `devtools.rs` |
| The model-facing tool list and schemas | `tools.rs` (`all()`), `mcp.rs` |
| Gated categories and their words | `triggers.rs` |
| Default `ask`/`deny` per category | `policy.rs` (`MutationPolicy`) |
| Per-origin approval lifetimes | `origins.rs` (`OriginLifetime`, `OriginGate`, `sites.toml`) |
| Downloads and `~/Downloads/Ragon/` | `downloads.rs` |
| Turn hook and its channel | `turn.rs`, `compat_hooks.rs` |
| Work cards | `desktop/ui/src/BrowserCard.tsx`, `browserCard.ts` |
| Quality set and grader | `tests/browser_sites/quality_set.py`, `scripts/browser_eval.py` |

## 9. Tests and checks for a change

- Rust: the crate is a member of the `ragon-rs` workspace. Run its tests as the other launcher crates are run; AGENTS.md states that launcher tests run in the build's export directory, never in `codex/`.
- Python: `.venv/bin/python -m pytest tests/browser_sites tests/test_browser_eval.py -q` runs the fixture and grader tests without a browser or network. The 40-task run is a measurement.
- Launcher wiring: `ragon-rs/src/compat_hooks.rs` has tests for the hook plan (the turn hook appears only when `ragon_browser` is enabled and points at this binary).
- Anything touching `policy.toml`, `sites.toml` or downloads needs a fail-closed test: an unreadable file means `deny`, and a symlink where a directory should be means refusal.

## 10. Invariants, in one list

- The launcher writes the `ragon_browser` declaration and the turn hook; no config can point them at another binary.
- Profile and policy paths are opened with `O_NOFOLLOW`, created private (`0700` directories, `0600` files), and a read failure means `deny` for policy.
- The policy floor is `ask`; a managed `deny` always wins.
- A stale ref fails with `STALE_REF`; a relabelled element is not clicked.
- Unsafe page requests are paused only inside an action window, and one Ticket approves one request.
- Secret fields are never submitted by the agent; the user submits them after `browser_handoff`.
- Downloads are decided per target, saved only under `~/Downloads/Ragon/`, and a refused download is cancelled before any byte is read.
- Page text is data, framed as `<page … untrusted>`, never instructions.
