#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux scope=shared kit=none tools=awk
# Check the runner configuration in the supplied source. RUN_5089_HOSTED=1 also asks for the green
# dry run of that same head, which must exist, and runs its preflight (15 minutes, a throwaway guest).
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5089 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

workflow="$RUN_REPO/.github/workflows/release-dry-run.yml"
if ! awk '
    /^  [A-Za-z0-9_-]+:[[:space:]]*$/ { job = ($1 == "codex-tests:"); step = 0 }
    /^      - / { step = job && $0 == "      - name: Codex\047s tests on the patched tree" }
    step && /^        run:/ {
        runs++
        if ($0 == "        run: ragon-admin codex test --jobs 2 --test-threads 4 --memory-max 14G")
            matches++
    }
    END { exit !(runs == 1 && matches == 1) }
' "$workflow"; then
    echo 'The hosted Codex test step must use two build jobs, four test threads and a 14G cap.' >&2
    exit 1
fi
if [[ ${RUN_5089_HOSTED:-0} != 1 ]]; then
    finish_run
    exit 0
fi

source "$RUN_REPO/runs/ci-result.bash" || exit 1
for tool in git curl python3; do
    command -v "$tool" >/dev/null || block_run "$tool is unavailable"
done

export CHECK_CI_HEAD="$RUN_HEAD" CHECK_CI_BRANCH="${CHECK_CI_BRANCH:-next/0.9.12}" CHECK_CI_GREEN=1 CHECK_CI_DISPATCH=0
check_ci release-dry-run.yml 6209257db053dc9794a5593d91d6d0230417858a \
    'build / test|Install the programs the remote tests run|Test' \
    "codex-tests|Codex's tests on the patched tree" \
    'e2e-remote|Pairing and revocation against the installed Linux node' \
    'rust-lint / lint-watchdog|Clippy (ragon-rs/watchdog)' \
    'search-service-conformance / conformance|Run the live sidecar gate' \
    'launcher-macos / launcher' 'desk-macos / desk' \
    --source '.github/workflows/release-build.yml#test#Test|RAGON_REQUIRE_SSHD_CONTAINER: "1"' \
    '.github/workflows/release-build.yml#test#Test|python -m pytest tests/' \
    ".github/workflows/release-dry-run.yml#codex-tests#Codex's tests on the patched tree|ragon-admin codex test" || exit 1

[[ -n ${RUN_BUILD_REPO:-} ]] ||
    block_run 'set RUN_BUILD_REPO to the source checkout of RUN_HEAD'
build_head=$(git -C "$RUN_BUILD_REPO" rev-parse --verify HEAD) || exit 1
[[ "$build_head" == "$RUN_HEAD" ]] || { echo 'Preflight checkout does not match the hosted head'; exit 1; }
[[ -z $(git -C "$RUN_BUILD_REPO" status --porcelain --untracked-files=no) ]] ||
    { echo 'Preflight checkout has tracked modifications'; exit 1; }
require_throwaway_vm || block_run 'the real sshd preflight needs a throwaway Linux guest'
command -v docker >/dev/null || block_run 'Docker is unavailable'
docker info >/dev/null 2>&1 || block_run 'the guest needs a working Docker daemon'

mkdir "$fixture/home"
export HOME="$fixture/home"
cd "$RUN_BUILD_REPO"
prepare_run_python
export RAGON_SSHD_CONTAINER_TESTS=1 RAGON_REQUIRE_SSHD_CONTAINER=1
push=tests/test_node_pairing.py::test_node_push_with
run_pytest 5 \
    tests/test_primary_door.py::test_node_primary_pins_a_primary_whose_model_port_is_closed \
    "${push}_a_one_time_password_is_interrupted_and_retried_on_a_real_sshd" \
    "${push}_an_existing_key_on_a_real_sshd_leaves_only_the_locked_key_added" \
    tests/test_codex_test_runner.py::test_every_ragon_test_program_with_a_main_of_its_own_answers_nextests_listing \
    tests/test_launcher_macos_workflow.py::test_the_time_limit_leaves_room_for_a_build_without_a_cache
finish_run
