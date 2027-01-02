#!/usr/bin/env bash
# est_minutes=3 needs=docker platform=linux scope=shared kit=local-searxng-image
set -euo pipefail

root=$(cd "$(dirname "$0")/.." && pwd -P)
cd "$root"
head=$(git rev-parse HEAD)
result=FAIL
container=
fixture=
scratch=$(mktemp -d)
finish() {
    if [[ -n $container ]]; then docker rm "$container" >/dev/null 2>&1 || true; fi
    # Only the node that this script started, by the id docker wrote for it.
    if [[ -s $scratch/node.id ]]; then
        command docker rm -f "$(<"$scratch/node.id")" >/dev/null || result=FAIL
    fi
    rm -rf -- "$scratch"
    if [[ -n $fixture ]]; then
        # The stock image has read-only directories. The exported fixture is ours.
        find "$fixture" -type d -exec chmod u+w {} + 2>/dev/null || true
        rm -rf -- "$fixture" || result=FAIL
    fi
    printf 'RUN-RESULT issue=7274 result=%s platform=linux head=%s needs=docker\n' "$result" "$head"
    [[ $result == PASS ]] || exit 1
}
trap finish EXIT

python=${RUN_PYTHON:-python3}
docker info >/dev/null 2>&1 || { echo "needs=docker: no docker daemon answers here" >&2; exit 1; }
if [[ -z ${RAGON_SEARCH_STANDIN_ROOTFS:-} ]]; then
    fixture=$(mktemp -d)
    image=$("$python" -c 'from dreamference.chat.searxng_sidecar import SEARXNG_IMAGE; print(SEARXNG_IMAGE)')
    container=$(docker create --network none --pull never "$image")
    mkdir -p "$fixture/rootfs"
    docker export "$container" | tar -xf - -C "$fixture/rootfs" --exclude=dev --exclude=proc --exclude=sys
    docker rm "$container" >/dev/null
    container=
    mkdir -p "$fixture/rootfs"/{dev,proc,proof,work}
    export RAGON_SEARCH_STANDIN_ROOTFS=$fixture/rootfs
fi

tested=0
bash -n .github/scripts/release_check_machine.sh
bwrap --unshare-net --unshare-pid --die-with-parent --ro-bind / / --dev /dev --proc /proc --tmpfs /tmp \
    --ro-bind "$RAGON_SEARCH_STANDIN_ROOTFS" "$RAGON_SEARCH_STANDIN_ROOTFS" --chdir "$root" \
    bash -c 'set -e; [[ $(ip -o link show | wc -l) == 1 ]]; exec "$@"' offline \
    "$python" -m pytest -p no:cacheprovider -q tests/test_real_services.py tests/test_search_standin.py || tested=$?

# The release machine's own start_search, as it stands in the script, with three changes: no
# network, no published port and no name, so that the node of this machine is not touched.
die() { echo "$*" >&2; exit 1; }
python3() {
    case $2 in
        *sidecar_network*) echo none ;;
        *) "$python" "$@" ;;
    esac
}
docker() {
    [[ $1 == run ]] || { command docker "$@"; return; }
    shift
    local args=(--cidfile "$scratch/node.id")
    while (($#)); do
        case $1 in
            --name | -p) shift 2 ;;
            --network) args+=(--network none); shift 2 ;;
            *) args+=("$1"); shift ;;
        esac
    done
    command docker run "${args[@]}"
}
# shellcheck disable=SC2034 # read by start_search
ROOT=$root RAGON_SIDECAR_LIVE_SEARCH_OK=recorded
source <(sed -n '/^start_search() {$/,/^}$/p' .github/scripts/release_check_machine.sh)
start_search >/dev/null
node=$(<"$scratch/node.id")
[[ $(docker inspect -f '{{.HostConfig.NetworkMode}}' "$node") == none ]]
timeout 120 grep -m1 -q 'Started worker-' < <(docker logs -f "$node" 2>&1) || {
    docker logs "$node" 2>&1
    die "the node did not start"
}
asked=0
PYTHONPATH=$root:$root/tests "$python" - "$node" <<'PY' || asked=$?
"""Ask the node every recorded question from inside its container: it has no network."""

import base64
import json
import subprocess
import sys
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

import sidecar_conformance as sc

from dreamference.chat.image_search_service import SearxngClient

GET = """
import base64, http.client, json, sys, time
for left in range(100, -1, -1):  # the worker says that it started just before its port listens
    node = http.client.HTTPConnection("127.0.0.1", 8080, timeout=30)
    try:
        node.connect()
        break
    except ConnectionRefusedError:
        if not left:
            raise
        time.sleep(0.1)
node.request("GET", sys.argv[1])
answer = node.getresponse()
body = base64.b64encode(answer.read()).decode()
print(json.dumps([answer.status, answer.getheaders(), body]))
"""
INSIDE = ["docker", "exec", sys.argv[1], "/usr/local/searxng/.venv/bin/python", "-c", GET]


class Relay(BaseHTTPRequestHandler):
    """Pass one GET to the node and its answer back, unchanged."""

    def do_GET(self):
        asked = subprocess.run([*INSIDE, self.path], capture_output=True, timeout=60, check=True)
        status, headers, body = json.loads(asked.stdout)
        raw = base64.b64decode(body)
        self.send_response_only(status)
        for name, value in headers:
            if name.lower() not in {"content-length", "transfer-encoding", "connection"}:
                self.send_header(name, value)
        self.send_header("Content-Length", str(len(raw)))
        self.end_headers()
        self.wfile.write(raw)

    def log_message(self, *_args):
        pass


bad = 0
with ThreadingHTTPServer((sc.LOOPBACK, 0), Relay) as server:
    threading.Thread(target=server.serve_forever, daemon=True).start()
    base = f"http://{sc.LOOPBACK}:{server.server_port}"
    sidecars = sc.load()["sidecars"]
    for case in sidecars["search"]["cases"]:
        try:
            slow = {**case, "timeout": 60}
            errors = sc.case_errors(case, *sc.recorded_search_request(base, "search", slow, {}))
        except Exception as why:
            errors = [repr(why)]
        bad += bool(errors)
        print("asked:", case["name"], errors or "ok")
    for case in sidecars["image"]["cases"]:
        if case["status"] != 200 or "body" not in case:
            continue
        for query in case["body"]["queries"]:
            try:
                found = len(SearxngClient(base).search_images(query))
            except Exception as why:
                found = repr(why)
            bad += found != 1
            print("asked: image,", query, found)
    server.shutdown()
sys.exit(bool(bad))
PY
docker logs "$node" >"$scratch/node.log" 2>&1
echo "--- log of the node"
cat "$scratch/node.log"
echo "--- end of the log"
PYTHONPATH=$root:$root/tests "$python" - "$scratch/node.log" <<'PY'
import sys
from pathlib import Path

from test_search_standin import foreign_hosts

log = Path(sys.argv[1]).read_text()
if "Started worker-" not in log:
    sys.exit("the log of the node is not there")
if hosts := foreign_hosts(log):
    sys.exit(f"the node names hosts outside this machine: {hosts}")
print("hosts outside this machine in the log: none")
PY
[[ $tested == 0 ]] || die "the tests failed"
[[ $asked == 0 ]] || die "the node did not answer every recorded question"
result=PASS
