#!/usr/bin/env bash
# est_minutes=25 needs=none platform=linux,mac scope=shared kit=none tools=cargo,git,python3,npm
# covers: the desktop app and the terminal both keep a worktree while only its index has a staged version.
set -euo pipefail
export RUN_REPO=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd -P)}
export RUN_ISSUE=5949
export RUN_HEAD=${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD 2>/dev/null || true)}
export RUN_PLATFORM=${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]')}
export RUN_EVIDENCE=${RUN_EVIDENCE:-$(mktemp -d)}
source "$RUN_REPO/runs/common.bash"
start_run 5949 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'

copy_source desktop
cd "$fixture/source/desktop/electron"
install_js
npm test -- src/worktree.test.ts -t '#5949' --maxWorkers=2 --reporter=json --outputFile="$RUN_EVIDENCE/vitest.json"
expect_vitest_passes "$RUN_EVIDENCE/vitest.json" 3 '#5949'

export_codex
(cd "$fixture/src/codex-rs" &&
    cargo test --manifest-path ragon/Cargo.toml --lib -j "${RAGON_RUN_JOBS:-4}" worktree::tests::) > "$RUN_EVIDENCE/terminal.log" 2>&1
for name in \
    discard_is_refused_while_only_the_index_has_a_staged_version \
    discard_from_inside_is_refused_while_only_the_index_has_a_staged_version \
    the_next_start_keeps_a_session_while_only_the_index_has_a_staged_version \
    discard_goes_on_when_the_staged_version_is_kept_elsewhere; do
    grep -Fxq "test worktree::tests::$name ... ok" "$RUN_EVIDENCE/terminal.log"
done
finish_run
