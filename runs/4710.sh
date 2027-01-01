#!/usr/bin/env bash
# est_minutes=15 needs=none platform=linux,spark,windows scope=platform kit=none
# Use the launcher export and build environment for this checkout, as the Windows workflow does.
set -euo pipefail

repo=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd -P)}
case $(uname -s) in
    MINGW*|MSYS*|CYGWIN*) platform=windows ;;
    Darwin) platform=mac ;;
    *) platform=linux ;;
esac
export RUN_REPO="$repo" RUN_ISSUE=4710
export RUN_HEAD="${RUN_HEAD:-$(git -C "$repo" rev-parse HEAD)}" RUN_PLATFORM="${RUN_PLATFORM:-$platform}"
export RUN_EVIDENCE="${RUN_EVIDENCE:-${TMPDIR:-/tmp}/ragon-run-4710-evidence.$$}"
source "$repo/runs/common.bash"
start_run 4710 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'

cd "${RAGON_EXPORT:?set RAGON_EXPORT to the pinned launcher codex-rs export}"
cargo test --release -p ragon-launcher --lib -j "${CARGO_BUILD_JOBS:-4}" -- \
    airgapped::tests:: code_index::tests:: docs_index::tests:: 2>&1 |
    tee "$RUN_EVIDENCE/launcher.log"
for test in \
    airgapped::tests::a_default_set_off_says_that_the_export_stays_held \
    code_index::tests::the_index_is_offered_as_an_mcp_server_for_this_session_only \
    code_index::tests::a_session_that_already_configures_the_server_gets_no_second_copy \
    docs_index::tests::the_tools_are_offered_only_with_a_collection_and_the_users_setting_wins; do
    grep -Fxq "test $test ... ok" "$RUN_EVIDENCE/launcher.log"
done
finish_run
