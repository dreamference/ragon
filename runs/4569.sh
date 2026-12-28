#!/usr/bin/env bash
# est_minutes=25 needs=none platform=linux scope=platform-specific kit=none
# covers: the Linux half: #4029, and that the stand-in engine of #3016 is not serial. It does not cover the
# desktop notice test of #3016 on native Windows x64 (bug #3016 was red there only): that run is separate.
# Issue #4569 (rows #3016 and #4029): the stand-in engine of the desktop notice tests answers beside an
# idle connection, and the test that builds the real wheel writes nothing into the checkout. The tests make
# their own fixtures. RUN_REPO is a checkout at RUN_HEAD (default: this one). EXPORT may name a codex-rs
# export of the same head; without it the script makes one (needs codex/ and Python 3.11). With EXPORT,
# RUSTY_V8_ARCHIVE and RUSTY_V8_SRC_BINDING_PATH name the prebuilt V8.
set -euo pipefail
RUN_REPO=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd -P)}
RUN_HEAD=${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}
RUN_PLATFORM=${RUN_PLATFORM:-linux}
export PATH="$PATH:$HOME/.cargo/bin"
fixture=$(mktemp -d "${TMPDIR:-/tmp}/ragon-run-4569.XXXXXX")
finish() {
    local rc=$? result=PASS
    rm -rf -- "$fixture"
    if [[ $rc != 0 ]]; then result=FAIL; rc=1; fi
    printf 'RUN-RESULT issue=4569 result=%s platform=%s head=%s needs=none\n' "$result" "$RUN_PLATFORM" "$RUN_HEAD"
    exit "$rc"
}
trap finish EXIT
RUN_EVIDENCE=${RUN_EVIDENCE:-$fixture/evidence}
mkdir -p "$RUN_EVIDENCE"
# #4029
(cd "$RUN_REPO" && PYTHONDONTWRITEBYTECODE=1 "${RUN_PYTHON:-python3}" -m pytest -q -p no:cacheprovider \
    tests/test_release_install.py::test_the_real_wheel_is_built_without_writing_into_the_checkout) 2>&1 |
    tee "$RUN_EVIDENCE/wheel.log"
grep -Eq '(^|[^0-9])1 passed' "$RUN_EVIDENCE/wheel.log"
# #3016
if [[ -z ${EXPORT:-} ]]; then
    # The export and the pinned prebuilt V8, as the release build makes them.
    HOME="$fixture" PYTHONPATH="$RUN_REPO" PYTHONDONTWRITEBYTECODE=1 "${RUN_PYTHON:-python3}" - "$fixture" <<'PY'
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
cmp "$RUN_REPO/ragon-rs/src/update.rs" "$EXPORT/ragon/src/update.rs"
export CARGO_PROFILE_RELEASE_DEBUG=none CARGO_PROFILE_RELEASE_STRIP=debuginfo
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$fixture/target}" CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-8}"
cd "$EXPORT"
tests=(
    the_stand_in_engine_answers_while_an_earlier_connection_is_idle
    the_desktop_notice_comes_from_a_native_node_that_advertises_nothing
)
cargo test --release -p ragon-launcher --lib -- --exact "${tests[@]/#/update::tests::}" 2>&1 |
    tee "$RUN_EVIDENCE/tests.log"
for name in "${tests[@]}"; do
    grep -Fxq "test update::tests::$name ... ok" "$RUN_EVIDENCE/tests.log"
done
