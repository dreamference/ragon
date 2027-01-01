#!/usr/bin/env bash
# Tracker #6978: run the real UI cases that need longer on slow hosts.
# est_minutes=3 needs=none platform=linux,mac,windows scope=shared kit=none tools=git,node,npm
set -euo pipefail
export RUN_REPO=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd -P)}
export RUN_ISSUE=6978
export RUN_HEAD=${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}
case $(uname -s) in
    MINGW*|MSYS*|CYGWIN*) default_platform=windows ;;
    Darwin) default_platform=mac ;;
    *) default_platform=linux ;;
esac
export RUN_PLATFORM=${RUN_PLATFORM:-$default_platform}
export RUN_EVIDENCE=${RUN_EVIDENCE:-$(mktemp -d)}
source "$RUN_REPO/runs/common.bash"
start_run 6978 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source desktop ragon-rs/web ragon-rs/vectors contracts website/src/languages.json
cd "$fixture/source/desktop/ui"
install_js > "$RUN_EVIDENCE/npm-ui.log" 2>&1
selection='checks English and every locale shipped|rejects a plain count, or a missing form|finds a setting by its name in every language|explains the repository selector limit|discovers Git initialized|#5880 offers only file actions for an omitted large-file preview'
# A case passes a 1 ms runner limit only with a limit of its own.
npm test -- src/i18n/check.test.ts src/settingsLanguage.test.tsx src/ReviewPaneGit.test.tsx src/reviewActions.test.tsx -t "$selection" --maxWorkers=2 --testTimeout=1 --reporter=json --outputFile="$RUN_EVIDENCE/6978.json"
expect_vitest_passes "$RUN_EVIDENCE/6978.json" 6 "$selection"
finish_run
