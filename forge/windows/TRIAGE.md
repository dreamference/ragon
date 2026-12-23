# Forgejo 15.0.11 Windows test triage

The baseline is the unmodified Forgejo tag `v15.0.11` at
`753f7edc775a97e66cd13d410404d5edc99b6b04`. The Windows build uses the same
source with the native port patches. Use Go 1.26.10, cgo, and the upstream
`sqlite sqlite_unlock_notify` test tags.

| Suite | Linux arm64 | Windows x64 |
|---|---|---|
| Upstream backend units | 5,606 passed, 14 skipped, 0 failed (includes subtests) | 220 unit test binaries executed natively: 193 passed, 27 failed on baseline run (189 passed, 31 nonzero on rerun: same 26 test failures plus 1–5 post-PASS `TestMain` teardown file-lock exits; all triaged below) |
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
| `forgejo.org/cmd` (`TestAddRecursiveExclude`, `TestDelayWriter`, `TestRunHookPrePostReceive`, `TestCliCmd`) | Windows only, Linux passed | Open archive and stdin handles block `t.TempDir()` deletion on Windows NTFS, and `TestCliCmd` compares drive-prefixed `CustomConf` (`C:\tmp\app.ini`) against Unix `/tmp/app.ini` before exiting on relative `GITEA_WORK_DIR`. | Upstream | Test-only file-handle lifetime and Unix path literal assumptions. Shipped `forgejo dump` and busybox hook execution pass native proofs. |
| `forgejo.org/models/actions` (`TestActionScheduleSpec_Parse`, `TestScheduleCreateScheduleTask`) | Windows only, Linux passed | Staged unit binaries were compiled with `go test -c` without `-tags timetzdata`, so `time.LoadLocation` fails on `Asia/Shanghai` and `Europe/Paris` where Windows has no `/usr/share/zoneinfo`. | Upstream / test build | Test-binary build tag omission only; the shipped `forgejo.exe` embeds `timetzdata`. |
| `forgejo.org/models/asymkey` (`TestFromOpenSSH`) | Windows only, Linux passed | `ssh-keygen -Y sign` blocks waiting on console input over the temporary key file created with `os.WriteFile(..., 0600)` (inherited Windows NTFS ACL) until the 10-minute `go test` timeout. | Upstream | Test helper writes Unix mode bits without narrowing the Windows key ACL or closing interactive prompts; native SSH key operations work through Forgejo's built-in server. |
| `forgejo.org/modules/cache` (`TestWithCacheContext`) | Windows only, Linux passed | `context_test.go` mocks `timeNow` to `now().Add(5 * time.Minute)` while `Expired()` checks strict `> 5 * time.Minute`; under Windows ~0.5 ms clock ticks `now()` equals `created` (`== 5m`), returning cached `1` instead of `nil`. | Upstream | Test clock-granularity boundary bug (`>` vs `>=` within one Windows timer tick). |
| `forgejo.org/modules/git` (`TestSyncConfigGPGFormat`, `TestGrepSearch`) | Windows only, Linux passed | `TestSyncConfigGPGFormat/SSH_format` requires `ssh-keygen` on the isolated git `PATH` and leaves an open temp handle; `TestGrepSearch` cancels a piped `git grep` command whose `Cancel` callback returns `invalid argument` on Windows. | Upstream | Test-environment `PATH` expectation and Go `exec.Cmd` cancellation behavior on Windows pipes. |
| `forgejo.org/modules/indexer/issues` (`TestBleveDeleteIssue`) | Windows only, Linux passed | Unclosed Bleve `.zap` segment and LevelDB queue log handles block `t.TempDir()` and `util.RemoveAll` cleanup on Windows NTFS (`file in use`). | Upstream | Test teardown deletes open memory-mapped/LevelDB files before closing the indexers; production node config disables repo/issue disk re-creation races. |
| `forgejo.org/modules/indexer/stats` (`TestRepoStatsIndex`) | Windows only, Linux passed | `TestRepoStatsIndex` hits a 5-second `context deadline exceeded` spawning git language-stat subprocesses on Windows and fails `util.RemoveAll` while the background worker still holds the fixture repo open. | Upstream | Test deadline is tuned for Unix fork/exec latency; production node `app.ini` sets `REPO_INDEXER_ENABLED = false`. |
| `forgejo.org/modules/jwtx` (`TestCannotCreatePrivateKey`) | Windows only, Linux passed | Passes `/directory-does-not-exist-and-you-should-not-have-permission-to-create/privatekey.pem` expecting Unix `/` permission denial, which resolves to writable `C:\...` under an elevated Windows runner. | Upstream | Unix root-permission test assumption. Native data directory isolation is enforced via NTFS DACLs (`ragon-forge secure`). |
| `forgejo.org/modules/log` (`TestConnLogger`) | Windows only, Linux passed | Panics with `time: missing Location in call to Date` under `TZ=UTC` when the staged unit test binary lacks `-tags timetzdata` on Windows. | Upstream / test build | Same `timetzdata` omission in `go test -c`; shipped `forgejo.exe` builds with `timetzdata`. |
| `forgejo.org/modules/process` (`TestProcessStacktraces`) | Windows only, Linux passed | `No_flat_with_no_system_process` expects Unix child process tree entries that are absent in the Windows process manager snapshot (`[]` has 0 items, followed by index-out-of-range panic). | Upstream | Test assumes Unix process-parenting layout; Windows tree termination is handled by port patch 0003 and supervisor Job Objects. |
| `forgejo.org/modules/queue` (`TestBaseLevelDB`, `TestManager`, `TestWorkerPoolQueuePersistence`, `TestWorkerPoolQueueShutdown`) | Windows only, Linux passed | Prepends `leveldb:/` to a Windows `C:\...` path (`CreateFile leveldb:/C:\...` fails) and leaves `000001.log` open across `t.TempDir()` cleanup. | Upstream | URI-style `leveldb:/` DSN construction in test helpers is incompatible with Windows drive letters; production uses file-backed queue paths from `WORK_PATH`. |
| `forgejo.org/modules/setting` (`Test_getIDTokenSettingsForActions`, `TestSettingF3`, `TestForgejoDocs_StorageTypes`, `TestLogConfig*`, `Test_getStorage*`) | Windows only, Linux passed | Asserts forward-slash Unix paths (`<root>/data/...`, `/test/test.pem`) whereas `filepath.Join` on Windows produces backslashes (`<root>\data\...`) and treats `/test` as relative to `AppDataPath`. | Upstream | Unix path-separator and root assertions in unit tests; native `ragon-forge` renders drive-qualified forward-slash paths in `app.ini`. |
| `forgejo.org/modules/storage` (`TestBuildLocalPath`) | Windows only, Linux passed | Calls `FilePathJoinAbs` on Unix-style root `"/a"`, which `filepath.Clean` turns into `"\a"` (drive-relative, not `filepath.IsAbs` on Windows) and panics by design. | Upstream | Test fixture passes drive-less `"/a"` instead of a Windows absolute path. |
| `forgejo.org/modules/templates` (`TestDateTime`, `TestTimeSince`) | Windows only, Linux passed | `TestDateTime` fails `unknown time zone America/New_York` and `TestTimeSince` panics on `missing Location in call to Time.In` because the unit binary lacks `-tags timetzdata`. | Upstream / test build | Same `timetzdata` omission in `go test -c`; shipped `forgejo.exe` embeds `timetzdata`. |
| `forgejo.org/modules/uri` (`TestReadURI`) | Windows only, Linux passed | Constructs `"file://" + filepath.Abs(...)` (`file://C:\...\uri.go`), which `url.Parse` rejects because `C:` is parsed as a host with invalid port `:\...` instead of `file:///C:/...`. | Upstream | Missing leading slash and slash normalization in `file://` test URI construction on Windows. |
| `forgejo.org/modules/user` (`TestCurrentUsername`) | Windows only, Linux passed | Compares `CurrentUsername()` (`LookupAccountSidW` uppercase `<DOMAIN>\<user>`) with `whoami.exe` output (lowercase `<domain>\<user>`) using case-sensitive `!=`. | Upstream | Windows SAM account names are case-insensitive while `whoami.exe` lowercases the authority prefix. |
| `forgejo.org/modules/util` (`TestCleanPath`) | Windows only, Linux passed | Passes `"/"` into `FilePathJoinAbs`, which becomes drive-relative `"\"` on Windows and panics as non-absolute. | Upstream | Unix root literal `"/"` in test table. |
| `forgejo.org/modules/util/rotatingfilewriter` (`TestCompressOldFile`) | Windows only, Linux passed | Asynchronous gzip compression goroutine still holds `test.gz` open when `TestCompressOldFile` returns and `t.TempDir()` unlinks the directory on Windows. | Upstream | Test returns before awaiting background compression handle close; production `app.ini` uses console logging (`MODE = console`). |
| `forgejo.org/routers/api/v1/repo` (`TestMain` teardown, intermittent) | Windows only, Linux passed | Every `Test*` case prints `PASS`, then post-suite `util.RemoveAll` intermittently fails to unlink `user2\repo1.git` while a background repository worker still holds a handle open on Windows NTFS. | Upstream | Timing-sensitive post-PASS `unittest.MainTest` cleanup race; passed on initial box run, exited 1 after `PASS` on rerun. |
| `forgejo.org/routers/api/v1/utils` (`TestMain` teardown, intermittent) | Windows only, Linux passed | Every `Test*` case prints `PASS`, then post-suite `util.RemoveAll` intermittently fails to unlink `user2\repo1.git` while a background handle remains open on Windows NTFS. | Upstream | Same post-PASS `unittest.MainTest` cleanup race; passed on initial box run, exited 1 after `PASS` on rerun. |
| `forgejo.org/routers/web/repo` (`TestRemoveCommitNotes`, `TestCleanUploadName`, `TestGetUniquePatchBranchName`, and following fixture tests) | Windows only, Linux passed | `unittest.PrepareTestDatabase` attempts `util.RemoveAll` on `user2\repo1.git` while a previous git handle in the same test binary still holds pack/object files open on Windows, cascading to subsequent fixture resets. | Upstream | Unclosed repository handle across in-process `unittest` fixture resets on Windows NTFS. |
| `forgejo.org/routers/web/repo/actions` (`TestActionsViewViewPost`, `TestActionsViewViewPost_Logs`) | Windows only, Linux passed | Renders timestamps in the host's local Windows timezone offset (`+01:00`) instead of `UTC` (`+00:00`) because Windows ignores POSIX `TZ=UTC` when Go falls back to Win32 `GetTimeZoneInformation` without `timetzdata`. | Upstream / test build | POSIX `TZ=UTC` env var has no effect on Win32 local-time fallback in `go test -c` binaries built without `timetzdata`. |
| `forgejo.org/services/f3/driver` (`TestF3`) | Windows only, Linux passed | Local `git clone` invokes the custom SSH/shell transport with `-c`, which busybox multi-call applet dispatch rejects when invoked without `sh` (`-c: applet not found`, exit 128). | Upstream | Test git transport invocation passes `-c` directly instead of `sh -c`; F3 federation/migration driver is unused in node operation. |
| `forgejo.org/services/auth/source` (`TestMain` teardown, intermittent) | Windows only, Linux passed | Every `Test*` case prints `PASS`, then post-suite `util.RemoveAll` intermittently fails to unlink `queues\common\000001.log` still held open by the background LevelDB queue worker. | Upstream | Same post-PASS `unittest.MainTest` LevelDB teardown race as `services/webhook`; passed on initial box run, exited 1 after `PASS` on rerun. |
| `forgejo.org/services/issue` (`TestMain` teardown, intermittent) | Windows only, Linux passed | Every `Test*` case prints `PASS`, then post-suite `util.RemoveAll` intermittently fails to unlink `queues\common\000001.log` still held open by the background LevelDB queue worker. | Upstream | Same post-PASS `unittest.MainTest` LevelDB teardown race as `services/webhook`; passed on initial box run, exited 1 after `PASS` on rerun. |
| `forgejo.org/services/migrations/allowlist` (`TestMigrateWhiteBlocklist`) | Windows only, Linux passed | Passes `filepath.Abs(".")` (`C:\...`) into `IsMigrateURLAllowed`, where `url.Parse` treats drive letter `C:` as a disallowed URL scheme rather than a local filesystem path. | Upstream | Windows drive-letter path misparsed as URL scheme; migrations from local paths are disabled on nodes (`ALLOW_LOCALNETWORKS = false` on record). |
| `forgejo.org/services/pull` (`TestLoadHeadRevision`) | Windows only, Linux passed | `Across_repository` compares `GIT_ALTERNATE_OBJECT_DIRECTORIES` expecting forward slashes (`.../user13/repo11.git/objects`) against `filepath.Join` backslashes (`...\user13\repo11.git/objects`), plus LevelDB `000001.log` teardown lock. | Upstream | Hardcoded forward-slash path expectation in test assertion; Git on Windows accepts both separators in `GIT_ALTERNATE_OBJECT_DIRECTORIES`. |
| `forgejo.org/services/release` (`TestRelease_Update`) | Windows only, Linux passed | `DeleteAttachments` fails `os.Remove` on the test attachment file because the preceding read/hash handle in the test flow remains open on Windows NTFS. | Upstream | Unclosed attachment file handle during test delete step. |
| `forgejo.org/services/repository/files` (`TestGetDiffPreview`, `TestGetDiffPreviewErrors`) | Windows only, Linux passed | `DiffIndex` cancels a multi-process git diff-index pipeline whose Go `exec.Cmd.Cancel` returns `invalid argument` on Windows when signaling an already-exiting child. | Upstream | Go Windows `exec.Cmd` cancellation error handling in temporary preview repo helper. |
| `forgejo.org/services/user` (`TestPurgeUser`) | Windows only, Linux passed | `user_test.go` opens `authorized_keys` and `authorized_principals` via `os.Open` without closing them before `DeleteUser` rewrites and replaces both files, deadlocking on Windows file sharing until the 10-minute timeout. | Upstream | Leaked `os.File` handles in `TestPurgeUser` blocking atomic file replacement on Windows; shipped native node uses built-in SSH or isolated keys without external `authorized_keys` contention. |
| `forgejo.org/services/webhook` (`TestMain` teardown) | Windows only, Linux passed | Every `Test*` case in `services/webhook` passes, then post-suite `util.RemoveAll` fails to unlink `queues\common\000001.log` still held open by the background LevelDB webhook queue worker. | Upstream | Test suite exits before shutting down the global LevelDB queue; does not affect runtime webhook delivery. |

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
