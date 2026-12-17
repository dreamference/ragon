# The forge without a container (Windows nodes first)

Spec: `specs/DREAMFERENCE_RAGON_NODE_SIDECARS.md`; owner answers Q7 and Q20-Q24 of 2026-12-15 (the
same Forgejo release as the Linux nodes, built by the project; data in `ProgramData\Ragon\forge`
closed to ordinary users; Forgejo's own SSH server on 2222; nightly backup as a scheduled task; a
backup restores across platforms both ways). Written to serve macOS and Linux later (Q77, Q78).

## The binary: `forge/windows/forgejo/`

- `forge.pin`: the Linux image's release (`FORGE_IMAGE`, a test keeps them equal), its commit, the
  Linux binary's build tags (`bindata timetzdata sqlite sqlite_unlock_notify`), Go, zig and MinGit
  with their sums.
- `patches/`: Forgejo 15 no longer builds for Windows (upstream removed its Windows code). Four
  patches restore it: `util` (no umask), `log` (console colours without journald), `process` (a
  cancelled command's whole tree is ended with `taskkill /T`), `graceful` (Ctrl-Break, Ctrl-C and the
  close/shut-down events stop the forge gracefully; no fork-restart, the supervisor restarts it).
  They only add `*_windows.go` files and fence the Unix ones with `!windows`.
- `build.sh <windows-amd64|windows-arm64> <work> <out>`: on a Linux build host (the project's
  build host, never a workstation that serves sessions), with Node 24 and python3 on `PATH`. Upstream's Makefile builds the frontend
  and the backend; cgo SQLite is compiled by `zig cc`. `reproduce.sh` builds twice in two folders
  and compares the sums. Two builds first differed in 59 bytes (measured 12-15): the Go build id
  (go hashes the C compiler's absolute path, which lies in the work folder) and lld's stamps in the
  COFF header, the debug directory and the CodeView GUID (a hash over the go linker's random
  temporary folder). The build passes `-buildid=` and `pe_normalize.py` sets the stamps to the tag
  commit's time and the GUID to a hash of the file without them.
- `stage.sh <target> <out> <forgejo.exe> <ragon-forge.exe|->`: the install layout
  (`ragon-forge.exe`, `forge\forgejo.exe`, `forge\git\` = MinGit-busybox unmodified, `forge\bin\sh.exe`
  and `awk.exe` = its busybox, `forge\SOURCE.txt` naming the pin and the patches as the corresponding
  source, `forge\LICENSES\`, `SHA256SUMS`). `ragon-forge.exe` is built with cargo on a Windows box
  for now: linking it from Linux with zig fails on windows-targets' import library (12-15).
- Git: MinGit's busybox flavour (pinned), because plain MinGit has neither `sh` nor `awk` and git
  runs the repositories' hooks through `sh` (`SCRIPT_TYPE = sh` in `app.ini`). MinGit's system
  config sets `core.autocrlf=true`; the forge runs git with `GIT_CONFIG_NOSYSTEM=1` and
  `[git.config] core.autocrlf = false`.

## The manager: `forge/windows/ragon-forge` (`ragon-forge`)

- `serve`: the sidecar the supervisor's framework starts
  (`ragon-rs/supervisor/sidecars/forge.json`): `prepare`, then `forgejo web` as its child with
  the same stdout and stderr, the accounts once the health check passes, a stop passed on to
  Forgejo (Ctrl-Break to its process group, SIGTERM elsewhere), and Forgejo's exit code as its
  own. A refusal (the role rule, the folders, `app.ini`) exits 3 with the reason on the last line.
- The role rule needs the forges the LAN advertises (`--found FILE`, JSON list of `{node, name,
  role}`, role `record` or `mirror`; an empty list means the browse found none; anything else is
  an error, exit 3). Without it a node that kept a role keeps it
  and a fresh node refuses (exit 3): electing itself beside a running forge of record would split
  the pushes between two records.
- `secure --account A` (the elevated installer, once): the forge's folders closed to SYSTEM, the
  Administrators and the node's service account A (Modify, `icacls`). `serve` changes no ACL: the
  service account cannot change permissions there, and its folders inherit the root's.
- `prepare` (also alone): the folders, the role decided once (`state.json`; a
  node that finds another node's forge of record does not start its forge: a mirror forge is not
  ported yet), `app.ini` rendered. The file is the Linux one but for a closed list of keys
  (`NATIVE_KEYS`, `NATIVE_ADDED`), checked by `tests/app_ini_parity.rs` against the recorded Linux
  renders, which `tests/test_forge_native.py` keeps equal to Python's.
- `setup` (`serve` runs it once healthy): `forge-admin` with its token, then `owner`, as on Linux.
- `hooks` (and `serve` once healthy, then every 10 minutes): the anonymity check, as on Linux:
  the pattern files from the denylist secret and `pre-receive.d/ragon-anonymity` in every repository
  (private and never-mirrored ones get the freeze check only). The hook is Python's render but for
  its folder (`tests/fixtures/hook-*.sh`, kept equal by `tests/test_forge_native.py`).
- `backup`, `restore --check [SET]`, `restore SET`: the Linux set format (`dump.tar.gz`,
  `forgejo.db` snapshot through SQLite's backup API, `manifest.json`, `secrets.json`, `bundles/`).
  A restore keeps the dump's `app.ini` only for its sealing secrets, re-renders it for this node and
  runs `forgejo admin regenerate hooks`.
  One backup at a time per node (an OS lock on `dumps/.backup.lock`); a new set is staged under a
  hidden name, must pass the restore check (archive unpacked, database integrity, refs against the
  manifest, `git fsck --full` on every restored repository, and the dump's `app.ini` with all four sealing keys, which a restore needs to open the
  database's sealed values) before it is renamed into place, and only then are older sets removed
  (never a newer one). A failed backup keeps the previous set.
- `task-xml backup|check --account A`: the Task Scheduler XML (nobody signed in, the engine's
  account, Q28). A service identity (`NT SERVICE\ragon-node`, SYSTEM) gets a principal with no
  `LogonType`, as Task Scheduler writes SYSTEM's; any other account `S4U`. The file is UTF-16LE
  with a byte-order mark, as declared: write it with `--out FILE` (Windows PowerShell 5.1
  re-encodes a redirect). `--start YYYY-MM-DDTHH:MM:SS` is a drill: the backup's daily trigger starts
  there; the check's monthly trigger becomes one run there.

Cargo runs on the build host only (`rsync` the crate there, then `cargo test -j 8 --locked`). The
crate is outside every workspace and keeps its own `Cargo.lock`; the release build is
`cargo build --release --locked` in this folder on a Windows x64 or arm64 runner.

## Tests and proofs

Linux: `cargo test` in `forge/windows/ragon-forge` and `pytest tests/test_forge_native.py`. Windows:
rows in the box proof list (the 0.9.11 Windows box). Forgejo's own suite on Windows, our checks (create, push
over SSH and HTTP, pull, pull request, backup, restore), the restore drill and the cross-platform
restore both ways belong to `forge/windows/tests/` and `forge/windows/TRIAGE.md`.

Not ported to a native node yet: mirror sync, `forge move`, the GitHub mirror, the OAuth client.
