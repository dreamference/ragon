# The forge on macOS: build, daemons, backup

Spec: `specs/DREAMFERENCE_RAGON_NODE_SIDECARS.md` (SC9, M1, M2). Everything here is code and
workflow text, tested against stand-ins; the real run is a later box row (below).

- **Pin:** `scripts/macos/forge/forge.pin` holds the Forgejo tag, its commit, the Go toolchain and
  its sum. `build.sh` refuses an unpinned value and a tag that no longer points at the pinned commit.
- **CI:** `.github/workflows/forge-mac.yml` (by hand and from a release, never on a pull request)
  builds twice and compares the sums (`reproduce.sh`), runs upstream's `make test-sqlite`
  (`test_upstream.sh`) and lints the LaunchDaemon plists. A second job runs the sidecar
  conformance suite against that build; it has no signing environment and no secret. A third
  takes the same build, checked by the sum the first job reported, and only when the other two are
  green signs and notarises it (`sign.sh`) when the release asks and all six Apple secrets are set
  (`scripts/macos/signing_gate.sh`, as `mac-preview.yml`).
- **Daemons:** `ai.dreamference.ragon-forge.plist` (role account `_ragon`, restart rule, 1 GiB
  resident-size limit, loopback only through the forge's own `app.ini`) and
  `ai.dreamference.ragon-forge-backup.plist` (06:30 nightly), rendered and loaded by
  `install_daemons.sh` (`--dry-run` loads nothing). `backup.sh` must sit beside the binary.
- **Backup:** `forgejo dump` plus a SQLite snapshot into `forge-<UTC>/`, newest 3 kept, no set
  left behind by a failed dump. The Linux backup's per-repository bundles and manifest stay with
  the node's own backup command; this is the daemon-side nightly set.

## Later box rows (not done in CI-less tests)

| Row | Needs | Size |
|---|---|---|
| SC9-run | A real run of `forge-mac.yml` on a macOS runner: the Go, sum and node pins confirmed, the frontend build, two byte-identical builds, `make test-sqlite` green | 0.5 |
| SC9-sign | A release run with the Apple secrets: signature, notarisation accepted | 0.25 |
| SC9-daemon | `install_daemons.sh` as root on the Mac build box: launchd loads both, the forge answers on loopback, restart after kill, reboot with nobody signed in (C6), a nightly set appears | 0.5 |
| SC9-conformance | The forge's C1 cases against that daemon (push over SSH, `/forge/` through `ragon web`) | 0.5 |
