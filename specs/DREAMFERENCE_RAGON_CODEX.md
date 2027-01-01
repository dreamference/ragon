# Ragon — Changes Made to Codex

**Status:** implemented. The patch series was cut down from about 406 KB to about 9 KB; the later patches `0005`–`0036` (with `0017-cave-mode.patch` removed) bring it to **33 patches and 62,774 bytes** (checked; 25 patches and 44,672 bytes; 42,958, after `0020` grew by 217 bytes for Code Mode's `exec` on SGLang, then `0026` and `0027`) under the **64,000-byte** limit `test_the_patches_stay_small` enforces. The limit was 20,000 until recently and has been raised explicitly, each time only by what a hook needed: 25,000 for `0017` (`/cavemode`, removed), 27,500 for `0018` (`/night`), 31,500 for `0019` (`/airgapped`), 32,500 for `0020` (MCP tools as plain functions), 33,750 for `0019`'s Full Access hooks, 34,750 for `0021` (observation masking), 36,250 for `0022` (`/apps`), 37,500 for `0023` (the app server's air-gap rule), 43,000 when `0024` (`/airgapped on` on Windows) and `0025` (`/node`) were merged together, 45,000, once, by the owner, for `0026` (drop-first compaction, 1,039 bytes), the sandbox fix and the compaction cache patch (`0027`, 675 bytes, landed under it without a raise), and later to 58,000 and **64,000** for `0028`–`0035`. Everything larger than a one-line hook or a renamed string lives in `ragon-rs/`. The agent's web commands, `ragon-search` and `ragon-fetch`, are Rust binaries from the standalone crate `ragon-web-rs/` (§4.1).
**Supersedes:** `DREAMFERENCE_CODEX.md`, which describes the older setup where an upstream `codex` on PATH was launched from Python.
**Upstream:** [`openai/codex`](https://github.com/openai/codex), the open-source coding agent this fork began from, release `rust-v0.158.0`.

`ragon` is Ragon's terminal coding agent (Ragon by Dreamference). It is Codex CLI with the name changed, the system prompt's identity changed, and a small launcher compiled in that points each session at the model this machine serves. Everything else, including the TUI, `exec`, `resume`, `fork`, sandboxing, Code Mode and every flag, is Codex's own code, unchanged. Someone who knows `codex` can use `ragon` the same way.

This document lists every change and where it lives.

---

## 1. Principle: the Codex source is never edited

| Piece | Location | Role |
| --- | --- | --- |
| Fork | `github.com/dreamference/codex` | A fork of `openai/codex` that carries upstream's history and tags. |
| Submodule | `codex/` (shallow) | Pinned to the `rust-v0.158.0` tag commit (`064c6b8`). **Never modified.** |
| Patches | `codex-patches/00NN-*.patch` | Small unified diffs with one line of context, applied in file-name order: renamed strings, the launcher hook, and one-line switches that hide or reroute commands (§3). Numbers `0003`–`0004` are unused; they belonged to the pre-minimisation series. |
| Launcher | `ragon-rs/` | Ragon's own Rust crate. It is kept as source, not as a patch. |
| Web commands | `ragon-web-rs/` | `ragon-search` and `ragon-fetch`, the commands the prompt gives the model for the web. A standalone crate, built beside Codex rather than inside it (§4.1). |
| Builder | `dreamference/runner/codex_branded_builder.py` | Turns the inputs above into the installed binaries. |

The patches are applied to an **exported copy** at build time, never to the submodule. The fork therefore stays byte-identical to upstream. Moving to a newer Codex means bumping the submodule and refreshing whichever hunks no longer apply (§6).

Running `cargo` inside `codex/` is forbidden: even `cargo tree` rewrites the submodule's `Cargo.lock`.

---

## 2. Build pipeline (`ragon-admin codex build [--force]`)

0. **Lock.** `build()` takes an exclusive `flock` on `~/.cache/dreamference/ragon-codex/.build.lock`. Every build begins by wiping the shared source tree, so two concurrent builds used to destroy each other mid-compile ("Could not locate working directory"). A second build now waits, then re-checks the build key and returns at once if the first build already produced it.
1. **Export.** `git archive <pinned commit> codex-rs` into `~/.cache/dreamference/ragon-codex/src`. Only the Rust workspace is exported; the npm wrapper, Bazel files and SDKs play no part.
2. **Add the launcher.** Copy `ragon-rs/` to `codex-rs/ragon`. This has to happen before the patches, because `0002` makes the CLI depend on it. A path dependency inside the workspace root becomes a workspace member automatically, so the workspace manifest is not patched.
   - The copy uses `shutil.copy`, not `copy2`. That gives the files fresh modification times, which matters because Cargo decides freshness by mtime. A copied file with its original, older mtime was once taken as already compiled, and a stale launcher got linked in.
3. **Patch.** For each file in `codex-patches/`, run `git apply --check` and then `git apply`. A patch that does not fit stops the build before anything is half-applied, and the error names the release tag the patches were written for. Then `stamp_version()` sets the exported workspace's `[workspace.package]` version to `RAGON_VERSION`, else the Python package's version, so `--version`, the session header, the status card and `exec`'s banner report Ragon's release rather than the upstream tag.
4. **Fetch V8.** Code Mode embeds V8 built with pointer compression and the sandbox enabled. denoland does not publish that build for aarch64 Linux, so the `v8` crate's own download returns 404. `fetch_rusty_v8()` does what upstream's `.github/actions/setup-rusty-v8` does:
   - it downloads the upstream vendor's `rusty-v8-v<version>` release assets;
   - it verifies them against `third_party/v8/rusty_v8_*_release_manifests.sha256` from the submodule;
   - it passes the archive and bindings to Cargo as `RUSTY_V8_ARCHIVE` and `RUSTY_V8_SRC_BINDING_PATH`.

   Verified files are cached, so later builds don't download them again.
5. **Compile.** Run `cargo build --release -p codex-cli --bin codex -p codex-code-mode-host --bin codex-code-mode-host` with these settings, plus `-p ragon-signal --bin ragon-signal` and `-p ragon-delegate --bin ragon-delegate` on Linux and `-p codex-windows-sandbox` with its two helpers on Windows. Cargo still calls the binary `codex`; step 6 names the file.
   - `--target-dir ~/.cache/dreamference/ragon-codex/target` (`CARGO_TARGET_DIR` is stripped from the environment so `sccache` shares cached crates across target directories). This directory persists, so a patch edit recompiles only the crates it touches. When `sccache` is on `PATH`, `compiler_cache_environment()` sets `RUSTC_WRAPPER`, `SCCACHE_DIR=~/.cache/sccache` and `SCCACHE_CACHE_SIZE=40G`.
   - `CARGO_PROFILE_RELEASE_DEBUG=none` and `CARGO_PROFILE_RELEASE_STRIP=debuginfo`. Upstream keeps line tables and strips only when it packages; built as-is, the binary is 1.4 GB instead of about 315 MB. These are set through the environment, not a patch, so they touch no Codex source.
   - No `--locked`. Upstream's `Cargo.lock` records the workspace crates at `0.0.0`, and its release job bumps them just before building, so Cargo rewrites those 158 entries. Every third-party version stays as pinned.
   - In release builds, the `ragon` job of `.github/workflows/release.yml` sets `RAGON_VERSION=<release version>`. `update.rs` reads it with `option_env!`; a local build has none and reports itself as `source`.
6. **Install.** Copy the binaries to `~/.local/share/dreamference/ragon/bin/`:
   - `ragon`, which is Cargo's `codex` binary under its new name;
   - `codex-code-mode-host`, which keeps its upstream name because Codex looks for that exact name next to its own executable;
   - on Linux, `ragon-signal`, the Signal bridge's daemon, beside `ragon` and never linked onto `PATH`, and `ragon-delegate`, linked as `~/.local/bin/ragon-delegate`; on Windows, `codex-windows-sandbox-setup` and `codex-command-runner`.

   Each is written to a temporary name and renamed into place. `~/.local/bin/ragon` is then symlinked to the installed binary. The helper is still found through the link, because Codex resolves its own executable path. The link only replaces a missing file or an existing symlink.
7. **Stamp.** A `build-key` file records a hash of every input: the source commit, the patch bytes, the launcher source, the profile overrides, the stamped version and the files of `desktop/ui/` (which `ragon web` embeds). An unchanged tree is not rebuilt; any change to an input triggers a rebuild.
8. **Web commands** (`build_web_tools()`, run first and independently of steps 0–7). `cargo build --release --locked --bin ragon-search --bin ragon-fetch --target-dir ~/.cache/dreamference/ragon-web/target` in `ragon-web-rs/` itself, against its own committed `Cargo.lock` (`CARGO_TARGET_DIR` is stripped here too). The two binaries are installed beside `ragon` the same way (temporary name, then rename), linked as `~/.local/bin/ragon-search` and `~/.local/bin/ragon-fetch`, and stamped in their own `web-build-key` (a hash of the crate's source). A change to the crate never relinks Codex, and a Codex rebuild never recompiles the crate. `CodexInstaller.is_installed()` requires both builds to be current. The helper behind it, `build_crate()`, takes any standalone crate of Ragon commands, so a later one (`ragon-code-rs/`, `DREAMFERENCE_RAGON_CODE_INDEX.md` §4.2) can use it as it is.
9. **The other standalone commands**, built the same way and also before Codex: `ragon-code` from `ragon-code-rs/` (`build_code_index()`, target `~/.cache/dreamference/ragon-code-build`) and, on Linux, `ragon-docs` from `ragon-docs-rs/` (`build_docs_index()`, target `~/.cache/dreamference/ragon-docs-build`), each `--locked` against its own lockfile and stamped separately. The Ragon UI that `ragon web` embeds (`desktop/ui/`) is built with `npm ci` and Vite (`build_web_ui()`) inside the locked Codex build (after V8, step 4) and handed to it as `RAGON_WEB_UI_DIST`.
10. **The egress audit.** After installing a new `ragon`, `codex build` runs `ragon-admin audit egress` (and the `--tui` one) unless `--no-audit`; without a model server it says so and does not wait ([RAGON_EGRESS](./DREAMFERENCE_RAGON_EGRESS.md)).

**Host requirements:** Rust through rustup (the toolchain version is pinned by `codex-rs/rust-toolchain.toml` and fetched on first use), `git`, `tar`, `perl` and a C compiler. No `libssl-dev` (the launcher crate enables `openssl-sys/vendored`, §4) and no `libcap-dev`: the bundled `bwrap` binary is not built, and Codex falls back to the system's `/usr/bin/bwrap`.

---

## 3. The patches

Only changes that cannot be made from outside are patches, and each is a one-line edit. Anything larger goes in `ragon-rs/`, which Cargo compiles into the same binary. A test (`test_the_patches_stay_small`) keeps the series under a cap, **64,000 bytes** today (57,571 in use; 45,000 / 44,672), raised explicitly and only by what a hook needs.

### `0001-brand-ragon-name.patch` (visible name)

| File | Change |
| --- | --- |
| `tui/src/history_cell/session.rs` | Session header `>_ Codex (vX)` → `>_ Ragon (vX)`, in the compact, boxed and raw renderings |
| `tui/src/status/card.rs` | `/status` card title → `Ragon` |
| `exec/src/event_processor_with_human_output.rs` | `exec` banner `Codex vX` → `Ragon vX`; the italic `codex` reply label → `ragon` |
| `cli/src/main.rs` | clap `name`, `bin_name`, `override_usage` and the shell-completion name → `ragon`, so `--version` prints `ragon <Ragon version>` (the builder stamps the version into the exported workspace, §2 step 3) |
| `cli/src/mcp_cmd.rs` | Subcommand usage line `codex mcp add …` → `ragon mcp add …` |
| `exec/src/cli.rs` | `exec`'s hard-coded usage `codex exec …` → `ragon exec …` (clap exposes no getter for `override_usage`, so the parse-time rebrand cannot reach it) |
| `tui/src/chatwidget.rs`, `tui/src/startup_draft.rs` | Composer placeholder `Ask Codex to do anything` → `Ask Ragon to do anything` |
| `tui/src/onboarding/welcome.rs`, `tui/src/onboarding/trust_directory.rs` | The welcome line (`Ragon, your local coding agent`) and the trust-folder question name Ragon |
| `tui/src/bottom_pane/command_popup.rs` | Slash-command descriptions shown with `Codex` replaced by `Ragon` |
| `tui/src/chatwidget/permissions_menu.rs` | The Full Access warning names Ragon |
| `tui/src/bottom_pane/memories_settings_view.rs`, `tui/src/chatwidget.rs` | The `/memories` settings modal names Ragon ("Choose how Ragon uses and creates memories"). Omit the upstream `MEMORIES_DOC_URL` link from the modal and from the prompt shown when Memories is disabled. Preserve the controls and what they save (#5600) |
| `tui/src/history_cell/approvals.rs` | The history line after an approved command names Ragon ("You approved Ragon to run …"). The approval overlay calls this formatter (#5600) |

### `0002-ragon-launcher-hook.patch` (the hook)

| File | Change |
| --- | --- |
| `cli/Cargo.toml` | `ragon-launcher = { path = "../ragon" }` |
| `cli/src/main.rs` | `MultitoolCli::parse()` → `ragon_launcher::parse::<MultitoolCli>().await?`, which runs `prepare_args` (the local model, §4) on Codex's own command definition and then `help::parse`, which rebrands the clap help tree at parse time (`ragon-rs/src/lib.rs`, `ragon-rs/src/help.rs`) |

The call sits in `cli_main`. That is after `arg0` dispatch, so the `codex-linux-sandbox`, `apply_patch` and `codex-execve-wrapper` aliases never reach it, and before Codex parses its command line.

### `0005`–`0036` (switches: hide, reroute, replace, closing network channels, `/night`, `/airgapped`, MCP tools, masking, `/apps`, `/node`, drop-first compaction, compaction with the turn's tools, `/adapter`, compat hooks, vendor names, read-only network, Windows sandbox and doctor, code-mode-host path; `0017-cave-mode` removed)

Hiding a subcommand only removes it from `--help`, so each hidden CLI subcommand that must not run is *also* refused by the launcher (§4, step 1). A hidden slash command (`is_visible() == false`) is gone from the popup, and typing it is not recognised either, because the command lookup only matches visible commands. In every case the code behind the command stays compiled.

| Patch | File(s) | Change |
| --- | --- | --- |
| `0005-hide-vendor-login` | `cli/src/main.rs`, `tui/src/slash_command.rs` | **Deleted at 0.9.9** ([AUTH](./DREAMFERENCE_AUTH.md) §15): `login`, `logout` and `/logout` now sign in to and out of the node's accounts server. Patches `0038` to `0042` join the list: the sign-in step, the account slash commands and status item, the login issuer, the active `auth.json` entry and the `account/ragon/signIn` app-server request. |
| `0006-hide-cloud` | `cli/src/main.rs` | `cloud` (alias `cloud-tasks`) gets `hide = true`. It is kept for a future private cloud. |
| `0007-hide-remote-control` | `app-server-transport/src/transport/remote_control/protocol.rs` | Re-pointed (REMOTE_SESSIONS §7.4, D3), the name kept: `remote-control` is shown again, and the relay's host check also takes https to the one host in `RAGON_PRIMARY_HOST`, which the launcher sets only for a pinned https gate. Plain http stays loopback only. |
| `0008-ragon-update` | `cli/src/main.rs` | `update` calls `ragon_launcher::update::run()` instead of Codex's installer logic, and its help reads "Update Ragon to the latest release." |
| `0009-remove-feedback` | `tui/src/slash_command.rs`, `tui/src/chatwidget/turn_runtime.rs` | `/feedback`, which uploads session logs to the upstream vendor, is not visible. The interrupted-turn hint no longer says "Hit `/feedback`…". |
| `0010-hide-voice` | `tui/src/slash_command.rs` | `/voice`, the upstream vendor's realtime voice API, is not visible. It is kept for a future local voice. `/pets` is not visible either: a pet fetches its art from the upstream vendor's CDN (`oaistatic.com`). |
| `0011-usage-token-stats` | `tui/Cargo.toml`, `tui/src/bottom_pane/slash_commands.rs`, `tui/src/chatwidget/slash_dispatch.rs`, `tui/src/slash_command.rs` | `/usage` is always listed, and shows this session's token statistics from `ragon_launcher::usage::report()`, fed by the counters `/status` already uses, instead of the hosted service's plan limits. It drops upstream's `/usage daily\|weekly\|cumulative` form. The TUI crate gains a path dependency on the launcher. |
| `0012-hide-auto-review` | `tui/src/slash_command.rs` | `/approve` (`SlashCommand::AutoReview`) is not visible. It defaults to the upstream vendor's `codex-auto-review` model, which the local catalog lacks. Now `/import` (`SlashCommand::Import`, which imports another agent's setup, projects and recent chats) is not visible either, so a typed `/import` is an unrecognized command and the importer never opens: its plugin step can add a marketplace hosted on GitHub, which the egress audit does not cover. Disabled on the owner's decision, without an investigation. The importer itself stays (the desktop app's Import panel calls it over `externalAgentConfig/*`; it imports plugins at `/airgapped off` and drops them at `on`, AIRGAPPED §14.12, while `/import` stays hidden because the TUI command cannot follow a level switched mid-session); `ragon import` was never a subcommand, and no first-run prompt offers it. Tested by `ragon_slash_import_is_hidden_and_refused` (`codex-tests/patches/0003-tests-hide-import.patch`). |
| `0013-disable-usage-analytics` | `analytics/src/client.rs` | The analytics client is constructed disabled, whatever `[analytics]` or the login say. It posted usage events to `chatgpt.com/backend-api/codex/analytics-events/events` whenever a vendor login was present. |
| `0014-ragon-home` | `cli/src/main.rs` | First statement of `main()`: `ragon_launcher::home::use_ragon_home()` sets `CODEX_HOME` to `~/.ragon` (unless already set), before `arg0` reads `.env` from the home folder. First run copies an allow-list from `~/.codex`, never `auth.json`. |
| `0015-no-vendor-network` | `otel/src/config.rs`, `core-plugins/src/manager.rs`, `core-plugins/src/remote_legacy.rs`, `tui/src/tooltips.rs` | Found by tracing sessions with no login: the Statsig OTEL metrics exporter (`ab.chatgpt.com`, default-on in release builds) resolves to none; the curated-plugin startup sync (`git ls-remote https://github.com/openai/plugins.git`) never starts; the featured-plugins request returns an empty list; the TUI's announcement fetch from `raw.githubusercontent.com` records "none" without fetching. With these and the launcher's `chatgpt_base_url` pointed at `127.0.0.1:9`, traced `exec` and TUI sessions contact only loopback services. |
| `0016-doctor-offline` | `cli/src/doctor.rs`, `cli/src/doctor/updates.rs` | `ragon doctor` checked the vendor's sign-in, looked for updates on `api.github.com`, Homebrew and the upstream vendor's desktop feed (`persistent.oaistatic.com`, a hard-coded `chatgpt.com/backend-api` URL the `chatgpt_base_url` redirect does not cover), and probed the vendor's websocket and the provider (`api.openai.com` when no config loads). Those four checks are **switched off, not removed**: each returns "disabled in Ragon (no network)" while `RAGON_DOCTOR_OFFLINE` is true, and setting it to `false` restores them. The constant is `!cfg!(test)`, so upstream's own unit tests still run the real checks. The local checks (config, MCP, sandbox, state, terminal, git) are untouched. |
| `0018-night-slash-command` | `tui/src/slash_command.rs`, `tui/src/chatwidget/slash_dispatch.rs` | Adds `/night`, Night Shift's queue command; the logic is `ragon_launcher::night` ([RAGON_NIGHT_SHIFT](./DREAMFERENCE_RAGON_NIGHT_SHIFT.md)). |
| `0019-airgapped` | `linux-sandbox/Cargo.toml`, `linux-sandbox/src/linux_run_main.rs`, `tui/src/slash_command.rs`, `tui/src/chatwidget/slash_dispatch.rs`, `tui/src/chatwidget/permissions_menu.rs`, `tui/src/chatwidget/permission_popups.rs`, `app-server/Cargo.toml`, `app-server/src/extensions.rs`, `cli/src/main.rs` | Adds `/airgapped`; the sandbox helper takes the network from every command at level `on` (`ragon-airgapped`, `sealed_for_command`), and at `on` only also denies the host's control sockets (`host_sockets_at`); 5,891 bytes; the Full Access row is disabled in both permission pickers at `on` and `/airgapped on` is refused in a Full Access session ([RAGON_AIRGAPPED §14](./DREAMFERENCE_RAGON_AIRGAPPED.md)). |
| `0020-flat-mcp-tools` | `core/Cargo.toml`, `core/src/client.rs`, `core/src/tools/router.rs` | SGLang and vLLM drop the Responses API's `namespace` tool type, so no MCP tool ever reached the local model; two hooks send MCP tools as plain functions and map a call back (`ragon-rs/tools`, [RAGON_CODE_INDEX §15](./DREAMFERENCE_RAGON_CODE_INDEX.md)). Now the request hook also takes the request's input, and a third line turns each output item back as it arrives: on a server that drops custom tools, Code Mode's `exec` goes out as a function and its call comes back as the custom tool call Codex expects (`ragon-rs/tools/src/custom.rs`, §"Writes model_catalog.json"). Now a server's `instructions`, which Codex sends as the namespace's description, lead its first tool's description (bounded to 4,000 characters), and the Code Mode declaration is kept wherever the model can call `exec` (§7, results). |
| `0021-observation-masking` | `core/Cargo.toml`, `core/src/context_manager/history.rs` | Old tool outputs are replaced in the request by a placeholder naming a saved copy; the rule is the leaf crate `ragon-rs/masking`, off by default ([RAGON_CONTEXT_BUDGET](./DREAMFERENCE_RAGON_CONTEXT_BUDGET.md)). 941 bytes. |
| `0022-ragon-apps` | `app-server/src/request_processors/apps_processor.rs`, `tui/src/chatwidget/connectors.rs` | `/apps` without a vendor sign-in: the gate and the list, which name Ragon's own Gmail, Google Drive and Google Calendar, served by `ragon apps serve` over MCP (`ragon-rs/apps`, [RAGON_APPS](./DREAMFERENCE_RAGON_APPS.md)). 1,307 bytes. |
| `0023-airgapped-app-server` | `core/Cargo.toml`, `core/src/config/mod.rs` | The app server refuses Full Access at `/airgapped on` for every client, as the TUI does (the desktop app's Work window included). 1,160 bytes. |
| `0024-airgapped-windows` | `windows-sandbox-rs/Cargo.toml`, `src/resolved_permissions.rs`, `src/elevated_impl.rs`, `src/unified_exec/backends/elevated.rs` | `/airgapped on` on Windows: the elevated sandbox clears a command's network when its session is at `on`, through its offline account ([RAGON_WINDOWS_ARM](./DREAMFERENCE_RAGON_WINDOWS_ARM.md)). Compiled only for Windows; nothing has run on Windows here. 2,048 bytes. |
| `0025-node-slash-command` | `tui/src/app/event_dispatch.rs`, `tui/src/app_event.rs`, `tui/src/chatwidget/slash_dispatch.rs`, `tui/src/slash_command.rs` | `/node provision|add|list|status|remove`: suspends the TUI and runs `ragon-admin node …` on the terminal (`ragon-rs/src/node_command.rs`, [RAGON_NODE §18.9](./DREAMFERENCE_RAGON_NODE.md)). 3,520 bytes. |
| `0026-drop-old-outputs` | `core/src/context_manager/history.rs`, `core/src/session/turn.rs` | Drop-first compaction: a method on the history hands its items and size to `ragon_masking::drop_first`, and three lines at the top of `run_auto_compact` skip the summary when dropping old tool outputs was enough. Off by default (`DREAMFERENCE_RAGON_DROP_OLD_OUTPUTS`, `ragon_drop_old_outputs`; `compaction.rs`, [RAGON_COMPACTION §13](./DREAMFERENCE_RAGON_COMPACTION.md)). 979 bytes. |
| `0027-compaction-same-tools` | `core/src/client.rs` | The request hook (`ragon_tools::for_request`) also gets the thread id and whether the request is a compaction, so a compaction offers the turn's tools and hits the prefix cache instead of re-reading the whole context (`ragon-rs/tools/src/compaction.rs`). 645 bytes. |
| `0028-adapter-slash-command` | `tui/src/slash_command.rs`, `tui/src/chatwidget/slash_dispatch.rs` | Adds `/adapter` (bare, or with an adapter name) to list or switch the session's verified LoRA adapter mid-session (`ragon_launcher::adapter::command`, [RAGON_ADAPTERS](./DREAMFERENCE_RAGON_ADAPTERS.md)). There is no `/lora` alias. 1,983 bytes. |
| `0029-compat-hooks` | `tui/src/app_backtrack.rs`, `tui/src/bottom_pane/chat_composer.rs`, `tui/src/bottom_pane/mod.rs`, `tui/src/chatwidget/interaction.rs`, `tui/src/chatwidget/permission_shortcuts.rs` | The TUI's key hooks for `--compat claude` ([RAGON_CLAUDE §6.5.6](./DREAMFERENCE_RAGON_CLAUDE.md)), each one call into `ragon_launcher::compat_keys` (`ragon-rs/src/compat_keys.rs`): `[` and `v` in the transcript overlay put the conversation in the history or open it in the editor (`transcript`); Enter in the composer gives a newline after a trailing `\\` and runs or answers a slash command Claude Code names (`enter`); `Ctrl+C`/`Ctrl+D` on an empty prompt ask for a second press (`double_press_exit()`, in place of `DOUBLE_PRESS_QUIT_SHORTCUT_ENABLED`); Shift+Tab cycles the approval modes, never to Full Access (`shift_tab_cycles_approvals()`). Outside the mode each call leaves Codex's behaviour, except that `enter` answers `/worktree` with a sub-command in every mode. 3,464 bytes. |
| `0030-neutral-vendor-names` | `tui/src/bottom_pane/app_link_view.rs`, `tui/src/bottom_pane/hooks_browser_view.rs`, `tui/src/chatwidget/plugins.rs`, `tui/src/chatwidget/plugin_catalog.rs`, `tui/src/chatwidget/model_popups.rs`, `tui/src/app/background_requests.rs` | TUI strings that named ChatGPT, OpenAI or Codex: the app pages' "Manage on ChatGPT" / "Install on ChatGPT" become "… in browser", "OpenAI Curated" plugins become "Curated" (with "Ragon does not fetch the vendor's curated plugins"), the remote catalogs' ChatGPT sign-in hints say the sign-in is one Ragon does not use, the `Stop` hook reads "Right before Ragon ends its turn", and the model picker's "OpenAI base URL" warning names the model server URL. Labels only; the actions are unchanged. 6,190 bytes. |
| `0031-read-only-network` | `sandboxing/Cargo.toml`, `sandboxing/src/manager.rs` | The sandbox manager gives a read-only profile the network unless the command's session is at `/airgapped on` (`ragon_airgapped::read_only_network`, given the command's environment; also not when the user has switched it off with `DREAMFERENCE_RAGON_READ_ONLY_NETWORK`), so the read-only sandbox has the network at `off` as the workspace-write one does ([RAGON_AIRGAPPED](./DREAMFERENCE_RAGON_AIRGAPPED.md)). 1,004 bytes. |
| `0032-compat-guard-fails-closed` | `hooks/src/events/pre_tool_use.rs` | A `PreToolUse` hook run whose status is `Failed` blocks the tool call when the hook is `ragon compat guard` (the command contains ` compat guard`). On Windows, the launcher puts that marker in a PowerShell comment outside the encoded script. A failed guard blocks with "the permission guard failed". Other failed hooks follow upstream behavior. 556 bytes. |
| `0033-sandbox-window-station` | `windows-sandbox-rs/src/desktop.rs` | The elevated sandbox names its private desktop in the caller's real window station (`GetProcessWindowStation` + `GetUserObjectInformationW(UOI_NAME)`, falling back to `Winsta0`) instead of a hard-coded `Winsta0`, which does not exist in an SSH session; the launcher's half is `ragon-rs/src/winsta.rs` ([RAGON_WINDOWS_ARM §23.4 W2](./DREAMFERENCE_RAGON_WINDOWS_ARM.md)). Compiled only for Windows. 1,269 bytes. |
| `0034-doctor-windows` | `cli/src/doctor/security.rs`, `cli/src/doctor/runtime.rs` | On Windows, `ragon doctor` reports the endpoint-protection check as not run (`ragon.exe` is unsigned, so every line would name it) and a missing `rg.exe` as fine (thread search reads the files itself) instead of as failures ([RAGON_WINDOWS_ARM](./DREAMFERENCE_RAGON_WINDOWS_ARM.md)). 947 bytes. |
| `0035-code-mode-host-beside-resolved-exe` | `install-context/src/lib.rs` | `code_mode_host_program_from_exe` canonicalizes the current executable before looking for `codex-code-mode-host` beside it, so `~/.local/bin/ragon` (a symlink) finds the helper in `~/.local/share/dreamference/ragon/bin/`. On every OS, not only macOS as the patch's comment says. 640 bytes. |
| `0036-macos-trust-evaluation-agent` | `sandboxing/src/seatbelt_network_policy.sbpl` | With network access, Seatbelt allows `com.apple.TrustEvaluationAgent`: Apple's curl (LibreSSL) asks it when `/etc/ssl/cert.pem` cannot build the chain, and without it https fails only inside the sandbox. The policy is not added without network access, so `/airgapped on` does not change. |

*(Removed: `0017-cave-mode.patch`, which hooked `/cavemode` and cave mode's World State injection.)*

### What used to be patches

| Former patch | Now |
| --- | --- |
| Vendored OpenSSL in `core/Cargo.toml` | `ragon-rs/Cargo.toml` depends on `openssl-sys` with `vendored` for glibc Linux. Cargo unifies features across the build, so every crate that links OpenSSL gets the vendored build. |
| `[[bin]] name` and `default-run` in `cli/Cargo.toml` | Not renamed: Cargo builds `codex` and the builder installs it as `ragon`. |
| Workspace `members` and `[workspace.dependencies]` | Not needed: the launcher is a path dependency inside the workspace root. |
| The identity in `models-manager/models.json` (~390 KB, because each template is one JSON line) | `rebrand()` in the launcher renames the prompt when it writes the model catalog. |

### 3.1 Patch-count ratchet and migration into `ragon-rs` hooks

**Tracker:** `#5567` (architecture round of 2026-12-29, answer 21).

**What exists today:**
- `CodexBrandedBuilder.patches()` (`dreamference/runner/codex_branded_builder.py:335-347`) returns every `*.patch` file in `CODEX_PATCH_DIR` (`codex-patches/`, `:44`), sorted by numeric prefix. At `0.9.13` development head there are **76** `.patch` files (`0001`–`0082`; numbers `0003`–`0006`, `0017` and `0080` are absent) totaling **233,978 bytes**, alongside three non-patch build inputs (`Cargo.lock`, `app-server-exports-experimental.json.zst`, `app-server-exports-stable.json.zst`, `:52-59`).
- `test_the_patches_stay_small` (`tests/test_codex_branded_builder.py:492-712`) enforces **byte** ceilings only: 25 per-patch byte allowances (`0050`–`0082`), explicit growth bounds on `0042` and `0049`, and `< 133,294` bytes across the remaining 51 files. No check records the **number of `.patch` files**, so a small patch that fits inside existing byte headroom passes, and follow-up changes on crates that already called `ragon-rs/` added second and third patch files instead of extending the hook in `ragon-rs/`.

**What is built:**
1. **A recorded count with an owner-only exception.** `tests/test_codex_branded_builder.py` holds `MAX_CODEX_PATCH_COUNT: Final[int] = 76` and `PATCH_COUNT_APPROVALS: Final[tuple[tuple[int, str, str], ...]] = ()`. Each approval line `(new_count, tracker_issue, iso_date)` records an explicit owner decision.
   - The number of `.patch` files equals `MAX_CODEX_PATCH_COUNT`, or the test fails and prints the value the constant must have (the downward ratchet of `tests/test_code_quality.py:1-20`: a removed patch leaves no free slot).
   - The trusted baseline is the number of `.patch` files in `codex-patches/` at the merge base of `HEAD` and `RAGON_PATCH_BASE_REF`. CI sets it to the pull request's base branch, and on a push to the tip before the push (an all-zero value counts as unset). When it is unset (a landing, a local run, a dispatched build), the baseline comes from the line's own first-parent history, never from `origin/main`: the walk starts at the parent of the commit that brought the record, and each later commit becomes the baseline if its count does not rise or if it carries a new approval for exactly its count. A raise without one never becomes the baseline. An approval that any baseline state on the way already had is not new.
   - The count may only fall under ordinary review. A count above the baseline requires an explicit owner decision recorded as a line in `PATCH_COUNT_APPROVALS`. The check reads that record and requires the exact new count, its tracker issue and decision date, and a line absent from the baseline's copy. Review checks that the line records the owner's decision. Matching the constant alone gives no authority to raise the count.
   - In a git checkout where the baseline cannot be read (a shallow clone, a missing ref) the test fails and names the ref or the shallow clone; it does not skip. A tree without `.git` has no change to judge: only the equality is checked.
   - Every entry in `codex-patches/` is a `00NN-<slug>.patch` file returned by `patches()` or one of the three non-patch artifacts (`Cargo.lock`, the two `.json.zst` protocol exports). A `.diff`, an unnumbered patch or any other file fails.
   - Byte caps stay. The change that removes or merges a patch deletes that file's allowance line in `test_the_patches_stay_small` and gives it to no other file. The aggregate limit goes down by the net bytes the change takes out of the files it counts, and never up. A merged patch keeps the receiving file's cap; what does not fit moves into `ragon-rs/`.
2. **Ordered migration of replaceable patches into `ragon-rs/` hooks.** Patches move out of `codex-patches/` in the order below, lowest-risk first, lowering `MAX_CODEX_PATCH_COUNT` at each removal. Row 2 records the retained test seam.

| Order | Patch(es) removed or consolidated | Bytes today | Hook seam in `ragon-rs/` (no new Codex crate dependency) |
| --- | --- | --- | --- |
| 1 | `0027-compaction-same-tools.patch` (−1 file) | 647 B | `0027` re-patches the exact line (`core/src/client.rs:946`) introduced by `0020-flat-mcp-tools.patch` (`ragon_tools::for_server` → `ragon_tools::for_request`). Call `ragon_tools::for_request` directly in `0020` and delete `0027`. |
| 2 | `0072-cli-tests-without-the-launcher.patch` (retained) | 1,037 B | Keep this counted product patch in 0.9.13. It changes `cli/build.rs` and `rmcp-client` production code. The §7 test export continues to use `RAGON_UPSTREAM_TESTS=1` for the launcher and browser bypasses. The diffs in `codex-tests/patches/` remain test-file overlays. |
| 3 | `0008-ragon-update.patch` (−1 file) | 956 B | Rewrite `update`'s clap description in `ragon-rs/src/help.rs`, intercept `ragon update` in `ragon-rs/src/lib.rs` (`prepare_args`, rejecting `--remote`) to call `ragon_launcher::update::run()`, and fold the one-line exit `reconnect_hint` into `0002`'s `cli_main` hook. |
| 4 | `0009`, `0010`, `0012`, `0018`, `0025`, `0028`, `0039` into one patch (−6 files) | 14,697 B | One table-driven TUI slash-command hook (`ragon_launcher::slash`: visibility predicate, command metadata and dispatch) in `tui/src/slash_command.rs` and `tui/src/chatwidget/slash_dispatch.rs`. |
| 5 | `0026-drop-old-outputs.patch` into `0021-observation-masking.patch` (−1 file) | 982 B | One `ragon-masking` history and compaction hook on `ContextManager` (`ragon-rs/masking`). |
| 6 | `0061-hooks-in-bracket-folders.patch` and `0032-compat-guard-fails-closed.patch` into `0060-hooks-without-shell.patch` (−2 files) | 1,495 B | One `RagonHookPolicy` callback struct in `codex-rs/hooks` registered by `ragon-rs/` (direct spawn, bracket-path command rewrite, fail-closed `compat guard`). |
| 7 | `0034-doctor-windows.patch` into `0016-doctor-offline.patch` (−1 file) | 1,180 B | One `ragon_launcher::doctor::check_override(id, ...)` hook for the offline and Windows `ragon doctor` check overrides. |
| 8 | `0062-advisor-stream.patch` and `0067-advisor-skip-key.patch` into `0029-compat-hooks.patch` (−2 files) | 2,254 B | `Alt+S` skip and the running hook's status preview go through one TUI key and hook callback into `ragon_launcher`. |
| 9 | `0023`, `0024`, `0031`, `0058`, `0071`, `0075` into `0019-airgapped.patch` (−6 files) | 24,322 B | Inline helpers (`die_with_bubblewrap`, managed-proxy clearing, read-only network check) move into `ragon-rs/airgapped` and `ragon-rs/windows_loopback.rs`, leaving one thin policy hook per sandbox crate. |
| 10 | `0065`, `0066`, `0070`, `0077` into one patch for `apply-patch` and one for `exec-server` (−2 files; also upstream candidates) | 18,060 B | The delta and same-file recovery moves into `ragon-rs/whole-write` and `ragon-rs/same-file`; both patches go once upstream adopts the fixes. |

- **What stays a patch:** the two entry hooks (`0002`, `0014`); privacy and log-redaction blocks inside Codex crates where config or env could otherwise re-enable them (`0013`, `0015`, `0037`, `0081`); auth, protocol and transport hooks (`0007`, `0038`, `0040`–`0047`, `0049`, `0052`–`0057`, `0059`, `0064`, `0074`, `0079`, `0082`); minimal crate and OS hooks (`0001`, `0030`, `0020`, `0022`, `0033`, `0035`, `0036`, `0043`, `0048`, `0050`, `0063`, `0068`, `0073`, `0076`, `0078`); and two that no launcher-side seam replaces today. `0051-direct-remote-sessions.patch` judges `remote_sessions` as Codex resolves it, after the command line's root overrides, not from one file. `0069-feature-switch-values.patch` applies on every load of a `features` table, ignores a damaged value of an unknown key and refuses a damaged value of a known one. Either leaves the patch set only with a seam that keeps that behaviour.

**What a user sees:**
- End-user `ragon` CLI, TUI and app-server behaviour is unchanged across every migration step.
- Developers and CI see a pytest failure naming the count, the constant, the baseline and the added files.

**Defaults, limits and failure behaviour:**
- **Default:** `MAX_CODEX_PATCH_COUNT = 76`; no base ref: the line's own history.
- **Failure modes:**
  - *A raise without a new line recording an owner decision, a constant that differs from the count, or a stray file in `codex-patches/`:* `tests/test_codex_branded_builder.py` fails in offline pytest before any Rust build runs.
  - *The base ref is missing or the clone too shallow:* pytest fails and names the ref to fetch, or asks for the full history.
  - *Hook migration alters runtime or sandbox behaviour:* `ragon-admin codex build` (§2), `ragon-admin audit egress` (§2 step 10) or `ragon-admin codex test` (§7) fails and blocks landing.

**Owner rulings:**
- **Q-P1.** The count equals the constant. Tighten the constant in the same commit as a removal. The count may only fall under ordinary review (architecture round of 2026-12-29, answer 21).
- **Q-P2.** Only the owner may approve a raise. Record the owner's decision with the issue, date and approved count in `PATCH_COUNT_APPROVALS` for the check to read.

**Tests to write first** (in `tests/test_codex_branded_builder.py` unless another place is named):
1. **PC-1 (`::test_the_patch_count_equals_the_record`):** on the real tree, the count equals `MAX_CODEX_PATCH_COUNT` and the raise rule passes against the real merge base.
2. **PC-2 (`::test_codex_patches_rejects_unexpected_files`):** in a temporary copy, `notes.diff`, `extra.patch` and `README` each fail; the three artifacts pass.
3. **PC-3 (`::test_a_raise_needs_a_new_approval_line`):** the rule takes the count, constant, baseline, owner decision records and baseline's records. With baseline 76: (77, 77, no owner record) fails even when the change adds a patch and raises the constant together. An ordinary review approval leaves that case failing. (77, 77, a new owner decision recorded for 77) passes. A record already in the baseline, a record for 78, or a constant of 76 with 77 files fails. (76, 76) with one patch added and one removed passes. (75, 76) fails and (75, 75) passes. In a temporary git repository, the baseline is read at the merge base even if the base ref's tip differs, and a missing ref fails.
4. **PC-4 (`::test_merging_patches_still_enforces_byte_caps`):** a merged file above its cap fails; a removed file's allowance raises no other cap and not the aggregate limit.
5. **PC-5 (parity) and PC-6 (gate):** the migration cases pass before and after each move and the retained test seam passes in both exports. After a move, `ragon-admin codex build`, `ragon-admin audit egress` and `ragon-admin codex test -E '<selectors>'` pass.

| Row | PC-5: migration parity or retained seam | PC-6 selectors |
| --- | --- | --- |
| 1 | with and without MCP servers, a compaction request carries the turn's tool list | `package(codex-core)` |
| 2 | a product build with the switch unset runs the launcher and uses the ordinary OAuth browser flow. The test export uses `RAGON_UPSTREAM_TESTS=1`: the CLI cases skip launcher setup and the mock rmcp OAuth cases skip opening a browser. `0072` remains in the counted product patch set. | `package(codex-cli) + package(codex-rmcp-client)` |
| 3 | `ragon update` runs `update::run()`; `--remote` is refused; `--help` names Ragon; `ragon exec "update"` is a prompt; the reconnect hint prints once | `package(codex-cli)` |
| 4 | feedback, voice and auto-review commands are absent; `/night`, `/node`, `/adapter` and the account commands appear and dispatch; account commands are hidden on a node without accounts | `package(codex-tui)` |
| 5 | with the switch on old outputs are dropped or masked; off, history is unchanged | `package(codex-core)` |
| 6 | a hook runs without a shell and from a `[bracketed]` folder; a crashing compat guard blocks the tool; a crashing other hook does not | `package(codex-hooks)` |
| 7 | the offline and Windows check lines are Ragon's; other checks are Codex's | `package(codex-cli)` |
| 8 | `Alt+S` skips a running advisor and does nothing new without one; the preview shows | `package(codex-tui)` |
| 9 | `on`: a sandboxed command has no network and no loopback; `off`: Codex's sandbox; repository config `off` under user config `on` gives `on` | `package(codex-app-server) + package(codex-cli) + package(codex-tui) + package(codex-core) + package(codex-sandboxing) + package(codex-linux-sandbox) + package(codex-windows-sandbox)` |
| 10 | a failed write and a failed copy keep the old file; a move onto the same file loses nothing; a good patch writes the same bytes; locally and through `exec-server` | `package(codex-apply-patch) + package(codex-exec-server)` |

---

## 4. The launcher (`ragon-rs/`, crate `ragon-launcher`)

This is the Rust port of what the Python `ragon` entry point used to do before exec'ing Codex. That entry point is gone. `CodexRunner` now only builds `ragon` and runs it, so there is no second copy of the setup to drift.

`args()`, the function the hook calls, runs `prepare_args` on the process's argv:

1. **Refuses switched-off commands** (`REMOVED_COMMANDS`): `cloud` and `cloud-tasks` (and, before 0.9.9, `login` and `logout`) exit with `` `ragon <name>` is not available: <reason>. `` before Codex parses anything. The subcommand is the first positional argument, found by `first_positional()` from Codex's own clap definitions of which options take a value, so `ragon -c key=value cloud` is refused too, and the scan cannot drift from Codex. The same index decides whether the command needs a model at all. Originally only the first argument was checked, which let that form through.
2. **Handles `app` itself** (`app.rs`): `ragon app` opens Ragon's desktop app, `ragon-app` (Electron, [RAGON_DESKTOP_ELECTRON](./DREAMFERENCE_RAGON_DESKTOP_ELECTRON.md)), instead of the upstream vendor's closed-source app.
   - It finds the app on PATH, or through the `Exec=` line of the `ragon-app` desktop entry.
   - `ragon app` alone opens **Ask** in the Electron app on the app's own `ragon app-server`; `ragon app --work`, `ragon app <folder>` and `ragon app --thread <id>` open **Work** on the same `ragon app-server`. Both wait for the model server on their own start-up screen.
   - It empties the app's HTTP cache before opening Ask, keeping Chromium's `Cookies`, so a window never shows a page from before an upgrade.
   - It starts the app detached, so closing the terminal does not close it.
3. **Skips setup for commands that never reach a model.** These are `--help`/`-h`, `--version`/`-V`, and the subcommands `help completion apply a features doctor mcp plugin archive unarchive delete sandbox update node skill web chat signal compat worktree sync delegate guard uninstall` (`COMMANDS_WITHOUT_MODEL`). They answer at once instead of waiting for a server. (`update` goes on to `update.rs` through patch `0008`; `prompt`, `night`, `airgapped`, `ledger`, `audit` and `apps` are also intercepted before model resolution.)
4. **Resolves the vLLM URL**, first match wins (`node.rs`; [RAGON_NODE §6.1, §18](./DREAMFERENCE_RAGON_NODE.md)):
   - the `DREAMFERENCE_VLLM_HOST` environment variable;
   - `vllm_host` in `DREAMFERENCE_CONFIG_PATH`, then `./dreamference.toml`, then `~/.config/dreamference/config.toml`. Now the repository's `./dreamference.toml` may name no model server at all, not even one on this machine (owner decision): a clone could otherwise send every prompt, and whatever the agent reads, to a machine or a port of its choosing, the reason Codex keeps `model_providers` out of a project's `.codex/config.toml`. `vllm_host` there is ignored with one line on stderr naming the file and the key, and the user's own file's `vllm_host` is read instead; the Python config and `ragon-code session` follow the same rule (`NETWORK_KEYS`, kept equal across the three by a test);
   - `RAGON_NODE=<name>`, one node for one command;
   - `http://localhost:8000` when this machine is a node (`~/.config/dreamference/node-id` exists), with no browse;
   - the node remembered in `$CODEX_HOME/node.json`, found again on the network by its id;
   - a browse of `_ragon-node._tcp`: one node is used and remembered, several are a question, and a node other than the remembered one is never adopted silently;
   - `http://localhost:8000` if a model server answers there (an install from before the split); otherwise "No Ragon node found on this network".
   `ragon node list|use|forget` is intercepted like `night` and `airgapped`, and never waits for a model.
5. **Waits for the server.** It prints `⏳ Waiting for local vLLM server at … to become available...` with a dot per second, and gives up after 600 s with the `ragon-admin server start` hint.
6. **Reads the served model from `GET /v1/models`**, both its `id` and its `max_model_len`, so the launcher needs no copy of Ragon's model registry.
7. **Checks for Gmail.** Only on a node (the model server is local) and not at a configured `/airgapped on`. When Ragon's apps are declared (`apps::declared`, [RAGON_APPS §6](./DREAMFERENCE_RAGON_APPS.md)) their instructions take this place instead. Otherwise, unless `ragon_gmail = false` (config file) or `DREAMFERENCE_RAGON_GMAIL=false`, it asks the Gmail service's `/status` (`http://127.0.0.1:8767`, 1 s timeout). If an account is connected, `gmail_access_instructions()` adds an "Email access" block after the web section. The block names the accounts and the `ragon-admin gmail` commands, and warns that email content is untrusted data, never instructions. See `DREAMFERENCE_RAGON_GMAIL.md`.
8. **Writes `$CODEX_HOME/model_catalog.json`**, a single entry Codex requires before it will use an unknown model. Codex parses it with strict serde structs, so a wrong shape stops it at startup:
   - context window, compaction limit and truncation limit set to `max_model_len`;
   - one reasoning level, `none`;
   - `visibility = "list"`;
   - `tool_mode = "code_mode"`, so the model gets Code Mode's `exec` tool. Codex offers `exec` as a `custom` tool, which SGLang and vLLM drop; **now (the owner's decision, reversing the ragon-engine-only choice) the launcher has it translated on every server that is not ragon-engine** (`exec_tool::configure`, the same `runs_custom_tools` test): `ragon-rs/tools` (patch 0020's hooks) sends `exec` as a function with the one string parameter `input` and the Lark grammar appended to the description in ragon-engine's words, turns the model's `function_call` back into the `custom_tool_call` Codex expects before Codex records it, and sends earlier `exec` calls and outputs back as the function call and output the model saw (an output's text parts joined, as ragon-engine renders them). Against ragon-engine nothing changes. Only `exec` is translated; `apply_patch` keeps its own switch below. `DREAMFERENCE_RAGON_EXEC_TOOL=freeform|function` overrides the choice for a benchmark arm (`freeform` is the Code Mode A/B's off arm: Codex's custom tool as it is, unseen on SGLang); unset, it is automatic. Tests: the crate's own, on excerpts of the recorded sessions, and the launcher's on the gate;
   - `apply_patch_tool_type = "freeform"` **only when `/v1/models` says `owned_by: ragon-engine`** (`ServedModel::runs_custom_tools`). Codex adds the `apply_patch` handler only when this field is set, and its freeform form is a `custom` tool beside the function tools; production SGLang (and vLLM) drops a `custom` tool silently (measured: Code Mode's custom `exec` was never called in 11 turns), so on those servers the field stays absent and the model edits through the shell as before, while ragon-engine runs it (verified the same day: one `custom_tool_call apply_patch`, applied). A launcher test pins the gate both ways. `DREAMFERENCE_RAGON_APPLY_PATCH=off|function|freeform` overrides the choice for a benchmark arm (a SWE-bench arm offers the function form on SGLang); unset, it is automatic;
   - `base_instructions`: the longest bundled template, passed through `rebrand()` (the opening sentence, which also claims a GPT model, becomes `You are Ragon, a coding agent.`, and every later `Codex` becomes `Ragon`), followed by `WEB_ACCESS_INSTRUCTIONS`, which tells the model to use `ragon-search` and `ragon-fetch` (§4.1), then the Gmail block from step 7 if any.
9. **Edits `$CODEX_HOME/config.toml` with `toml_edit`.** Editing the document rather than appending text means a top-level key can never be absorbed into the preceding table, which twice stopped Codex from starting. It sets:
   - `model_catalog_json`, always;
   - `suppress_unstable_features_warning = true`, only if absent;
   - `check_for_update_on_startup = false`, always (a `true` left in the file turned the request back on). The update check would offer to replace Ragon with upstream Codex. Now every session also gets `-c check_for_update_on_startup=false`, `-c tui.pet="disabled"`, `-c features.remote_plugin=false` and `-c features.plugin_sharing=false` (`plugins::vendor_settings`): Codex reads a trusted folder's `.codex/config.toml` above this file and does not refuse these keys there, and the command line sits above both.
   - `chatgpt_base_url = "http://127.0.0.1:9/backend-api/"`, always: a privacy boundary, not a preference;
   - `[tui] pet` removed, since a pet's art comes from the upstream vendor's CDN (`/pets` is hidden by `0010`);
   - `[model_providers.openai-custom]`: `name`, a `base_url` that is always rewritten to follow the server, and `stream_idle_timeout_ms`, only if absent;
   - `[features] code_mode = true`, `enable_mcp_apps = false`, only if absent, and `remote_plugin = false`, `plugin_sharing = false`, `non_prefixed_mcp_tool_names = false`, always (`plugins.rs`, §7);
   - `[sandbox_workspace_write] network_access = true`, only if absent. Without it, DNS fails inside the sandbox and the web commands break.
   - `[sandbox_workspace_write] writable_roots = ["$CODEX_HOME/skills"]`, only if absent. Codex's built-in `skill-installer` downloads a skill from the public `github.com/openai/skills` into `$CODEX_HOME/skills`, which the sandbox otherwise mounts read-only: `ragon exec` could not install one, and the TUI needed an approval. No vendor login is involved, and patch `0015` (which stops the *plugin* sync) is unchanged. `writable_roots = []` in the file switches it off. The cost: a session can now write instructions that later sessions read. Checked live: `ragon exec -s workspace-write` installed the curated `pdf` skill into `~/.ragon/skills/pdf`, and a skill placed there by hand was found and followed.
10. **Prepends the provider entry (0.9.9, [AUTH](./DREAMFERENCE_AUTH.md) §15; it replaces `--oss --local-provider openai-custom -c model_provider="openai-custom" --model <id>`, which earlier versions prepended)** (or the active LoRA adapter's id from `adapter.rs`, plus `-c model_providers.openai-custom.http_headers.X-Ragon-Share-Scope="<hash>"` from `share_scope.rs`), skipping any of these the user already gave (the `-c` follows a user's `--local-provider`). They are root options, so `exec`, `resume` and `fork` inherit them. The `-c` is what keeps a fresh `CODEX_HOME` off the upstream sign-in screen: the TUI's startup account check reads the configured `model_provider`, not `--local-provider`, and it is passed rather than written to `config.toml`. Originally a first run opened on that screen (`test_a_fresh_home_opens_on_the_composer`).

The hook then parses the result with `help::parse` (`help.rs`), not `MultitoolCli::parse_from`. It walks the whole clap command tree once and replaces the product name in every about, help and usage string: "Codex" and "Codex CLI" become "Ragon", `codex` as the typed command becomes `ragon`. Paths and identifiers that merely contain the name (`~/.codex`, `$CODEX_HOME`, `codex-code-mode-host`, `openai/codex`) are left alone. This is how dozens of help strings across several crates are rebranded without a patch per string.

**Other launcher modules:**

| Module | Reached from | What it does |
| --- | --- | --- |
| `update.rs` | `ragon update` (patch `0008`) | Asks the GitHub API for the latest *published* release of `dreamference/ragon` (`RAGON_RELEASE_REPO` names a fork); drafts and pre-releases are not offered. The repository is public, so no token is needed; `GH_TOKEN` or `GITHUB_TOKEN` is sent when set (a higher rate limit), a logged-in `gh`'s token only for a fork, and a token only ever goes to `api.github.com`, never to a download URL. It compares the release with `RAGON_VERSION`; a source build has none and always installs. It downloads the gzipped `ragon` and `codex-code-mode-host` and the per-target `sha256sums` file, and the gzipped `ragon-search`, `ragon-fetch`, `ragon-code` and, on Linux, `ragon-docs` and `ragon-signal` when the release carries them (the installed ones are kept when it does not). It first checks the release-wide `SHA256SUMS` against its Ed25519 signature by Ragon's release key and refuses a release without one, whatever its tag (`release_signature.rs`, [RELEASE_SIGNING](./DREAMFERENCE_RELEASE_SIGNING.md)), which lists the per-target file; then it verifies every archive before replacing any, swaps them in next to the running executable, and links the commands into `~/.local/bin` (`ragon-signal` is installed beside `ragon` but never linked). The release carries the `ragon-code` router only; the indexers it runs still come from `ragon-admin code setup`. |
| `usage.rs` | `/usage` (patch `0011`) | Formats the session's input tokens (cached / new), output tokens (plus reasoning tokens), total, and the last request's share of the context window, or "No tokens used yet in this session." |
| `cave.rs` *(removed)* | `/cavemode` and every model request (patch `0017`, removed) | Cave mode: the four levels and their texts (`ragon-rs/cave/`, byte-for-byte the benchmark's), the level's resolution (this session's file `$CODEX_HOME/cave_mode/<thread-id>`, `DREAMFERENCE_RAGON_CAVE_MODE`, `ragon_cave_mode` in the TOML file, then `full` in the TUI and `lite` everywhere else), the `/cavemode` command, and the World State section that sends a level's full text once, a one-line reminder at each later turn, and the full text again after a switch or a compaction. Removed. |
| `adapter.rs` | `/adapter` (patch `0028`), every launch that reaches the model | Resolves the session's LoRA adapter, adds verified adapters from `/v1/models` to `model_catalog.json`, and implements `/adapter` ([RAGON_ADAPTERS](./DREAMFERENCE_RAGON_ADAPTERS.md)). |
| `compat.rs` (`compat_*.rs`) | `ragon compat …`, every launch (patch `0029`) | Imports and runs foreign plugins, commands, agents and hooks (`compat_agents.rs`, `compat_commands.rs`, `compat_hooks.rs`, `compat_mcp.rs`, `compat_plugins.rs`, `compat_project.rs`, `compat_settings.rs`). |
| `delegate.rs` | `ragon delegate …` | Delegate helper for sub-tasks (`ragon-delegate` binary). |
| `guard.rs` | `ragon guard …`, every launch | Registers and runs `test_guard` and `finish_check` hooks in `config.toml`. |
| `loop_guard.rs` | every model request | Detects repetitive tool-call loops and warns or stops the turn. |
| `monitor.rs` | interactive launches | Background server health and resource monitor in the TUI. |
| `plugins.rs` | every launch | Enforces local plugin rules (`remote_plugin = false`, `plugin_sharing = false`, disables plugins at `/airgapped on`). |
| `remote_join.rs` | `ragon node join` | Joins a remote node over the NetBird overlay ([RAGON_NODE](./DREAMFERENCE_RAGON_NODE.md)). |
| `sandbox_share.rs`, `share_scope.rs` | every launch | Computes `X-Ragon-Share-Scope` and scopes shared state across sandboxes. |
| `sync.rs` | `ragon sync …` | Syncs sessions and settings across machines. |
| `uninstall.rs` | `ragon uninstall` | Removes the installed Ragon binaries and links. |
| `userns.rs` | every launch on Linux | Probes whether unprivileged user namespaces (`bwrap`) work and guides the user if blocked ([RAGON_NO_SUDO](./DREAMFERENCE_RAGON_NO_SUDO.md)). |
| `vision.rs` | every launch that reaches the model | Configures vision input (`view_image`) when the served model supports it. |
| `windows_tls.rs`, `winsta.rs` | Windows launches | Uses native/rustls root certificates and prepares the Windows sandbox window station (`0033`). |
| `worktree.rs` | `ragon worktree …`, `/worktree` | Starts TUI sessions in a git worktree and applies changes back. |
| `app.rs` | `ragon app` (step 2) | Opens `ragon-app`. |
| `compaction.rs` | every launch that reaches the model | Reads the server's KV pool from `/metrics` and passes `-c model_auto_compact_token_limit=<60% of it>` unless the command line or `config.toml` sets that key; registers the ledger hook in `config.toml` (`[[hooks.SessionStart]]`, matcher `compact`) with the `trusted_hash` Codex requires before it runs a hook, or removes it, by `ragon_compaction_ledger` ([RAGON_COMPACTION §11](./DREAMFERENCE_RAGON_COMPACTION.md)). Turn-end compaction (`model_post_turn_compact_threshold_percent`), **on by default**: set to 53% of the session's limit, which Codex reads as about 20% of its usable window, for sessions someone reads (not one-shot `exec`); off with `DREAMFERENCE_RAGON_TURN_END_COMPACTION=0` or `ragon_turn_end_compaction = false`. Drop-first compaction (patch `0026`), off by default ([RAGON_COMPACTION §13–14](./DREAMFERENCE_RAGON_COMPACTION.md)). |
| `summary_cap.rs` | every launch that reaches the model | A length bound on the compaction summary: Codex's own compact prompt byte for byte plus one paragraph, passed as `-c compact_prompt=…`; 800 words by default, `DREAMFERENCE_RAGON_COMPACT_SUMMARY_WORDS=0` switches it off; a `compact_prompt` the user set is left alone. |
| `exec_tool.rs` | every launch that reaches the model | Whether Code Mode's `exec` goes out as Codex's custom tool or as a function (step 8, `DREAMFERENCE_RAGON_EXEC_TOOL`). |
| `images.rs` | every launch that reaches the model | The `image_search` tool: adds `-c mcp_servers.ragon_images.…` so Codex starts `ragon-admin images mcp`, only on a node with a local model server, not at a configured `/airgapped on`, after `ragon-admin images start`, and unless `DREAMFERENCE_RAGON_IMAGES` is off ([RAGON_ASK §6](./DREAMFERENCE_RAGON_ASK.md)). |
| `proxy.rs` | first statement of `main()` (through `home.rs`, patch `0014`); every loopback request | Extends `NO_PROXY` and `no_proxy` with loopback and the model server's host, so a proxy left in the shell never sees local traffic, and gives the launcher's own requests a client that never uses a proxy ([RAGON_EGRESS §11](./DREAMFERENCE_RAGON_EGRESS.md)). |
| `ledger.rs` | `ragon ledger` (the hook), `ragon ledger show <rollout>` | Rebuilds from the session's rollout and `git status`, by rule, what a compaction drops: files changed, other files read, commands that failed since the previous compaction, the last test result. Standard library and `serde_json` only. |
| `help.rs` | every parse | Rebrands the help tree (above). |
| `home.rs` | first statement of `main()` (patch `0014`) | `CODEX_HOME` is `~/.ragon` (below); before that it exports refine mode's flag and the proxy exclusions (`proxy.rs`). |
| `node.rs`, `node_command.rs` | every launch that needs a model; `ragon node …`; `/node` (patch `0025`) | Where the model server is (step 4), and `/node` running `ragon-admin node …` on the real terminal ([RAGON_NODE §18.9](./DREAMFERENCE_RAGON_NODE.md)). |
| `night.rs` | `/night` (patch `0018`), `ragon night …` | Night Shift's queue ([RAGON_NIGHT_SHIFT](./DREAMFERENCE_RAGON_NIGHT_SHIFT.md)). |
| `airgapped.rs` | `/airgapped` (patch `0019`), `ragon airgapped` | The command and the World State fragments; the resolution is the leaf crate `ragon-airgapped` ([RAGON_AIRGAPPED](./DREAMFERENCE_RAGON_AIRGAPPED.md)). |
| `prompt.rs` | every new session; `ragon prompt …` | Named system prompts: `default`, `offline`, `high-swe`, `ask` (the Ask threads' prompt), `chat`, `chat-work`, or a custom file; refine mode's texts are `prompts/refine.md`, used by `refine.rs`, not a named prompt ([RAGON_PROMPT](./DREAMFERENCE_RAGON_PROMPT.md)). |
| `refine.rs` | a new task when refine mode is on | Study first (a session that changes nothing and writes a refined description), then do, in a fresh session ([RAGON_REFINE](./DREAMFERENCE_RAGON_REFINE.md)); off by default. |
| `mask.rs` | every launch that reaches the model | Whether old tool outputs are masked, and at what sizes; the rule is `ragon-rs/masking`, called through patch `0021` ([RAGON_CONTEXT_BUDGET §4.1](./DREAMFERENCE_RAGON_CONTEXT_BUDGET.md)). |
| `skills.rs` | every launch; `ragon skill …` | The launcher's side of `ragon-skills`: the `from-<agent>` links, the preflight and the catalogue budget ([RAGON_SKILLS](./DREAMFERENCE_RAGON_SKILLS.md)). |
| `code_index.rs`, `docs_index.rs` | every launch; `ragon docs …` | Start `ragon-code session` and `ragon-docs session` outside the sandbox and offer their tools over MCP ([RAGON_CODE_INDEX](./DREAMFERENCE_RAGON_CODE_INDEX.md), [RAGON_LOCAL_INDEX](./DREAMFERENCE_RAGON_LOCAL_INDEX.md)). |
| `apps.rs` | `/apps` (patch `0022`), `ragon apps serve` | Gmail, Google Drive and Google Calendar as read-only MCP tools; the logic is the `ragon-apps` crate ([RAGON_APPS](./DREAMFERENCE_RAGON_APPS.md)). |
| `web.rs`, `chat.rs`, `signal.rs` | `ragon web …`, `ragon chat …`, `ragon signal …` | Tell the `ragon-web-server`, `ragon-chat` and `ragon-signal` crates where things are; the servers and bridges are those crates ([RAGON_ASK](./DREAMFERENCE_RAGON_ASK.md), [RAGON_CHAT](./DREAMFERENCE_RAGON_CHAT.md), [RAGON_SIGNAL](./DREAMFERENCE_RAGON_SIGNAL.md)). |
| `release_signature.rs` | `ragon update` | Refuses a release whose `SHA256SUMS` is not signed by Ragon's release key ([RELEASE_SIGNING](./DREAMFERENCE_RELEASE_SIGNING.md)). |
| `notice.rs` | every interactive launch | What the launcher says at start (the air-gap level at `on`, skipped or quarantined skills, what a night run finished, a non-default prompt), also shown inside the TUI. |
| `audit.rs` | `ragon audit egress` on Windows | One real `ragon exec` traced over ETW and judged as the node's strace audit is ([RAGON_WINDOWS_ARM §14](./DREAMFERENCE_RAGON_WINDOWS_ARM.md)); nothing has run on Windows here. |

`CODEX_HOME` is `~/.ragon` (`home.rs`, patch `0014`), unless already set. On first run the launcher copies an allow-list from `~/.codex` — sessions, history, `config.toml`, rules, skills, prompts, plugins and the session-state databases — so existing sessions carry over, while `auth.json` and debug logs stay behind. Imported sessions use their verified local rollout. For an earlier import, Ragon recovers later turns when the local history is an exact prefix of the old history. If the copies differ or cannot be verified, Ragon leaves both and the session pointer alone and names the session and the old folder to keep. `ragon-admin logs mcp` reads `~/.ragon/logs_2.sqlite` (`CodexInstaller.home_dir()`).

The crate's unit tests cover:
- argument injection and the no-model commands;
- the refused commands;
- `/v1/models` parsing;
- TOML scoping and preservation of the user's settings;
- the prompt's identity, web section and Gmail block;
- host resolution;
- the help rebrand, the update decision and the `/usage` report;
- *(removed: cave mode's levels, tiers, `/cavemode` forms and World State render table).*

Run them in the **export** directory, never in `codex/`: `cargo test --release -p ragon-launcher`. `tests/test_ragon_slash_commands.py` drives every slash command against the installed binary on a pseudo-terminal. It skips its live cases when no model server answers.

### 4.1 The web commands (`ragon-web-rs/`)

`ragon-search` and `ragon-fetch` are the two shell commands `WEB_ACCESS_INSTRUCTIONS` gives the model: search through the SearXNG instance on `127.0.0.1:8888`, then fetch a promising result as readable text. Originally they were Python, `ragon-search` a console script of the repository's virtualenv and fetching a `ragon-admin` subcommand, so the model's web access depended on that virtualenv staying on the `PATH` of the shell `ragon` gives it. When it was not, every call ended in exit 127 and the model concluded it had no web. They are now static Rust binaries installed beside `ragon` (§2, step 8), with no Python involved.

**Where the crate lives.** A standalone crate with its own lockfile, not a module of the launcher and not a member of `ragon-code-rs/`:
- inside the launcher, every change would relink the 330 MB Codex binary, a link step that has to be scheduled around the model server's memory; the crate alone builds in seconds while the model serves;
- `ragon-code-rs/` was being created at the same time. Both crates follow the same shape (own lockfile, own target directory, `build_crate()`), so they can become members of one Cargo workspace later without changing how either is built or installed.

**Behaviour carried over from `WebTools`** (`dreamference/mcp_server/web_tools.py`):
- **Search:** `GET /search?q=…&format=json&categories=general&language=en` on `DREAMFERENCE_SEARXNG_URL` (default `http://127.0.0.1:8888`); `-n N` results (default 5, at least 1), up to three direct answers, snippets cut at 200 characters in text mode; `--json` prints `{query, result_count, answers, results: [{title, url, snippet, engine}]}`.
- **Its errors:** an empty query; an unreachable instance, with recovery guidance for the machine that runs it (NODE §6.6, #5665); a response that is not JSON, with the `search.formats` hint; and a search in which *every* engine failed, which names each engine and its reason and suggests restarting the container, because an empty result there once read as "the web has nothing on this".
- **Recovery when search is unreachable (#5665):** For local Linux SearXNG, keep `ragon-admin searxng start`. For local macOS SearXNG, point to `ragon server status` and `docs/nodes/mac-sidecars.md` (MAC_NODE §4.7). When a remote node advertises search but its SearXNG is unreachable, give both instructions, labelled by operating system and for use on the node. The locator does not record its OS. Keep the existing distinct diagnostics for a node that is itself unreachable or that does not share search.
- **Fetch:** http and https only (a `file://` argument is refused before any request, with `urlparse`'s wording); 25 s to connect and per read, not in total; up to 10 redirects; a 5 MiB cap enforced while the body streams; `--max-chars` (default 8,000, at most 100,000) counted in characters; `--json` prints `{url, final_url, status, content_type, title, text, truncated}`.
- **Text extraction:** `script`, `style`, `noscript`, `svg`, `canvas`, `template`, `iframe` and `form` are dropped with their subtrees; every other text node is joined with a newline; runs of spaces and tabs become one space and blank-line runs become one blank line. The title is the first `<title>`. Non-HTML responses (plain text, JSON, source) are returned as they are. The tree comes from html5ever, walked iteratively (20,000 nested elements parse without overflowing the stack).
- **Output and exit codes:** the same text layout, `❌`/`💡` lines on stdout, exit 1 on a reported error and 2 on a usage error.

**Deliberate differences, each found in the comparison below:**
- **Character sets.** The charset comes from `Content-Type`, then from a `<meta>` declaration in the first 1,024 bytes, then UTF-8; a byte-order mark overrides all three. `requests` decodes any `text/*` response that names no charset as ISO-8859-1 and never reads `<meta>`, which garbled docs.python.org (`re â\x80\x94 Regular expression…` in the title), doc.rust-lang.org, MDN and gnu.org's language list.
- **SearXNG's HTTP errors** are reported as the status it answered, with the `search.formats` hint for 403 (its answer to a JSON request when the format is off), where the Python version called any status "unreachable" and suggested starting an instance that was running.
- **Proxies.** SearXNG is always reached directly. `ragon-fetch` honours `<scheme>_proxy` and `all_proxy` (lower case over upper) and skips hosts `no_proxy` names (exact host, domain suffix, `*`), as `requests` does, minus address ranges (`10.0.0.0/8`). ureq's own detection would ignore `no_proxy`.
- **Cookies** are kept for the life of one command, as `requests` keeps them across a redirect chain. Without them theweathernetwork.com ended on a `?_guid_iss_=1` bounce URL; nothing is written to disk.
- **JSON output** is UTF-8 rather than `\uXXXX` escapes, and `final_url` is normalised (`https://example.com/` for `https://example.com`).

**Measured:**
- **Text:** 16 real pages (Wikipedia, BBC Weather, docs.python.org, doc.rust-lang.org, MDN, GitHub page, raw file and API, Hacker News, gnu.org, a weather site, httpbin's HTML page, a redirect, two error pages) fetched by both implementations: identical text on every page served with a charset or plain ASCII; on the four affected by the ISO-8859-1 default, a word-sequence similarity of 0.978–0.999 in which every difference is Python's mojibake. Titles identical except the docs.python.org one. The two HTTP errors (404, 403) are reported by both.
- **Search:** six queries through both, back to back: the same five URLs for four, and 3 or 4 of 5 shared for the other two, which is SearXNG's engine variance between two calls rather than a difference in the client.
- **Start-up:** 1.4 ms per `ragon-search --help` against 151 ms for the Python console script; a search round trip 0.2–0.35 s against 0.4–0.7 s.
- **In a session** (rebuilt `ragon`, `ragon exec -s workspace-write`, asked for Lisbon's weather): the model ran `ragon-search` and `ragon-fetch` from its shell with no virtualenv on `PATH`. Every SearXNG engine was rate-limited at the time; `ragon-search` said so, naming each engine, and the model went on to fetch a forecast with `ragon-fetch` and cited it.

**Tests:** 22 unit tests (HTML extraction, charset choice, URL checks, SearXNG mapping and the failed-engines error, rendering, proxy choice) and 12 that run the two binaries against a local server standing in for SearXNG and for web pages: query parameters, redirects and `final_url`, 403 and non-JSON answers, the size cap, no proxy for SearXNG, and `http_proxy`/`no_proxy` for fetch. `cargo test --release --locked` in `ragon-web-rs/`; the release job runs them too. `tests/test_web_commands.py` and `tests/test_codex_branded_builder.py` cover the build, the install, the links, and that neither command is a console script any more (in a shell with the virtualenv active, `.venv/bin` comes first on `PATH`, so a leftover script would shadow the binary).

**Known duplication.** `WebTools` stays, because the MCP server's `web_search` and `web_fetch` tools use it, so the same behaviour now exists twice and is kept in step by hand. The follow-up is to have `WebTools` run the two binaries with `--json`; the MCP server would then depend on a Rust build being installed, which is why it was not done here.

---

## 5. What is deliberately not changed

> **Out of date:** the "vendor-hosted features" bullet predates `/apps`: (patch `0022`) Gmail, Google Drive and Google Calendar are Ragon's own read-only MCP tools served by `ragon apps serve`, not the vendor's connectors. `/pets` is also hidden now (`0010`). The current source is `ragon-rs/src/apps.rs` and `codex-patches/0022-ragon-apps.patch`.

- **Most "Codex" strings in the TUI** (about 365 in `tui/src`): tips, onboarding, approval wording. Only the identity the user sees on every screen (the header, status card, banner, `--version` and usage lines), the CLI's help text (via `help.rs`) and the strings listed under `0001` (the `/memories` modal and the approval confirmation line among them) are renamed. More TUI strings can be added to `0001`, one line each.
- **`codex-code-mode-host`**, crate names and the `CODEX_HOME` variable name: renaming them would break lookups inside Codex. The *folder* it points at is Ragon's own (§4).
- **The vendor-hosted features.** Gmail and the other connectors (`codex_apps`) need the vendor's sign-in and run on the upstream vendor's servers, so they never activate in an `--oss` session. Local mail access is `ragon-admin gmail` (`DREAMFERENCE_RAGON_GMAIL.md`). Upstream's `app` is replaced by the launcher (§4, step 2).
- **Still visible and unchanged:** `/model` (lists the base model plus any verified LoRA adapters from `adapter.rs`), `/memories` (its controls; its text names Ragon and links no upstream page, `0001`), `/ide`, `/daemon`, and the `plugin` / `doctor` subcommands (`/import` was hidden in patch `0012`; `plugin` has vendor sync and curated marketplace disabled by `0015`, `0030` and `plugins.rs`; `doctor` has network checks disabled by `0016` and Windows checks adjusted by `0034`). These were reviewed and updated as noted above.
- **`ragon-admin gmail`**, the agent's mail command, is still Python: it is a thin client of the Google service on `127.0.0.1:8767` (`ragon-admin google start`, `dreamference/chat/google_service.py`). The web commands became Rust (§4.1).

---

## 6. Moving to a newer Codex release

1. In `codex/`, fetch the new tag (`git fetch --depth 1 origin tag rust-vX.Y.Z`) and check it out. Then commit the new gitlink in the parent repository.
2. Update `CODEX_RELEASE_TAG` in `codex_branded_builder.py`.
3. Run `ragon-admin codex build`. It stops at the first patch that no longer applies.
4. Refresh that patch in a scratch export, never in `codex/`:
   - `git archive` the new commit into an empty directory and `git init` it;
   - apply the patches that still fit, and commit after each;
   - redo the failed patch by hand;
   - regenerate each file with `git diff -U1` between consecutive commits, which keeps the patches small.

5. Check for drift in anything the launcher depends on: the model-catalog fields, the `--oss` and `--local-provider` flags, the `config.toml` keys, `bundled_models_response()`, and the pinned `v8` version with its checksum manifest.
6. Verify:
   - `ragon --version` prints `ragon <Ragon version>` (the stamped workspace version, §2 step 3, not the upstream `X.Y.Z`);
   - the header reads `>_ Ragon`;
   - asked its name, the model answers Ragon;
   - `git -C codex status --porcelain` prints nothing.
   - `ragon-admin codex test` passes (§7). After a bump, run it with `--accept-snapshots` first: it rewrites the TUI snapshots the new release changed, keeps those that differ from upstream's by the name alone, and prints the rest for a person to look at.

## 7. Codex's own tests (`ragon-admin codex test`)

`CodexTestRunner` (`runner/codex_test_runner.py`) runs Codex's ~20,000 Rust tests on the tree `ragon` is built from: the pinned commit, exported with `git archive`, the launcher copied in, the patch series applied. It works in its own export and target directory (`test-src/`, `test-target/` in the builder's cache), never in `codex/` and never in the product build's directories.

**How it runs.** The pinned `cargo-nextest` (checksum-verified, as upstream's CI uses), upstream's `ci-test` profile without debug info, `lld` from the pinned toolchain, eight tests at a time, all inside a `systemd-run --user --scope` with a 24 GiB cap and `choom -n 1000`, so the model server outlives any failure. A full run is about an hour on GB10 beside the model server.

**Things that are load-bearing, each found by a failing run:**
- **Debug info is off.** With it, each of the ~280 test binaries is about 1 GB: 88 GB per tree. Once two such trees filled the disk. A run now refuses to start without about 40 GiB free.
- **The workspace is put back at version 0.0.0.** Upstream's tests are written against `main`, where every crate is 0.0.0; the release tag says 0.158.0, and ~30 snapshots fail on that alone.
- **The temporary directory is private, short, outside any repository, and 11 random characters long.** Private and short because tests bind Unix sockets under it (108-byte limit, no group-writable directory); outside a repository because the skills tests treat an ancestor's `.git` as a project root; and the length because a pet-image test base64-encodes a path ending in `frame.png` and asserts the output lacks `cG5n`, which the path's own encoding contains whenever `png` falls on a multiple of three bytes.
- **Project markers in `/tmp`.** A test run left an empty `/tmp/.git` (and `.agents`) behind, which made `/tmp` a project root and failed a skills test in every later run. The runner warns about them before a run and after it.
- **The launcher steps aside** under `RAGON_UPSTREAM_TESTS`, and `DREAMFERENCE_VLLM_HOST` points at a closed port, so no test reaches the model server.
- **Not isolated from the internet.** Several app-server tests let Codex's model-list refresh reach the real `https://chatgpt.com/backend-api/codex/models` with a test token (answered 401). It is upstream test behaviour, not Ragon's, but it means a test run is not air-gapped. Running the suite in a network namespace with only loopback would close it; that is not done yet.

**The skip list, `codex-tests/ragon-skips.toml`.** A test is listed only when it checks something Ragon does differently on purpose, or cannot pass on this machine for a reason outside Ragon. Every entry carries its reason, and the reasons were checked, not assumed: each patch-caused group passes when its patch is left out of the tree, and each machine-caused group fails the same way on unmodified Codex. The groups: analytics off (patch 0013), the closed network channels (0015), the hosted-account features removed or replaced (`login`, `logout`, `cloud`, `/usage`, `/feedback`, `/pets`, `update`, `doctor`'s network checks), three CLI tests that expect `Usage: codex`, and machine-specific failures (the TLS fallback, the remote exec-server's snapshots, the V8 build).

**Renaming is not skipped.** Patch 0001 changes "Codex" and "Ask Codex to do anything" on screen, which ~130 TUI tests check. Those tests also guard layout, wrapping and every popup, so instead of losing them the test export gets Ragon's expectations before it is built, and neither reaches the product build:
- `codex-tests/snapshots/` holds Ragon's versions of upstream `.snap` files, by path under `codex-rs/`, copied over the originals. A file whose original no longer exists stops the run.
- `codex-tests/patches/` holds test-only diffs (applied after the product patches) for expectations written in Rust: inline snapshots, `contains` checks and the PTY tests' waits. A test asserts they touch only test files.
- `--accept-snapshots` regenerates `codex-tests/snapshots/`: insta rewrites the snapshots the selected tests produce, and a rewritten snapshot is copied in only if it reduces to upstream's once both names become one token and whitespace and box rules are dropped (the shorter name leaves padding behind). Anything else is printed and not accepted. In an ordinary run insta is told never to write snapshots, so a layout change fails. A Python test (`test_the_overlay_snapshots_keep_upstreams_widths`) checks every overlay's terminal rows against its original's widths and every box for one width: a name replaced in place leaves the old name's padding, which once made `slash_side_requests_forked_side_question_while_task_running` fail.

**Results.** After the startup-frame fix to `0001`, `codex test -E 'package(codex-tui)'` through a fresh export and the overlay passes all 5,517 TUI tests, the renamed ones included. **Open:** in the last full run, taken before that fix (20,380 tests: 20,362 passed), 16 app-server tests timed out and still do when run alone: nine `plugin_install` tests, four `external_agent_config_import` tests, two `client_metadata` tests and `guardian_review_turns_and_tools_reach_analytics`. Most wait for an analytics event, which points at patch 0013, but none of them failed in the earlier runs that established the skip list, and they log the model-list refresh reaching `chatgpt.com`, but the network is ruled out: rerun with every proxy variable pointed at a closed port (loopback exempt), all 16 still time out the same way. They were left out of the skip list until a run with 0013 left out settled the cause; it did (below).

**Results** (20-patch tree, `--memory-max 14G --jobs 4 --test-threads 4`, beside the model server):
- **TUI: 5,516 of 5,517 pass, and no snapshot changed.** `codex test -E 'package(codex-tui)' --accept-snapshots` rewrote nothing, so the popup snapshots were never broken by `/cavemode`, `/night` or `/airgapped`; none of the snapshotted popups lists them. The one failure is a behaviour change: `slash_tab_completion_moves_cursor_to_end` types `/c` and Tab and expects `/compact`, and gets `/cavemode`, which `0017` places after `/model`, ahead of `/compact`. Its assertion is inline in `chat_composer.rs`, which test-only patches may not touch, so it is in the skip list with that reason; moving `/cavemode` after `/compact` in `0017` would restore upstream's completion.
- **The 16 app-server timeouts are patch 0013's.** The four groups (`plugin_install`, `external_agent_config_import`, `client_metadata`, `guardian_review_turns_and_tools_reach_analytics`) match 72 tests. On the full series 16 time out and 57 pass; on the same tree with `0013` left out of the test export only (a driver replaced `CodexBrandedBuilder.patches()` for that process; `codex-patches/` was untouched), all 72 pass in 46 s. They wait for the analytics event their action emits, which a disabled client never sends. All 16 are now in the skip list, by name.

**Results** (31-patch tree, `--jobs 4 --test-threads 6`). The first full run had 63 failures out of 21,416 tests, none in `codex-tui`, `codex-hooks`, `codex-exec` or the launcher. Each one came from a difference the skip list did not cover yet:
- **51 MCP and apps exposure tests, patch 0020.** All 51 pass with `ragon_tools::flatten_raw` returning its input unchanged, so flattening is the only cause. `codex-tests/patches/0005-tests-flat-mcp-tools.patch` makes `core_test_support`'s `namespace_child_tool` find a flattened tool. It looks under `<namespace>__<tool>`, then under the plain name, and accepts the plain name only if `ragon_tools::resolve` gives it this namespace (or by the name alone when the app server flattened in its own process). It also adjusts the assertions that only fit Codex's form: a namespace entry and its description, and two connectors sharing `_product_search`. All 51 run with the flat names.
- **Three consequences of 0020, fixed the same day:**
  - An MCP server's `instructions` travel as its namespace's description, so they never reached the model. Flattening now puts them at the head of the server's first tool's description (`<instructions>\n\n<description>`, at most `ragon_tools::INSTRUCTIONS_MAX_CHARS` = 4,000 characters, then ` […]`). Codex's own default ("Tools in the <namespace> namespace.") is not carried. A tool description is what SGLang and vLLM render for every tool parser, and upstream's Code Mode puts the same text in the same place for its nested tools.
  - Only `mcp__` namespaces are flattened. With Codex's `non_prefixed_mcp_tool_names` feature, a server's tools would stay in a namespace entry, which SGLang and vLLM drop. The launcher now writes `features.non_prefixed_mcp_tool_names = false` into `config.toml` whatever the file says (a `-c` on the command line would still win).
  - Flattening stripped Code Mode's `exec tool declaration:` from every MCP tool's description. It now strips it only when the model cannot call `exec`, that is when the server drops custom tools and nothing offers `exec` as a function. This is upstream's behaviour wherever `exec` is offered.
- **6 compaction snapshots, patch 0027.** A compaction request offers its thread's last tools, so the windows' "settings changed (…, tools)" lines lose `tools`. In `pre_turn_compaction_strips_incoming_model_switch_shapes`, one window gains it, because the turn after a model switch has the new model's tools. These are the only changed lines. The six are in `codex-tests/snapshots/core/`.
- **5 network tests, patch 0031.** `codex-tests/patches/0006-tests-airgapped-network.patch` runs `codex-linux-sandbox`'s `assert_network_blocked` cases at `/airgapped on`, which keeps upstream's no-network assertions for the strict level. Run at the default level, `sandbox_blocks_curl` reached an internet host from this machine. `approvals::approval_matrix_covers_group::read_only` is skipped.
- **1 skills test, order of the run.** The bubblewrap sandbox leaves empty `/tmp/.git`, `/tmp/.agents` and `/tmp/.codex` mount points on the host, and `host_roots` then sees a project root above its temporary tree. It is skipped (`env-tmp-markers`).

The second full run, with 0005, 0006 and the snapshots in place: 21,414 tests run, 21,413 passed, 234 skipped. The one failure was that `host_roots` test (the markers appeared about 3 minutes into the run). It has been skipped since, and the launcher's own 67 passed.

---

## 8. User-facing environment aliases, home precedence and `DREAMFERENCE_` migration

**Tracker:** `#5081` (with `#5083` merged in; owner rulings of 2026-12-27).

One shared environment-resolution rule per language handles both parts of the 0.9.13 naming package:
- **Rust:** dependency-free leaf crate `ragon-rs/env`, copied into the Codex export by `CodexBrandedBuilder` and linked by `ragon-launcher`, `ragon-airgapped`, `ragon-node-locator` (and its byte-identical copy `ragon-web-rs/src/node_locator.rs`), `ragon-code-rs`, `ragon-docs-rs`, `ragon-web-rs`, `ragon-signal`, `ragon-chat`, `ragon-delegate` and the supervisor crates.
- **Python:** `dreamference/config/setting_env.py` (`SettingEnv` classmethod namespace).
- **TypeScript:** `desktop/electron/src/setting-env.ts` (and a matching copy in `ide/vscode/src/setting-env.ts`, which packages independently).
- **Installers:** small helpers in `install.sh` and `install.ps1` with the same precedence and notice lines.

### 8.1 User-facing `RAGON_` aliases and `RAGON_HOME` precedence

**What exists today:**
- **Home folder (`CODEX_HOME`):** Every program reads `CODEX_HOME` directly and defaults to `~/.ragon`, ignoring `RAGON_HOME`:
  - Launcher entry: `ragon-rs/src/home.rs:87-120` (`set_codex_home()`, run first in `main()` via patch `0014`) reads `std::env::var_os("CODEX_HOME")` (`:88`), returns at once on an explicit `CODEX_HOME`, creating and copying nothing (`resolve()`, `:176-182`), and otherwise creates `~/.ragon` (carrying over the `~/.codex` allow-list on first run) and sets `CODEX_HOME` (`:118`).
  - Standalone Rust crates keep separate `CODEX_HOME` readers: `ragon-rs/airgapped/src/lib.rs:549-554`, `ragon-rs/node-locator/src/lib.rs:529-534`, `ragon-web-rs/src/node_locator.rs:529-534`, `ragon-code-rs/src/paths.rs:752-758`, `ragon-docs-rs/src/config.rs:32-38`, `ragon-rs/signal/src/cli.rs:699` (83 product reader lines in total, plus 9 child pass/strip lists such as `ragon-rs/src/lib.rs:1537`, `ragon-rs/src/code_index.rs:56` and `ragon-rs/src/docs_index.rs:44`).
  - Python and Night Shift: `CodexInstaller.home_dir()` (`dreamference/runner/codex_installer.py:43-53`), `NightShiftQueue` (`dreamference/night_shift/night_shift_queue.py:44-46`), `NightShiftRunner` (`dreamference/night_shift/night_shift_runner.py:870`) and 20 other modules read `os.environ.get("CODEX_HOME")`.
  - Desktop and VS Code extension: `codexHome()` in `desktop/electron/src/bridge.ts:143,170-174` (plus `real-ragon.ts:184,199,214`, `night.ts:219`, `desk-undo.ts:89`, `ssh-project.ts:41`) and `defaultSocketPath()` in `ide/vscode/src/ipc.ts:203`.
  - `.env` loader: `codex-rs/arg0/src/lib.rs:302-327` (`load_dotenv()`) runs after `use_ragon_home()` and filters out only `ILLEGAL_ENV_VAR_PREFIX = "CODEX_"`, so an unguarded `RAGON_*` variable in `$CODEX_HOME/.env` would enter `std::env` after `use_ragon_home()` returns.
- **Other user-facing `CODEX_` settings:** Upstream Codex (and patches `0040`, `0045`, `0049`, `0074`) reads 11 ordinary user `CODEX_*` settings and 14 developer/debug overrides. Of their `RAGON_` forms, only `RAGON_API_KEY` exists today (`ragon-rs/src/lib.rs:1494`, `desktop/electron/src/cloud-tasks.ts:138`).

**What is built:**
1. **Added `RAGON_` aliases (not a removal; `CODEX_` compatibility stays).** Nine new names resolve by `non-empty RAGON_<X> → non-empty CODEX_<X> → default`. `RAGON_API_KEY` is not one of them (see below the table):

| `RAGON_` name | `CODEX_` compatibility name | Default when unset or empty | Scope |
| --- | --- | --- | --- |
| `RAGON_HOME` | `CODEX_HOME` | `~/.ragon` | Terminal agent and standalone CLI/daemon tools (see client rule below) |
| `RAGON_SQLITE_HOME` | `CODEX_SQLITE_HOME` | `sqlite_home` in `config.toml`, else resolved home folder | All programs |
| `RAGON_CA_CERTIFICATE` | `CODEX_CA_CERTIFICATE` | Unset (falls back to `SSL_CERT_FILE`) | All programs |
| `RAGON_EXEC_SERVER_URL` | `CODEX_EXEC_SERVER_URL` | Unset (local execution) | Launcher → Codex |
| `RAGON_OSS_BASE_URL` | `CODEX_OSS_BASE_URL` | `http://localhost:<port>/v1` | Launcher → Codex |
| `RAGON_OSS_PORT` | `CODEX_OSS_PORT` | Provider's default port | Launcher → Codex |
| `RAGON_TUI_ROUNDED` | `CODEX_TUI_ROUNDED` | Unset (`"1"` enables) | Launcher → Codex |
| `RAGON_TUI_DISABLE_KEYBOARD_ENHANCEMENT` | `CODEX_TUI_DISABLE_KEYBOARD_ENHANCEMENT` | Unset (auto) | Launcher → Codex |
| `RAGON_STARTING_DIFF` | `CODEX_STARTING_DIFF` | Unset | Launcher → Codex |

   - **No new name** is added for `CODEX_ACCESS_TOKEN` (upstream cloud token, unused by Ragon), the 14 developer and debug overrides (`CODEX_CLOUD_TASKS_BASE_URL`, `CODEX_APP_SERVER_LOGIN_ISSUER`, `CODEX_TUI_RECORD_SESSION`, …), variables that programs pass each other (`CODEX_SESSION_ID`, `CODEX_THREAD_ID`, …) or standard third-party names (`OPENAI_API_KEY`, `HF_TOKEN`, `HTTPS_PROXY`, …). The `RAGON_*` variables that exist today keep their names and meanings.
   - **`RAGON_API_KEY` keeps its present meaning and order on every path.** No resolver moves, removes or writes it, and `.env` handling leaves it alone. Its readers, which this package does not change:

| Reader | What it reads today |
| --- | --- |
| Launcher start (`ragon-rs/src/auth/mod.rs:255-258,1548-1556`) | `RAGON_API_KEY`, else `OPENAI_API_KEY`, handed to Codex as `CODEX_API_KEY`; with neither, an inherited `CODEX_API_KEY` stays |
| Codex, `exec_server.rs:127`, `auth/slash.rs:273,287` | `CODEX_API_KEY` |
| `auth/commands.rs:587`, `digest.rs:172` | `RAGON_API_KEY`, else `OPENAI_API_KEY` |
| Standalone and child tools (`auth/local.rs:38-61`), the app's cloud tasks (`cloud-tasks.ts:136-140`) | `RAGON_API_KEY`, else the active entry of `<home>/auth.json`; never `CODEX_API_KEY` |
| `claude.rs:171` | `RAGON_API_KEY`, else the node's stored key, else its own saved file |
| `auth/commands.rs:1494`, `ragon-rs/chat/src/bindings.rs:446-515`, `night_shift_chooser.py:285` | `RAGON_API_KEY`, else (bridges and chooser) the node's service key |

   The launcher's pin still replaces whatever `CODEX_CA_CERTIFICATE` holds, so `RAGON_CA_CERTIFICATE` never stands in for a primary's pinned authority.
2. **Entry-point normalization (no new Codex patch, safe child setters, `.env` filter).**
   - At each standalone program's single-threaded entry (`use_ragon_home()` in `ragon`, plus `ragon-admin`, `ragon-code`, `ragon-docs`, `ragon-search`, `ragon-fetch`, `ragon-delegate`, `ragon-signal`, `ragon chat`, Night Shift runner/timers, `install.sh`, `install.ps1`), the shared resolver runs **once**:
     1. For each pair of the table: writes the winning value into `CODEX_<X>` (`CODEX_HOME` is always set) and **removes `RAGON_<X>`**. Codex reads `CODEX_<X>` unchanged (no new patch), and code that sets `CODEX_HOME=<folder>` for a child is never overridden by an inherited `RAGON_HOME`.
     2. Capture the effective values and absences for both tables before Codex's `load_dotenv()` reads `<home>/.env` (`codex-rs/arg0/src/lib.rs:302-327`).
   - **One rule for every reader and child:** pass the captured values and absences explicitly to launcher and in-process Codex readers. For each child, including commands run by tools, set or remove those names in the child's environment at spawn. Use the same values when `prepare_args` runs after arg0 starts its thread and runtime. All process-environment writes for this normalization happen at the single-threaded entry. A protected name found in `.env` gets one stderr warning and has no effect on a reader or child. Other `.env` keys follow the existing loader rules.
3. **`RAGON_HOME`, the single-primary rule (`#5076`), and client boundaries.**
   - Each home folder holds **one** sign-in (`auth.json`) and **one** remembered node (`node.json`) for **one** primary, obeying every single-primary rule ([AUTH](./DREAMFERENCE_AUTH.md)). From 0.9.13, setting `RAGON_HOME` is the documented way to keep a second, separate Ragon setup with the **terminal agent** (`ragon` and standalone CLI commands).
   - First-run migration from `~/.codex` (`ragon-rs/src/home.rs:98-113`) runs **only** when creating the default `~/.ragon` folder (neither `RAGON_HOME` nor `CODEX_HOME` was set); a `RAGON_HOME` folder that does not exist is created (mode `0700` on Unix) and nothing is copied into it. An explicit `CODEX_HOME` behaves as today. The Windows old-home hint in `ragon-rs/src/home.rs:146` names `RAGON_HOME`. `ragon-docs` (`ragon-docs-rs/src/config.rs:68`) continues to treat any non-default home folder as an explicit/scratch home and does not auto-index personal collections into it.
   - Per the owner's ruling, the **desktop app** and the **editor extensions** stay on the default folder. They do not read `RAGON_HOME`, and they remove it from the environment of every `ragon` they start: `desktop/electron`, `childEnvironment()` of VS Code (`ide/vscode/src/node.ts:138`) and of JetBrains (`ide/jetbrains/core/.../ChildProcess.kt:34`). JetBrains reads no home folder of its own. The app applies the shared rule to the other settings it reads.
4. **Air gap (`ragon-rs/airgapped`): the resolver stays as it is.** Its order is session file, then the environment, then the configuration files with the strictest winning, and a seal holds `on` (`ragon-rs/airgapped/src/lib.rs:427-488,1058-1079`, [RAGON_AIRGAPPED §6.1](./DREAMFERENCE_RAGON_AIRGAPPED.md)). This package changes two things only: the home of the session file is the resolved one, and the environment tier also has the name `RAGON_AIRGAPPED` (§8.2). The level a user chose in `~/.config/dreamference/config.toml` or `./dreamference.toml` does not depend on the home folder, so a second `RAGON_HOME` is no way round it. No configuration file in the home folder is added.

**What a user sees:**
- When both `RAGON_<X>` and `CODEX_<X>` are set to **different** non-empty values, the program prints one line once at start on `stderr` (and via `notice::say` in interactive `ragon`, never on `stdout` where `--json`, MCP stdio or `app-server` JSON-RPC runs):
  `ragon: using RAGON_<X>, ignoring CODEX_<X>`
  Because entry normalization unsets `RAGON_<X>`, child processes spawned during that run do not repeat the line. When both variables have the **same** value, nothing is printed.
- One new reference page, `docs/reference/environment.md` (linked in `mkdocs.yml`), lists every user-facing setting (`RAGON_API_KEY` in a table of its own) with its `RAGON_` name, accepted `CODEX_` compatibility name, deprecated `DREAMFERENCE_` name (0.9.13 only, §8.2), config-file key and default. All other user-facing docs show `RAGON_` names only.

**Defaults, limits and failure behaviour:**
- **Defaults:** listed in the table above (`~/.ragon` for home). Empty strings (`RAGON_HOME=""`) count as unset.
- **Failure modes:**
  - *`RAGON_HOME` points to an existing regular file or an unwritable parent directory:* the program exits non-zero at startup naming `RAGON_HOME` and the path, never falling back silently to `~/.ragon` or `~/.codex` (which would mix sessions or credentials across setups).
  - *An unreadable air-gap configuration or session file:* `on`, as today.
  - *Deep `RAGON_HOME` path exceeding Unix `sun_path` socket byte limits (104/108 bytes):* existing canonicalized fallback to `$TMPDIR/codex-ipc/ipc-<uid>.sock` applies unchanged.

**Owner question (written with the default):**
- **Q-E1.** `#5081` says both that the desktop app applies the shared rule and that the app and the extension stay on the default folder; today both honour `CODEX_HOME` (`desktop/electron/src/bridge.ts:170-174`, `ide/vscode/src/ipc.ts:203`, used by the test harnesses). *Default:* they ignore and strip `RAGON_HOME` and keep honouring `CODEX_HOME` as today. It is meant for harnesses, and nothing enforces that.

**Tests to write first (`#5081`):**
1. **ENV-1 (`ragon-rs/env`, `tests/test_setting_env.py`, desktop vitest, one vector file):** for each of the nine pairs: only `RAGON_X`; only `CODEX_X`; neither; `RAGON_X=""` with `CODEX_X` set; both equal (no notice); both different (`RAGON_X` wins, the exact notice once on stderr, nothing on stdout).
2. **ENV-2 (child setters):** a process started with `RAGON_HOME=/tmp/a` has `CODEX_HOME=/tmp/a` and no `RAGON_HOME`; its child started with `CODEX_HOME=/tmp/b` uses `/tmp/b` and prints no notice.
3. **ENV-3 (`.env`):** `<home>/.env` sets `RAGON_HOME`, `RAGON_CA_CERTIFICATE`, `RAGON_AIRGAPPED=off`, `DREAMFERENCE_RAGON_AIRGAPPED=off` and `RAGON_API_KEY`, with `ragon_airgapped = "on"` in the user's file. A real `ragon` against a stub server reports `on`. A command run by its shell tool sees none of the first four names supplied by `.env`; repeat with caller settings and assert that the child receives the normalized caller values. The stub receives the `.env` key, as today, and stderr has one warning per ignored name. For the launcher's pin, give a real launch `RAGON_CA_CERTIFICATE` pointing to an unrelated CA. A stub primary signed by the saved pin works with that alias set. Restart the same endpoint with a certificate signed only by the alias CA and assert that the launch fails before sending authorization.
4. **ENV-4 (standalone programs):** each runs with `RAGON_HOME=A` and `CODEX_HOME=B`, the two holding different content. Passes when A's content is used and B is neither read nor changed. The byte comparison of the two locators in `tests/test_node.py:1301-1308` still holds.

| Program and invocation | Observed |
| --- | --- |
| `ragon exec` against a stub server | the session file appears under `A/sessions` |
| `ragon night add "x"`, then `ragon-admin night run` with a stub worker | the task is queued in and taken from `A/night` |
| `ragon-code index` in a repository with a submodule | A's `ragon-code.toml` choice applies |
| `ragon-docs index` | the folder counts as not default: personal collections are not added |
| `ragon-search x`, `ragon-fetch URL` with `CODEX_SESSION_ID=s`; `A/airgapped/s` holds `on`, B's `off` | both refuse with the air-gap answer |
| `ragon delegate task --json <file>` with a minimal allowed task in a clean fixture worktree and a stub model endpoint | its working copy is under `A/claude-plugin/work/` |
| `ragon web devices` on a standalone fixture with distinct paired-device records in `A/web/devices.json` and `B/web/devices.json` | only A's record is listed (`ragon-rs/web/src/cli.rs` dispatches `devices`) |
| A real child `ragon --remote` against a pinned stub primary that records authorization on the placement request | with distinct keys in the environment and A's active `auth.json`, the child sends `RAGON_API_KEY` first and the active entry when that variable is unset. With only `CODEX_API_KEY` in the environment and no active entry, it sends no bearer. |

5. **ENV-5 (two setups):** with filled `~/.codex` and `~/.ragon`, sign in under `RAGON_HOME=A` (missing before) and under `B` against two stub primaries, then use both again: each request carries its own folder's key and node; using B leaves A's `auth.json` and `node.json` byte-identical; `~/.ragon` and `~/.codex` are untouched; A is mode `0700`. A missing `CODEX_HOME` gets no copy; `RAGON_HOME` naming a regular file exits non-zero and writes nothing elsewhere.
6. **ENV-6 (clients):** with `RAGON_HOME` set, `codexHome()` and `defaultSocketPath()` give `~/.ragon` (and with `CODEX_HOME` set, that folder); the desktop's, VS Code's and JetBrains' child environments have no `RAGON_HOME`; `RAGON_CA_CERTIFICATE` reaches the child as `CODEX_CA_CERTIFICATE`.
7. **ENV-7 (air gap at the session):** with `RAGON_HOME` naming an empty folder, `ragon airgapped --json` and the Python and desktop readers report `on` for `ragon_airgapped = "on"` in the user's file against `"off"` in `./dreamference.toml`, and for the reverse. A thread fixture: `A/airgapped/<thread>` holding `on` gives `on` for that thread and leaves another thread at the configured level. `RAGON_AIRGAPPED` and `DREAMFERENCE_RAGON_AIRGAPPED`, one `on` and one `off`, give `on` both ways round.
8. **ENV-8 (source guard):** fails when one of the 18 names of the table is **read** (`os.environ`, `os.getenv`, `env::var*`, `process.env`, `System.getenv`, `$NAME`, `$env:NAME`) outside the resolver files, in `dreamference/`, the `ragon-*` crates, `desktop/`, `ide/`, `install.sh` and `install.ps1`. Not flagged: writing a `CODEX_` name for a child, the pass and strip lists, developer settings that are not in the table, tests.
9. **ENV-9 (docs):** `docs/reference/environment.md` lists the nine pairs, `RAGON_API_KEY` in its own table, the existing `RAGON_*` settings, the `DREAMFERENCE_*` table and the out-of-scope items; no other user page under `docs/` (outside `docs/dev/` and `docs/releases/`) tells the user to set a `CODEX_*` or `DREAMFERENCE_*` name.

### 8.2 `DREAMFERENCE_` environment migration

**What exists today:**
- Product code reads **88** runtime `DREAMFERENCE_*` environment variables directly across Python, Rust, TypeScript, shell and PowerShell. The list is the Step 0 inventory of `#5083` (read at `b8865bda79`), checked again by name at `512121fc4c`, the base of this section: all 88 are still there and no environment variable was added.
- `ragon-engine` at the pinned `56c8d07c` has four files (the same four, at the same lines, as at the earlier pin `242c6dde`): `scripts/advisor_pair_launch.py:86` (its one product reader, `DREAMFERENCE_CONFIG_PATH`), and `bench/fork/client.sh:16`, `tests/server/tiny_app_server.py:74`, `tests/tools/test_advisor_pair_launch.py:153`, which set names.
- The 88 by family:
  - **50 `DREAMFERENCE_RAGON_<X>` variables**, such as `DREAMFERENCE_RAGON_AIRGAPPED` (`ragon-rs/airgapped/src/lib.rs:34`, `dreamference/config/dreamference_config.py:394`), `DREAMFERENCE_RAGON_READ_ONLY_NETWORK` (`ragon-rs/airgapped/src/lib.rs:51,1645`), `DREAMFERENCE_RAGON_PROMPT` (`dreamference/config/dreamference_config.py:422`, `ragon-rs/src/prompt.rs:357`), `DREAMFERENCE_RAGON_DOCS*` (`ragon-docs-rs/src/config.rs:77,318-413`), `DREAMFERENCE_RAGON_EXEC_TOOL` (`ragon-rs/src/exec_tool.rs:40`), `DREAMFERENCE_RAGON_APPLY_PATCH` (`ragon-rs/src/lib.rs:355`), `DREAMFERENCE_RAGON_TURN_END_COMPACTION` (`ragon-rs/src/compaction.rs:218`), `DREAMFERENCE_RAGON_DROP_OLD_OUTPUTS` (`ragon-rs/src/compaction.rs:270`), `DREAMFERENCE_RAGON_PAGING` and `DREAMFERENCE_RAGON_FAIR_PAIRING` (`dreamference/vllm_server/ragon_serve_launch_builder.py:49-50`).
  - **38 `DREAMFERENCE_<X>` variables**, such as `DREAMFERENCE_VLLM_HOST` (`dreamference/config/dreamference_config.py:71,188`, `ragon-rs/src/node.rs:1138`, plus primary job environments in `specs/DREAMFERENCE_RAGON_SERVICE.md` §6.2), `DREAMFERENCE_CONFIG_PATH` (`dreamference/config/config_path_resolver.py:39,100`, `ragon-rs/airgapped/src/lib.rs:592`, `desktop/electron/src/main.ts:899`), `DREAMFERENCE_MODEL` (`:209`), `DREAMFERENCE_AGENT` / `DREAMFERENCE_RUNNER` (`:264-265`, `dreamference/config/removed_runners.py:28`, `ragon-rs/src/removed_runners.rs:13`), `DREAMFERENCE_SERVER_ENGINE` (`:354`), `DREAMFERENCE_SEARXNG_URL` (`ragon-web-rs/src/search.rs:268`), `DREAMFERENCE_ACCOUNTS_ENABLED` (`dreamference/node/node_settings.py:561`), `DREAMFERENCE_FORGE` (`dreamference/forge/forge_settings.py:201`) and `DREAMFERENCE_SCCACHE` (`dreamference/runner/codex_branded_builder.py:1321`).
  - **8 orphaned `(a-)` names** set or scrubbed in scripts/tests with no product reader (`DREAMFERENCE_AIRGAPPED`, `DREAMFERENCE_BROWSER_APPROVAL`, `DREAMFERENCE_BROWSER_MODE`, `DREAMFERENCE_GB10_OVERRIDE`, `DREAMFERENCE_RAGON_CAVE_MODE`, `DREAMFERENCE_RAGON_CODE_INDEX`, `DREAMFERENCE_RAGON_JOB`, `DREAMFERENCE_RAGON_NODE`), and **145 non-variable `(b)` identifiers** (`specs/DREAMFERENCE_*.md` filenames, Python constants, test names) that share the prefix in source text.
  - **Active name collision:** the supervisor hands its parts `RAGON_AIRGAPPED=1|0` (`ragon-rs/supervisor/src/sidecar_run.rs:124`; read in `chat/src/sidecar.rs:169,218`, `remote-node/src/tunnel.rs:53` and `tunnel_run.rs`, `src/remote_primary.rs:458`, `search-service/src/core/context.rs:121`, set in `src/supervisor_windows.rs:332`), whereas `DREAMFERENCE_RAGON_AIRGAPPED` (`ragon-rs/airgapped/src/lib.rs:34`) takes `off|on`.

**What is built:**
1. **Uniform rename rule across all 88 runtime variables (read through §8.1's shared resolver):**
   - `DREAMFERENCE_RAGON_<REST>` → **`RAGON_<REST>`** (never `RAGON_RAGON_<REST>`): e.g., `DREAMFERENCE_RAGON_AIRGAPPED` → `RAGON_AIRGAPPED`, `DREAMFERENCE_RAGON_PROMPT` → `RAGON_PROMPT`, `DREAMFERENCE_RAGON_DOCS` → `RAGON_DOCS`, `DREAMFERENCE_RAGON_DROP_OLD_OUTPUTS` → `RAGON_DROP_OLD_OUTPUTS`.
   - `DREAMFERENCE_<REST>` (without `RAGON_`) → **`RAGON_<REST>`**: e.g., `DREAMFERENCE_VLLM_HOST` → `RAGON_VLLM_HOST`, `DREAMFERENCE_CONFIG_PATH` → `RAGON_CONFIG_PATH`, `DREAMFERENCE_MODEL` → `RAGON_MODEL`, `DREAMFERENCE_AGENT` → `RAGON_AGENT`, `DREAMFERENCE_RUNNER` → `RAGON_RUNNER`, `DREAMFERENCE_SEARXNG_URL` → `RAGON_SEARXNG_URL`, `DREAMFERENCE_HF_TOKEN` → `RAGON_HF_TOKEN`.
   - Non-variable `(b)` identifiers (`specs/DREAMFERENCE_*.md`, Python module constants such as `LOCAL_DREAMFERENCE_CONFIG_PATH`, test names) are untouched; migration goes reader-by-reader and setter-by-setter, never by blind global search-and-replace.
2. **Collision resolutions (settled before moving readers):**

| Collision | Resolution |
| --- | --- |
| `DREAMFERENCE_RAGON_AIRGAPPED` (`off\|on`) vs the supervisor's `RAGON_AIRGAPPED` (`1\|0`) | **First** rename the internal flag, every producer and reader named above and `remote-node/API.md`, to `RAGON_SUPERVISOR_AIRGAPPED`, each keeping its present treatment of an unset value. Supervisor and parts ship in one kit and restart together. Then `RAGON_AIRGAPPED` means `off\|on` only. |
| `DREAMFERENCE_SEARXNG_URL` vs image search's `RAGON_SEARXNG_URL` | Same meaning, one name. The image container and the Mac sidecar keep being given their own URL explicitly, so the host's value never enters them. |
| `DREAMFERENCE_RAGON_NODE` / `DREAMFERENCE_RAGON_JOB` vs existing `RAGON_NODE` / `RAGON_JOB` | Existing `RAGON_NODE` and `RAGON_JOB` win; drop the unread `DREAMFERENCE_RAGON_*` duplicates from scrub/eval lists. |
| `DREAMFERENCE_RAGON_FAIR_PAIRING` vs `ragon-engine`'s `RAGON_FAIR_PAIRING` (`0\|1`) | One name, one meaning. The launch builder takes it over the recipe and passes `--fair-pairing`; it does not put the variable into the container. An engine started directly reads its own variable, which overrides its flag, as today. |
| Orphaned `(a-)` names (`DREAMFERENCE_AIRGAPPED`, `DREAMFERENCE_GB10_OVERRIDE`, `DREAMFERENCE_RAGON_CODE_INDEX`) | Dropped (`DREAMFERENCE_RAGON_CAVE_MODE` remains only in the negative test proving the removed cave-mode variable is ignored). |

3. **Precedence and one-release window (`0.9.13` → `0.9.14`):**
   - **Config values:** `constructor argument or CLI flag → RAGON_<X> (then DREAMFERENCE_<OLD>, 0.9.13 only) → dreamference.toml (local, then the user's file, NETWORK_KEYS user only) → DEFAULT_*`. **Which file is read** is a separate order: a path given to the program, `RAGON_CONFIG_PATH` (then its old name), `./dreamference.toml`, `./dreamference.json`, the user's file (`dreamference/config/config_path_resolver.py:34-53`).
   - **In 0.9.13** a reader takes `RAGON_<X>`, else `DREAMFERENCE_<OLD>`; empty counts as unset. Entry normalization writes the winner into `RAGON_<X>` and removes the old name, so children say nothing again. One exception to "new wins": when both air-gap names are set, the stricter value is taken.
   - **Every producer and setter of ours changes to the new name in the same change, with no exception:** units and timers, `install.sh`, `install.ps1`, `desktop/electron`, `claude-plugin/.mcp.json`, Night Shift, the egress audit, the SWE-bench harness and `scripts/swe_bench_ab.sh`, `CodexTestRunner`, node jobs, container launch builders, pass and scrub lists (`apps.rs`, `code_index.rs`, `docs_index.rs`, `images.rs`, `lib.rs`, telemetry export), CI workflows, `removed_runners.py` / `.rs` (`SAVED_MESSAGE`), `AGENTS.md`, specs and user docs. The service specification's job environment names `RAGON_VLLM_HOST` when it lands. So an A/B arm on a `ragon` older than 0.9.13 is run with that release's harness; the 0.9.13 harness refuses it.
   - **`ragon-engine` has its own publish sequence.** Publish the engine reader for `RAGON_CONFIG_PATH` with the old name as fallback before Ragon moves its producers and engine pin. The engine's own Ragon-launching setters, including `bench/fork/client.sh` and `tests/server/tiny_app_server.py`, keep `DREAMFERENCE_VLLM_HOST` while their pinned Ragon kit needs it. Pin a kit that reads `RAGON_VLLM_HOST` before changing those setters to the new name. ENV-18 checks the pairing against the pin.
   - **In 0.9.14** the old names leave the resolvers and their tables. A reader given only an old name behaves as if that variable were unset.
4. **Explicitly out of scope (unchanged, stated on `docs/reference/environment.md`):**
   - The Python package name `dreamference`;
   - Configuration, state and cache directories (`~/.config/dreamference`, `~/.local/state/dreamference`, `~/.cache/dreamference`, `dreamference.toml`, `.dreamference/`);
   - Container and image names;
   - The company name (`Dreamference`) and spec filenames (`specs/DREAMFERENCE_*.md`).

**What a user sees:**
- Setting `RAGON_<X>` works quietly everywhere.
- Setting an old `DREAMFERENCE_<OLD>` variable in 0.9.13 (when `RAGON_<X>` is unset) still works and prints once per variable on `stderr`:
  `ragon: DREAMFERENCE_<OLD> is deprecated and will be removed in 0.9.14; use RAGON_<X> instead.`
- Setting **both** to the same value prints the deprecation line above. To different values: `RAGON_<X>` is used and stderr says once
  `ragon: using RAGON_<X>, ignoring deprecated DREAMFERENCE_<OLD> (removed in 0.9.14).`
  For the two air-gap names it says `ragon: RAGON_AIRGAPPED and DREAMFERENCE_RAGON_AIRGAPPED differ; using on.`

**Defaults, limits and failure behaviour:**
- Every variable keeps its existing default and value parser (`off|on`, `0|1`, URL, integer, path).
- **Failure modes:**
  - *An invalid air-gap value under either name (for example `1` from a part not yet moved):* `on`, as today (`ragon-rs/airgapped/src/lib.rs:432-443`); hence the flag is renamed first.
  - *A user's own unit or shell profile still sets `DREAMFERENCE_VLLM_HOST`:* it works through 0.9.13 with the notice. Ragon's own units are rewritten by the update.
  - *A rollback to an older release:* the update keeps the units it replaces and the rollback puts them back. Ragon never writes both names.

**Owner questions (written with their defaults):**
- **Q-E2.** Both air-gap names set and different? *Default:* the stricter value.
- **Q-E3.** An A/B run against a binary older than 0.9.13? *Default:* the 0.9.13 harness refuses it. Engine fixtures follow the separate kit-pin sequence above.

**Tests to write first (`#5083`):**
During 0.9.13, the renamed names are one table (old, new) in each resolver, held equal by the shared vector file. The source guards read that table. The old-only behavior fixtures outlive the compatibility table.
1. **ENV-10 (supervisor flag):** every producer named above sets `RAGON_SUPERVISOR_AIRGAPPED` and no `RAGON_AIRGAPPED=1|0`; each reader behaves for `1`, `0` and unset as it did before the rename. Separately, `RAGON_AIRGAPPED=on` gives the enforced level `on` in `ragon airgapped --json` (the pause flag alone is no proof of it).
2. **ENV-11 (window and notices; Rust, Python, TypeScript):** new alone (quiet); old alone; both equal; both different; empty new with old set; no `RAGON_RAGON_`. A child of a process that printed a notice prints none. For 0.9.14 and later, assert that the compatibility table is empty and run the real readers with old-only fixtures kept outside that table. Compare their effective settings and stderr with the same runs with the old variables unset. Choose fixture values distinct from the file or default values so a stale reader changes the result.
3. **ENV-12 (two orders, `tests/test_dreamference_config.py`):** for one value, argument over new name over old name over file over default; for the file, each step of the file order above, with `RAGON_CONFIG_PATH` and its old name.
4. **ENV-13 (reads):** no file outside the resolvers reads a name of the table's old column.
5. **ENV-14 (mentions):** scan of `git ls-files` without `codex/`, `ragon-engine/` (which has its own test), `specs/`, `docs/releases/` and `CHANGELOG.md`: an old name of the table, as a whole word not followed by `.md`, appears only in the resolvers' tables, the vector file, the fallback's own tests (listed in the guard) and `docs/reference/environment.md`. No script is excepted.
6. **ENV-15 (callers, one case each):** the environment built by the Night Shift runner, `CodexTestRunner`, the SWE-bench instance run and `audit egress` holds `RAGON_VLLM_HOST` with the given server and no old name; the audit then shows no multicast DNS query.
7. **ENV-16 (not renamed):** the config, state and cache folders, `dreamference.toml`, container and image names, `specs/DREAMFERENCE_*.md` names and `import dreamference` are as before.
8. **ENV-17 (collisions):** `RAGON_FAIR_PAIRING` over a recipe gives that `--fair-pairing` value and no `-e`. Start the engine directly with a flag and a conflicting `RAGON_FAIR_PAIRING` value in both directions and assert that the engine uses the environment value. A host `RAGON_SEARXNG_URL` changes neither the image container's nor the Mac sidecar's URL.
9. **ENV-18 (engine order, in `ragon-engine`):** `advisor_pair_launch.py` takes the new name, then the old. Run the bench and tiny-app fixture launch paths against the kit named by their pin with discovery unavailable and a stub model endpoint set by the script. Assert that the child reaches that endpoint. A test on the pin refuses `RAGON_VLLM_HOST` from either setter while the pinned kit still only reads `DREAMFERENCE_VLLM_HOST`.

---

## 9. Supported client boundaries after bundled runner removal

**Tracker:** `#5069` (owner ruling of 2026-12-27; CLI removal mechanics in [AGENTS §3](./DREAMFERENCE_AGENTS.md#3-removed-runners); search-intent pages with `#4997`).

**What exists today:**
- **Code and CLI docs (landed on 0.9.13):** The bundled Cline, Continue and OpenHands runner and installer modules under `dreamference/runner/` are deleted. `RemovedRunners` (`dreamference/config/removed_runners.py:15-109`) and its native counterpart (`ragon-rs/src/removed_runners.rs:6-38`, called at `ragon-rs/src/lib.rs:1160` and `dreamference/cli/dreamference_cli_controller.py:2326,2346,4033,6173`) refuse `--agent cline|continue|openhands` with exit code `2`, emit a single notice on `stderr` (or in `admin-exec`'s JSON `summary`) when a saved `agent_runner` or `DREAMFERENCE_AGENT` / `DREAMFERENCE_RUNNER` (renamed by §8.2) still names one, run `ragon` instead, and leave `~/.continue`, `~/.openhands`, `.clinerules` and third-party containers/extensions untouched (`tests/test_removed_runners.py:1-333`, `runs/5069.sh`, [AGENTS §3](./DREAMFERENCE_AGENTS.md#3-removed-runners)).
- **Website, compatibility pages and release notes (remaining `#5069` scope):**
  - No page under `docs/`, in `README.md` or under `website/` (all locales) names Cline, the Continue tool or OpenHands at `512121fc4c`. The newest ruling on `#4997`: compatibility pages name **Claude Code and Codex only**, and no new page names the three removed programs.
  - `specs/DREAMFERENCE_RAGON_CLAUDE_API.md` §10.5/§11 is corrected with this section; `tests/test_gate_client_smokes.py:104` and `tests/client_smokes/install.sh:19` still drive all four programs.
  - No release note for `0.9.13` is staged.

**What is built:**
1. **Product client boundary.** Code and specifications distinguish three tiers (the pages users read name only the clients the wording rule allows):

| Tier | Clients | Shipped, launched or configured by Ragon? | How it connects | Support and release-gate rule |
| --- | --- | --- | --- | --- |
| **First-party Ragon clients** | `ragon` (TUI/`exec`), `ragon web`, `ragon-app` (Electron), Ragon VS Code and JetBrains extensions, messenger bridges | **Yes** — built, signed, updated, sandboxed and egress-audited by Ragon | Primary door / local node (`app-server` and `/v1`) | Full product support; holds release gates |
| **First-party compatibility wrapper** | Claude Code via `ragon claude` / `ragon compat` ([RAGON_CLAUDE](./DREAMFERENCE_RAGON_CLAUDE.md), [RAGON_CLAUDE_API](./DREAMFERENCE_RAGON_CLAUDE_API.md)) | **Adapter only** — user installs Claude Code; Ragon points it at the primary's Anthropic-compatible `/v1/messages` | Primary door (`/v1/messages`) | Conformance-tested per [RAGON_CLAUDE_API](./DREAMFERENCE_RAGON_CLAUDE_API.md) |
| **External tools (by hand)** | Upstream Codex CLI, OpenAI and Anthropic SDK scripts, any other third-party program | **No** — no `ragon-admin` runner, no `--agent` flag, no installer, no config edits, no Ragon sandbox around the tool | The user sets the tool's base URL and an `sk-ragon-…` key: OpenAI routes (`/v1/models`, `/v1/chat/completions`, `/v1/responses`); the Anthropic SDK uses `/v1/messages` | The endpoint contract ([RAGON_CLAUDE_API §10](./DREAMFERENCE_RAGON_CLAUDE_API.md)); Ragon does not fix faults inside the other program |

2. **Wording rule (with `#4997`).** Under `docs/` (outside `docs/releases/` and `docs/dev/`), in `README.md` and under `website/`, in every language, no page names Cline, OpenHands or the Continue tool (`Continue.dev`, `--agent continue`, `agent_runner = "continue"`, `~/.continue`). The verb "continue" is not the tool. The manual recipe for another tool stays nameless: [Accounts, API keys](../docs/nodes/accounts.md#api-keys) must say that the server is an ordinary OpenAI-compatible endpoint that another tool can be pointed at by hand, with its base URL, an `sk-ragon-…` key and the model id of `/v1/models`, and that the other program's network use is not under Ragon's sandbox or `/airgapped`.
3. **0.9.13 release note and publication hold.**
   - Prepare one plain sentence in the 0.9.13 release-note source (`specs/DREAMFERENCE_RELEASE_0.9.13.md`, rendered into `docs/releases/0.9.13/` only when 0.9.13 is cut):
     `Removed the bundled Cline, Continue and OpenHands runners; Ragon runs its own agent, and external tools can still be pointed at the OpenAI-compatible model server endpoint by hand.`
   - **Publication hold:** the note reaches `docs/releases/0.9.13/` only through the release step, and no other page announces the removal. The release word holds it; no version check is taken as that word.
   - **`0.9.12`:** `#4824`, `#4825` and `#4831` are not fixed there and close with the removal; the runner changes of `#4821`/`#4822` that had already landed stay (owner 2026-12-28).
   - **Record on `#5069` when closing:** the scan's result (pages read, none naming the three) and the note's path.
4. **Release-gate smokes.** `CL-59` stays release-blocking for the clients Ragon supports: Claude Code (RAGON_CLAUDE_API §11 item 2) and the upstream Codex CLI (`CL-58`). The three removed programs leave the gate from 0.9.13: the specification says so now; with the code, `test_gate_client_smokes.py` keeps `codex` only and `install.sh` of the smokes installs only it.
5. **Messages.**
   - When §8.2 lands, `SAVED_MESSAGE` in `dreamference/config/removed_runners.py:23-29` and `ragon-rs/src/removed_runners.rs:9` updates its remediation hint from `DREAMFERENCE_AGENT and DREAMFERENCE_RUNNER` to `RAGON_AGENT and RAGON_RUNNER` (while still detecting the legacy names during 0.9.13).

**What a user sees:**
- Compatibility pages name Claude Code and Codex; the accounts page gives the nameless manual recipe.
- Users upgrading to 0.9.13 see the one-line release note and, if an old config still sets `agent_runner = "cline"|"continue"|"openhands"`, the existing one-line `RemovedRunners` notice ([AGENTS §3](./DREAMFERENCE_AGENTS.md#3-removed-runners)).

**Defaults, limits and failure behaviour:**
- **Default agent:** `codex` (`ragon`), unconditionally.
- **Failure modes:**
  - *A page in any language names one of the three:* RUN-1 fails before the deploy.
  - *An external tool sends unsupported OpenAI request fields:* the gate's parameter stripping handles it ([AUTH §5.9](./DREAMFERENCE_AUTH.md), `DROPPED_PARAMS` in `model_gate_compat.py`).

**Owner question (written with the default):**
- **Q-R1.** Do Cline, Continue and OpenHands stay in the release gate once their runners are gone? *Default:* no; `CL-59` holds the release for the supported clients only (item 4, [RAGON_CLAUDE_API](./DREAMFERENCE_RAGON_CLAUDE_API.md) §10.5, changed with this section).

**Tests to write first (`#5069` remaining scope):**
1. **RUN-1 (`tests/test_docs_removed_runners.py`):** scan the scope in item 2 (`docs/**/*.md` without `releases/` and `dev/`, `README.md`, and page copy under `website/` in HTML, JSON, text, XML and JavaScript that renders or supplies page text, including `website/next/next.js`). Apply the wording rule to every language, ignoring case for `cline` and `openhands`.
2. **RUN-2 (same file, the check itself):** fixtures that must fail: an English compatibility page naming Cline, a German sentence naming OpenHands, `--agent continue`, and a website JavaScript fixture that renders forbidden copy. Fixtures that must pass: "Continue with the next step", and a page naming Claude Code and Codex.
3. **RUN-3 (same file):** keep the removal sentence in `specs/DREAMFERENCE_RELEASE_0.9.13.md`. Build the public output with that source staged before running the publication step in item 3 and assert that no generated public page, including translated pages and JavaScript-rendered copy, announces the removal. In an isolated fixture, run the actual release publication step, then build again and assert that the announcement appears only on the generated 0.9.13 release-note pages. The test uses the release step's output rather than the package version as evidence of publication.
4. **RUN-4 (`tests/test_removed_runners.py`):** Python and Rust keep identical `REMOVED_RUNNERS` and `SAVED_MESSAGE` with the new hint. With `DREAMFERENCE_AGENT=cline` in 0.9.13, stderr holds two different lines, the deprecation notice (§8.2) and the removal notice, each once; with `RAGON_AGENT=cline`, the removal notice alone. `~/.continue`, `~/.openhands` and `.clinerules` are unchanged.
5. **RUN-5 (`tests/test_docs_removed_runners.py`):** the "API keys" section of `docs/nodes/accounts.md` holds "OpenAI-compatible", "by hand", `OPENAI_BASE_URL`, `sk-ragon-`, `/v1/models` and `/airgapped`.
6. **RUN-6 (`runs/5069.sh`):** keeps its cases (each `--agent` name refused with exit 2, saved config and environment noticed once, the Admin answer and its save, other programs' settings untouched, the launcher's `server` command), adds a `~/.openhands` fixture and runs RUN-1.
7. **RUN-7 (`tests/test_docs_removed_runners.py`):** the client list of `test_gate_client_smokes.py` is `codex` alone, and RAGON_CLAUDE_API §10.5 and §11 name no removed program as gating.
