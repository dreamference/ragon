#!/usr/bin/env bash
# est_minutes=15 needs=none platform=linux scope=shared hosted=true
# The local preflight uses RUN_KIT at RUN_HEAD. Hosted lanes must all use that same head.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
source "$RUN_REPO/runs/ci-result.bash" || exit 1
start_run 4968 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
# Exercise the native socket-path regression with a supplied built launcher.
# The default invocation checks the package's complete hosted and native evidence.
if [[ ${1:-} == --native-firefox ]]; then
    cd "$RUN_REPO"
    [[ $(git rev-parse HEAD) == "$RUN_HEAD" && -x ${RAGON_BIN:-} ]] || {
        printf '%s\n' 'Use a checkout at RUN_HEAD and set RAGON_BIN to a built launcher'
        exit 1
    }
    mkdir "$fixture/home"
    export HOME="$fixture/home"
    if [[ -z ${RUN_PYTHON:-} ]]; then
        prepare_run_python
    fi
    export RAGON_REQUIRE_BUILT=1 RAGON_REQUIRE_FIREFOX=1
    run_pytest 1 tests/test_firefox_extension_idle.py::test_the_pair_command_pairs_with_a_real_firefox
    finish_run
    exit 0
fi
[[ -n ${RUN_CI_BRANCH:-} ]] || block_run 'set RUN_CI_BRANCH to the accepted hosted release ref'
for tool in git curl python3; do
    command -v "$tool" >/dev/null || block_run "$tool is unavailable"
done

export CHECK_CI_HEAD="$RUN_HEAD" CHECK_CI_BRANCH="$RUN_CI_BRANCH" CHECK_CI_GREEN=0 CHECK_CI_DISPATCH=0
router='Test the code index router'
index='Test the local file index'
built="Test the built ragon's commands"
firefox='Test that ragon browser pair pairs with a real Firefox'
brew='Install this build with Homebrew from a stand-in release'
scoop='Install this build with Scoop from a stand-in release'
check_ci release-dry-run.yml 73ba3cccab62652f48232b4efb6d9427057d9fd0 \
    'build / test|Test' \
    "build / ragon|$built|$firefox|$router|$index|Test adapters against the built ragon" \
    "build / ragon-clients / Homebrew install - aarch64-apple-darwin@macos-15|$brew" \
    "build / ragon-clients / Homebrew install - x86_64-apple-darwin@macos-15-intel|$brew" \
    "build / windows / Install and air gap - x86_64-pc-windows-msvc@windows-latest|$scoop" \
    "build / windows / Install and air gap - aarch64-pc-windows-msvc@windows-11-arm|$scoop" \
    --source ".github/workflows/release-build.yml#ragon#$built|RAGON_REQUIRE_BUILT=1" \
    ".github/workflows/release-build.yml#ragon#$firefox|RAGON_REQUIRE_FIREFOX=1" \
    ".github/workflows/release-build.yml#ragon#$router|RAGON_REQUIRE_INDEXERS=1" \
    ".github/workflows/release-build.yml#ragon#$index|RAGON_DOCS_OCR_DIR" \
    ".github/workflows/build-clients.yml#homebrew#$brew|brew install" \
    ".github/workflows/windows.yml#checks#$scoop|\$scoop install" || exit 1

[[ -n ${RUN_KIT:-} && -f $RUN_KIT/manifest.json ]] || block_run 'stage the built Linux kit'
for tool in firefox geckodriver; do
    command -v "$tool" >/dev/null || block_run "$tool is unavailable"
done
require_kit
ragon=$(linux_launcher) || block_run 'the Linux kit needs its built ragon'

mkdir "$fixture/home"
export HOME="$fixture/home"
cd "$RUN_REPO"
prepare_run_python
export RAGON_BIN="$ragon" RAGON_E2E_RAGON="$ragon" RAGON_REQUIRE_BUILT=1 RAGON_REQUIRE_FIREFOX=1
run_pytest 5 \
    tests/test_ragon_commands_built.py::test_ide_install_dry_run_names_the_plan_and_runs_no_editor \
    tests/test_ragon_commands_built.py::test_ide_bridge_features_follow_the_users_opt_in \
    tests/test_ragon_commands_built.py::test_browser_status_test_attach_really_attaches \
    tests/test_firefox_extension_idle.py::test_the_pair_command_pairs_with_a_real_firefox \
    tests/test_adapters.py::test_the_command_installs_a_third_party_adapter_only_once_its_name_is_typed
finish_run
