#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux scope=platform-specific:linux
# The wall around a suite of the release check (scripts/outside_wall.py): both test modules with their
# administrator cases. Everything runs in containers of this script's own (bubblewrap) that have no
# network; the "outside" is a fixture. That each phase leaves the rules, mounts and name service as
# they were is a case too, and is shown for the container, not for the machine around it.
# RUN_PYTHON names a Python with pytest. A case that is skipped is a FAIL.
set -euo pipefail

root=$(cd "$(dirname "$0")/.." && pwd -P)
cd "$root"
head=$(git rev-parse HEAD 2>/dev/null || echo "${RAGON_RUN_HEAD:-unknown}")
result=FAIL
scratch=$(mktemp -d)
finish() {
    rm -rf -- "$scratch"
    printf 'RUN-RESULT issue=7275 result=%s platform=linux head=%s needs=none\n' "$result" "$head"
    [[ $result == PASS ]] || exit 1
}
trap finish EXIT

python=${RUN_PYTHON:-python3}
printf '127.0.0.1 localhost\n::1 localhost\n' >"$scratch/hosts"  # not every machine names it
parent=$(readlink /proc/self/ns/net)
container() {
    timeout 600 bwrap --unshare-all --die-with-parent --uid 0 --gid 0 \
        --cap-add CAP_NET_ADMIN --cap-add CAP_SYS_ADMIN \
        --cap-add CAP_NET_BIND_SERVICE --cap-add CAP_SETPCAP \
        --ro-bind / / --proc /proc --dev /dev --tmpfs /tmp --tmpfs /run --tmpfs /var/tmp \
        --ro-bind "$root" "$root" --ro-bind "$scratch/hosts" /etc/hosts \
        --dir /tmp/test-home --setenv HOME /tmp/test-home \
        --setenv TEST_WALL_PARENT_NET "$parent" --chdir "$root" "$@"
}

# The cases in containers of their own, side by side: a part and all that is not in it, so that none
# is left out. By number: a case that is gone cannot pass unnoticed, and a skipped one is no pass.
one='cannot_read or cut_off or ordinary'
two='port or machine or network'
parts=(
    "test_outside_wall|"
    "test_outside_wall_more|$one"
    "test_outside_wall_more|($two) and not ($one)"
    "test_outside_wall_more|not ($two) and not ($one)"
)
# The second module's floor includes all 15 missing-lock and proxy-exclusion cases.
declare -A least=([test_outside_wall]=22 [test_outside_wall_more]=141) passed=()
running=()
for at in "${!parts[@]}"; do
    container "$python" -B -m pytest -q -rFEs --tb=short -p no:cacheprovider \
        "tests/${parts[at]%%|*}.py" -k "${parts[at]#*|}" >"$scratch/$at.log" 2>&1 &
    running[at]=$!
done
good=yes
for at in "${!parts[@]}"; do
    wait "${running[at]}" || good=no
    tail -n 60 "$scratch/$at.log"
    summary=$(tail -n 1 "$scratch/$at.log")
    if [[ $summary =~ ^([0-9]+)\ passed(,\ [0-9]+\ (deselected|warnings?))*\ in ]]; then
        module=${parts[at]%%|*}
        passed[$module]=$((${passed[$module]:-0} + BASH_REMATCH[1]))
    else
        echo "${parts[at]}: not every case ran and passed: $summary" >&2
        good=no
    fi
done
for module in "${!least[@]}"; do
    echo "$module: ${passed[$module]:-0} cases passed"
    ((${passed[$module]:-0} >= least[$module])) || good=no
done
[[ $good == yes ]] || exit 1
result=PASS
