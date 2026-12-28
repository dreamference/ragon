#!/usr/bin/env bash
# est_minutes=25 needs=none platform=mac scope=platform-specific tools=cargo
# Issue #4757: an update of a Mac node to the version it runs that fails before the engine folder is
# moved aside leaves the live engine in place, and the daemon starts again. The tests make their own node
# in a temporary folder; the machine's own node is not touched. RUN_REPO is a checkout at RUN_HEAD (default:
# this one). EXPORT may name a codex-rs export of the same head; without it the script makes one (needs codex/).
# With EXPORT, RUSTY_V8_ARCHIVE and RUSTY_V8_SRC_BINDING_PATH name the prebuilt V8.
set -euo pipefail
RUN_REPO=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd -P)}
RUN_HEAD=${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}
case "$(uname -s)" in Darwin) here=mac ;; *) here=linux ;; esac
RUN_PLATFORM=${RUN_PLATFORM:-$here}
export PATH="$PATH:$HOME/.cargo/bin"
source "$RUN_REPO/runs/common.bash" || exit 1
check_run_tools "$0" || exit 1
fixture=$(mktemp -d "${TMPDIR:-/tmp}/ragon-run-4757.XXXXXX")
finish() {
    local rc=$? result=PASS
    rm -rf -- "$fixture"
    if [[ $rc != 0 ]]; then result=FAIL; rc=1; fi
    printf 'RUN-RESULT issue=4757 result=%s platform=%s head=%s needs=none\n' "$result" "$RUN_PLATFORM" "$RUN_HEAD"
    exit "$rc"
}
trap finish EXIT
RUN_EVIDENCE=${RUN_EVIDENCE:-$fixture/evidence}
mkdir -p "$RUN_EVIDENCE"
if [[ -z ${EXPORT:-} ]]; then
    # The export and the pinned prebuilt V8, as launcher-macos.yml makes them (needs Python 3.11).
    HOME="$fixture" PYTHONPATH="$RUN_REPO" "${RUN_PYTHON:-python3}" - "$fixture" <<'PY'
import sys
from pathlib import Path
from dreamference.runner.codex_branded_builder import CodexBrandedBuilder as B
fixture = Path(sys.argv[1])
if not B.prepare_source(str(fixture / "src")):
    sys.exit("the export failed")
v8 = B.fetch_rusty_v8(str(fixture / "src"))
if v8 is None:
    sys.exit("the prebuilt V8 failed")
(fixture / "v8.env").write_text("".join(f"export {k}='{v}'\n" for k, v in v8.items()))
PY
    source "$fixture/v8.env"
    EXPORT="$fixture/src/codex-rs"
fi
# The export must hold the code of this head.
cmp "$RUN_REPO/ragon-rs/src/mac_node_update.rs" "$EXPORT/ragon/src/mac_node_update.rs"
export CARGO_PROFILE_RELEASE_DEBUG=none CARGO_PROFILE_RELEASE_STRIP=debuginfo
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$fixture/target}" CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-6}"
cd "$EXPORT"
tests=(
    a_same_version_update_that_fails_before_the_engine_is_moved_leaves_the_live_engine
    an_engine_folder_that_was_there_under_the_new_versions_name_survives_a_failed_update
    updating_to_the_installed_version_replaces_its_folder_and_a_failure_puts_it_back
    an_unhealthy_update_puts_the_old_ragon_and_engine_back_and_starts_them
    a_good_update_runs_the_new_ragon_and_engine_and_keeps_the_old_engine_for_a_rollback
)
cargo test --release -p ragon-launcher --lib -- --exact "${tests[@]/#/mac_node_update::tests::}" 2>&1 |
    tee "$RUN_EVIDENCE/tests.log"
for name in "${tests[@]}"; do
    grep -Fxq "test mac_node_update::tests::$name ... ok" "$RUN_EVIDENCE/tests.log"
done
