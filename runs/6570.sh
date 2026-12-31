#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux scope=shared kit=none tools=haproxy,python3.11
# covers: The cap test of the real HAProxy takes the refusal of one connection too many whenever it arrives.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6570 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
require_linux
prepare_run_python
mkdir "$fixture/plugin"
# Waits after each connect and then reads the socket's error, so the refusal always arrives while connecting.
cat > "$fixture/plugin/late_connect.py" <<'PY'
import socket
import time

_connect = socket.socket.connect


def connect(self, address):
    _connect(self, address)
    time.sleep(0.05)
    if self.family in (socket.AF_INET, socket.AF_INET6):
        error = self.getsockopt(socket.SOL_SOCKET, socket.SO_ERROR)
        if error:
            raise OSError(error, "the refusal arrived while connecting")


socket.socket.connect = connect
PY
export RAGON_REQUIRE_HAPROXY=1
cd "$RUN_REPO"
suite=tests/test_remote_public_route_real_haproxy.py::test_both_listeners_share_a_cap_of_fifty_connections
run_pytest 2 "$suite"
# run_pytest sets PYTHONPATH to the source alone; the start-up file adds the plugin's folder.
site=$(python3 -c 'import site; print(site.getsitepackages()[0])')
printf '%s\n' "$fixture/plugin" > "$site/late_connect.pth"
run_pytest 2 -p late_connect "$suite"
finish_run
