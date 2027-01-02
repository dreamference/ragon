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

# Each module in a container of its own, side by side. By number: a case that is gone cannot pass
# unnoticed, and one that is skipped is no pass.
declare -A least=([test_outside_wall]=22 [test_outside_wall_more]=122) running=()
for module in "${!least[@]}"; do
    container "$python" -B -m pytest -q -rFEs --tb=short -p no:cacheprovider \
        "tests/$module.py" >"$scratch/$module.log" 2>&1 &
    running[$module]=$!
done
good=yes
for module in "${!least[@]}"; do
    wait "${running[$module]}" || good=no
    tail -n 60 "$scratch/$module.log"
    summary=$(tail -n 1 "$scratch/$module.log")
    if ! [[ $summary =~ ^([0-9]+)\ passed(,\ [0-9]+\ warnings?)?\ in ]] ||
        ((BASH_REMATCH[1] < least[$module])); then
        echo "$module: not every case ran and passed: $summary" >&2
        good=no
    fi
done
[[ $good == yes ]] || exit 1
result=PASS
