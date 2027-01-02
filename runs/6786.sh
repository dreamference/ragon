#!/bin/bash
# Run script of #6786, its product part: the same release workflows and scripts serve 0.9.12 and a
# second version, and candidate trials require private repositories. The tests run the real steps
# and scripts with GitHub and the registry replaced,
# so nothing is dispatched, drafted or published.
# est_minutes=1
# needs=none (python3 with pytest and PyYAML, bash, jq)
#   bash runs/6786.sh      PYTHON names another interpreter
set -u
cd "$(dirname "$0")/.." || exit 1
platform="$(uname -s | tr '[:upper:]' '[:lower:]')"
[ "$platform" = darwin ] && platform=mac
head="$(git rev-parse HEAD 2>/dev/null || echo "${RAGON_RUN_HEAD:-unknown}")"
result=PASS
log="$("${PYTHON:-python3}" -m pytest -v -p no:cacheprovider tests/test_release_promotion.py \
    tests/test_promotion_checksums.py tests/test_workflow_concurrency.py 2>&1)" || result=FAIL
printf '%s\n' "$log" | tail -n 15
# By name, so a test that is gone, renamed or skipped cannot pass unnoticed.
for name in 'test_the_same_verifier_serves_a_version[draft-0.9.13]' \
    'test_candidate_jobs_require_the_privacy_check_before_building' \
    'test_candidate_trial_upload_requires_a_passed_privacy_check[True-cancelled-true-False]' \
    'test_ordinary_candidate_keeps_the_base_jobs_and_permissions' \
    'test_stable_publishers_hold_one_lock' \
    'test_second_stable_publisher_cannot_move_latest_back[True]' \
    'test_second_stable_publisher_cannot_move_latest_back[False]' \
    'test_ordinary_inventory_uses_the_closest_lower_stable_version' \
    'test_the_same_verifier_serves_a_version[published-0.9.13]' \
    'test_the_same_publish_step_names_a_version[0.9.13]' \
    'test_the_same_engine_step_tags_a_version[0.9.13]' \
    'test_the_same_candidate_workflow_identifies_a_version[0.9.13]' \
    'test_the_stage_step_misses_no_file_of_the_last_release[0.9.13-None-True]' \
    'test_promotion_refuses_a_version_the_commit_does_not_pin[0.9.12-0.9.13-False]' \
    'test_an_older_version_never_takes_the_stable_channel[0.9.12-v0.9.13---latest=false]' \
    'test_an_unknown_stable_release_stops_the_publish_step[]' \
    'test_a_newer_release_is_not_the_one_before_a_candidate[0.9.12-v0.9.13]' \
    'test_platform_signing_before_the_candidate_is_sealed[False-0.9.13]' \
    'test_candidate_collects_only_the_approved_signed_plugin[approved]' \
    'test_marketplace_smokes_the_approved_input_on_each_platform_before_upload' \
    'test_marketplace_checks_the_separately_approved_signed_zip[approved]' \
    'test_marketplace_checks_the_separately_approved_signed_zip[changed]' \
    'test_interrupted_digest_publication[0]' \
    'test_interrupted_digest_publication[1]' \
    'test_separate_promotion_requires_exact_amd_install[head]' \
    'test_separate_promotion_package_checks[0.9.13-success-False-True]' \
    'test_legacy_dispatch_keeps_the_base_jobs_rights_and_steps' \
    'test_legacy_promotion_keeps_the_carried_jobs_rights_and_steps' \
    'test_promotions_of_different_versions_take_turns'; do
    case "$log" in *"$name PASSED"*) ;; *) echo "not green: $name"; result=FAIL ;; esac
done
echo "RUN-RESULT issue=6786 result=$result platform=$platform head=$head needs=none"
[ "$result" = PASS ]
