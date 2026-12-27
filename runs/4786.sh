#!/usr/bin/env bash
# est_minutes=15 needs=none
set -euo pipefail
export RUN_REPO="${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)}"
export RUN_ISSUE="${RUN_ISSUE:-4786}" RUN_PLATFORM="${RUN_PLATFORM:-$(uname -s)}"
export RUN_HEAD="${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}"
export RUN_EVIDENCE="${RUN_EVIDENCE:-$(mktemp -d)}"
# A persistent compiler cache can outlive the isolated run fixture.
cargo_tmp=${TMPDIR:-/tmp}
source "$RUN_REPO/runs/common.bash"
start_run 4786 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
cd "$RUN_REPO"
[[ $(git rev-parse HEAD) == "$RUN_HEAD" ]]
command -v node >/dev/null
python3 -m pytest -q tests/test_telegram_mini_app.py::test_public_page_authenticates_the_launch_post_and_one_shared_socket | tee "$RUN_EVIDENCE/pytest.log"
grep -Eq '^1 passed in ' "$RUN_EVIDENCE/pytest.log"
copy_source ragon-rs desktop contracts specs scripts dreamference
rm "$fixture/source/ragon-rs/Cargo.toml"
cd "$fixture/source"
name=the_served_browser_bridge_opens_a_socket_and_signs_out
TMPDIR="$cargo_tmp" CARGO_INCREMENTAL=0 cargo test --manifest-path ragon-rs/web/Cargo.toml -j 4 --test public_signin_ws "$name" -- --exact | tee "$RUN_EVIDENCE/browser.log"
expect_cargo_pass "$RUN_EVIDENCE/browser.log" "$name"
cd desktop/ui
install_js
npm test -- src/settingscards.test.tsx -t 'lists internet sessions and revokes' --reporter=json --outputFile="$RUN_EVIDENCE/ui.json"
expect_vitest_passes "$RUN_EVIDENCE/ui.json" 1 'lists internet sessions and revokes'
finish_run
