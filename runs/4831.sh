#!/usr/bin/env bash
# est_minutes=1 needs=none platform=mac,linux scope=shared kit=none
# covers: Continue JSONC migration preserves pre-existing backups and incoming settings across sequential and concurrent launches.
set -euo pipefail
[[ -n ${RUN_REPO:-} ]] || exit 1
source "$RUN_REPO/runs/common.bash" || exit 1
start_run 4831 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

py=""
for candidate in \
    "$RUN_REPO/.venv/bin/python3" \
    /opt/homebrew/bin/python3 \
    /usr/local/bin/python3 \
    "$(command -v python3 || true)"; do
    if [[ -n $candidate && -x $candidate ]] &&
       "$candidate" -c 'import sys; raise SystemExit(0 if sys.version_info >= (3, 11) else 1)' 2>/dev/null; then
        py=$candidate
        break
    fi
done
[[ -n $py ]] || { printf '%s\n' 'Python 3.11+ is required' >&2; exit 1; }

copy_source dreamference tests/test_continue_runner.py
cd "$fixture/source"

# End-to-end fixture check in disposable homes with a loopback model stub and fake VS Code CLI.
PYTHONPATH="$fixture/source" "$py" - "$fixture" <<'PY' 2>&1 | tee "$RUN_EVIDENCE/proof.log"
import concurrent.futures
import http.server
import importlib.util
import json
import os
import shutil
import stat
import subprocess
import sys
import threading
from pathlib import Path

fixture = Path(sys.argv[1])

pythonpath_parts = [str(fixture / "source")]
if importlib.util.find_spec("requests") is None:
    shim_dir = fixture / "pyshim"
    shim_dir.mkdir(parents=True, exist_ok=True)
    (shim_dir / "requests.py").write_text(
        "import json\n"
        "import urllib.error\n"
        "import urllib.request\n\n"
        "RequestException = OSError\n\n"
        "class _Resp:\n"
        "    def __init__(self, status_code: int, body: bytes) -> None:\n"
        "        self.status_code = status_code\n"
        "        self._body = body\n"
        "    def json(self) -> object:\n"
        "        return json.loads(self._body.decode('utf-8'))\n\n"
        "def get(url: str, timeout: float = 2.0) -> _Resp:\n"
        "    try:\n"
        "        with urllib.request.urlopen(url, timeout=timeout) as r:\n"
        "            return _Resp(r.status, r.read())\n"
        "    except urllib.error.HTTPError as e:\n"
        "        return _Resp(e.code, e.read())\n",
        encoding="utf-8",
    )
    pythonpath_parts.append(str(shim_dir))

bin_dir = fixture / "bin"
bin_dir.mkdir(parents=True, exist_ok=True)
fake_code = bin_dir / "code"
fake_code.write_text(
    "#!/usr/bin/env sh\n"
    'if [ "${1:-}" = "--list-extensions" ]; then\n'
    "  printf 'Continue.continue\\n'\n"
    "  exit 0\n"
    "fi\n"
    "exit 0\n",
    encoding="utf-8",
)
fake_code.chmod(fake_code.stat().st_mode | stat.S_IXUSR)


class _StubHandler(http.server.BaseHTTPRequestHandler):
    def do_GET(self) -> None:
        if self.path == "/health":
            self.send_response(200)
            self.end_headers()
            self.wfile.write(b"ok")
            return
        if self.path == "/v1/models":
            body = json.dumps({"data": [{"id": "local/continue-proof-27b"}]}).encode("utf-8")
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)
            return
        self.send_response(404)
        self.end_headers()

    def do_POST(self) -> None:
        length = int(self.headers.get("Content-Length", "0"))
        if length > 0:
            self.rfile.read(length)
        if self.path == "/v1/chat/completions":
            body = json.dumps(
                {"choices": [{"message": {"role": "assistant", "content": "ok"}}]}
            ).encode("utf-8")
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)
            return
        self.send_response(404)
        self.end_headers()

    def log_message(self, fmt: str, *args: object) -> None:
        return


server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), _StubHandler)
port = server.server_address[1]
thread = threading.Thread(target=server.serve_forever, daemon=True)
thread.start()

check_script = fixture / "run_case.py"
check_script.write_text(
    """import concurrent.futures
import json
import os
import sys
import threading
from pathlib import Path

from dreamference.config import DreamferenceConfig
from dreamference.runner import ContinueRunner

mode = sys.argv[1]
host = sys.argv[2]
home = Path(os.environ["HOME"])
continue_dir = home / ".continue"
continue_dir.mkdir(parents=True, exist_ok=True)

if mode == "e2e":
    saved_backup = b'{\\n  "saved": "first-distinctive-backup",\\n  "apiKey": "preserve-me"\\n}\\n'
    jsonc_settings = b'{\\n  // user JSONC settings with comment\\n  "customField": "second-file"\\n}\\n'
    (continue_dir / "config.json.bak").write_bytes(saved_backup)
    (continue_dir / "config.json").write_bytes(jsonc_settings)
    rc = ContinueRunner(config=DreamferenceConfig(vllm_host=host)).run_session()
    assert rc == 0, f"expected run_session() == 0, got {rc}"
    assert (continue_dir / "config.json.bak").read_bytes() == saved_backup
    assert (continue_dir / "config.json.bak.1").read_bytes() == jsonc_settings
    written = json.loads((continue_dir / "config.json").read_text(encoding="utf-8"))
    assert written["models"][0]["model"] == "local/continue-proof-27b"
elif mode == "fresh":
    raw = b'{\\n  // fresh dir JSONC\\n  "allowAnonymousTelemetry": false\\n}\\n'
    (continue_dir / "config.json").write_bytes(raw)
    ContinueRunner(config=DreamferenceConfig(vllm_host=host)).ensure_continue_config()
    assert (continue_dir / "config.json.bak").read_bytes() == raw
elif mode == "concurrent":
    saved_backup = b'{\\n  "saved": "concurrent-original"\\n}\\n'
    jsonc_settings = b'{\\n  // concurrent incoming JSONC\\n  "flag": 1\\n}\\n'
    (continue_dir / "config.json.bak").write_bytes(saved_backup)
    (continue_dir / "config.json").write_bytes(jsonc_settings)
    barrier = threading.Barrier(4)
    runner = ContinueRunner(config=DreamferenceConfig(vllm_host=host))

    def worker() -> None:
        barrier.wait(timeout=5.0)
        runner.ensure_continue_config()

    with concurrent.futures.ThreadPoolExecutor(max_workers=4) as pool:
        for fut in [pool.submit(worker) for _ in range(4)]:
            fut.result()
    assert (continue_dir / "config.json.bak").read_bytes() == saved_backup
    extras = sorted(continue_dir.glob("config.json.bak.*"))
    assert extras and all(p.read_bytes() == jsonc_settings for p in extras)
    assert not list(continue_dir.glob("*.tmp"))
    written = json.loads((continue_dir / "config.json").read_text(encoding="utf-8"))
    assert written["models"][0]["model"] == "local/continue-proof-27b"
else:
    raise SystemExit(f"unknown mode: {mode}")
""",
    encoding="utf-8",
)

base_env = {
    **os.environ,
    "PATH": f"{bin_dir}{os.pathsep}{os.environ.get('PATH', '')}",
    "PYTHONPATH": os.pathsep.join(pythonpath_parts),
}
host_url = f"http://127.0.0.1:{port}"

for case_name in ("e2e", "fresh", "concurrent"):
    case_home = fixture / f"home-{case_name}"
    case_home.mkdir(parents=True, exist_ok=True)
    subprocess.run(
        [sys.executable, str(check_script), case_name, host_url],
        env={**base_env, "HOME": str(case_home)},
        cwd=str(case_home),
        timeout=15,
        check=True,
    )
    print(f"PASS: {case_name}")

# Red control: reverting to fixed-name overwrite must fail the e2e backup check.
red_source = fixture / "red-source"
shutil.copytree(fixture / "source" / "dreamference", red_source / "dreamference")
runner_file = red_source / "dreamference" / "runner" / "continue_runner.py"
source_text = runner_file.read_text(encoding="utf-8")
needle = "_backup_unmerged_config(config_path, raw_bytes, mode)"
assert source_text.count(needle) == 1, "expected exact backup call for red control"
runner_file.write_text(
    source_text.replace(
        needle,
        'config_path.with_name("config.json.bak").write_bytes(raw_bytes)',
    ),
    encoding="utf-8",
)
red_home = fixture / "home-red"
red_home.mkdir(parents=True, exist_ok=True)
red_pythonpath = os.pathsep.join([str(red_source), *pythonpath_parts[1:]])
red_proc = subprocess.run(
    [sys.executable, str(check_script), "e2e", host_url],
    env={**base_env, "PYTHONPATH": red_pythonpath, "HOME": str(red_home)},
    cwd=str(red_home),
    timeout=15,
    capture_output=True,
    text=True,
)
server.shutdown()
if red_proc.returncode == 0:
    raise SystemExit("Red control unexpectedly passed")
print("PASS: red-control failed as expected")
PY

finish_run
