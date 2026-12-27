#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux scope=shared kit=none
# Checks runs/4316/dispatch.patch on a private copy of the accepted answer kit: the checks must fail
# without the patch and pass with it. Argument: the kit's folder (kit/, runner/, check/, RUN.md).
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && pwd)
source_dir=${1:-/mnt/ragon-store/work/rel12-eng-set-ans-8/ready-12a}
head=${RUN_HEAD:-$(git -C "$root" rev-parse HEAD)}
platform=${RUN_PLATFORM:-linux}
stage=
finish() {
    code=$?
    if [[ -n $stage ]]; then chmod -R u+w "$stage"; rm -rf -- "$stage"; fi
    result=FAIL
    if [[ $code == 0 ]]; then result=PASS; fi
    printf 'RUN-RESULT issue=4316 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
    if [[ $code != 0 ]]; then exit 1; fi
}
trap finish EXIT
stage=$(mktemp -d)
mkdir -p "$stage/before/check"
cp -R "$source_dir/kit" "$source_dir/runner" "$source_dir/RUN.md" "$stage/before/"
cp "$source_dir"/check/*.py "$source_dir"/check/*.json "$stage/before/check/"
chmod -R u+w "$stage"
cp "$root/runs/4316/dispatch_checks.py" "$stage/before/check/test_dispatch.py"
sums() { (cd kit && sha256sum --quiet -c MANIFEST) && (cd runner && sha256sum --quiet -c SUMS); }
cd "$stage/before"
printf '%s  %s\n' \
    6a41fc1faf3229f32de43c42ae4d614d30c1aa2c7fefed3ffd356d378a3b283e kit/MANIFEST \
    2f08c2a367badfedcd5be7672ce12ddee40c5dfca7ed9a0d4961cd17ef8b5c95 runner/SUMS | sha256sum --quiet -c -
sums
cp -R . ../after
cd ../after
patch --batch --forward --fuzz=0 -p1 < "$root/runs/4316/dispatch.patch"
sums
cd ..

# Four independent parts side by side; each writes its own log and exit code.
part() {
    local name=$1 tree=$2 code=0
    shift 2
    (cd "$tree" && python3 -B -m pytest -q -p no:cacheprovider "$@") > "$name.log" 2>&1 || code=$?
    echo "$code" > "$name.code"
}
part unpatched before check/test_dispatch.py &
part dispatch after check/test_dispatch.py &
part mutants after check/test_mutants.py &
# The two cases left out read the speed series' own kit, which this script does not need.
part driver after check/test_booking_and_cli.py check/test_review_day.py check/test_answer10.py \
    --deselect "check/test_review_day.py::test_second_pair_speed_prerequisite" \
    --deselect "check/test_answer10.py::test_speed_word_needs_matching_source" &
wait
for name in unpatched dispatch mutants driver; do
    echo "== $name: exit $(cat "$name.code")"
    grep -E '^(FAILED|ERROR)|passed|failed|error' "$name.log" | tail -n 15 || true
done
# Without the patch exactly the late starts of the fault go through: six cases, all named "late".
[[ $(cat unpatched.code) == 1 ]]
[[ $(grep -c '^FAILED .*test_late_' unpatched.log) == 6 && $(grep -c '^FAILED' unpatched.log) == 6 ]]
[[ $(cat dispatch.code mutants.code driver.code | tr -d '\n') == 000 ]]
