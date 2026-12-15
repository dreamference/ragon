# Forgejo 15.0.11 Windows test triage

The baseline is the unmodified Forgejo tag `v15.0.11` at
`753f7edc775a97e66cd13d410404d5edc99b6b04`. The Windows build uses the same
source with the native port patches. Use Go 1.26.10, cgo, and the upstream
`sqlite sqlite_unlock_notify` test tags.

| Suite | Linux arm64 | Windows x64 |
|---|---|---|
| Upstream backend units | 5,606 passed, 14 skipped, 0 failed (includes subtests) | 220 unit test binaries cross-compiled. Native execution pending |
| Upstream SQLite integration | 5,579 passed, 27 skipped, 0 failed (includes subtests) | x64 SQLite integration executable cross-compiled. Native execution pending |

## Reproduce the suites

In a disposable Linux source checkout, run `make test-backend GOTESTFLAGS="-count=1 -json"`
and `make test-sqlite GOTESTCOMPILEDRUNPREFIX="go tool test2json -t -p forgejo.org/tests/integration" GOTESTCOMPILEDRUNSUFFIX="-test.v=test2json -test.timeout=90m"`.
Before the SQLite target, install Git LFS and run
`make backend TAGS="sqlite sqlite_unlock_notify"` in the same source checkout. Save stdout, stderr and the exit status for each command.

On a native Windows runner, use the same test checkout layout, Git with a shell
and LFS, Go, and a C compiler for the SQLite driver. In PowerShell, with
`$src` pointing to the patched Forgejo checkout and `$out` to a new result directory, run

```powershell
.\forge\windows\tests\upstream-tests.ps1 -Suite Unit -Source $src -Results $out
.\forge\windows\tests\upstream-tests.ps1 -Suite SQLite -Source $src -Results $out -Forgejo $exe
```

The unit runner uses the pin's `compute-go-test-packages` rule and checks its
selection against [the 220 Windows unit packages with tests](tests/upstream-unit-packages.txt).
All 220 linked with `GOOS=windows GOARCH=amd64 CGO_ENABLED=1 go test -c`,
Go 1.26.10, Zig 0.15.1 targeting `x86_64-windows-gnu`, and the build worker’s
patches 0001 through 0005.
The SQLite runner builds `forgejo.org/tests/integration` and runs it from the
source root with the upstream SQLite template. Capture build diagnostics alongside
the JSON event logs. Supply the absolute path to the shipped executable as
`$exe`. Upstream's bootstrap checks for the literal filename `gitea`; the
runner stages the same binary under both `gitea` and `gitea.exe` in the disposable checkout. For each failing package, inspect every named test with
a terminal failure and record its full package/test name below. Record a
package build or setup failure separately when tests could not start.

| Test or package | Windows only? | Cause | Fix owner | Verdict |
|---|---|---|---|---|
| `forgejo.org/modules/graceful/TestAbstractUnixSocket` | Linux-only in the upstream source, Linux passed | The test lives in `net_unix_linux_test.go` and exercises Linux abstract Unix sockets. | Upstream | Platform-specific coverage. Native Windows has no test binary for this package. |
| `forgejo.org/modules/util/TestApplyUmask` | Windows build exclusion, Linux passed | The test asserts Unix permission bits and changes the Unix process umask. Port patch 0001 excludes it. | Build worker | Unix assertion is inapplicable. Verify the forge data ACL on Windows. |
| `forgejo.org/cmd/Test_installSignals` | Windows build exclusion, Linux passed both signal cases | The runtime Windows skip follows a reference to `syscall.Kill` that cannot compile there. Port patch 0005 excludes this Unix signal test. | Build worker | Accept the exclusion for those signals. The native Ctrl-Break shutdown proof remains required. |

## Repository and backup drills

Use disposable forges and a private staging directory. A proof bundle contains
a real backup set (including the test account's credentials) and `proof.json`,
which records the expected Git tips and pull request. Transfer the complete
bundle between owned boxes. Verification starts a fresh forge and checks the
restored credentials, both commits and the open pull request.

- **Linux to Windows.** From the project Python environment on Linux, run
  `forge/windows/tests/forge-check.sh export "$newBundle"`. Linux needs Docker,
  the pinned rootless image, Git, curl and jq. Copy the bundle to Windows and run
  `.\forge\windows\tests\forge-check.ps1 -Phase Restore -Bundle $fromLinux`.
  Run each Windows phase in a fresh PowerShell process under the engine's account.
  Restore uses the installed `ragon-forge.exe` and a temporary private root.
- **Windows to Linux.** On the disposable Windows installation, set
  `FORGE_PROOF_TOKEN` in the environment from the forge-admin secret. Enable
  Task Scheduler Operational history before seeding. Run
  `.\forge\windows\tests\forge-check.ps1 -Phase Seed -Bundle $newBundle`.
  After the nightly trigger completes, run
  `.\forge\windows\tests\forge-check.ps1 -Phase Collect -Bundle $newBundle -BackupRoot "$env:ProgramData\Ragon\forge\dumps"`.
  Copy the bundle to Linux and run `forge/windows/tests/forge-check.sh restore "$fromWindows"`.

## Staged Windows unit binaries

The Windows package inventory above also identifies every executable in the
staged amd64 bundle. All 220 packages linked with Go 1.26.10, cgo, and port
patches 0001 through 0005 at native build head `6c7d554d`. Zero packages
need a compile fix. The three platform-specific test exclusions above still
apply. Native execution supplies the runtime verdict.

Extract the proof archive into an empty directory on the Windows runner.
From the test branch, run each shard against the patched source checkout.
Use the manifest digest from the proof row and a fresh results directory.

```powershell
foreach ($shard in 1..4) {
    .\forge\windows\tests\staged-units.ps1 -Source $src -Stage $stage -Results $out -Shard $shard -ManifestSha256 $manifestSha
}
```

Each shard covers 55 packages in their original working directories. Preserve
the per-package exit table and logs for every failing package.

## Failed SQLite snapshot

On an owned box, run the retention drill with a known-good fixture set, a
private scratch parent, and the shipped forge directory containing Forgejo.

```powershell
.\forge\windows\tests\backup-retention.ps1 -Manager $manager -Install $install -Set $set -ScratchParent $private
```

The drill restores the fixture, lets Forgejo complete a real dump, and removes
the native snapshot's input only in the scratch copy. The backup must fail at
the snapshot, leave the prior set byte-for-byte intact, remove any partial
set or unpublished dump, and successfully restore-check the prior set again.

For the recorded amd64 build, the SHA-256 digests are

| Artifact | SHA-256 |
|---|---|
| Unit archive | `de692821ea2ba0256592f2eb2c2073235682a09ea1efd319cf7b0d311e79327a` |
| Package-to-executable manifest (`units.tsv`) | `34db18cddf84b03e40bf9d43a8760ed9b00d55cfbe739203d9e99ff26b9a3b80` |
| Source checkout kit with the five patches | `5c182195d6075093ebc35bd11bff0410ad998be54e7de8e1b343b2fe0ec0eefa` |

On Linux the native manager at `6c7d554d` preserved and restored the last good set. Its parent `4d41064f` failed the same last-good-set assertion with identical input.
