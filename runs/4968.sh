#!/usr/bin/env bash
# Tracker #4968: the built-program tests, with a built ragon required, never skipped.
# Fixture: a built ragon (RAGON_BIN, else what CodexBrandedBuilder installed), Firefox and
# geckodriver on PATH (the release build's step "Test that ragon browser pair pairs with a real
# Firefox" names the pinned downloads). Scanned-page OCR, Homebrew and Scoop run only in their
# lanes: "ragon" of release-build.yml, "build" of build-clients.yml on macOS, "checks" of
# windows.yml.
# est_minutes=5
set -u
cd "$(dirname "$0")/.."
result=FAIL
python="${PYTHON:-python}"
ragon="${RAGON_BIN:-}"
if [[ -z "$ragon" ]]; then
    bin="$("$python" -c 'from dreamference.runner.codex_branded_builder import CodexBrandedBuilder as B; print(B.executable_path())')" \
        && ragon="$(dirname "$bin")/ragon"
fi
if [[ -x "$ragon" ]]; then
    RAGON_BIN="$ragon" RAGON_E2E_RAGON="$ragon" RAGON_REQUIRE_BUILT=1 RAGON_REQUIRE_FIREFOX=1 \
        "$python" -m pytest -q -rs -p no:cacheprovider \
        tests/test_ci_built_program_lanes.py \
        tests/test_ragon_commands_built.py \
        "tests/test_firefox_extension_idle.py::test_the_pair_command_pairs_with_a_real_firefox" \
        "tests/test_adapters.py::test_the_command_installs_a_third_party_adapter_only_once_its_name_is_typed" \
        && result=PASS
else
    echo "no built ragon: set RAGON_BIN" >&2
fi
echo "RUN-RESULT issue=4968 result=$result platform=$(uname -s)-$(uname -m) head=$(git rev-parse HEAD 2>/dev/null || echo unknown) needs=none"
[[ "$result" == PASS ]]
