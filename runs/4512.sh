#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux scope=platform-specific:linux kit=none
# A node whose root helper is installed: a `sudo` that records each call and answers from another
# authority stands first on PATH. The door a test starts as a child process must never reach it.
set -euo pipefail

export RUN_REPO=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd -P)}
export RUN_ISSUE=4512
export RUN_HEAD=${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}
export RUN_PLATFORM=${RUN_PLATFORM:-linux}
export RUN_EVIDENCE=${RUN_EVIDENCE:-$(mktemp -d)}
source "$RUN_REPO/runs/common.bash"
start_run 4512 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'

cd "$RUN_REPO"
[[ $(git rev-parse HEAD) == "$RUN_HEAD" && $(uname -s) == Linux && $RUN_PLATFORM == linux ]]
python=${PYTHON:-${RUN_PYTHON:-"$PWD/.venv/bin/python"}}
export PYTHONDONTWRITEBYTECODE=1
mkdir "$fixture/bin" "$fixture/home"
calls=$RUN_EVIDENCE/sudo-calls.log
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
run sudo -n /usr/local/sbin/ragon-node-root cluster-ca init | grep 'BEGIN CERTIFICATE' > /dev/null
[[ $(wc -l < "$calls") -eq 1 ]]
: > "$calls"

status=0
run "$python" -m pytest -p no:cacheprovider --basetemp="$fixture/pytest" --junitxml="$RUN_EVIDENCE/4512.xml" -q \
    tests/test_primary_door.py::test_node_primary_pins_a_primary_whose_model_port_is_closed \
    || status=$?
printf 'calls of the root helper: %s\n' "$(wc -l < "$calls")"
cat "$calls"
[[ "$status" -eq 0 && ! -s "$calls" ]]
# A skipped case is no proof.
"$python" - "$RUN_EVIDENCE/4512.xml" <<'PY'
import sys
from xml.etree import ElementTree

cases = list(ElementTree.parse(sys.argv[1]).iter("testcase"))
bad = [case.get("name") for case in cases if len(case.findall("skipped")) != 0]
if len(cases) != 2 or bad:
    sys.exit(f"expected two cases that ran, got {len(cases)}, skipped {bad}")
PY
finish_run
