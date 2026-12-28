#!/usr/bin/env bash
# est_minutes=3 needs=none platform=spark,linux scope=shared tools=python3.11
# covers: The public_names entry on an installed build: ragon-name is there and claims, updates and releases a name; the refusals ask nobody.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 809 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
printf '%s\n' 'Not shown: the public_web entry (it waits for #515), a real name service with TLS, macOS and Windows.'
[[ $RUN_PLATFORM == spark || $RUN_PLATFORM == linux ]]
require_kit || exit 1
prepare_run_python

# The command looks for the installed build below the home folder: a private one, so no setting of this box counts.
home=$fixture/home
config=$home/.config/dreamference/config.toml
state=$home/.config/dreamference/name
requests=$RUN_EVIDENCE/requests.jsonl
mkdir -p "$home/.config/dreamference" "$home/.local/share/dreamference"
ln -s "$RUN_KIT" "$home/.local/share/dreamference/ragon"
: > "$requests"

# A stand-in for the name service, on loopback only. It keeps what it was asked.
service_pid=
cleanup_run() {
    [[ -z $service_pid ]] || kill "$service_pid"
}
python3 - "$fixture/port" "$requests" > "$RUN_EVIDENCE/service.log" 2>&1 <<'PYTHON' &
import json
import os
import sys
from http.server import BaseHTTPRequestHandler, HTTPServer

port_file, requests = sys.argv[1:]


class Service(BaseHTTPRequestHandler):
    def do_POST(self):
        asked = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        with open(requests, "a", encoding="utf-8") as log:
            log.write(json.dumps({"path": self.path, **asked}) + "\n")
        body = json.dumps({"ok": True, "fqdn": "run809.names.test"}).encode()
        self.send_response(200)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)


server = HTTPServer(("127.0.0.1", 0), Service)
with open(port_file + ".new", "w", encoding="utf-8") as out:
    out.write(str(server.server_port))
os.rename(port_file + ".new", port_file)
server.serve_forever()
PYTHON
service_pid=$!
for _ in {1..50}; do
    [[ ! -s $fixture/port ]] || break
    sleep 0.2
done
service=http://127.0.0.1:$(cat "$fixture/port")

fail() {
    printf 'FAILED: %s\n' "$1"
    exit 1
}

# name STEP EXIT TEXT ARGUMENT...: one `ragon-admin web public name` command, its exit code and what it has to say.
airgapped=off
name() {
    local step=$1 want=$2 text=$3 rc=0
    shift 3
    local log=$RUN_EVIDENCE/$step.log
    (cd "$home" && env -i HOME="$home" PATH="$PATH" TMPDIR="$fixture" LANG=C.UTF-8 PYTHONPATH="$RUN_REPO" \
        PYTHONDONTWRITEBYTECODE=1 DREAMFERENCE_RAGON_AIRGAPPED="$airgapped" \
        python3 -c 'import sys; from dreamference.cli import main; sys.exit(main())' web public name "$@") \
        > "$log" 2>&1 || rc=$?
    printf '== %s (exit %s)\n' "$step" "$rc"
    cat "$log"
    [[ $rc == "$want" ]] || fail "$step: exit $rc, expected $want"
    grep -Fq -- "$text" "$log" || fail "$step: it does not say: $text"
    if grep -Fq Traceback "$log"; then fail "$step: a traceback"; fi
}
asked() {
    local count
    count=$(wc -l < "$requests")
    [[ $((count)) == "$1" ]] || fail "the service was asked $((count)) times, expected $1"
}
off='are not turned on in this release'
claim=(claim run809 --address 198.51.100.7)

# Every check runs before the verdict, so a build with one fault shows the others too.
faults=0
check() {
    ("$@") || faults=$((faults + 1))
}

switch_off() {
    rm -f "$config"
    name no-config 1 "$off" "${claim[@]}" --service "$service"
    printf '[features]\npublic_names = "true"\n' > "$config"
    name wrong-type 1 "$off" "${claim[@]}" --service "$service"
    asked 0
}
# #2136: one byte that is not UTF-8 ended the command with a traceback.
unreadable_config() {
    printf '[features]\npublic_names = true\n# \xff\n' > "$config"
    name not-utf8 1 "$off" "${claim[@]}" --service "$service"
    asked 0
}
switch_on() {
    printf '[features]\npublic_names = true\n' > "$config"
}
air_gap() {
    switch_on
    airgapped=on
    name airgapped 1 'The name service is not used while /airgapped is on' "${claim[@]}" --service "$service"
    asked 0
}
# #2135: the installed build had no ragon-name, so every command said it is not installed.
no_service() {
    switch_on
    name no-service 1 'no name service address is set' "${claim[@]}"
    asked 0
}
round_trip() {
    switch_on
    name claim 0 'Claimed run809.names.test.' "${claim[@]}" --service "$service"
    grep -Fq 'Names are public' "$RUN_EVIDENCE/claim.log" || fail 'claim: no word that names are public'
    [[ $(stat -c %a "$state/name-key") == 600 ]] || fail 'the name key is readable by others'
    name update 0 'Updated run809 to 198.51.100.8.' update --address 198.51.100.8 --service "$service"
    # Giving a name back works with the switch off too.
    rm -f "$config"
    name release 0 'Released run809.' release --service "$service"
    [[ ! -e $state/name.json ]] || fail 'the released name is still on record'
    python3 - "$requests" <<'PYTHON'
import json
import sys

asked = [json.loads(line) for line in open(sys.argv[1], encoding="utf-8")]
seen = [(a["path"], a["name"], a.get("address")) for a in asked]
assert seen == [
    ("/v1/claim", "run809", "198.51.100.7"),
    ("/v1/update", "run809", "198.51.100.8"),
    ("/v1/release", "run809", None),
], seen
assert all(a["signature"] for a in asked), "a request is not signed"
PYTHON
}
for part in switch_off unreadable_config air_gap no_service round_trip; do
    check "$part"
done
[[ $faults == 0 ]] || fail "$faults of 5 parts"
finish_run
