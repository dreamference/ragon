#!/usr/bin/env bash
# est_minutes=20 needs=none platform=linux,mac scope=platform-specific kit=none
# covers: Chromium startup, background suppression and lifecycle; Linux containment and Mac refusal.
set -euo pipefail
[[ -n ${RUN_REPO:-} ]] || exit 1
source "$RUN_REPO/runs/common.bash" || exit 1
start_run 784 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
case "$RUN_PLATFORM:$(uname -s)" in
    linux:Linux|mac:Darwin) ;;
    *) exit 1 ;;
esac
umask 077
export CARGO_INCREMENTAL=0
export CARGO_TARGET_DIR="$fixture/target" RAGON_REQUIRE_CHROME=1 CARGO_BUILD_JOBS=4
copy_source .gitmodules dreamference ragon-rs ragon-code-rs codex-patches contracts || exit 1
cd "$fixture/source" || exit 1
python3 - "$fixture/export" > "$RUN_EVIDENCE/export.log" 2>&1 <<'PY' || exit 1
import importlib.util
import subprocess
import sys
from pathlib import Path

# Reuse the release exporter without importing unrelated runner dependencies.
path = Path("dreamference/runner/codex_branded_builder.py").resolve()
spec = importlib.util.spec_from_file_location("builder", path)
builder = importlib.util.module_from_spec(spec)
spec.loader.exec_module(builder)
pin = builder.CODEX_LOCKFILE_COMMIT
upstream = Path(sys.argv[1]).with_name("upstream")
subprocess.run(["git", "init", "-q", upstream], check=True)
url = subprocess.check_output(
    ["git", "config", "-f", ".gitmodules", "--get", "submodule.codex.url"], text=True
).strip()
subprocess.run(
    ["git", "-C", upstream, "-c", "fetch.fsckObjects=true", "fetch", "--depth=1", url, pin],
    check=True,
)
fetched = subprocess.check_output(["git", "-C", upstream, "rev-parse", "FETCH_HEAD"], text=True)
if fetched.strip() != pin:
    sys.exit("Fetched source does not match the release pin")
subprocess.run(["git", "-C", upstream, "checkout", "-q", "--detach", pin], check=True)
builder.CODEX_SUBMODULE_DIR = str(upstream)
if not builder.CodexBrandedBuilder.prepare_source(sys.argv[1]):
    sys.exit("Could not prepare the release Rust export")
PY

manifest="$fixture/export/codex-rs/Cargo.toml"
run_case() {
    local test=$1
    local log="$RUN_EVIDENCE/${test##*::}.log"
    cargo test --release -p ragon-browser --manifest-path "$manifest" --lib "$test" -- --exact > "$log" 2>&1 || return 1
    expect_cargo_pass "$log" "$test"
}
run_case status::tests::a_damaged_airgap_layers_switch_is_named_in_the_status || exit 1
if [[ $RUN_PLATFORM == mac ]]; then
    run_case clean::tests::the_air_gap_leaves_no_browser_on_a_mac_with_the_airgap_layers_on || exit 1
fi
smoke() {
    local log="$RUN_EVIDENCE/$1.log"
    cargo test --release -p ragon-browser --manifest-path "$manifest" --test real_chromium_smoke "$1" -- --exact \
        > "$log" 2>&1 || return 1
    expect_cargo_pass "$log" "$1"
}
smoke a_real_chromium_starts_with_its_background_traffic_off || exit 1
smoke a_real_chromium_with_its_background_traffic_off_asks_for_no_host || exit 1
smoke the_air_gap_ends_a_real_chromium_that_no_call_is_using || exit 1
if [[ $RUN_PLATFORM == linux ]]; then
    smoke the_air_gap_keeps_a_real_contained_chromium_on_this_computer || exit 1
fi
finish_run
