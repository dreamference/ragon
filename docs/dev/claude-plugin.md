# The Claude Code delegation plugin and session monitor

Specification: `specs/DREAMFERENCE_RAGON_CLAUDE_PLUGIN.md`.

Two leaf crates under `ragon-rs/` back the two halves of the design:

- **Part A (`ragon-rs/delegate/`, `ragon delegate …`)**: the Claude Code delegation plugin. Phase P1 builds the model-free classes `W1` (`watch`, turned on by the owner) and `L1` (`lookup`, and the exact tools `run_test`, `git_log` and `diff_stat`), and, by the owner's decision to move more work to the local model, `task` for T1 to T5, on probation. `ask` and `night` are not built.
- **Part B (`ragon-rs/monitor/`, `ragon monitor …`)**: the deterministic session monitor over local transcripts (Phase M0).

`ragon-monitor` depends only on `chrono`, `serde`, `serde_json` and `toml`; `ragon-delegate` also on `regex-lite`, `unicode-normalization`, the system's own calls (`libc`, on Windows `windows-sys`) and the two small crates beside it, `safegit` and `airgapped`. So their unit tests run standalone in a copy of these folders (`cargo test`) without compiling the Codex workspace.

## The `ragon-delegate` binary

On Linux, `ragon-admin codex build` builds `ragon-delegate` in the same Cargo run as `ragon` (`-p ragon-delegate --bin ragon-delegate`) and installs it beside `ragon` in `~/.local/share/dreamference/ragon/bin/`. It **is** linked into `~/.local/bin` (`link_onto_path`, `install.sh`), because the plugin starts `ragon-delegate mcp` and must not depend on the `ragon` version: the benchmark harness replaces the installed `ragon` nightly with a pinned older build that has no `delegate` command. A build is not current without it (`is_current`). The release carries `ragon-delegate-<target>.gz` (Linux only, optional in `install.sh`, which also installs and links it; listed in `scripts/package_ragon.sh`, `release-build.yml` and the fleet bundle). A release install has no source and no build: it gets the asset.

## Installing the plugin into Claude Code from a checkout

Nothing installs or enables the plugin for you; the owner of the Claude Code does it. The plugin lives in `claude-plugin/`, with a repository-root marketplace manifest `.claude-plugin/marketplace.json` (marketplace `ragon`, plugin `ragon`, source `./claude-plugin`):

```
.claude-plugin/marketplace.json
claude-plugin/
  .claude-plugin/plugin.json
  .mcp.json
  agents/delegate.md
  agents/diff-reviewer.md
  skills/delegate/SKILL.md
```

Prerequisite: `ragon-delegate` on `PATH` (`~/.local/bin/ragon-delegate`, linked by `ragon-admin codex build` and `install.sh`; `.mcp.json` runs `ragon-delegate mcp` over stdio, so the plugin does not depend on the installed `ragon`).

Persistent install (the marketplace path), from the checkout's root:

```bash
claude plugin marketplace add /path/to/checkout     # or, inside Claude Code: /plugin marketplace add /path/to/checkout
claude plugin install ragon@ragon           # or: /plugin install ragon@ragon
```

Claude Code asks for the plugin's settings (`node`, `max_parallel`, `allow_classes`) at enable time; the defaults are fine (`allow_classes` is `W1,L1,task`; drop `task` to switch the model-backed tool off, or name single classes such as `T1,T2`). Restart Claude Code or run `/reload-plugins`, then check `/plugin` and `/mcp` (server `ragon`, tools `lookup`, `run_test`, `git_log`, `diff_stat`, `watch`, `task` and `task_verdict`). To update after a pull: `claude plugin marketplace update ragon`, then `claude plugin update ragon@ragon`. To remove: `claude plugin uninstall ragon@ragon` and `claude plugin marketplace remove ragon`.

One session only, nothing persisted: `claude --plugin-dir /path/to/checkout/claude-plugin`.

## Using `watch` (Class W1)

`watch` blocks on one condition from a closed list with **no model** and returns `{met, observed, at}`:

```bash
# CLI usage
ragon delegate watch --kind gh_run --run 123456789 --repo dreamference/ragon
ragon delegate watch --kind file_line --path /tmp/train.log --pattern "Uvicorn running"
ragon delegate watch --kind pid_exit --pid 4242 --timeout 600
ragon delegate watch --kind systemd_unit --unit ragon-night.service --state active
ragon delegate watch --kind http_status --url http://127.0.0.1:8000/health --status 200

# Inspect class statuses
ragon delegate classes
```

Closed condition kinds: `file_line`, `pid_exit`, `http_status`, `gh_run`, `systemd_unit`, `command`, `night_task`, `git_ref`, `timeout`. Default timeout is 1,800 s (30 min), hard maximum is 14,400 s (4 h), and subprocess polls (`gh_run`, `systemd_unit`, `command`, `git_ref`) enforce a 15 s minimum interval.

## Using `lookup` (Class L1)

`lookup` answers one symbol question from `ragon-code`'s index with **no model** (`ragon-rs/delegate/src/lookup.rs`):

```bash
ragon-delegate lookup def format_table
ragon-delegate lookup refs SystemProbe --scope ragon-rs/delegate
ragon-delegate lookup outline ragon-rs/delegate/src/classes.rs --limit 10
```

The closed list of operations is `def`, `refs`, `callers`, `impl`, `outline` (`name` is a file for `outline`); `scope` is a relative path prefix or glob, `repo` the repository (default: the current directory), `limit` 20 by default and 50 at most. The server runs `ragon-code <op> --json` (a read of its own stores, 20 s limit, no socket), then reads every row back from the file inside the repository: a row whose file or line cannot be read, or that leaves the repository, is dropped and counted in `dropped`. The result `{op, query, scope, hits: [{path, start, end, quote, detail}], dropped, truncated, notes}` is bounded to about 6,000 characters; a quote is the definition's first three lines at most. A name or scope that starts with `-`, is absolute or climbs with `..` is refused before the index is asked. Zero hits is stated as a fact about the index only. The unit tests inject the index and files (`IndexBackend`), so they need no network and no `ragon-code`.

## The exact tools: `run_test`, `git_log`, `diff_stat`

Same discipline as `lookup` (`ragon-rs/delegate/src/tools.rs`): a closed list, every argument checked before a process starts, a timeout, bounded output, and a read-back where one exists. All process work goes through the `Runner` trait (`exec.rs`), so the unit tests script `git`, the runners, `ruff`, `systemctl` and `ragon exec` and need no network, toolchain or model.

```bash
ragon-delegate run_test pytest tests/test_x.py::test_y --worktree ../wt          # runner: pytest | cargo | npm
ragon-delegate run_test cargo lookup::tests --worktree ../wt --cwd ragon-rs/delegate --package ragon-delegate
ragon-delegate git_log ragon-rs/delegate/src/lookup.rs --start 190 --end 198 --limit 5
ragon-delegate diff_stat --repo ../wt
```

- `run_test`: one test, a **linked worktree only** (a `.git` file; never the main checkout), a target of one token with no leading `-`, `cwd` relative inside the worktree. The file or folder a pytest target names, and an npm pattern that is a path, must lie in the worktree too (`..` is allowed as long as it stays inside), outside `.git` and every submodule (what git's index holds as one, and what `.gitmodules` declares; a declaration that cannot be read or names no folder of the worktree refuses the call). The test runs inside `ragon sandbox -P :workspace --sandbox-state-disable-network -C <worktree>` (the worktree and the temp folder writable, the rest read-only, no network; cargo offline): a worktree's tests, `conftest.py` and build scripts may be the model's code. A sandbox that does not start (no `ragon`, or bwrap without the AppArmor profile from `ragon-admin host setup`) refuses the call; nothing falls back to the host. Python is the main checkout's `.venv`, else `python3` on `PATH`, never the worktree's own `.venv`. It runs in the worktree itself, so what it writes there stays. What it leaves running is ended with it, or the call is an error (see [Processes](#processes-a-run-leaves)). Timeout 600 s (at most 1,800), tail 40 lines (at most 120, 6,000 characters), `nice 10` in `ragon-batch.slice` when `systemd-run --user` works. Result `{passed, exit_code, timed_out, seconds, summary, tail}`.
- `git_log`: `git log -- path`, or `-L start,end:path -s` for a function's lines (take them from `lookup`); the range is checked against the file's current length, malformed rows are dropped and counted, at most 30 commits.
- `diff_stat`: `git status` joined with `git diff --numstat HEAD`; untracked files by name, at most 100 files.

`run_test`, `git_log`, `diff_stat` follow `L1` in `DREAMFERENCE_DELEGATE_ALLOW_CLASSES` (or are named singly). In the MCP server `watch`, `task` and `run_test` calls run on their own threads, so a long wait or task does not block `lookup`.

## `task`: plan, execute, test (classes T1 to T5, on probation)

`ragon-rs/delegate/src/task.rs`. The caller gives `class`, a **clean linked worktree**, `allowed_files` (paths, or folders ending in `/`), `steps` and ONE `acceptance` `{runner, target, cwd?, package?}`. The server then:

1. refuses (and logs the refusal, which does not count as a delegation) while a `ragon-swe-*` unit is active (user or system), when the tree is dirty, when the sandbox does not start, when `max_parallel` tasks are running (pid files under `$CODEX_HOME/claude-plugin/running/`), or on a bad spec; when the worktree, its repository or `$CODEX_HOME` lies in a temp folder (`/tmp`, `$TMPDIR`), which every sandboxed command may write; when the repository is not certain (the worktree's `.git` file, relative or not, must name a folder of `<repository>/worktrees` that names the worktree in turn); when the state folder lies in the worktree or the repository, belongs to another user or is every user's to write, or when one of its own folders is a link; and when `allowed_files` touches a protected path or names a lockfile (a folder is checked by every file git tracks under it, and is refused when a submodule lies in it). Where the state folder is not good, nothing is made, counted, logged or removed in it. A file is known by every name a link of the worktree shows it under, through other links too: what a protected link leads to is protected. For that every link on disk is read, in ignored folders too and also one that leaves the worktree and comes back; a folder or a link that cannot be read leaves the names unknown, and the task is refused. Each path is first brought to one form by its components and by where it leads on disk (`ragon-rs/delegate/src/paths.rs`), and every check asks that form; a path that leaves the worktree, leads into `.git` or a submodule, or has no such form is refused, as is a file with a second name (a hard link), one that cannot be looked at, and a repository of its own. Names are compared without case in every script, and with a letter and its accent as one, however they are written. Submodules are those of `run_test`. The protected paths (spec §6.1) are a built-in list in `ragon-rs/delegate/src/exclude.rs` (sandboxing and the Codex patches, `/airgapped`, the egress allowlists and audit, keys, credentials, pairing and signing, the installers, permission and approval logic, the delegation policy itself and `.github/workflows`) plus `[claude_plugin] exclude` (a list of globs) in the repository's `dreamference.toml` and in `~/.config/dreamference/config.toml`; the config only adds (an entry starting with `!` is ignored), and a config that cannot be read refuses the task;
2. makes a copy of the worktree for the model: a detached linked worktree of the same commit under `$CODEX_HOME/claude-plugin/work/<id>/`, which holds the tracked files and nothing git ignores (no `.env`, no build output; for an npm acceptance test the installed `node_modules` are copied too), with the folders of submodules empty; a tracked file that is not checked out is left out, one that cannot be looked at refuses the task. Before the model starts, the way back is tried: the worktree must take a folder for this account alone and, when links can be made where the copies are, a link; else the task is refused. A worktree on macOS whose access list is inherited by new folders is refused for that reason. A `cargo` build there starts cold. The worktree itself is not changed while the model works. It runs `ragon exec -C <copy> -s workspace-write -c sandbox_workspace_write.writable_roots=[] --skip-git-repo-check -o <last message> <prompt>` in `ragon-batch.slice` at `nice 10`, with the plugin's `node` passed as `RAGON_NODE` when set (unset, `ragon` finds the model server through the launcher's tiers) (override the binary with `DREAMFERENCE_DELEGATE_RAGON`); 1,500 s by default, at most 3,600 s; a step that names the worktree by its full path names the copy instead;
3. reads what changed in the copy once, by content and not by git's status, so no ignore rule or index flag hides a change, and judges those bytes in a second copy the model never saw. The copy's `.git` file must be as it was, and every changed path is asked what the scope was asked before the run, so a link counts as the place it leads to (`excluded`; a link that stays inside and leads to nothing guarded is an ordinary change), and the acceptance command must still name the same folder and file; a commit stays in the copy and fails the task (`committed`); a change to a protected path, whatever the scope said, rejects the whole diff (`excluded`), and so does a change to a lockfile or requirements file or to the dependency sections of a `Cargo.toml`, `package.json`, `pyproject.toml` or `setup.py`, compared parsed against `HEAD` (`dependencies`): no change reaches the worktree and the note names the rule; a change outside `allowed_files`, or in a test file outside T2, stays behind and fails it (`scope`, `test_files`), as does a new file hidden by a `.gitignore` rule other than build output (`__pycache__`, `target`, `node_modules`, caches; `scope`). The changes in scope are then written into the worktree from the bytes that were judged (`ragon-rs/delegate/src/takeover.rs`). Each folder on the way is looked up once, past no link, and held open, so a folder exchanged meanwhile leads nowhere else. Nothing is written over: what stands at a place is moved into a folder of the task's own (`.ragon-task-…` in the worktree) and compared there, and a new file is moved to its place only when that is empty. That folder is made for this account alone (Unix: mode `0700`; Windows: an access list of its own that names this account and takes nothing from the folder above) and read back before anything is moved into it; when it did not become so, everything stays as it was. When the worktree's `.git` file, `HEAD` or files are no longer what the task found, or a step fails, everything goes back (`worktree`); what another program wrote at such a place stays, and the note says where the content of before is. A server killed in the middle leaves that folder with the content of before. On Windows a file can be opened by its full path past a folder that is closed, so what was set aside is also held open against writing until the end (a file another program has open for writing is not taken: `worktree`), and a new file inherits its folder’s access list through a temporary file in that folder. Once the contents and permissions are ready, Windows adds the final name without replacing an entry. Closing the handle removes the temporary name, even if the writer was stopped. A filesystem that cannot add the hard link refuses the change. A link is made in the folder that is held open on every system; on Windows its target must be relative, and the account needs the right to make links (an administrator, or developer mode). T2 may not remove more assertions than it adds or add a skip, xfail or ignore (`weakened_tests`, a heuristic); the size limit (400 changed lines for T1 and T3, 150 for the others, `too_large`); no change at all is `empty`;
4. runs the acceptance test in the second copy (`acceptance`) and, for touched Python, `ruff format --check` and `ruff check` in a third (`gate`), all inside the sandbox of `run_test`; what the test run changes stays in its copy and is named in a note, and a change to the files of the diff fails the task (`acceptance`). The copies and git's records of them are removed at the end, and nothing else: what a killed server left under `work/` stays, and the next task names the folder in a note;
5. returns `{id, pass, reason, files, reverted, changed_lines, diff (20,000 characters at most: a larger diff fails the task as `too_large`, is not returned and is saved as `diff.patch` in the task's folder under `$CODEX_HOME/claude-plugin/tasks/`), acceptance, gates, agent, notes}`. It **never commits** and leaves the diff in the worktree as uncommitted changes; new files are made visible with `git add -N`.

### Processes a run leaves

A run is over when nothing it started runs any more, also what moved to a session of its own; when that cannot be established, the call is an error and nothing of the run is used. How it is established (`ragon-rs/delegate/src/contain.rs`):

- Linux: a small supervisor process adopts whatever loses its parent and ends when it has no child left;
- Windows: a Job Object that holds the command from before its first instruction;
- macOS: the kernel numbers processes in the order they start and keeps with each the number of the one that started it, also when that one has ended. Every process there is is looked at: the run is over when each one younger than the command is shown to come from another. One that cannot be read is left out when it was there before the command, by its pid and the time it began; a newer one counts as of unknown origin. What comes from the command is ended, and so is, in the copies of a `task`, a process of unknown origin that stands in the copy. Any other process of unknown origin (the one between it and its starter ended before it was seen) makes the call an error after 10 s, also for `run_test` alone; that process may then still run. A program that another user or job starts during the run can be such a process, and the call can then be repeated; one that ran before the command never is;
- any other system gives no such proof, and nothing is started there.

What a service of the host starts when it is asked (systemd, a container engine) is no child of the run on any system and is not ended.

Probation ledger: `$CODEX_HOME/claude-plugin/ledger.jsonl` (default `~/.ragon`), one `task` record per task (class, hashed repository, status, reason, file and line counts, seconds; no brief, code or answer) and one `verdict` record per `task_verdict` call (`accept`, `reject`, `reverted`, `shadow_miss`; only for a task that passed the server's checks, the latest verdict counts). `ragon-delegate ledger [--json]` prints per class the tasks, accepted, pending, rejected by verification and by review, reverts, the acceptance rate over decided tasks and `gate`: met at 20 decided tasks, at least 95% accepted, no revert and no shadow miss. The gate is reported, not enforced: promotion is the owner's command (spec 6.3). `ragon-delegate task --json spec.json` runs a task from a shell.

The Rust tests run in a private export of the crate folder (`cargo test`), never in `codex/`.
