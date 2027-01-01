#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,spark,mac scope=shared kit=none tools=npm
# covers: in the real App with a stand-in node, the rail's Code review button, its command, its keys and the header's
# button show Review, even behind another tab. View changes and Reopen closed tab reveal it in chat-only layout.
# The rail reveals Review from Scheduled or Customize, with or without an existing Review tab.
# Also checks the first use from Ask and a folder's file view, the account menu's three grey
# values, the More menu's groups, one mark per subagent, and the subagent card inside the chat's stream.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 2217 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

copy_source desktop ragon-rs/web || exit 1
cd "$fixture/source/desktop/ui"
install_js > "$RUN_EVIDENCE/npm.log" 2>&1 || exit 1
selection='#2217|agent marks, roles'
npm test -- src/sidebarlook.test.tsx src/SubagentsPanel.test.tsx src/AppSend.test.tsx -t "$selection" \
    --reporter=default --reporter=json --outputFile.json="$RUN_EVIDENCE/tests.json" || exit 1
expect_vitest_passes "$RUN_EVIDENCE/tests.json" 18 "$selection" || exit 1
finish_run
