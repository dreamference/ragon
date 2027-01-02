#!/bin/bash
# Run script for tracker #2724: an uninstall holds the install lock from before it removes until the end,
# and two updates never hold it at once, also when the uninstall unlinked its file (#4533).
# est_minutes=20
# The tests make their own fixtures in temporary folders: no node, no model, no network service. It builds the
# pinned export of this checkout (Linux), then runs the named launcher tests in it.
#   bash runs/2724.sh       RAGON_TEST_PYTHON names the Python that has this checkout's dreamference
set -u
cd "$(dirname "$0")/.." || exit 1
result=PASS
head="$(git rev-parse HEAD 2>/dev/null || echo "${RAGON_RUN_HEAD:-unknown}")"
export_dir="$HOME/.cache/dreamference/ragon-codex"
log="$(mktemp)"
tests=(
    uninstall::tests::an_uninstall_waits_for_nothing_and_removes_nothing_while_an_update_holds_the_lock
    uninstall::tests::an_uninstall_holds_the_install_lock_where_no_update_ever_made_one
    uninstall::tests::a_node_uninstall_that_stops_half_way_keeps_the_install_lock
    uninstall::tests::the_install_lock_stays_while_something_of_the_release_does
    update::tests::an_update_that_waited_for_an_unlinked_lock_holds_none_beside_the_next_update
    update::tests::an_update_that_waited_while_the_install_folder_went_ends_with_an_error
)
python="${RAGON_TEST_PYTHON:-python3}"
if "$(dirname "$(command -v "$python")")/ragon-admin" codex build --no-audit >"$log" 2>&1; then
    # The export's tests with the builder's own V8 and release profile.
    "$python" - "$export_dir" "$PWD" "${tests[@]}" >"$log" 2>&1 <<'PY' || result=FAIL
import os
import subprocess
import sys
from pathlib import Path

from dreamference.runner.codex_branded_builder import CodexBrandedBuilder, RELEASE_PROFILE_OVERRIDES

cache, checkout = Path(sys.argv[1]), Path(sys.argv[2])
os.environ.update(CodexBrandedBuilder.fetch_rusty_v8(str(cache / "src")), **RELEASE_PROFILE_OVERRIDES)
os.environ["RAGON_WEB_UI_DIST"] = str(checkout / "desktop/ui/dist")
os.chdir(cache / "src/codex-rs")
command = ["cargo", "test", "--release", "-p", "ragon-launcher", "--target-dir", str(cache / "target"), "--lib"]
sys.exit(subprocess.run([*command, "--", "--exact", *sys.argv[3:]]).returncode)
PY
    # A renamed or removed test must not pass unnoticed.
    grep -q "test result: ok. ${#tests[@]} passed" "$log" || result=FAIL
else
    result=FAIL
fi
tail -n 30 "$log"
rm -f "$log"
echo "RUN-RESULT issue=2724 result=$result platform=linux head=$head needs=none"
[ "$result" = PASS ]
