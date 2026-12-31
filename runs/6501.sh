#!/usr/bin/env bash
# est_minutes=3 needs=none platform=mac,linux,spark scope=shared kit=none hosted=true
# covers: #6501 #5029 #5030 #4710. On GitHub's own Windows machines of both processors: the sandbox files of
# two accounts, the launcher's tests, the update from the published release and the Desk undo tests are green.
# Reads those jobs' public results; it starts nothing.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
source "$RUN_REPO/runs/ci-result.bash" || exit 1
start_run 6501 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
steps='Sandbox files of two accounts|Launcher tests|Update from the published release to this build|Desk sandbox against the built ragon'
update='.github/workflows/windows.yml#ragon#Update from the published release to this build'
# The named commit is the one before the repair, because landing may give the repair another number. So
# every repair is looked up in the commit the run built: one that was taken back leaves no receipt.
check_ci release-dry-run.yml d7cc934442bf0a57ea402026b6f7e4257e6fa5bf \
    "build / windows / ragon - aarch64-pc-windows-msvc|$steps" \
    "build / windows / ragon - x86_64-pc-windows-msvc|$steps" \
    --also-workflow "windows.yml|ragon - aarch64-pc-windows-msvc|$steps" \
    --also-workflow "windows.yml|ragon - x86_64-pc-windows-msvc|$steps" \
    --source "$update|was offered nothing newer than" \
    "$update|\$tag = \"v999.0.0\"" \
    '.github/workflows/windows.yml#ragon#Sandbox files of two accounts|/.github/scripts/two_account_results.py" $code' \
    '.github/workflows/windows.yml#ragon#Launcher tests|if ($launcher -notcontains "test $name ... ok") { throw "$name did not run" }' \
    '.github/workflows/windows.yml#ragon#Desk sandbox against the built ragon|if ($desk -notcontains "test $name ... ok") { throw "$name did not run" }' \
    '.github/scripts/two_account_results.py|if code == 0 and (passed != len(TESTS) or not whole):' \
    'ragon-rs/src/worktree.rs|"clone", "-q", "-c", "core.autocrlf=false", &git_data' \
    'ragon-rs/src/code_index.rs|dir.join(format!("ragon-code{}", std::env::consts::EXE_SUFFIX))' \
    'ragon-rs/src/code_index.rs|format!("ragon-code-bin-{}{}", std::process::id(), std::env::consts::EXE_SUFFIX)' \
    'ragon-rs/src/docs_index.rs|dir.join(format!("ragon-docs{}", std::env::consts::EXE_SUFFIX))' \
    'ragon-rs/src/node_pairing.rs|let own = if cfg!(windows) { PathBuf::from(r"C:\Ragon\bin\ragon.exe") }' \
    "ragon-rs/src/update.rs|if cfg!(windows) { name.replace(':', \"_\") }" \
    'ragon-rs/src/sandbox_share/two_accounts.rs|only_for(&account.profile, &account.sid);' \
    'ragon-rs/src/sandbox_share/two_accounts.rs|assert_eq!(rights.replace("D:PAI(", "D:P("), format!(' \
    'ragon-rs/desk/src/undo/tests.rs|workspace::os::canonicalize(root.path()).expect("full name").join("home")' \
    'ragon-rs/desk/src/undo/windows_tests.rs|icacls(&desk, &["/remove:g", "*S-1-5-18", "*S-1-5-32-544"]);' || exit 1
finish_run
