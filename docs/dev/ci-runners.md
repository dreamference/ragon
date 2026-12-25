# Self-hosted CI runners

Two jobs of the release pipeline can run on our own machines instead of GitHub's hosted runners,
each switched by a repository variable holding a JSON `runs-on` value, with a workflow input that
forces GitHub's runner for one run:

| Job | Variable | Input (`github` = hosted) | Hosted fallback |
| --- | --- | --- | --- |
| windows.yml, x86-64 `ragon` and tools | `WINDOWS_X64_RUNNER` | `windows_x64_runner` | `windows-latest` |
| build-clients.yml, `aarch64-apple-darwin` | `MACOS_RUNNER` | `macos_runner` | `macos-15` |

Unset the variable when the machine is offline: a job waiting for a self-hosted runner queues for a
day. The x86-64 macOS client and the dmg jobs (mac-preview.yml, which opens a window) stay on
GitHub's runners.

## The launcher's tests on macOS

`launcher-macos.yml` runs `cargo test --release -p ragon-launcher -p ragon-supervisor` in the Codex export on GitHub's hosted `macos-15` for every pull request that touches `ragon-rs/` or `codex-patches/` (and on main). It never uses the self-hosted Mac (see below). A hosted macOS minute costs ten times a Linux one and the export's first build is long, so the job runs only while the repository variable `LAUNCHER_MACOS_CI` is `true`; unset it to stop the spend.

## The launcher's tests on a project Mac, nightly

While `LAUNCHER_MACOS_CI` stays off, the same command runs every night on a project Mac (the 128 GB Mac Studio), so a macOS compile or test break is known the next morning. Two scripts in `scripts/qa/`:

- `mac_nightly_launcher.sh` runs on the Mac, as a user, with no sudo. It updates a clean clone (`~/work/mac-nightly/clone`) to `origin/main`, makes the Codex export with the builder's `prepare_source` and `fetch_rusty_v8` (a user-level Python 3.12 venv, because the system Python is 3.9; the run installs the packages of the live pairing test into it with `uv`), then runs `cargo test --release -p ragon-launcher -p ragon-supervisor` as `launcher-macos.yml` does and then the launcher's ignored Mac tests by pinned name (`macos_qa.sh --box-proofs`, see testing.md; the night fails when they did not run), niced, with six cargo jobs and a three-hour limit. The build tree is the export under `~/.cache/dreamference/ragon-codex`, never `codex/`; its target directory is kept, so a night after the first is incremental. It skips itself (exit 3) while a previous run lives, or while `mac-hold` refuses a shared hold because a timing hold owns the CPU; it takes a shared hold itself and gives it back when its build has ended. Its last line is `MAC-NIGHTLY-RESULT status=pass|fail|skip commit=… log=… detail=…`; the full log is `~/work/mac-nightly/logs/run-<UTC stamp>.log` on the Mac.
- The same script then builds every target of the newest `next/*` line of ragon-engine with Metal (`~/work/mac-nightly/engine`), because no other automatic run compiles the engine's test targets on a Mac. It needs Homebrew's `cmake`, `ninja`, `pkg-config`, `openssl@3`, `nlohmann-json`, `pcre2` and `icu4c`, and the engine's XGrammar prebuilt in `~/ragon-deps/xgrammar`. A missing one is a failure with its name, never a skip. A red engine makes the night red also when the launcher is green, and the line then ends with `engine failed: <line> <commit>: <first error>`. The build includes the programs the engine's test list starts, also those outside its default build. By hand: `mac_nightly_launcher.sh --engine`; it is refused while a night runs. At the time limit the script ends every process of the build and only then gives the hold back. The build runs in a session of its own, so a process whose parent has ended, or that has a process group of its own (Ninja makes one per command), still counts. A process that opens another session counts too, by a mark in its environment. macOS hides the environment of its own programs, so an orphan whose working directory is inside the state folder counts as well. The one that escapes is a macOS program that opens its own session, loses its parent between two looks (one second) and has left the state folder; no rule of the engine's build does that. The hold has no expiry (`mac-hold hold … owner --pid`), so a Mac that slept or whose clock jumped does not wake up with a running build and no hold; it needs a `~/bin/mac-hold` that knows `owner`, and an older one makes the night a skip that names it. It ends early only when the script itself is killed with KILL. A run gives back only its own hold, or the one of a killed run in the same state folder, so two runs with different `MAC_NIGHTLY_DIR` do not touch each other's.
- `mac_nightly_launcher_drive.sh` runs on the node from the user timer `ragon-mac-nightly-launcher.timer` (04:00 UTC, retried at 06:30 UTC; a result under 12 hours old ends the second slot). It copies the first script to the Mac, runs it over ssh, and writes one line to the coordinator's inbox: `mac-nightly-launcher: PASS <commit> (<n> tests, <m> min)` or `FAIL <commit> <first failing test or compile error>; log <host>:<path>, tail <path>`. A skip is reported only after the second slot.

The timer and its service are a user unit on the node, and the monitor check sits beside `monitor.toml`; neither is in the repository (the unit runs a copy of the two scripts kept in the node's `~/.local/share/dreamference/`). A PASS writes `~/.local/state/dreamference/mac-nightly-launcher/last-pass`. The monitor component `mac-nightly-launcher` (a `cmd` check, `checks/mac-nightly-launcher.sh` next to `monitor.toml`) goes red when that file is older than 36 hours or missing, so a failure that persists, or a Mac that stays unreachable, turns the monitor red within a day and a half. To stop the nightly, disable the timer and remove the component.

## Never from a pull request

The repository is public, and a fork's pull request runs the workflow as the fork wrote it. None
of the workflows that reach a self-hosted runner has a `pull_request` or `pull_request_target`
trigger, and each runner's job-started hook refuses every event but push, workflow_dispatch and
schedule, any other repository, any ref but a branch, and any workflow but its own few
(`tests/test_macos_ci_runner.py` runs the macOS hook's cases). Both runners are registered to
dreamference/ragon only, run as a non-administrator account, and take a lock that a hand build
on the same machine shares.

## The macOS runner

`scripts/macos/ci-runner/setup.sh` sets a Mac up in two steps, idempotent, so moving the runner to
another Mac is the same two commands (its header has them): `--stage` as the administrator
registers the runner while the token is fresh, then `sudo bash /Users/Shared/mac-runner/ci-runner/setup.sh`
creates the hidden `ghrunner` account, installs the root-owned hooks and `.env`, puts Python 3.12
in the tool cache and rustup in the account's home, and runs the runner as a LaunchDaemon.
`CARGO_BUILD_JOBS` is one per 3 GB of memory. Labels `self-hosted, macOS, ARM64, mac-mini`: a
replacement with the same labels takes over without changing the variable.

### Setting up a new Mac

After the Mac's first boot (administrator account, network, Remote Login on) the rest is one paste,
run from the node. `scripts/setup_macos_runner.sh` wraps the runner script above and adds what a
fresh Mac lacks, each step skipped when already done: Homebrew with `gh`, `jq`, `git` and
`python@3.12`; power (never sleep, wake on network, restart after a power cut); Remote Login and the
coordinator's public key; the overlay client (`--overlay netbird|tailscale`, joined when
`NETBIRD_SETUP_KEY` or `TAILSCALE_AUTHKEY` is in the environment); and the runner itself. The daily
QA (`scripts/qa/macos_qa.sh`) needs only tools macOS ships. The registration token is fetched at run
time and passed as an argument; it is never printed and nothing secret is in the file.

```bash
scp -qr scripts/setup_macos_runner.sh scripts/macos/ci-runner <mac>:/tmp/ \
  && ssh -t <mac> bash /tmp/setup_macos_runner.sh --name <runner name> \
       --ssh-pubkey "$(cat ~/.ssh/id_ed25519.pub)" \
       --token "$(gh api -X POST repos/dreamference/ragon/actions/runners/registration-token --jq .token)"
```

The script also runs from a pipe on the Mac itself (`curl -fsSL <raw URL> | NETBIRD_SETUP_KEY=… bash -s -- --overlay netbird --overlay-url <management URL> --name <name> --token …`): with no `ci-runner/` beside it, it fetches the three runner scripts from the public repository. This is how a Mac away from the node joins; the one-time key and the token live only on that line.

`ssh -t` lets `sudo` ask the administrator's password once. Add `--dry-run` to list what it would
change without a password or any change.

The 8 GB Mac mini (M1, macOS 12.3) was tried and is too small: the `ragon` build
thrashed (swap grew to 2.7 GB, `codex_tui` alone took two hours) and ran for over four hours,
against 74 to 81 minutes on `macos-15`. `MACOS_RUNNER` stays unset until the 64 GB M5 Pro mini
arrives. The release's longest job is the x86-64 macOS client on `macos-15-intel` (83 to 130
minutes), so moving only the Apple silicon build does not shorten a release: that needs the
x86-64 build cross-compiled on the Mac, which the builder cannot do yet (it takes its target and
its prebuilt V8 from the host).

## The Windows sidecar runner

The native Windows sidecars (search, voice, forge, image search, the bridges) are tested
on our own Windows box, never on hosted runners. `rel11-windows-sidecars.yml` runs
`cargo test --release` in each sidecar crate that builds without the Codex workspace, on a push to a
`rel11/` branch or by hand (`gh workflow run rel11-windows-sidecars.yml --ref rel11/<branch>`), on
the runner labelled `rel11-win` (labels `self-hosted, Windows, X64, rel11-win`; no repository
variable routes anything else to it). Its job-started hook refuses every event but push and
workflow_dispatch, every ref outside `refs/heads/rel11/`, and every workflow but this one; it runs
as the hidden non-administrator account `ghrunner` and takes a shared box lock. Proofs that need an administrator (services, firewall rules,
`ProgramData`) are run over ssh, not by the runner.

The archive a release ships is built elsewhere: `windows-sidecars.yml`, on GitHub's runners only, called by
`windows.yml` for a release or a dry run. It builds the search, voice, image search and forge programs, packs
`ragon-sidecars-<version>-windows-x86_64.zip` with their models and licences, starts all four from the zip under
the supervisor and asks each for an answer before uploading it. The release is refused without the file.

The `sidecars` job builds and runs the voice service, then sends the speech conformance cases
to it. The runner provides MSVC, CMake, Git and the Vulkan SDK. The workflow downloads and verifies
the pinned Whisper model and checks out vcpkg at the manifest's baseline, using a cache beside the
job checkouts. A runner with its own inputs can set `RAGON_VOICE_MODEL_FILE` and `RAGON_VCPKG_ROOT`
in its environment. The runner setup script rewrites the runner's `.env` file.

Its `forge` job starts the built `ragon-forge.exe` and `forgejo.exe` (cross-built and laid out by the
`forge-stage` job on GitHub's Linux runner) on two free ports and runs the forge cases of
`tests/test_sidecar_conformance.py` against them through `tests/forge_sidecar_live.py`. A skipped or
missing case fails the job.

The box lock has two levels (`scripts/windows/ci-runner/box-lock.ps1`, dot-sourced by the hooks and
by proofs run over ssh). Process-level work (a runner job, a proof with its own worktree, target
directory and ports) holds a shared lock, one file per holder in `C:\ci-lock\shared\`, so several run
at once. Box-level work (GPU timing, services, firewall, installs) takes the exclusive
`C:\ci-lock\box.lock`: it creates the file first, so no new shared holder starts, then waits until
the shared holders have finished; it never stops them. A shared lock whose owner pid has gone, or a
runner's lock older than four hours, counts as stale. A second runner instance on the same box
(`setup.ps1 -Name <name>-2 -RunnerDir C:\actions-runner-rel11-2 -Jobs 4`) holds its own shared lock.

`scripts/windows/ci-runner/setup.ps1` sets a box up, idempotent, as the box's administrator; its
header has the command, which passes the registration token on stdin only. `-DryRun` lists what it
would change. It checks the runner's SHA-256 against the release notes, cuts inheritance on the hooks
folder and the runner's `.env` (a folder created under `C:\` is otherwise writable by every
signed-in user), and refuses an account that is an administrator.

To pause the runner for a gate night: `Stop-Service actions.runner.dreamference-ragon.<name>` in an
administrator's PowerShell on the box; `Start-Service` resumes it. A job queued meanwhile waits.
