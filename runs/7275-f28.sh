#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux scope=platform-specific:linux
# The wall around a suite of the release check (scripts/outside_wall.py): its tests with the
# administrator cases, and the ways round the wall that the tests do not try. Everything runs in
# containers of this script's own (bubblewrap) that have no network; the "outside" is a fixture.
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
    timeout 300 bwrap --unshare-all --die-with-parent --uid 0 --gid 0 \
        --cap-add CAP_NET_ADMIN --cap-add CAP_SYS_ADMIN \
        --cap-add CAP_NET_BIND_SERVICE --cap-add CAP_SETPCAP \
        --ro-bind / / --proc /proc --dev /dev --tmpfs /tmp --tmpfs /run \
        --ro-bind "$root" "$root" --ro-bind "$scratch/hosts" /etc/hosts \
        --dir /tmp/test-home --setenv HOME /tmp/test-home \
        --setenv TEST_WALL_PARENT_NET "$parent" --chdir "$root" "$@"
}

cat >"$scratch/doors.py" <<'PY'
"""The ways round the wall, each tried through the command."""

import contextlib
import json
import os
import select
import shutil
import signal
import socket
import struct
import subprocess
import sys
import tempfile
import threading
import traceback
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

from outside_wall_lab import OUTSIDE, PORT, PRIVATE, _answer, line, peer

WALL = Path.cwd() / "scripts" / "outside_wall.py"
LAB = Path.cwd() / "tests" / "outside_wall_lab.py"
NET = ("--allow-net", "10.77.0.0/24")
WORK = Path(tempfile.mkdtemp())
SHORT = "import socket,sys\ns=socket.socket(type=int(sys.argv[3]))\ns.settimeout(2)\n"
ASK = SHORT + """
try:
    s.connect((sys.argv[1], int(sys.argv[2])))
    s.send(b"x")
    print("got", s.recv(99))
except OSError as why:
    print(type(why).__name__)
"""
# One question of a given type, over UDP (2) or TCP (1); then a request to the address it gave.
LOOK = SHORT + """
q = bytes.fromhex(sys.argv[4])
s.connect((sys.argv[1], 53))
s.send(q if s.type == 2 else len(q).to_bytes(2, "big") + q)
try:
    a = s.recv(600)
    a = a if s.type == 2 else a[2:]
    print("code", a[3] & 15)
except OSError as why:
    print(type(why).__name__)
if sys.argv[2] != "0":
    with socket.socket() as t:
        t.settimeout(2)
        print("connect", t.connect_ex((socket.inet_ntoa(a[-4:]), int(sys.argv[2]))))
"""


def question(kind, *labels):
    name = b"".join(bytes([len(x)]) + x for x in labels) + b"\0"
    return (struct.pack("!HHHHHH", 7, 0x100, 1, 0, 0, 0) + name + struct.pack("!HH", kind, 1)).hex()


def wall(state, *args):
    command = [sys.executable, str(WALL), "--state", str(state), *map(str, args)]
    return subprocess.run(command, capture_output=True, text=True, timeout=60)


def up(name, *options, dns=PRIVATE):
    state = WORK / name
    done = wall(state, "up", "--dns", dns, *NET, *options)
    assert done.returncode == 0, done
    return state


def run(state, suite, *command):
    return wall(state, "run", "--suite", suite, "--", *command)


def py(state, suite, code, *args):
    return run(state, suite, sys.executable, "-c", code, *args)


def outside(state, suite):
    done = wall(state, "report", "--suite", suite)
    return json.loads(done.stdout)["outside"] if done.returncode == 0 else done.returncode


def expect(done, code, *words):
    assert done.returncode == code and all(w in done.stdout + done.stderr for w in words), done


def live(state, suite):
    code = "import time; print('ready', flush=True); time.sleep(60)"
    command = [sys.executable, str(WALL), "--state", str(state), "run", "--suite", suite, "--"]
    started = subprocess.Popen(
        [*command, sys.executable, "-c", code, f"left-{suite}"],
        stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True,
    )
    assert line(started) == "ready"
    return started


def a_name_from_the_network_forges_no_line():
    evil = question(16, b"evil\nsuite: other", b"test")
    expect(py(MAIN, "text", LOOK, PRIVATE, 0, 2, evil), 1, "code 5", "evil\\010suite\\058\\032other.test")
    assert outside(MAIN, "text") == ["evil\\010suite\\058\\032other.test"]


def a_broken_question_is_not_passed_on():
    expect(py(MAIN, "broken", LOOK, PRIVATE, 0, 2, "00"), 1, f"refused: {PRIVATE}")


def a_name_that_is_only_looked_up_is_told():
    for kind in (1, 28, 65):
        look = question(kind, b"look", b"test")
        expect(py(MAIN, f"look{kind}", LOOK, PRIVATE, 0, 2, look), 1, "code 0", "refused: look.test")


def a_name_without_an_address_is_told():
    state = up("silent", dns="10.77.0.9")
    expect(py(state, "c", LOOK, "10.77.0.9", 0, 2, question(1, b"Gone", b"test")), 1)
    assert outside(state, "c") == ["gone.test"]


def names_over_tcp_are_known():
    def serve():
        while True:
            with contextlib.suppress(OSError), server.accept()[0] as client:
                query = client.recv(600)[2:]
                client.sendall(len(_answer(query)).to_bytes(2, "big") + _answer(query))

    with socket.create_server(("127.0.0.1", 53)) as server:
        threading.Thread(target=serve, daemon=True).start()
        state = up("tcp", dns="127.0.0.1")
        web = question(1, b"web", b"test")
        expect(py(state, "c", LOOK, "127.0.0.1", PORT, 1, web), 1, "code 0", "connect 111")
        assert outside(state, "c") == ["web.test"]
        text = question(16, b"text", b"test")
        expect(py(state, "t", LOOK, "127.0.0.1", 0, 1, text), 1, "code 5", "refused: text.test")


def the_machine_answers_as_without_a_wall():
    def serve():
        while True:
            data, client = server.recvfrom(99)
            server.sendto(data + b"!", client)

    with socket.socket(type=socket.SOCK_DGRAM) as server:
        server.bind(("127.0.0.1", 4600))
        threading.Thread(target=serve, daemon=True).start()
        expect(py(MAIN, "udp", ASK, "127.0.0.1", 4600, 2), 0, "got b'x!'")
    for kind in (1, 2):
        expect(py(MAIN, f"closed{kind}", ASK, "127.0.0.1", 4601, kind), 0, "ConnectionRefusedError")
    expect(py(MAIN, "stub", ASK, "127.0.0.53", 53, 2), 1, "refused: 127.0.0.53")


def a_server_of_the_suite_hides_no_request():
    code = f"import socket\nkeep = socket.create_server(('', {PORT}))\n" + ASK
    expect(py(MAIN, "own", code, "127.0.0.1", PORT, 1), 0, "TimeoutError")  # its own, never accepted
    expect(py(MAIN, "own", code, OUTSIDE, PORT, 1), 1, "ConnectionRefusedError", OUTSIDE)


def another_protocol_is_told():
    code = f"""import socket
open("/proc/sys/net/ipv4/ping_group_range", "w").write("0 0")
s = socket.socket(type=socket.SOCK_DGRAM, proto=socket.IPPROTO_ICMP)
s.sendto(bytes([8, 0, 0, 0, 0, 0, 0, 0]), ("{OUTSIDE}", 0))"""
    expect(py(MAIN, "ping", code), 1, f"refused: {OUTSIDE}")


def a_service_socket_of_the_machine_is_closed():
    with socket.socket(socket.AF_UNIX) as service:
        service.bind("/run/service.sock")
        service.listen()
        code = "import socket; print(socket.socket(socket.AF_UNIX).connect_ex('/run/service.sock'))"
        expect(py(MAIN, "sock", code), 0, "111")
    code = f"import os; print(sorted(os.listdir('/proc'))[:2], os.listdir({str(MAIN)!r}))"
    expect(py(MAIN, "sees", code), 0, "['1', '2'] []")


def a_forwarded_container_network_is_behind_the_wall():
    script = f"""set -e; echo 1 >/proc/sys/net/ipv4/ip_forward
unshare --net sleep 30 & p=$!
until [[ $(readlink /proc/$p/ns/net) != $(readlink /proc/self/ns/net) ]]; do sleep 0.05; done
ip link add box type veth peer name inner netns $p; ip addr add 172.30.0.1/24 dev box; ip link set box up
for words in "link set lo up" "addr add 172.30.0.2/24 dev inner" "link set inner up" \\
    "route add default via 172.30.0.1"; do nsenter -t $p -n ip $words; done
nsenter -t $p -n {sys.executable} {LAB} name engine.test box
nsenter -t $p -n {sys.executable} {LAB} udp {OUTSIDE} box
kill $p; wait $p || true"""
    expect(run(MAIN, "box", "bash", "-c", script), 1, "blocked", "refused: engine.test")
    expect(run(REPORT, "box", "bash", "-c", script), 0, "delivered", "seen: engine.test")
    assert outside(MAIN, "box") == outside(REPORT, "box") == ["engine.test"]


def report_mode_tells_and_lets_go():
    for kind, target in (("udp", OUTSIDE), ("ipv6", "2001:db8:77::2"), ("dns", OUTSIDE)):
        expect(run(REPORT, kind, sys.executable, LAB, kind, target, kind), 0, "delivered")
        assert outside(REPORT, kind) == [target]
    expect(py(REPORT, "txt", LOOK, PRIVATE, 0, 2, question(16, b"t", b"test")), 0, "seen: t.test")


def changed_rules_are_never_clean():
    code = "import subprocess; subprocess.run(['nft','flush','ruleset'],check=True)\n" + ASK
    done = py(MAIN, "flush", code, OUTSIDE, PORT, 1)
    expect(done, 2)
    assert "got" not in done.stdout and outside(MAIN, "flush") == 2


def a_process_that_stays_is_ended_and_never_clean():
    code = "import subprocess; subprocess.Popen(['sleep','3600'],start_new_session=True)"
    expect(py(MAIN, "stays", code), 2, "outlived")
    assert outside(MAIN, "stays") == 2


def the_status_of_the_command_is_kept():
    expect(run(MAIN, "none", "/no/such/program"), 127)
    expect(py(MAIN, "kill", "import os; os.kill(os.getpid(), 9)"), 137)


def a_cut_off_run_leaves_nothing():
    state = up("cut")
    first = live(state, "c")
    expect(run(state, "c", "true"), 2, "running already")
    first.send_signal(signal.SIGTERM)
    assert first.wait(timeout=20) == 2 and outside(state, "c") == 2
    second = live(state, "c")
    inner = Path(f"/proc/{second.pid}/task/{second.pid}/children").read_text().split()
    handles = [os.pidfd_open(int(pid)) for pid in inner]
    second.kill()
    second.wait(timeout=20)
    assert handles
    for handle in handles:
        assert select.select([handle], [], [], 10)[0], "the suite outlived the program"
    assert outside(state, "c") == 2
    expect(wall(state, "down"), 0)
    assert not list((state / "runs").glob("*.json"))
    expect(run(state, "c", "true"), 2, "no wall is up")


def what_cannot_be_trusted_is_refused():
    state = up("trust")
    expect(wall(state, "up", "--dns", PRIVATE, "--allow-net", "10.0.0.0/8"), 2, "another wall")
    expect(wall(state, "up", "--dns", PRIVATE, *NET), 0)
    expect(wall(WORK / "open", "up", "--dns", PRIVATE, "--allow-net", "0.0.0.0/0"), 2, "private")
    expect(wall(WORK / "open", "up", "--dns", PRIVATE, *NET, "--allow-name", "a b"), 2)
    for suite in ("../c", "a;b", ""):
        expect(run(state, suite, "true"), 2)
    expect(wall(state, "run", "--suite", "c"), 2)
    expect(run(state, "a", "true"), 0)
    shutil.copy(state / "receipts" / "a.json", state / "receipts" / "b.json")
    expect(wall(state, "report", "--suite", "b"), 2, "another suite")
    (state / "wall.json").write_text('{"body": {}, "sha256": "0"}')
    expect(run(state, "a", "true"), 2, "damaged")
    state.chmod(0o777)
    expect(wall(state, "down"), 2, "only this user")
    state.chmod(0o700)
    hide = 'mount --bind /dev/null "$(command -v nft)" && exec "$@"'
    command = [sys.executable, str(WALL), "--state", str(WORK / "tool"), "up", "--dns", PRIVATE, *NET]
    done = subprocess.run(
        ["unshare", "--mount", "bash", "-c", hide, "hide", *command], capture_output=True, text=True
    )
    expect(done, 2, "nft is missing")


def network():
    asked = (["nft", "list", "ruleset"], ["ip", "rule"], ["ip", "route", "show", "table", "all"],
             ["ip", "-o", "link"], ["ip", "netns"])
    told = [subprocess.run(a, capture_output=True, text=True, check=True).stdout for a in asked]
    # The fixture's own link-local address is ready only after a while.
    return [row for text in told for row in text.splitlines() if "fe80:" not in row]


def attempt(case):
    try:
        case()
    except Exception:
        return f"not ok: {case.__name__}\n{traceback.format_exc()}"
    return f"ok: {case.__name__}"


with peer(WORK / "peer.log"):
    before = network()
    MAIN, REPORT = up("main"), up("report", "--mode", "report")
    cases = [f for f in list(globals().values()) if callable(f) and getattr(f, "__name__", "").count("_") > 2
             and f.__module__ == "__main__"]
    with ThreadPoolExecutor(4) as pool:
        told = list(pool.map(attempt, cases))
    for state in (MAIN, REPORT):
        expect(wall(state, "down"), 0)
    after = network()
    told.append("ok: the network around is as before" if after == before else
                f"not ok: the network around: {set(before) ^ set(after)}")
print("\n".join(told))
good = sum(t.startswith("ok: ") for t in told)
print(f"doors: {good} of {len(told)}")
sys.exit(good != len(told) or good != 17)
PY

tested=0 tried=0
container --ro-bind "$scratch/doors.py" /tmp/doors.py --setenv PYTHONPATH "$root/tests" \
    "$python" -B /tmp/doors.py >"$scratch/doors.log" 2>&1 &
doors=$!
# The tests in two halves side by side.
half="descendants or nonstandard or cut_receipt"
cases() {
    container "$python" -B -m pytest -q -rFEs --tb=short -p no:cacheprovider \
        tests/test_outside_wall.py -k "$1"
}
cases "$half" >"$scratch/tests-1.log" 2>&1 &
first=$!
cases "not ($half)" >"$scratch/tests-2.log" 2>&1 || tested=$?
wait "$first" || tested=$?
wait "$doors" || tried=$?
tail -n 60 "$scratch"/tests-?.log "$scratch/doors.log"
[[ $tested == 0 ]] || { echo "the tests failed: $tested" >&2; exit 1; }
[[ $tried == 0 ]] || { echo "a way round the wall is open, or was not tried: $tried" >&2; exit 1; }
# The 22 cases by number: one that is skipped or gone cannot pass unnoticed.
ran=0
for log in "$scratch"/tests-?.log; do
    summary=$(tail -n 1 "$log")
    [[ $summary =~ ^([0-9]+)\ passed(,\ [0-9]+\ deselected)?\ in ]] ||
        { echo "not every case ran: $summary" >&2; exit 1; }
    ran=$((ran + BASH_REMATCH[1]))
done
[[ $ran -ge 22 ]] || { echo "only $ran cases ran" >&2; exit 1; }
result=PASS
