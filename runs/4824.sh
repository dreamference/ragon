#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux scope=shared kit=none
# covers: OpenHandsRunner preserves an active dreamference-openhands container and its container-local files when a second workspace starts it, cleans up stopped stale containers without force, and preserves the winning container across simultaneous launches.
set -euo pipefail
if [[ -z ${RUN_REPO:-} && -z ${RUN_ISSUE:-} && -z ${RUN_PLATFORM:-} && -z ${RUN_HEAD:-} && -z ${RUN_EVIDENCE:-} ]]; then
    RUN_REPO=$(cd "$(dirname "$0")/.." && pwd -P)
    RUN_ISSUE=4824
    RUN_PLATFORM=$(uname -s | tr '[:upper:]' '[:lower:]')
    [[ $RUN_PLATFORM == darwin ]] && RUN_PLATFORM=mac
    RUN_HEAD=$(git -C "$RUN_REPO" rev-parse HEAD)
    standalone_evidence=$(mktemp -d "${TMPDIR:-/tmp}/ragon-evidence-4824.XXXXXX")
    RUN_EVIDENCE=$standalone_evidence
    cleanup_run() { rm -rf -- "$standalone_evidence"; }
fi
[[ -n ${RUN_REPO:-} ]] || exit 1
source "$RUN_REPO/runs/common.bash" || exit 1
start_run 4824 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

copy_source dreamference tests pyproject.toml setup.py
cd "$fixture/source"

py_bin=""
for candidate in python3.12 python3.11 python3; do
    if command -v "$candidate" >/dev/null 2>&1 && "$candidate" -c 'import sys; sys.exit(0 if sys.version_info >= (3, 11) else 1)' 2>/dev/null; then
        py_bin=$(command -v "$candidate")
        break
    fi
done
[[ -n $py_bin ]] || { printf 'Python 3.11+ is required\n' >&2; exit 1; }

mkdir -p "$fixture/bin" "$fixture/shims" "$fixture/docker-state/containers" "$fixture/docker-state/layers"
if ! "$py_bin" -c 'import requests' >/dev/null 2>&1; then
    cat > "$fixture/shims/requests.py" <<'REQ'
import json
import urllib.error
import urllib.request


class RequestException(OSError):
    pass


class _Response:
    def __init__(self, status_code: int, raw: bytes) -> None:
        self.status_code = status_code
        self._raw = raw

    def json(self):
        return json.loads(self._raw.decode("utf-8"))


def get(url: str, timeout: float = 5.0) -> _Response:
    try:
        with urllib.request.urlopen(url, timeout=timeout) as resp:
            return _Response(resp.status, resp.read())
    except urllib.error.HTTPError as err:
        return _Response(err.code, err.read())
    except OSError as err:
        raise RequestException(str(err)) from err
REQ
fi

cat > "$fixture/bin/docker" <<EOF
#!$py_bin
import fcntl
import json
import os
import shutil
import sys
import time
from pathlib import Path

STATE = Path(os.environ["FAKE_DOCKER_STATE"])
CONTAINERS = STATE / "containers"
LAYERS = STATE / "layers"
LOCK_FILE = STATE / "docker.lock"
COUNTER_FILE = STATE / "counter"
LOG_FILE = STATE / "commands.jsonl"


def with_lock(fn):
    LOCK_FILE.parent.mkdir(parents=True, exist_ok=True)
    with open(LOCK_FILE, "a+", encoding="utf-8") as handle:
        fcntl.flock(handle.fileno(), fcntl.LOCK_EX)
        try:
            return fn()
        finally:
            fcntl.flock(handle.fileno(), fcntl.LOCK_UN)


def flag_value(argv, flag):
    if flag not in argv:
        return ""
    idx = argv.index(flag)
    return argv[idx + 1] if idx + 1 < len(argv) else ""


def workspace_mount(argv):
    suffix = ":/opt/workspace_base"
    for idx, word in enumerate(argv[:-1]):
        if word == "-v" and argv[idx + 1].endswith(suffix):
            return argv[idx + 1][:-len(suffix)]
    return ""


def record_cmd(argv):
    def _write():
        with open(LOG_FILE, "a", encoding="utf-8") as out:
            out.write(json.dumps(argv) + "\n")
    with_lock(_write)


def handle_rm(argv):
    force = "-f" in argv or "--force" in argv
    names = [a for a in argv if not a.startswith("-")]
    name = names[0]

    def _rm():
        cpath = CONTAINERS / f"{name}.json"
        if not cpath.exists():
            sys.stderr.write(f"Error response from daemon: No such container: {name}\n")
            return 1
        info = json.loads(cpath.read_text(encoding="utf-8"))
        status = info["status"]
        if not force and status in ("running", "paused", "restarting"):
            sys.stderr.write(
                f'Error response from daemon: cannot remove container "/{name}": '
                f"container is {status}: stop the container before removing or force remove\n"
            )
            return 1
        shutil.rmtree(LAYERS / info["id"], ignore_errors=True)
        cpath.unlink(missing_ok=True)
        sys.stdout.write(f"{name}\n")
        return 0

    return with_lock(_rm)


def handle_run(argv):
    name = flag_value(argv, "--name")
    port = flag_value(argv, "-p")
    auto_remove = "--rm" in argv
    workspace = workspace_mount(argv)

    def _create():
        cpath = CONTAINERS / f"{name}.json"
        if cpath.exists():
            existing = json.loads(cpath.read_text(encoding="utf-8"))
            sys.stderr.write(
                f'docker: Error response from daemon: Conflict. The container name "/{name}" '
                f'is already in use by container "{existing["id"]}".\n'
            )
            return None
        next_num = int(COUNTER_FILE.read_text(encoding="utf-8")) + 1 if COUNTER_FILE.exists() else 1
        COUNTER_FILE.write_text(str(next_num), encoding="utf-8")
        cid = f"cid-{next_num}"
        layer = LAYERS / cid
        layer.mkdir(parents=True, exist_ok=True)
        info = {
            "id": cid,
            "name": name,
            "status": "running",
            "workspace": workspace,
            "port": port,
            "auto_remove": auto_remove,
        }
        cpath.write_text(json.dumps(info), encoding="utf-8")
        return cid

    cid = with_lock(_create)
    if cid is None:
        return 125

    hold_flag = STATE / "hold-next"
    ready_file = STATE / f"ready-{cid}"
    stop_file = STATE / f"stop-{cid}"
    if hold_flag.exists():
        hold_flag.unlink(missing_ok=True)
        ready_file.write_text(cid, encoding="utf-8")
        deadline = time.monotonic() + 20.0
        while time.monotonic() < deadline and not stop_file.exists():
            time.sleep(0.02)

    def _finish():
        cpath = CONTAINERS / f"{name}.json"
        if not cpath.exists():
            return
        info = json.loads(cpath.read_text(encoding="utf-8"))
        if info["id"] != cid:
            return
        if auto_remove:
            shutil.rmtree(LAYERS / cid, ignore_errors=True)
            cpath.unlink(missing_ok=True)
        else:
            info["status"] = "exited"
            cpath.write_text(json.dumps(info), encoding="utf-8")

    with_lock(_finish)
    return 0


def main():
    argv = sys.argv[1:]
    record_cmd(argv)
    if argv[:1] == ["ps"]:
        return 0
    if argv[:2] == ["image", "inspect"]:
        sys.stdout.write("sha256:fakeopenhands\n")
        return 0
    if argv[:2] == ["network", "inspect"]:
        sys.stdout.write("172.17.0.1\n")
        return 0
    if argv[:1] == ["rm"]:
        return handle_rm(argv[1:])
    if argv[:1] == ["run"]:
        return handle_run(argv[1:])
    sys.stderr.write(f"unexpected fake docker args: {argv}\n")
    return 2


sys.exit(main())
EOF
chmod +x "$fixture/bin/docker"

export FAKE_DOCKER_STATE="$fixture/docker-state"
export PATH="$fixture/bin:$PATH"

PYTHONPATH="$fixture/source:$fixture/shims" "$py_bin" - "$fixture" <<'PY' 2>&1 | tee "$RUN_EVIDENCE/proof.log"
import http.server
import json
import os
import shutil
import subprocess
import sys
import threading
import time
from pathlib import Path

fixture = Path(sys.argv[1]).resolve()
source = fixture / "source"
state = fixture / "docker-state"
containers = state / "containers"
layers = state / "layers"
ws_a = fixture / "workspace_a"
ws_b = fixture / "workspace_b"
ws_a.mkdir()
ws_b.mkdir()


class _StubVLLM(http.server.BaseHTTPRequestHandler):
    def log_message(self, fmt, *args):
        return

    def do_GET(self):
        if self.path.startswith("/v1/models"):
            body = json.dumps({"data": [{"id": "stub-qwen"}]}).encode()
        else:
            body = b'{"status":"ok"}'
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_POST(self):
        body = b'{"choices":[{"message":{"content":"ok"}}]}'
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)


server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), _StubVLLM)
port = server.server_address[1]
threading.Thread(target=server.serve_forever, daemon=True).start()

env = {
    **os.environ,
    "PYTHONPATH": f"{source}:{fixture / 'shims'}",
    "DREAMFERENCE_VLLM_HOST": f"http://127.0.0.1:{port}",
    "HOME": str(fixture / "home"),
}
(fixture / "home").mkdir()

launch_code = (
    "import sys; "
    "from dreamference.config import DreamferenceConfig; "
    "from dreamference.runner.openhands_runner import OpenHandsRunner; "
    "sys.exit(OpenHandsRunner(DreamferenceConfig()).run_session())"
)


def reset_state():
    shutil.rmtree(state, ignore_errors=True)
    containers.mkdir(parents=True, exist_ok=True)
    layers.mkdir(parents=True, exist_ok=True)


def wait_for_ready(proc, timeout=10.0):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        found = next(iter(state.glob("ready-cid-*")), None)
        if found is not None:
            return found
        if proc.poll() is not None:
            out, _ = proc.communicate(timeout=5)
            raise AssertionError(f"first launch exited early ({proc.returncode}): {out}")
        time.sleep(0.02)
    raise AssertionError("timed out waiting for container ready marker")


# 1. Active session in workspace A survives a second launch from workspace B.
reset_state()
(state / "hold-next").write_text("1", encoding="utf-8")
proc_a = subprocess.Popen(
    [sys.executable, "-c", launch_code],
    cwd=ws_a,
    env=env,
    stdout=subprocess.PIPE,
    stderr=subprocess.STDOUT,
    text=True,
)
try:
    ready = wait_for_ready(proc_a)
    first_id = ready.read_text(encoding="utf-8").strip()
    marker = layers / first_id / "container_local_marker.txt"
    marker.write_text("workspace-a-unsaved-state", encoding="utf-8")

    proc_b = subprocess.run(
        [sys.executable, "-c", launch_code],
        cwd=ws_b,
        env=env,
        capture_output=True,
        text=True,
    )
    assert proc_b.returncode == 1, f"expected refusal exit 1, got {proc_b.returncode}: {proc_b.stdout}"
    assert "already running" in proc_b.stdout.lower(), proc_b.stdout
    occupant = json.loads((containers / "dreamference-openhands.json").read_text(encoding="utf-8"))
    assert occupant["id"] == first_id, occupant
    assert occupant["status"] == "running", occupant
    assert occupant["workspace"] == str(ws_a), occupant
    assert marker.read_text(encoding="utf-8") == "workspace-a-unsaved-state"
finally:
    for item in state.glob("ready-cid-*"):
        cid = item.read_text(encoding="utf-8").strip()
        (state / f"stop-{cid}").write_text("1", encoding="utf-8")
    out_a, _ = proc_a.communicate(timeout=10)
assert proc_a.returncode == 0, out_a
print("PASS 1: active session ID and container-local marker survived second workspace launch")

# 2. Stale stopped container is removed without -f and replaced cleanly.
reset_state()
(layers / "cid-stale").mkdir(parents=True)
(containers / "dreamference-openhands.json").write_text(
    json.dumps({"id": "cid-stale", "name": "dreamference-openhands", "status": "exited"}),
    encoding="utf-8",
)
stale_run = subprocess.run(
    [sys.executable, "-c", launch_code],
    cwd=ws_b,
    env=env,
    capture_output=True,
    text=True,
)
assert stale_run.returncode == 0, stale_run.stdout + stale_run.stderr
logged = [json.loads(line) for line in (state / "commands.jsonl").read_text(encoding="utf-8").splitlines()]
rm_calls = [cmd for cmd in logged if cmd[:1] == ["rm"]]
assert rm_calls == [["rm", "dreamference-openhands"]], rm_calls
print("PASS 2: stale stopped container cleaned without force and replaced")

# 3. Negative red control: force-removing (`docker rm -f`) destroys the active container and marker.
runner_file = source / "dreamference/runner/openhands_runner.py"
fixed_src = runner_file.read_text(encoding="utf-8")
target = '["docker", "rm", container_name]'
assert fixed_src.count(target) == 1
runner_file.write_text(fixed_src.replace(target, '["docker", "rm", "-f", container_name]'), encoding="utf-8")
try:
    reset_state()
    (state / "hold-next").write_text("1", encoding="utf-8")
    red_a = subprocess.Popen(
        [sys.executable, "-c", launch_code],
        cwd=ws_a,
        env=env,
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        text=True,
    )
    try:
        ready = wait_for_ready(red_a)
        red_first_id = ready.read_text(encoding="utf-8").strip()
        red_marker = layers / red_first_id / "container_local_marker.txt"
        red_marker.write_text("doomed", encoding="utf-8")
        subprocess.run(
            [sys.executable, "-c", launch_code],
            cwd=ws_b,
            env=env,
            capture_output=True,
            text=True,
        )
        assert not red_marker.exists(), "negative control failed: docker rm -f did not wipe marker"
    finally:
        for item in state.glob("ready-cid-*"):
            cid = item.read_text(encoding="utf-8").strip()
            (state / f"stop-{cid}").write_text("1", encoding="utf-8")
        red_a.communicate(timeout=10)
finally:
    runner_file.write_text(fixed_src, encoding="utf-8")
print("PASS 3: red negative control confirmed fault when -f is restored")

# 4. Simultaneous launches from workspace A and workspace B preserve the winning container and marker.
reset_state()
(state / "hold-next").write_text("1", encoding="utf-8")
race_a = subprocess.Popen(
    [sys.executable, "-c", launch_code],
    cwd=ws_a,
    env=env,
    stdout=subprocess.PIPE,
    stderr=subprocess.STDOUT,
    text=True,
)
race_b = subprocess.Popen(
    [sys.executable, "-c", launch_code],
    cwd=ws_b,
    env=env,
    stdout=subprocess.PIPE,
    stderr=subprocess.STDOUT,
    text=True,
)
try:
    deadline = time.monotonic() + 10.0
    ready = None
    while time.monotonic() < deadline:
        ready = next(iter(state.glob("ready-cid-*")), None)
        if ready is not None:
            break
        if race_a.poll() is not None and race_b.poll() is not None:
            raise AssertionError("both simultaneous launches exited before starting container")
        time.sleep(0.02)
    assert ready is not None, "timed out waiting for winning simultaneous launch"
    win_id = ready.read_text(encoding="utf-8").strip()
    win_marker = layers / win_id / "race_marker.txt"
    win_marker.write_text("winner-survives", encoding="utf-8")
    deadline = time.monotonic() + 10.0
    while time.monotonic() < deadline and race_a.poll() is None and race_b.poll() is None:
        time.sleep(0.02)
    assert (race_a.poll() is None) != (race_b.poll() is None), "expected exactly one loser to exit"
    occupant = json.loads((containers / "dreamference-openhands.json").read_text(encoding="utf-8"))
    assert occupant["id"] == win_id, occupant
    assert win_marker.read_text(encoding="utf-8") == "winner-survives"
finally:
    for item in state.glob("ready-cid-*"):
        cid = item.read_text(encoding="utf-8").strip()
        (state / f"stop-{cid}").write_text("1", encoding="utf-8")
    race_a.communicate(timeout=10)
    race_b.communicate(timeout=10)
assert sorted([race_a.returncode, race_b.returncode])[0] == 0
assert sorted([race_a.returncode, race_b.returncode])[1] != 0
print("PASS 4: simultaneous launches preserved winning container and marker")
server.shutdown()
PY

grep -Fxq "PASS 1: active session ID and container-local marker survived second workspace launch" "$RUN_EVIDENCE/proof.log" || exit 1
grep -Fxq "PASS 2: stale stopped container cleaned without force and replaced" "$RUN_EVIDENCE/proof.log" || exit 1
grep -Fxq "PASS 3: red negative control confirmed fault when -f is restored" "$RUN_EVIDENCE/proof.log" || exit 1
grep -Fxq "PASS 4: simultaneous launches preserved winning container and marker" "$RUN_EVIDENCE/proof.log" || exit 1
finish_run
