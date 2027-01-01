#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux scope=platform-specific:linux kit=none
# A node whose root helper is installed: a `sudo` that records each call and answers from another
# authority stands first on PATH. The door a test starts as a child process must never reach it.
set -euo pipefail

repo=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)}
head=${RUN_HEAD:-unknown}
platform=${RUN_PLATFORM:-linux}
fixture=
receipt() {
    local rc=$? result=FAIL
    if [[ -n "$fixture" ]]; then rm -rf -- "$fixture" || rc=1; fi
    if [[ "$rc" -eq 0 ]]; then result=PASS; fi
    printf 'RUN-RESULT issue=4512 result=%s platform=%s head=%s needs=none\n' \
        "$result" "$platform" "$head"
    if [[ "$rc" -ne 0 ]]; then exit 1; fi
}
trap receipt EXIT

cd "$repo"
actual=$(git rev-parse HEAD)
if [[ "$head" == unknown ]]; then head=$actual; fi
[[ "$actual" == "$head" && $(uname -s) == Linux ]]
python=${PYTHON:-"$PWD/.venv/bin/python"}
fixture=$(mktemp -d)
mkdir "$fixture/bin" "$fixture/home"
calls=$fixture/calls
run() { env -u DREAMFERENCE_VLLM_HOST HOME="$fixture/home" PATH="$fixture/bin:$PATH" "$@"; }

# The helper this source installs, kept in a folder of its own instead of the system's.
run "$python" -c 'import sys
from pathlib import Path
sys.path.insert(0, "tests")  # as pytest does: the tests import its conftest by name
from tests.test_cluster_certificates import Authority
Authority(Path(sys.argv[1]))' "$fixture/other"
cat > "$fixture/bin/sudo" <<SUDO
#!/bin/sh
printf '%s\n' "\$*" >> "$calls"
[ "\$1 \$2" = "-n /usr/local/sbin/ragon-node-root" ] || exit 1
shift 2
exec sh "$fixture/other/helper" "\$@"
SUDO
chmod 755 "$fixture/bin/sudo"

# The stand-in itself works: it answers with an authority and the call is recorded.
run sudo -n /usr/local/sbin/ragon-node-root cluster-ca init | grep -q 'BEGIN CERTIFICATE'
[[ $(wc -l < "$calls") -eq 1 ]]
: > "$calls"

status=0
run "$python" -m pytest --basetemp="$fixture/pytest" --junitxml="$fixture/result.xml" -q \
    tests/test_primary_door.py::test_node_primary_pins_a_primary_whose_model_port_is_closed \
    || status=$?
printf 'calls of the root helper: %s\n' "$(wc -l < "$calls")"
cat "$calls"
[[ "$status" -eq 0 && ! -s "$calls" ]]
# A skipped case is no proof.
"$python" - "$fixture/result.xml" <<'PY'
import sys
from xml.etree import ElementTree

cases = list(ElementTree.parse(sys.argv[1]).iter("testcase"))
bad = [case.get("name") for case in cases if len(case.findall("skipped")) != 0]
if len(cases) != 2 or bad:
    sys.exit(f"expected two cases that ran, got {len(cases)}, skipped {bad}")
PY
