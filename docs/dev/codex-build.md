# Building `ragon` from Codex

Developer notes behind the "`ragon` is Codex, built here" summary in `AGENTS.md`. Specs: `specs/DREAMFERENCE_RAGON_CODEX.md`, `specs/DREAMFERENCE_CODEX.md`. The launcher compiled into it is described in [launcher.md](launcher.md).

## `ragon` is Codex with Ragon's branding and launcher compiled in, never upstream `codex`

`codex/` is a submodule of the `dreamference/codex` fork of upstream Codex (`openai/codex`), pinned to a stable tag (`CODEX_RELEASE_TAG`, currently `rust-v0.158.0`) and **never modified**.

`CodexBrandedBuilder` (`runner/codex_branded_builder.py`):

1. exports the pinned commit's `codex-rs/` with `git archive` into `~/.cache/dreamference/ragon-codex/src`;
2. copies the launcher crate `ragon-rs/` in as `codex-rs/ragon`;
3. applies the numbered diffs in `codex-patches/` there with `git apply --check` then `git apply`;
4. builds Cargo's `codex` binary (installed as `ragon`) plus `codex-code-mode-host` (Code Mode's V8 host, which Codex looks for next to its own executable, resolving symlinks).

The result goes to `~/.local/share/dreamference/ragon/bin/`, with `~/.local/bin/ragon` symlinked to it, `~/.local/bin/ragon-search` and `ragon-fetch` symlinked to the installed web binaries, and `~/.local/bin/ragon-admin` to the building environment's console script, because the prompt tells the model to run `ragon-search`, `ragon-fetch` and `ragon-admin gmail` and the shell `ragon` gives it has no virtualenv on PATH (every such call used to end in exit 127; `codex build` refreshes the links even when the binary is current). Those commands reach the network in every sandbox below `/airgapped on`: the launcher sets `network_access = true` for workspace-write, and patch `0031` widens the read-only sandbox ([airgapped.md](airgapped.md)).

A stamp keyed on the commit, the patch bytes, the launcher source and the profile overrides means an unchanged tree is not rebuilt. `CodexInstaller` resolves that path **only**: a fallback to a `codex` on PATH would silently bring back the unbranded agent. Build or rebuild it with `ragon-admin codex build [--force]`.

The agent's web commands, `ragon-search` and `ragon-fetch`, are Rust binaries from the standalone crate `ragon-web-rs/` (own lockfile, own target directory, built `--locked` and stamped separately by `CodexBrandedBuilder.build_web_tools()`, so changing them never relinks Codex), installed beside `ragon`; `WebTools` in `mcp_server/web_tools.py` is now only the MCP server's copy of the same behaviour.

The release builds of this on our own machines (the AMD box for x86-64 Windows, a Mac for Apple silicon): [ci-runners.md](ci-runners.md).

## The compile cache

Several builds compile the same crates in separate target directories: `ragon-admin codex build` (the export's `target/`), the launcher and bridge tests in that export, and `ragon-web-rs/`, `ragon-code-rs/` and `ragon-docs-rs/` in every worktree. [sccache](https://github.com/mozilla/sccache) sits in front of `rustc` and keeps what it compiled in one local disk cache, so a crate compiled by one of them is fetched by the next.

**Install it per user, no sudo.** The prebuilt musl binary from the project's GitHub release, checked against the `.sha256` published beside it, into `~/.cargo/bin` (already on cargo's PATH). On the GB10 (aarch64): v0.18.0 (v0.19.0 was two days old), tarball `sccache-v0.18.0-aarch64-unknown-linux-musl.tar.gz`, SHA-256 `2b3284d5da3b46a47dc4229e75bb7b88ac4aa99c8d754fb7d2f84997e5a4354a`:

```bash
gh release download v0.18.0 -R mozilla/sccache -p 'sccache-v0.18.0-aarch64-unknown-linux-musl.tar.gz*'
echo "$(cat sccache-v0.18.0-aarch64-unknown-linux-musl.tar.gz.sha256)  sccache-v0.18.0-aarch64-unknown-linux-musl.tar.gz" | sha256sum -c
tar xzf sccache-v0.18.0-aarch64-unknown-linux-musl.tar.gz
install -m 755 sccache-v0.18.0-aarch64-unknown-linux-musl/sccache ~/.cargo/bin/sccache
```

The cap is in `~/.config/sccache/config`, so every server gets it however it was started:

```toml
[cache.disk]
dir = "/home/<user>/.cache/sccache"
size = 42949672960  # 40 GiB
```

**The builder uses it by itself.** `CodexBrandedBuilder.compiler_cache_environment()` adds `RUSTC_WRAPPER=sccache` to the Codex build and to each standalone crate's build when `sccache` is on the build's PATH, with `SCCACHE_DIR` (`~/.cache/sccache`) and `SCCACHE_CACHE_SIZE` (`40G`) unless already set, `SCCACHE_IGNORE_SERVER_IO_ERROR=1` (a server that dies mid-build costs a miss, not the build) and `CARGO_INCREMENTAL=0` (sccache cannot cache an incremental compile). It starts the server first (`sccache --show-stats`) and builds without it if the server does not answer. The build line says `through sccache` when it is on. `DREAMFERENCE_SCCACHE=0` turns it off; a `RUSTC_WRAPPER` already in the environment is left alone. Where sccache is absent (a release install, the CI runners) nothing changes. `ragon-admin codex test` does not use it: its environment moves `HOME` and `TMPDIR` to folders it deletes, which a server started there would outlive.

**The target directory is a flag, never `CARGO_TARGET_DIR`.** sccache hashes every `CARGO_*` variable `rustc` sees, so the variable keys every crate on the folder and no other target directory can reuse it. Measured on `ragon-docs-rs` into a fresh folder with a warm cache: 1 hit in 203 with `CARGO_TARGET_DIR`, 177 with `--target-dir`. The builder passes `--target-dir`; do the same by hand. The same goes for the profile overrides: a test build reuses the Codex build's crates only with the same `CARGO_PROFILE_RELEASE_*` values.

**By hand** (the test commands in `AGENTS.md`):

```bash
export RUSTC_WRAPPER=sccache CARGO_INCREMENTAL=0
# The launcher's tests, in the export, reusing the Codex build's crates:
cd ~/.cache/dreamference/ragon-codex/src/codex-rs
CARGO_PROFILE_RELEASE_DEBUG=none CARGO_PROFILE_RELEASE_STRIP=debuginfo \
  cargo test --release -p ragon-launcher --target-dir ~/.cache/dreamference/ragon-codex/target
# A standalone crate:
cd ragon-docs-rs && cargo test --locked
sccache --show-stats   # hits and misses since the server started
```

On the GB10, under `flock ~/.ragon-build.lock nice -n 10` and `-j 12`, keep the disk above 150 GB free, and do not start a full Codex build while a SWE-bench night runs (`systemctl --user list-units 'ragon-swe-*'`).

**One shared cache for the pool boxes** (every box that shares the cache). sccache has no LAN server of its own (`sccache-dist` distributes compiles, it is not a cache), so the shared cache is its WebDAV backend, served by nginx in a container on the cache box, from its drive: `docker run -d --name sccache-shared --restart unless-stopped -p 8089:8089 -v /mnt/ragon-store/cache/sccache-shared:/data -v /mnt/ragon-store/cache/sccache-shared-conf/default.conf:/etc/nginx/conf.d/default.conf:ro nginx:alpine`. The `nginx:alpine` build has `http_dav_module` but not the PROPFIND extension, and sccache's WebDAV client sends PROPFIND before writing, so the config answers it 404 and lets MKCOL make the folders:

```nginx
client_max_body_size 1g;
server {
  listen 8089;
  allow 192.0.2.0/24;   # the LAN only (a documentation range here: use your own); no credentials
  allow 127.0.0.1;
  deny all;
  location / {
    root /data;
    if ($request_method = PROPFIND) { return 404; }
    dav_methods PUT DELETE MKCOL COPY MOVE;
    create_full_put_path on;
    dav_access user:rw group:rw all:r;
  }
}
```

(The folder is mode 777 because nginx in the container writes as its own user.) Each pool box has sccache v0.18.0 in `~/.cargo/bin` and this `~/.config/sccache/config` instead of the disk cache:

```toml
[cache.webdav]
endpoint = "http://<the cache box's LAN address>:8089/"
key_prefix = "pool"
```

The builder needs no change: it already puts `RUSTC_WRAPPER=sccache` in front when sccache is on PATH, and it sets `SCCACHE_DIR` only as an unused default under a WebDAV config. Keys include absolute source paths, so boxes share hits only when the user name and checkout paths match: the pool boxes do, the cache box (another user) keeps its local disk cache. A target directory is passed as `--target-dir`, never `CARGO_TARGET_DIR` (above). The cache is unbounded; prune the folder by age if the drive fills (`find ... -type f -atime +30 -delete`).

**Measured** on one pool box, `ragon-docs-rs/` (204 cacheable rustc calls) into a fresh target directory, `-j 12`: no cache 35.7 s; shared cache after a first fill 22.6 s; warm, 204 of 204 hits, 9.4 s. The same build on a second pool box with the cache filled only by the first: 178 hits, 26 misses (build scripts whose `OUT_DIR` names the folder), 17 s. The cache held 277 MiB. The two-box fill shows a crate compiled on one box is a hit on the next.

**Measured**, `cargo build --release --locked -j 12` of `ragon-docs-rs/` (261 rustc calls, 52 of them not cacheable: build scripts, the final link) into a fresh target directory each time: no cache 36.8 s; sccache with an empty cache 39.3 s (the cost of filling it, +7 %); sccache warm 15.7 s (177 hits, 26 misses: crates whose build script's `OUT_DIR` names the folder). The cache held 165 MiB afterwards. `codex build --force` (after the SWE-bench night): the re-export makes cargo recompile the 78 workspace crates (the third-party crates in the target directory stay fresh; switching the wrapper on did not rebuild them). Without the cache 7 m 43 s; through sccache, the cache filled, 68 of 78 hits, 10 misses (build scripts and the `codex` binary itself), 14 m 54 s, with the machine's load average at 16 to 26 from other builds. The hits do not show in the wall time: the Codex build is dominated by the thin-LTO link of `codex`, which no compile cache holds. The gain is in the crates and in test builds of the export; a `codex build` itself is not faster.

## Things found the hard way

### The patches are one-line hooks and nothing else

36 patches, ~76.0 KB in all (75,965 bytes); `test_the_patches_stay_small` caps them at 76 KB. The cap's history:

- raised from 20 KB for the last on-screen Codex names;
- to 25 KB for `0017-cave-mode` (removed; its bytes stay in the cap's history);
- to 27.5 KB the same day for `0018-night-slash-command`;
- to 31.5 KB for `0019-airgapped`;
- to 32.5 KB for `0020-flat-mcp-tools` (MCP tools reach the local model only as plain functions: SGLang and vLLM drop Codex's `namespace` tool type, so before it no MCP server, the code index's included, was ever visible to the model);
- to 33.75 KB for `0019`'s Full Access hooks;
- to 34.75 KB the same day for `0021-observation-masking` (old tool outputs replaced in the request by a placeholder naming a saved copy; the rule is the leaf crate `ragon-rs/masking`, off by default, spec `specs/DREAMFERENCE_RAGON_CONTEXT_BUDGET.md`);
- to 36.25 KB for `0022-ragon-apps` (`/apps` without the vendor's sign-in: Gmail, Drive and Calendar);
- to 37.5 KB the same day for `0023-airgapped-app-server` (the app server refuses Full Access at `on` for every client; the user approved up to 38.5 KB);
- to 39.5 KB for `0024-airgapped-windows` (2,042 bytes: Codex's two elevated Windows sandbox entry points clear a sealed session's network, so the command runs as the offline account the firewall blocks; the user approved up to 39.5 KB; spec `specs/DREAMFERENCE_RAGON_WINDOWS_ARM.md` §7.3);
- to 41 KB the same day for `0025-node-slash-command` (`/node` suspends the TUI and runs `ragon-admin node …` in the terminal, outside the sandbox, through the external editor's `Tui::with_restored`; logic in `ragon-rs/src/node_command.rs`; allowed at `/airgapped on` with a one-line notice, since it talks to the LAN only);
- to 43 KB when the two were merged together (each approval was given with the other absent: 42.7 KB in all);
- not raised, when `0020` grew by 217 bytes (to 42,958 in all) so Code Mode's `exec` works on SGLang: the request hook also takes the request's input and one line turns each output item back as it arrives (`ragon-rs/tools/src/custom.rs`; [launcher.md](launcher.md));
- to 45 KB, once, by the owner, for three changes together: drop-first compaction (`0026-drop-old-outputs`, 1,039 bytes: three lines at the top of `run_auto_compact` that skip the summary when dropping old tool outputs was enough, and a method on the history handing its items to `ragon-rs/masking`'s `drop_first`; off by default; compaction spec §13; 43,997 in all after it), the sandbox fix and the coming compaction cache patch;
- not raised for `0027-compaction-same-tools` (675 bytes, 44,672 in all), the compaction cache patch the 45 KB allowed for: it changes 0020's request hook to `ragon_tools::for_request`, which also takes the request's thread id and whether it is a compaction, so a local compaction offers the tools of its thread's last request and its prompt shares the server's cached prefix (`ragon-rs/tools/src/compaction.rs`; before it, every compaction re-read the whole prompt). `DREAMFERENCE_RAGON_COMPACTION_TOOLS=0` switches it off;
- not raised for hiding `/import` (two lines in 0012's hunk, 163 bytes; 44,835 in all);
- not raised for the exit summary's resume line, which said `codex resume <id>` (one hunk in 0001's `cli/src/main.rs` that rewrites `codex resume` to `ragon resume` where `handle_app_exit` prints the lines, 117 bytes net: two of 0001's hunk headers lost their optional section names; 44,952 in all);
- to 46,849 bytes for `0028-adapter-slash-command` (1,849 bytes; 46,801 in all);
- to 55 KB the same day by the owner, for ragon-claude's five TUI hooks (about 3.8 KB): first used by 0019's sandbox hunk, which then denied the host's control sockets to every sandboxed command (`ragon_airgapped::host_sockets`, 377 bytes; 47,178 in all; [airgapped.md](airgapped.md)); it denies them only at `/airgapped on` (`ragon_airgapped::host_sockets_at`);
- not raised again for ragon-claude's five TUI hooks, `0029-compat-hooks` (3,464 bytes; 50,642 in all; spec `specs/DREAMFERENCE_RAGON_CLAUDE.md` §6.5.6): `Enter` in the composer, the double-press exit, `[`/`v` in the transcript overlay and `Shift+Tab` on the approval modes, each one call into `ragon-rs/src/compat_keys.rs` that leaves Codex's behaviour as it is outside the mode. Its test, `compat_shift_tab_cycles_approval_modes_and_never_full_access`, is `codex-tests/patches/0004-tests-compat-shift-tab.patch`;
- to 58 KB by the owner, for the vendor names (6,881 bytes; 57,523 in all): `/apps` in the slash-command popup (upstream's `CommandPopup::new` drops it whatever the connectors gate says) and the status card's account line in 0001, and `0030-neutral-vendor-names`, which rewords every user-reachable "ChatGPT"/"OpenAI" string the patches had left: the app page ("Manage in browser", "Install in browser", the sign-in and setup lines; APPS §3), the plugin install flow's app rows, the plugin catalog's "OpenAI Curated" (now "Curated"), the remote catalogs' sign-in hints, the model menu's base-URL warning and the `/hooks` screen's "Right before Codex ends its turn". Not reworded: strings on screens the patches hide (sign-in, feedback), `/usage`'s sign-in error (0011 replaced both callers) and internal errors. Tests: an overlay per changed snapshot, `codex-tests/patches/0004-tests-neutral-vendor-names.patch` for the plugin popup tests, and three inline tests in product files on the skip list with their reason. "Approve for me" (guardian approval, which reviews with the vendor's models) is not a patch: the launcher writes `features.guardian_approval = false` when absent;
- not raised for `0031-read-only-network` (1,004 bytes: one dependency line and one line in `SandboxManager::transform` that gives the read-only sandbox the network below `/airgapped on`; [airgapped.md](airgapped.md)). Room was made by dropping the series' 59 `index` lines (1,770 bytes), which `git apply` does not need (`0024` never had them); 56,757 in all;
- not raised for `0032-compat-guard-fails-closed` (467 bytes: a failed `PreToolUse` run of the compatibility mode's guard blocks the call instead of letting it through, for the one case the guard's own `||` fallback cannot answer, a guard killed at its timeout; [launcher.md](launcher.md), WINDOWS_ARM §23.4 W1); 57,280 in all;
- to 60 KB by the owner, for the Windows fixes W1/W2/W9 (WINDOWS_ARM §23.4), with `0033-sandbox-window-station` (1,269 bytes: the Windows sandbox names its private desktop in the caller's real window station, read with `GetProcessWindowStation`, instead of `Winsta0\<desktop>`, which does not exist over SSH; a desktop named without a station would land a sandbox account's child in its own logon's station; the launcher's `src/winsta.rs` lets the sandbox into a service window station); 58,549 in all, the rest kept for later Windows fixes;
- not raised again for `0034-doctor-windows` (947 bytes: on Windows `ragon doctor` neither names Codex in its endpoint-protection check, which it skips there since the preview is unsigned, nor warns about a missing `rg.exe`, which the release does not ship and thread search does without; both only outside Codex's tests, through 0016's `RAGON_DOCTOR_OFFLINE`); 59,496 in all;
- to 64 KB by the owner: headroom for Windows and compat fixes (59,496 in all then);
- not raised for `0035-code-mode-host-beside-resolved-exe` (640 bytes: `install-context`'s `code_mode_host_program_from_exe` canonicalizes the running executable before looking for `codex-code-mode-host` beside it, so `ragon` reached through the `~/.local/bin` symlink finds the helper in the install folder; 60,136 in all);
- down the same day when cave mode was removed: `0017-cave-mode` (2,834 bytes) deleted and `0018`, `0019`, `0025` and `0028` re-cut against the tree without it (2,065 → 1,808, 5,637 → 5,891, 3,382 → 3,520 and 1,849 → 1,983 bytes; `0019` also took over the `app-server/Cargo.toml` dependency line from `0017`); 57,571 in all;
- not raised for `0036-macos-trust-evaluation-agent` (554 bytes: the network policy allows `com.apple.TrustEvaluationAgent`, which Apple's curl asks when `/etc/ssl/cert.pem` cannot build the chain); 62,774 after;
- not raised for `0037-submission-log-without-payload` (1,101 bytes: the Submission debug line logs the id and the kind instead of the payload, and the log store's filter caps the TUI's reply-text trace; [codex-log-store.md](codex-log-store.md)); 63,875 after; nor for its hook that gives rows without text (65 bytes more, tracker #182);
- to 76 KB by the owner for `0040-ragon-login-issuer` (the issuer, refresh and revoke URLs from one function: environment, else `chatgpt_base_url` in `config.toml` less `/backend-api`, else the constant) and `0041-ragon-auth-active-entry` (`auth.json` with `version`, `active` and `entries`; the reader and writer use the active entry; since 0.9.12 it is `0041-ragon-bound-sign-in`: one sign-in, bound to one primary); 74,901 after;
- not raised for `0038-ragon-sign-in-step` (2,077 bytes: Codex's sign-in step hands its keys, pastes and drawing to `ragon-rs/src/auth/screen.rs`, and the embedded app-server hands `ragon_launcher::register` its `AuthManager` for that and, since tracker #1260, its `ThreadManager` for `node_silence.rs`), with `0005-hide-vendor-login` deleted now that `login`, `logout` and `/logout` reach the node's accounts server; 75,965 after;
- to 82,000 for `0039-ragon-account-commands` (5,333 bytes: the six account slash commands, one dispatch arm each into `ragon_launcher::auth::slash`, and the status line's Account item); 81,298 after;
- to 115,500 for `0042-ragon-account-signin-rpc` (33,677 bytes: the `account/ragon/signIn` request, its handler, and the regenerated app-server schema files, 25,000 bytes of them; the two precomputed `.zst` exports are binary and stay out of the patch); 114,975 after;
- to 116,500 for `0043-digest-inside` (1,071 bytes: each `exec_command` and `write_stdin` output passes through `ragon_digest::inside`, the leaf crate `ragon-rs/digest`; a long output becomes a digest of at most 60 lines and the full output a file read by line numbers; it does nothing unless `[digest] inside` or `DREAMFERENCE_DIGEST_INSIDE` switches it on); 116,046 after;
- to 125,300 for `0046-ragon-loopback-http-origin` (2,416 bytes: the account read and the request routing accept a plain http origin on loopback, the node's own machine with its first account; the account read only for the configured base address, never for an origin a server names; its tests are `codex-tests/patches/0008-tests-loopback-http-origin.patch`); 120,656 after;
- to 129,300 for `0047-ragon-pin-only-overlay-host` (4,036 bytes: `ragon_bind_host` in `codex-http-client`, which the launcher calls after it has proved a node at its overlay name; every client built after that trusts only the node's pin at the overlay name, reaches it at the addresses it was proved at and leaves other servers to the system's authorities); 129,237 after;
- not raised for the series, by the owner on 2026-12-22 for one patch only: `0053-ragon-implicit-daemon` (5,216 bytes: ordinary TUIs share the local daemon behind `[features] remote_sessions` when it was started with exactly the terminal's environment (`ragon-rs/src/daemon_env.rs`); the daemon starts and restarts from the flat install, and each thread keeps its own provider headers) is counted against its own limit, like 0050 to 0052;
- and to be raised again, explicitly, for each hook that needs it.

Not raised, when plugins were allowed at `/airgapped off`: the launcher and the bridge policy do it (`ragon-rs/src/plugins.rs`), and the only patch change is 0030's empty Curated tab, which now says the vendor's catalogue is closed in Ragon (33 bytes; overlay `0004-tests-neutral-vendor-names`).

`0001` renames what is visible: session header, status card, `exec` banner, clap `name`/`bin_name`/usage (so `--version` says `ragon`), subcommand usage lines and the exit summary's `ragon resume <id>`. `0002` adds `ragon-launcher = { path = "../ragon" }` to the CLI's manifest (a path dependency inside the workspace root joins the workspace by itself) and replaces `MultitoolCli::parse()` with `ragon_launcher::parse::<MultitoolCli>().await?`, which points the command line at the local model (`prepare_args`) and then parses it through `help::parse`, which also rewrites "Codex" in every about/help string of the clap tree at parse time (`ragon-rs/src/help.rs`) so no doc comment needs a patch; paths such as `~/.codex` and `$CODEX_HOME` are left alone. `0001` still carries `exec`'s hard-coded `override_usage`, since clap has no getter for it.

Everything else is done from `ragon-rs/` instead of a patch: vendored OpenSSL is a target dependency in its `Cargo.toml` (Cargo unifies the feature across the build), the prompt's identity is renamed by `rebrand()` when the catalog is written, and the binary is not renamed in Cargo at all: Cargo builds `codex` and the builder installs it as `ragon`. Regenerate patches with `git diff -U1` in a scratch export, and drop the `index` lines.

### Raising the patch size cap

The cap in `test_the_patches_stay_small` stays as it is. The coordinator may raise it in small steps,
each step with a recorded note (the patch that needs it, its size as written, the bytes after) that
the digest shows; the comment above the cap lists each raise. No raise without that note, and no
step larger than the patch that asks for it (owner ruling of 2026-12-01).

`0057-fork-in-thread-list` (4,074 bytes; owner ruling of 2026-12-22) has an allowance of its own too: a fork that keeps its history as a reference gets its source's preview, without which `thread/list` leaves it out until it has a message of its own. A fork cut at a turn, or made from one without a preview, gets the first message still visible in it. The first message of its own replaces that line, also after a restart. The default `thread/list` answers from the rollout files, where such a fork has no message; a page on which the state database has one comes from the database, as it already does in recency order. Its tests are `codex-tests/patches/0010-tests-fork-in-thread-list.patch` and, on the built binary, `tests/test_fork_in_thread_list_built.py`.

`0060-hooks-without-shell` (1,762 bytes, tracker issue #1323) has an allowance of its own too: Codex starts every hook through the session's shell, and on Windows PowerShell needs up to two seconds for that. The launcher keeps the Windows hook lines it writes, each with its program and arguments (`direct_windows_hook` in `ragon-rs/src/compaction.rs`). When a hook's whole text is one of them, Codex's hook runner starts that program directly, with the same environment, input, folder, time limit and exit status. The line itself, and so its trust entry, stays as it was. Every other hook, an edited copy of such a line and the compatibility mode's permission guard included, keeps its shell.

`0061-hooks-in-bracket-folders` (939 bytes, tracker issue #1356) has an allowance of its own too: Windows PowerShell 5.1 begins in its own program folder when the folder it is started in has `[x]` in its name. A user's deny hook that names a file relatively failed there, and the command it should have refused ran. The hook runner asks the launcher for the line to run (`windows_hook_line_in` in `ragon-rs/src/compaction.rs`), which for Windows PowerShell in such a folder goes to the folder with `Set-Location -LiteralPath` and then runs the hook's text as a script block of its own, so that a `using` or `param` at its start still parses and its output and exit code stay. A hook that assigns `$input` itself runs as such a block in every folder, in PowerShell 7 too: PowerShell empties the standard input for `$input` as soon as a script names it, so `$input = [Console]::In.ReadToEnd()` read an empty event (#1546). Every other line is left alone. The hook's text and its trust entry stay as they were.

`0063-node-silence-in-transcript` (397 bytes; tracker #1260) has an allowance of its own as well: Codex's terminal app only counts warnings in its bottom line, so one hook asks `ragon_launcher::node_silence::shown` whether a warning goes into the conversation. That is so for the two lines about a silent model node, that Ragon waits for it and that the turn was stopped.

`0065-failed-write-delta` (3,827 bytes; tracker #1972) has an allowance of its own as well. `apply_patch` runs again without the sandbox when the sandbox refused its write. Codex called the change of the whole turn unknown after any failed write, so on a Windows machine without a set-up sandbox an approved patch gave no `turn/diff/updated`, and Revert offered no undo of the files. Now the file is read again after the failed write: when it is as it was (or is still missing, for a new file), the turn keeps its diff. A file that changed, or that cannot be read within 2 seconds, still ends the diff of the turn; without the limit, a remote machine whose connection was lost after the refusal would hold back the question for an approval for up to 25 seconds. Its tests are `codex-tests/patches/0013-tests-failed-write-delta.patch`.

`0066-move-to-the-same-file` (7,813 bytes; tracker #1999) has an allowance of its own as well. A move in `apply_patch` wrote the target and then deleted the source, so a "Move to" the file itself deleted it and reported success. The hooks ask the crate `ragon-rs/same-file`: a move to another name of the same file (`./`, a link, a hard link, a second mount) is a plain edit, and a change of letter case still renames. When the disk cannot say which file a name is, the move is refused. A patch with a step that would replace or delete what another of its steps wrote or still needs is refused before anything is written, and so is, at its step, a move or an add onto a file that is not text, or its deletion, which no diff could bring back. A move onto another text file replaces it, as in Codex: the old text is in the turn's diff. That move and a change of letter case keep a copy beside the file (`.ragon-<pid>-<count>`) until the new content is written, put it back when the write fails, and name it when even that fails. The tests are `codex-tests/patches/0014-tests-move-to-the-same-file.patch`.

`0067-advisor-skip-key` (1,234 bytes; tracker #1371, #4751) has an allowance of its own as well: while an advisor's hook waits, Codex's terminal app shows the line `ragon_launcher::advise::waiting_text` gives, which names Alt+S, and hands an Alt key to `ragon_launcher::advise::skip_key`, which writes the skip file that the hook of the thread on the screen polls. Every other hook's line and every other key stay Codex's. Its test is `codex-tests/patches/0015-tests-advisor-skip-key.patch`.

One patch is counted outside the cap: `0055-ragon-shared-realtime` (5,699 bytes; owner ruling of 2026-12-22, for tracker issue #891 only). The test holds that file to 5,699 bytes and the rest of the series to the cap, so no other patch can use the allowance. It lets the shared remote session run a realtime conversation against a local provider on the primary: the node's user config opts in with `[features] remote_sessions = true` and `[remote_sessions] realtime_port`; otherwise the shared server refuses `thread/realtime/*`.

`0059-queue-place` (1,129 bytes, tracker issue #1112) has an allowance of its own too, asked of the coordinator on 2026-12-23 and to be confirmed before it lands: one dependency line, and two lines in core's `client.rs` that hand the wait for a model request to `ragon-rs/queue`, which shows the place in the primary's queue. The rest of the series keeps its cap.

`0062-advisor-stream` (1,020 bytes, tracker issue #224) and `0064-advisor-ui-progress` (4,572 bytes, tracker issue #225) have allowances of their own too, and do nothing unless `[features] advisor_stream` is on. While an Advisor hook runs, 0062 shows its first words in the terminal's status line, and 0064 sends them as `advisor/progress` to every window that is subscribed to the thread. The notification is raw JSON, so the generated protocol files stay as they are. Which hook is followed is decided in `ragon-rs/src/advise.rs`.

`0068-ragon-home-settings` (360 bytes, tracker issue #2009) has an allowance of its own too: Codex warns at the start about settings it does not know, and it named Ragon's own among them. The hook leaves out the ones in `ragon-rs/home_settings.rs`, which are those Ragon reads from the agent's `config.toml`. A typo is still named, and so is a setting that Ragon reads only from `~/.config/dreamference/config.toml`. `--strict-config` still refuses all of them. `tests/test_home_settings.py` fails when the sources read a switch that nobody has sorted into one of the two files.

`0073-app-server-layout-depth` (933 bytes, tracker #2770) has an allowance of its own too. The app server's request futures nest one level past rustc's default query depth of 128, so in a release build the tests of `codex-app-server-client` and the `codex-exec` program stopped with "queries overflow the depth limit"; the pinned Codex without our patches stops the same way. The patch sets `recursion_limit = "256"` in those two crate roots, as upstream already does in `codex-app-server`, `codex-exec`'s library and `codex-tui`. It changes nothing at run time.

`0074-exec-server-sign-in` (7,840 bytes; trackers #2963 and #2968) has an allowance of its own too. `ragon exec-server --remote` sends the saved sign-in to the server it names, and Codex alone knows which credential it picked: it passes over a blank `CODEX_API_KEY`, and over one that the login method forbids. The patch asks the launcher (`ragon-rs/src/exec_server.rs`) once Codex has picked, before the sign-in is renewed and before it is sent; without an answer it is refused. For the server that the launcher named, every HTTP client of the process connects without a proxy, neither the environment's nor the system's, and takes only the certificate of the paired primary (`Trust::config_at` in `ragon-rs/remote-node`), whatever `CODEX_CA_CERTIFICATE`, `SSL_CERT_FILE` or the system's store hold. Other servers keep their usual authorities and proxies, because an executor also makes requests for its clients. No other command sets any of this. The tests are in `ragon-rs/src/signin_area_tests.rs` and, with the built program, in `tests/test_exec_server_sign_in.py`.

`0069-feature-switch-values` (1,674 bytes, tracker issue #2147) has an allowance of its own too, to be confirmed before it lands. In `[features]`, a value that is no boolean under a name that is no Codex feature, such as `desk_work = "true"`, leaves that switch off; upstream refuses the whole `config.toml`. A damaged value of a Codex feature stays an error.

`0072-cli-tests-without-the-launcher` (1037 bytes, tracker #2771) has an allowance of its own too. `0002` compiles the launcher into the `codex` that Codex's own CLI tests start, so a plain `cargo test -p codex-cli` in the export looked for a node, printed its lines into JSON output and opened the browser to sign in. The crate's build script now sets `RAGON_UPSTREAM_TESTS=1` through `cargo:rustc-env`, which Cargo hands to what `cargo test` and `cargo run` start for that package, and with that variable set `mcp login` prints its address instead of opening a browser. Outside a test run nothing changes. Codex's tests expect debug assertions, as in `--profile ci-test`: with `--release` some fail in plain Codex too, for example because a home under the temporary folder then prints a warning. Tests of other crates that start `codex` (`codex-core`, `codex-app-server`, `codex-tui`) still need the variable from `ragon-admin codex test` or by hand, and a plain run has neither the skip list nor the test patches.

`0070-failed-write-keeps-the-file` (5,614 bytes; tracker #2060) has an allowance of its own too. Every write of a file for the agent (an edit, an add, a move, the sandbox helper, a remote machine, `fs/writeFile` of the app-server) ended in one function that cut the file first and then wrote it, so a full disk took the rest of the text. That function now calls the crate `ragon-rs/whole-write`. It still writes in place, because a sibling and a rename would lose links, owner or attributes and need a folder that allows a second file. The part that needs new space is written first, then the old bytes are written over, and only then is a longer file cut; when a write fails, the old bytes go back. When even that fails, the message says that the file is damaged and names the file with the text it had, beside it or in the folder for temporary files (`.ragon-<pid>-<count>-old`). A new file that fails half way is removed. `apply_patch` now shows the cause after "Failed to write file". `fs/copy` onto an existing file does not use this function. Its tests are `codex-tests/patches/0016-tests-failed-write-keeps-the-file.patch`.

`0071-sandbox-loopback` (8,505 bytes; tracker #2789) has an allowance of its own too. Codex closes the offline Windows sandbox account's loopback with Windows Firewall rules, and on a real Windows those rules stop nothing there: an air-gapped command reached every service on the machine. The setup now also adds filters of the Windows Filtering Platform for that account (`ragon-rs/windows_loopback.rs`): all loopback is blocked, IPv4 and IPv6, every protocol, except the managed proxy's TCP ports when a proxy is allowed, or all of it when local binding is allowed. When the filters cannot be set, the setup fails and no command starts. An air-gapped command never keeps the ports an earlier setup left open. The setup version is Codex's plus 1000, in `install.ps1` as well, so a sandbox set up before this is set up again, with one administrator prompt. The native proof is `scripts/qa/windows_airgapped_loopback.py`.

`0076-hook-after-a-shell-patch` (472 bytes; tracker #2645) has an allowance of its own too. When the model runs `apply_patch` in its shell tool, Codex applies the patch itself and returned a result without the command, which is what the `PostToolUse` hook is given, so the hook never ran although `PreToolUse` had. The result now carries the command, and the hook sees the same `Bash` call as before the tool.

`0077-failed-copy-keeps-the-file` (806 bytes; tracker #2635) has an allowance of its own too. `fs/copy` cut an existing destination before it wrote the copy. It now calls `ragon_whole_write::copy`, which works as the writes of 0070 do, piece by piece and in place: what needs new space goes first, the old bytes go back when the copy fails, and half of a new file is removed. It keeps at most 64 MiB of old bytes; a longer file is still safe from a full disk, except on a file system that needs new space to write over old bytes, and the error then says that the file is damaged.

`0078-one-file-write-grant` (2,526 bytes; tracker #2588) has an allowance of its own too. The Linux sandbox helper protects `.git`, `.agents` and `.codex` below every writable root. For a grant that names one file it asked bubblewrap for mounts below that file, and the helper died before the command started. `ragon-rs/granted_file.rs` now opens such a file once, checks that it is a plain file and hands that open file to bubblewrap, so what was checked is what the command may write; a file replaced meanwhile is refused. A bubblewrap without `--bind-fd` mounts it by name and compares the two before the command starts. Every other root (a folder, a pipe, a socket, one that cannot be opened) keeps its protections, with which bubblewrap refuses what is not a folder.

`0034-doctor-windows` grew by 832 bytes for tracker #5597 (the doctor's search check on a Mac falls back to the `rg` it finds), so the cap went from 135,348 to 136,180 bytes; the patches take 136,179. The coordinator allowed the raise on 2026-12-30 (19:59 UTC), after it had landed with the 0.9.13 line.

The cap went from 136,180 to 139,040 bytes, allowed by the coordinator on 2026-12-30 (20:59 UTC), for three repairs of the 0.9.13 line; the patches take 139,039:

- `0047-ragon-pin-only-overlay-host` grew by 1,138 bytes (tracker #6013: only the node's overlay name is held to its pin, other servers to the system's authorities);
- `0087-worktree-session-use` (601 bytes; tracker #6229: the terminal's session picker records the worktree it opens, so a prune keeps it);
- `0088-restored-home-rollouts` (1,121 bytes; tracker #6464: a chat whose saved file moved with the home folder is found again by its id, through `ragon-rs/relocated_rollouts.rs`).

`0095-exec-resume-missing-name` (894 bytes; tracker #5992) and `0100-exec-rejected-image` (1,596 bytes; tracker #6104) have allowances of their own too. `ragon exec resume <name>` with a name no saved session has started a new session and exited 0; it now fails and names it. An image `exec` could not read or decode was replaced by a note to the model alone; `exec` now reads each image once, sends that snapshot in the turn, and also warns on stderr about one it cannot attach. `0101-attached-image-warning` (1,388 bytes; tracker #6152) has one as well: a local image a user attached that cannot be read now also gives a warning in the window.

`0102-sandbox-notice-to-clients` (645 bytes; tracker #2575) has an allowance of its own too. When bubblewrap is missing or refused, the launcher says so in the terminal, and `0001` keeps Codex's own line about a missing one quiet because it names a bundled copy that Ragon does not ship. A client of the app server has no terminal, so it heard nothing. The app server now sends the launcher's words (`client_notice` in `ragon-rs/src/userns.rs`) as one `configWarning` when a client connects, and only where commands would run in the sandbox.

`0103-sandbox-on-older-macos` (440 bytes; tracker #1037) has an allowance of its own too. Codex ends the profile of `ragon sandbox` with a rule against typing into the user's terminal. macOS 12.3 does not know the name in it and refuses the whole profile. `ragon-rs/src/seatbelt_rule.rs` asks `sandbox-exec` first; where it answers that the name is unknown, `ragon sandbox` starts nothing and says why. Nothing runs without the rule.

`0106-windows-pipe-text` (2,492 bytes; tracker #6424) has an allowance of its own too. Codex read all piped output as UTF-8, so on Windows the umlauts of `cmd.exe` were lost: a console program writes in the console's code page, others in the system's, `cmd /u` in UTF-16. The output of a Windows command without a terminal now goes through `ragon-rs/pipe_text.rs` first, line by line, also in the exec server, but not where the program has an open stdin and may speak a protocol: UTF-8 stays as it is, UTF-16 is recognised, and any other line is read in the system's OEM or ANSI code page (the region's where the system is set to UTF-8), whichever gives the more plausible text. Each of the two streams stays in its own order, and a line that waits for its end is not overtaken by later output of the other. The encoding is a guess, since a pipe does not name its encoding; a page that is neither of the two cannot be recognised.

`0110-cut-answer-is-incomplete` (1,186 bytes; tracker #6378) has an allowance of its own too. A server may end an answer cut at its output limit with `response.completed` and say `incomplete` only in the status (ragon-engine did). Codex dropped the status and took the answer as finished. The status now decides: such an answer goes the way of `response.incomplete`, which the loop guard turns into one nudge ([loop-guard.md](loop-guard.md)) and Codex alone reports as an error that names `max_output_tokens`: the same request would be cut at the same place, so it is not retried. Any other reason (a repetition stop, a tool call the model left unfinished) stays a stream error, retried `stream_max_retries` times at most (5 by default). Its tests are in `codex-tests/patches/0030-tests-responses-length-limit.patch`.

`0120-defaults-of-an-unsaved-config` (1,302 bytes; tracker #6506) has an allowance of its own too. When `config.toml` cannot be written, the launcher's defaults hold for the run only. As `-c` settings they would win over a profile and over a trusted project, and a server learns the project only when a thread names its folder. Codex's config loader now adds them to the user's layer (`ragon-rs/unsaved_defaults.rs`), at start and when a session reads the file again, so they weigh what the same lines in the file would. They never replace a value the file has.

`0114-profile-without-a-file` (2,514 bytes; tracker #5965) has an allowance of its own too. Codex read a selected profile that has no file like an empty one, so a mistyped `--profile` started with the default settings. The read of the file now refuses it and names the profile and the file, so a file removed just before the read is refused too; the base, system and unnamed settings files stay optional. A profile is made by creating its file, which may be empty.

`0116-same-account-sign-in` (6,037 bytes; tracker #6937) has an allowance of its own too. The app server starts with the stored sign-in, and the first web page hands it the tokens of the same account. Codex takes the other kind of sign-in for a new owner: it ends every request under way and has no network policy until the requirements of that sign-in are loaded, so a turn that was waiting for the model failed with "application network permission was revoked". The turn now waits up to 30 seconds for that policy and sends its request again under it, at most once in a turn and only while the model has answered nothing to that request: after output, a second request would write the text or run the tool again. Such a turn ends, and its error asks for the message again. Another account, a policy that denies the model, requirements that cannot be loaded and a sign-out still end the turn.

`0117-mcp-tools-changed` (3,876 bytes; tracker #5849) has an allowance of its own too. Codex only logged an MCP server's word that its tools changed, so a thread kept the first list. Now the next step reads the list again through `ragon-rs/mcp_tools_changed.rs`. It waits for that as long as for an optional server that starts, and never for a call that still runs. A server's lists are read one after the other, so an older answer never replaces a newer one.

`0118-mcp-restart` (12,550 bytes; tracker #5843) has an allowance of its own too. A stdio MCP server that ended, or whose first start failed, stayed away until the configuration was loaded again. Codex's own retry for the apps server, with its waits of 1 to 30 seconds, now serves stdio servers as well, and `ragon-rs/mcp_restart.rs` asks it before every step. A healthy server keeps its process. The new process starts only when the last one is known to be gone, on Unix with its whole process group; otherwise nothing starts and the next try comes later (`ragon-rs/mcp_stop.rs`).

`0121-sandbox-network-record` (4,728 bytes; tracker #2824) has an allowance of its own too. All sessions, homes and users of a Windows PC share one offline sandbox account, so a setup that allowed a proxy or local connections opened them for an air-gapped command that was still running. The setup now asks `ragon-rs/sandbox-network` first: it opens the network only when no process of that account runs, and otherwise fails with a message that names the program. The state of the network is kept for the whole machine in `HKLM\SOFTWARE\Ragon\WindowsSandbox`, value `Network`, which only an administrator can write. An air-gapped command starts only on a network recorded as closed; where the record says anything else, the setup runs again first, with one administrator prompt. A sandboxed command that merely has no network holds the network closed too.

`0122-sandbox-passwords-record` (836 bytes; tracker #4168) has an allowance of its own too. After an elevated sandbox setup the launcher hands the new account passwords to the other users of the PC who were set up before. It read the setup's files again for that, and their own user can change them once the setup has ended. The setup now writes the SHA-256 of its passwords file to `HKLM\SOFTWARE\Ragon\WindowsSandbox`, value `Passwords`, before it makes the file. The launcher shares only a file with that digest, and takes the network settings from the record of 0111, not from the marker.

`0123-windows-lift-deny-read` (6,318 bytes; tracker #1256) has an allowance of its own too. A profile that denies reading a folder put an entry on it for the group of the sandbox accounts, and that entry stayed when no profile asked for it any more. The setup now leaves those entries to `ragon-rs/deny-read`. It takes off only an entry it added itself and saw in place, and only when nothing can still rely on it. No ordinary user can list the processes of the sandbox accounts, so each elevated command with such denials has a lease: a file in `.sandbox-secrets`, held open from before the setup until the job object of the command is empty. The runner is made suspended and put in that job before it runs. A lease whose owner died counts until the PC has restarted. In doubt a denial stays, and the setup log says so.

### V8 is not denoland's

Codex needs V8 built with pointer compression and the sandbox on, which denoland does not publish for aarch64 Linux, so the `v8` crate's own download 404s. `fetch_rusty_v8()` does what the submodule's `.github/actions/setup-rusty-v8` does: it fetches the upstream vendor's `rusty-v8-v<version>` release assets, checks them against `third_party/v8/rusty_v8_*_release_manifests.sha256` from the submodule, and passes them to Cargo as `RUSTY_V8_ARCHIVE` / `RUSTY_V8_SRC_BINDING_PATH`.

### No `--locked`

The export's `Cargo.lock` records the workspace crates at one version and `stamp_version()` sets another, so Cargo rewrites those entries. Third-party pins do not change.

Those pins come from `codex-patches/Cargo.lock`, which `prepare_source()` copies over the exported one. Upstream's lock cannot pin the crates that `ragon-rs/` brings in (`pgp`, `mdns-sd`, `ferrisetw` and some fifty more). Originally every build resolved them afresh from crates.io, so a release could ship whatever version was newest that day. `tests/test_codex_branded_builder.py` checks two things: the lock names every third-party crate of `ragon-rs/`, and it was made for the submodule's commit (`CODEX_LOCKFILE_COMMIT`).

**After a submodule bump, or a new dependency in `ragon-rs/`:**

1. Run `ragon-admin codex build --force`. Cargo keeps every pin the lock still fits and resolves only what is new.
2. Copy `~/.cache/dreamference/ragon-codex/src/codex-rs/Cargo.lock` over `codex-patches/Cargo.lock`.
3. Set `CODEX_LOCKFILE_COMMIT` to the new commit.
4. Review the diff: it should touch only the crates the change explains.

### Never run cargo inside `codex/`

Even `cargo tree` rewrites the submodule's `Cargo.lock`. The launcher's unit tests run with `cargo test --release -p ragon-launcher` in the *export* directory, never in `codex/`.

### `ragon-engine/` is the other submodule

`dreamference/ragon-engine`, added: the spec of a Qwen3.8-27B-specific model server, nothing more yet. CI and the release fetch only `codex` by name, the builder exports only `codex`, and the wheel carries neither, so it never reaches a build; the code index includes it (same owner and authors).

## Codex's own tests

`ragon-admin codex test` (`runner/codex_test_runner.py`) runs Codex's own tests on the patched tree. `codex-tests/` holds what it needs: `ragon-skips.toml` (each skipped test with its reason), `snapshots/` (Ragon's accepted versions of upstream's `.snap` files) and `patches/` (test-only diffs); none of it reaches the build `ragon` comes from.

The nightly release dry run runs the whole suite (`release-dry-run.yml`, job `codex-tests`), and a failure that is not on the skip list fails it. It is the only test of the commands `ragon` inherits (`exec`, `review`, `resume`, `fork`, `apply`, `mcp`, `plugin`, `completion`).

Run it with `TMPDIR` unset (or `/tmp`). The tests' private temporary directory goes under the caller's temporary root, and upstream's tests are written for `/tmp`: once a run under a longer root with `-` in it failed 17 tests for that alone (the app-server's Unix sockets past the 108-byte path limit, the external-agent migration tests' path decoding). The run warns before it starts when the root is not `/tmp`.

## The plugin mirror (release build)

`scripts/plugin_mirror.py build --pins .github/release-plugins-mirror.json --out dist --notes-out <file>` runs during packaging
from 0.9.11. The repository pin manifest `.github/release-plugins-mirror.json` (refreshed at each
Ragon release by `python scripts/plugin_mirror.py refresh`, never by a timer) records the immutable
upstream commit SHA, snapshot date, approved HTTPS host names, upstream archive SHA-256, and a
deterministic bundle SHA-256 for every kept plugin. Only HTTPS addresses on the approved hosts are
fetched, redirects included, and every body, member count and total is bounded while streaming.
Plugins whose licence is missing or outside the permissive `REDISTRIBUTABLE` allowlist are dropped
and logged; any upstream archive mismatch, missing pinned plugin, unpinned redistributable plugin,
size overflow or bundle checksum mismatch stops the build before the mirror is written. The archive
`plugins-mirror.tar.zst` holds `manifest.json` (pinned date, upstream commit, archive digest, a
SHA-256 per file), a URL-free `catalogue.json` listing only the kept plugins by mirror-local path
with their directory metadata, and `plugins/<name>/source.tar.gz` for each kept plugin. The upstream
destination and the drop log go to `plugins-mirror-egress.txt`, written outside `dist/` and uploaded
as the separate `plugins-mirror-egress` artifact, never as a release asset. `plugin_mirror.py verify
ARCHIVE` checks the archive with no network access. Nodes never fetch a catalogue.
