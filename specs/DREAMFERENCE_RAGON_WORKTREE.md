# Where a session's edits land: in place, or a worktree (`/worktree`)

> **Status:** implemented. The owner's decision: a slash command chooses whether a session edits the user's checkout in place or works in an isolated git worktree, and the default is Codex's, in place. Code: `ragon-rs/src/worktree.rs`, `ragon-rs/src/night.rs` (`/night apply`), `dreamference/night_shift/night_shift_report.py`, `desktop/ui/src/worktrees.ts`. Developer notes: [docs/dev/launcher.md](../docs/dev/launcher.md#where-edits-land-worktree), [docs/dev/night-shift.md](../docs/dev/night-shift.md).

## Desktop Hand off (0.9.13)

Hand off copies work between Local and the chat's managed Worktree. It carries tracked edits and deletions, the staged version separately from the working file, untracked files, ignored files selected by `.worktreeinclude`, and `AGENTS.override.md`. Working files keep their on-disk bytes. The source files, index, HEAD and branch stay as they were. The destination must have a compatible committed tree. Matching files stay in place, including copies from a previous attempt. A differing tracked destination file can be replaced only if it is clean and its bytes match the indexed Git blob or the bytes Git would write for it on checkout. For a deletion or rename, the destination's clean old file is moved into a dated folder in its Git directory. The chat shows the folder. Conflicting working or staged edits are refused with the path. A missing tracked destination file can receive the source version. Hand off also refuses busy checkouts, unfinished Git operations, paths using Git filters (including LFS), sparse or unmerged entries, intent-to-add entries, links, nested repositories, special files and names it cannot decode. A first handoff uses a fresh detached checkout. A refusal names the conflicting path when applicable and leaves no new registered worktree. The chat stays on its original side until the copied files are flushed. It then displays the active and previous paths and the number of ignored files left behind. Removing a previous worktree asks for confirmation if it contains ignored files. The old worktree has an explicit guarded removal action. Archive and Delete snapshot and remove the departing chat's managed checkout if no other chat is using it. The local checkout always stays.

## 1. Why

A draft paper said that "in Ragon's autonomous sessions (Work mode and Night Shift), all execution occurs in isolated, ephemeral Git worktrees", and that users assume the run failed because the edits never reach their branch. The complaint behind it is real for one surface and false for the others: "the agent said it edited `auth.py`, but my editor didn't change" happens when a session works in a worktree and nothing says so. §2 records what each surface does; §3 is the design that makes the choice explicit, visible and reversible.

## 2. What each surface does (measured, before this change)

| Surface | Where edits land | Measured how |
|---|---|---|
| `ragon` (TUI) | In place, in the folder it starts in (or `-C`). Codex's own `--worktree` flag and `/worktree` picker (Codex 0.158, feature `worktrees`, stable and on) move a session into a managed, detached worktree under `$CODEX_HOME/worktrees/<4 hex>/<repo>` only when asked | Code read: no launcher code moves a session; `ragon --help` lists `--worktree` |
| `ragon exec` | In place. `ragon exec --worktree` makes a managed worktree (`~/.ragon/worktrees/0564/wtrepo`, detached HEAD) and the source is untouched | Run against the GB10 in a scratch repository: in place, `auth.py` changed and `git status` showed ` M auth.py`; with `--worktree`, the source unchanged and the edit in the worktree |
| Desktop app, Work | In place by default. **Local** is the default of the Local/Worktree toggle under the composer of a new thread in a git project (`App.tsx`, built, DESKTOP_PARITY §2.6); **Worktree** makes a managed worktree on the vendor's contract, with Hand off back to the local checkout | Code read |
| `ragon web` | In place: the same page, without the main process's git, so it offers no Worktree toggle | Code read (`bridge.git.available()` is false there) |
| Phone bridges (`chat` prompt) | The Ask folder (`~/.ragon/ask/…`), never a repository; there is no Work thread from the phone yet (SIGNAL §19, `/work` not built). *(Since, `/repo` opens a forge repository in a per-thread worktree under `~/.ragon/chat-repos/<org>/<repo>/<thread>` on branch `phone/<thread>`, `ragon-rs/web/src/chat_repos.rs`, [CHAT_REPOS](./DREAMFERENCE_RAGON_CHAT_REPOS.md).)* | Code read (`thread/start` with `prompt: "chat"` and no `cwd`) |
| Night Shift | A worktree per task and per attempt, `$CODEX_HOME/night/worktrees/<id>[-a<k>]` on branch `night/<id>[-a<k>]` (git's metadata in `<repo>/.git/worktrees/<id>`); the runner commits the chosen attempt on `night/<id>`, removes every worktree and merges nothing | Code read (`night_shift_task_run.py`), NIGHT_SHIFT §5.3, §11.9 |

So the paper's sentence is true of Night Shift only. Work mode edits in place unless the user picks Worktree, and the worktree folder pattern `.git/worktrees/night-*` exists nowhere: Night Shift's are named by the task id.

## 3. Design

### 3.1 The setting and its default

- **Default: in place**, for every interactive surface, as in Codex's CLI and app. Worktree mode is opt-in.
- **Where it is kept:** `ragon-worktree-mode = "local" | "worktree"` in `[desktop]` of `$CODEX_HOME/config.toml`, the user's own file. The `[desktop]` table is where the vendor keeps the worktree settings the `codex-worktree` crate reads (`git-worktree-root`, …), so the desktop app reads the key with its existing `config/read` and the terminal and the app share one choice. Never in a repository: the launcher reads the file itself, not the merged configuration, so a repository's `.codex/config.toml` cannot move a terminal session. (The desktop's `config/read` does merge a trusted project's layer, so a trusted repository could preselect the app's toggle; the user still sees the toggle and can flip it.)
- **Per session:** `DREAMFERENCE_RAGON_WORKTREE=on|off` overrides the file. The egress audit sets it `off`.
- **Which sessions:** a new interactive TUI session (`ragon`, `ragon "<prompt>"`). Never `exec`, `review`, `resume`, `fork` or `app-server`, and never when Codex's own `--worktree` or `--ignore-user-config` is given. Unattended callers (Night Shift, SWE-bench, the Codex test runner) use `exec` and are never moved.

### 3.2 The command

The name follows Codex (`--worktree`, `/worktree`, the app's Local/Worktree) and Claude Code (`--worktree`). Codex already owns `/worktree` alone, its picker; Ragon adds sub-commands and leaves the bare command to Codex.

| Command | What it does |
|---|---|
| `/worktree on`, `ragon worktree on` | Saves worktree mode for new sessions (and the app's default toggle). The running session is not moved: Codex's picker can move a conversation now |
| `/worktree off`, `ragon worktree off` | Saves in-place mode |
| `/worktree status`, `ragon worktree [status]` | The setting and where it came from; where this session started (in place: folder and branch; worktree: folder, branch, source, base) and what is not yet applied (`--stat`) |
| `/worktree apply`, `ragon worktree apply [<id>]` | Brings the session's changes into the user's checkout (§3.4) |
| `/worktree discard`, `ragon worktree discard [<id>]` | Drops them (§3.5) |
| `ragon worktree list` | The worktree sessions of this repository: running or finished, what each holds |
| `/worktree` | Codex's picker, unchanged |

**Built without a patch.** The patch series was at 57,523 of its 58,000 bytes when built (now 57,571 of 64,000 bytes, `tests/test_codex_branded_builder.py`), and a new slash command costs about 2 KB of patch (the variant, its description, its capability lists, its dispatch arms). Instead the composer's `Enter` hook, which patch `0029` already routes to `compat_keys::enter`, answers `/worktree <sub-command>` in every mode before Codex sees the line; outside the compatibility mode it answers nothing else. The answer is shown as an info line, as the compatibility mode's answers are.

### 3.3 A session in worktree mode

- **Made by the launcher**, which runs inside Codex's own process before Codex parses its arguments (patch `0002`): `git worktree add -b ragon/<id> $CODEX_HOME/session-worktrees/<id>/<repo> HEAD`, the record `session.json` beside it (source, base commit, branch, pid, the tree last applied and the commit it was applied at), then `set_current_dir` into the same sub-folder of the worktree and `-C` rewritten when the user gave one. Codex then starts there as if started there, so everything that reads the working folder follows: the sandbox's writable root, `AGENTS.md`, the code index (which reads the main worktree's project, CODE_INDEX §4.1) and the skills catalog.
- **Its own branch**, not detached HEAD as the vendor's managed worktrees are: `ragon/<id>` names the work in `git branch`, `git log` and the footer.
- **Outside the vendor's pool** (`$CODEX_HOME/worktrees`), whose cleanup the desktop app runs (keep the newest 15): a terminal session's work is never removed by a window's cleanup.
- **No trust prompt:** Codex resolves a linked worktree's trust through its `.git` file to the main checkout.
- **What it starts from:** `HEAD` of the source. Uncommitted changes in the source are not carried over; the start notice says so when there are some. Ignored files (`.env`, build outputs) and submodules are not in the worktree either.
- **Git inside the sandbox:** as in place. Reads (`git status`, `git diff`) work; writes to the repository's `.git` (`git add`, `git commit`) fail under workspace-write, because Codex keeps `.git` read-only, and the worktree's index lives under the source's `.git/worktrees/`. Measured: `git add` failed with "Read-only file system" in the worktree and in place alike.
- **Not nested:** a session started inside a session worktree works there, with a notice.
- **Leftovers:** at each new interactive start the launcher removes the worktrees, branches and folders of finished sessions that hold nothing (no change since their base or since their last apply; the session's process gone: a later one with its pid is told apart by its start time). One that holds changes is kept, and a start in its repository says how many: `ragon worktree list`. One whose folder was moved or deleted by hand is kept while it has commits that were not applied and that neither its base, a tag nor a branch outside `ragon/` has; the start says so, and how to bring them back or drop the session. Its last commit counts as applied only when the record names that very commit: commits after an apply can undo each other and end at the same files, and a record of an earlier version, which names only the tree, does not show it, so such a session is kept.

### 3.4 Bringing changes back: `apply`

- **What is applied:** everything in the worktree now, committed by the agent or not, new files included and ignored ones left out. It is read as a tree written through a temporary index (the worktree's own index is not touched), and diffed from the base, or from the last tree applied, so a second `apply` brings only what is new.
- **How:** `git apply` in the user's checkout (the session's source, or the checkout `ragon worktree apply <id>` runs in), **as uncommitted changes**: exactly what an in-place session would have left, for the user to review in their editor and commit. Nothing is committed on the user's branch.
- **All or nothing:** `git apply --check` first. When the changes do not apply cleanly (the user changed the same lines, or a new file already exists), nothing is changed and the answer names the files and says what to do: commit or stash those changes and apply again, or `git merge ragon/<id>`.

### 3.5 `discard`

A snapshot commit of the session's last state is kept under `refs/ragon/snapshots/<id>`, the namespace the desktop app uses for its own. From inside the running session, the worktree is reset to its base (its folder is the session's working folder and must stay) and the start after the session removes it; from a shell, `ragon worktree discard <id>` removes the worktree, its branch and its folder, and refuses while the session that owns it still runs. When the session's folder is gone, its own commits are kept under that name instead (`<id>-2` and so on when an earlier snapshot has it), before the branch goes; when that fails, nothing is removed. When the repository is no longer where the session was made from and git cannot read the session, `discard` refuses, keeps the record and says how to bring the repository back; for one that is gone for good it names the session's folder to delete by hand, which drops the session. While only the index has the staged version of a file (neither the worktree's commit nor its files have it), both forms refuse and name the file, and the clean-up at a start keeps the session, as the desktop app does: commit the staged changes, or `git reset` them. From that check until the worktree is gone or back at its base they hold git's `index.lock`, so nothing can be staged in between; when another git process holds it, nothing is removed and the file is named. The locks are taken in one order, by `discard` and by the clean-up at a start: the lock on all sessions (`.cleanup.lock`), then the session's own, then git's `index.lock`; the session is read again once the first two are held, and when one of them cannot be taken `discard` says so and changes nothing. A removed worktree's git folder, with the index and its lock in it, is renamed out of git's list in one step, so no moment is left with an index and no lock; when that fails the worktree stays and can be discarded again. In the running session the base's index goes in place first, then HEAD, then the files and the branch: while the index or HEAD cannot be replaced everything stays as it was, and after a later failure `discard` can be run again. Each of these answers names the snapshot refs made so far.

### 3.6 Where edits land, always visible

- **The footer.** Codex's status line already shows `current-dir` by default. For a TUI session whose user has chosen no status line (`[tui] status_line` absent, no `-c tui.status_line`), the launcher sets Codex's default plus `git-branch`: `model · ~/src/app · main` in place, `model · ~/.ragon/session-worktrees/20261101-1430-1a2b/app · ragon/20261101-1430-1a2b` in a worktree. A user's own status line is never overridden. No patch: the item is Codex's.
- **The start notice** (the launcher's `notice`, shown inside the TUI): in worktree mode, the folder, the branch, the source and how to apply or discard.
- **`/worktree status`** at any time. It reports where the session *started*; if Codex's picker has moved the conversation since, the footer's folder is the authority, and `status` says so.

### 3.7 The desktop app

Work keeps its Local/Worktree toggle (DESKTOP_PARITY §2.6), Local by default. The toggle's starting position now follows the shared key (`defaultCheckout` in `desktop/ui/src/worktrees.ts`), read through the existing `config/read`; no new IPC request, so `policy.json` is unchanged. Hand off back to the local checkout remains the app's way to bring a worktree thread's work home.

### 3.8 Night Shift

Night Shift keeps its worktrees: an unattended queue must not edit the user's checkout while they work, and best-of-N needs one worktree per attempt. What changes is that the result says where it is and how to bring it back:

- **`ragon night apply <id>`** (and `/night apply <id>` in a session): the task's branch, from its base, applied to the checkout it is asked from as uncommitted changes, all or nothing, with the same refusal as §3.4. The task records when and where it was applied, and a second apply says so.
- **The report:** each task with a branch says `Branch: night/<id>, not merged; ragon night apply <id> brings it into your checkout`, and the Review section says nothing was merged and how to apply.
- **The TUI's start line:** `Night Shift: 2 done — /night report; /night apply <id> brings a branch's changes here`.
- **The desktop app's inbox:** an opened finished task names its branch and the `ragon night apply` command.

## 4. Not done, and why

- **Moving a running TUI session into a worktree from `/worktree on`.** It would need a patch to send Codex's `StartManagedWorktree` event, and the patch budget has no room; Codex's own `/worktree` picker does it today (into a detached managed worktree), and the footer shows where the session went.
- **Worktree mode for `ragon exec`.** Scripts and unattended callers expect `exec` in place; `ragon exec --worktree` is Codex's opt-in.
- **Copying `.worktreeinclude` files and `AGENTS.override.md`** into a terminal session's worktree, as the app does for its own: not needed for the decision; a later addition if users ask.
- **A Worktree toggle in `ragon web`.** Its page has no main process to run git; Work there stays in place.

## 5. Tests

- `ragon-rs/src/worktree.rs`: the setting kept in `[desktop]` with the rest of the file intact; a local session left alone; a worktree made on its own branch, its sub-folder found, `status`, `apply` (new files included), a second `apply` with nothing new, a conflicting `apply` refused whole, `discard` with a snapshot; clean finished sessions pruned and changed ones kept; `prepare` moving a new session and rewriting `-C`, and leaving `--worktree` and `exec` alone; every spelling of `-C`; the status line added only when the user chose none; the bare `/worktree` left to Codex.
- `ragon-rs/src/night.rs`: `/night apply` refuses a queued task, applies a finished branch as uncommitted changes, and refuses a second apply over itself, saying it was applied before.
- `tests/test_night_shift_compaction_audit.py`: the report's apply lines.
- `desktop/ui/src/worktrees.test.ts`: the toggle's default.
