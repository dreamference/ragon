#!/usr/bin/env bash
# est_minutes=3
# Supply the accepted Answer kit directory (kit/, runner/, check/, RUN.md).
# Apply dispatch.patch with patch -p1 in a private copy for independent review.
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && pwd)
source_dir=${1:-/mnt/ragon-store/work/rel12-eng-set-ans-8/seal}
head=$(git -C "$root" rev-parse HEAD)
platform=$(uname -sm | tr ' ' '-')
stage=
finish() {
    code=$?
    if [[ -n $stage ]]; then
        chmod -R u+w "$stage"
        rm -rf -- "$stage"
    fi
    result=FAIL
    if [[ $code == 0 ]]; then result=PASS; fi
    printf 'RUN-RESULT issue=4316 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
    if [[ $code != 0 ]]; then exit 1; fi
}
trap finish EXIT
source_dir=$(cd "$source_dir" && pwd)
stage=$(mktemp -d)
mkdir "$stage/check"
cp -R "$source_dir/kit" "$source_dir/runner" "$source_dir/RUN.md" "$stage/"
# The published kit is read-only. Only the private runner is patched.
chmod -R u+w "$stage/runner"
cd "$stage"
printf '%s  %s\n' \
    39d527195f6cc018a4501c9fc7c8b4876a02cc3ddee76be7b191c334dfe71999 kit/MANIFEST \
    23ab0823a6d96b4c7eb7c17c8271b29ff766e58eddcc5e69181ebbfaf746094d runner/SUMS | sha256sum --quiet -c -
(cd kit && sha256sum --quiet -c MANIFEST)
(cd runner && sha256sum --quiet -c SUMS)
patch --batch --forward --fuzz=0 -p1 < "$root/runs/4316/dispatch.patch"
(cd runner && sha256sum --quiet -c SUMS)
cp "$source_dir/check/"{fixtures,test_booking_and_cli,test_review_day,test_answer10,test_restart13}.py check/
cp "$root/runs/4316/handback_checks.py" check/test_handback.py
export PYTHONDONTWRITEBYTECODE=1
python3 -B -m pytest -q -p no:cacheprovider \
    check/test_handback.py \
    check/test_booking_and_cli.py::test_booking_requires_two_live_observations \
    check/test_booking_and_cli.py::test_run_job_health_observation \
    check/test_review_day.py::test_changed_booking_closes_day_before_the_next_start \
    check/test_answer10.py::test_quiet_wait_before_optional_start \
    check/test_restart13.py::test_restore_words
