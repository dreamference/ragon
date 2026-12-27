#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux,mac,spark scope=shared kit=none
# Proof for #4825: ContinueRunner preserves existing valid settings on write/flush/fsync failure.
set -u
export PYTHONDONTWRITEBYTECODE=1

repo_root=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd -P)} || exit 1
head=${RUN_HEAD:-$(git -C "$repo_root" rev-parse HEAD 2>/dev/null)} || exit 1
if [[ -n "${RUN_PLATFORM:-}" ]]; then
    platform="$RUN_PLATFORM"
elif [[ "$(uname -s)" == "Darwin" ]]; then
    platform="mac"
else
    platform="linux"
fi
orig_home=${HOME:-}

py=""
if [[ -x "$repo_root/.venv/bin/python" ]]; then
    py="$repo_root/.venv/bin/python"
elif [[ -n "$orig_home" && -x "$orig_home/.local/share/dreamference/venv/bin/python" ]]; then
    py="$orig_home/.local/share/dreamference/venv/bin/python"
elif command -v python3 >/dev/null 2>&1; then
    py=$(command -v python3)
elif command -v python >/dev/null 2>&1; then
    py=$(command -v python)
fi

result=FAIL
status=1

run_check() {
    [[ -n "$py" ]] || return 1
    local tmp_dir
    tmp_dir=$(mktemp -d) || return 1
    trap 'rm -rf -- "$tmp_dir"' RETURN

    REPO_ROOT="$repo_root" TMP_FIXTURE="$tmp_dir" PYTHONPATH="$repo_root${PYTHONPATH:+:$PYTHONPATH}" "$py" -B - <<'PY' || return 1
import errno
import http.server
import json
import os
import stat
import subprocess
import sys
import threading
from pathlib import Path

import dreamference

repo_root = Path(os.environ["REPO_ROOT"]).resolve()
assert Path(dreamference.__file__).resolve().is_relative_to(repo_root)

fixture = Path(os.environ["TMP_FIXTURE"]).resolve()
fake_home = fixture / "home"
continue_dir = fake_home / ".continue"
continue_dir.mkdir(parents=True)
config_path = continue_dir / "config.json"
original_bytes = (
    b'{\n    "allowAnonymousTelemetry": false,\n'
    b'    "models": [{"title": "old"}],\n'
    b'    "userKey": 42\n}\n'
)
config_path.write_bytes(original_bytes)
if os.name != "nt":
    config_path.chmod(0o640)

bin_dir = fixture / "bin"
bin_dir.mkdir()
launched_flag = fixture / "vscode-launched"
code_bin = bin_dir / "code"
code_bin.write_text(
    f"#!/usr/bin/env sh\nif [ \"$1\" = \"--list-extensions\" ]; then\n"
    f"  echo Continue.continue\n  exit 0\nfi\n"
    f": > {str(launched_flag)!r}\nexit 0\n",
    encoding="utf-8",
)
code_bin.chmod(0o755)

site_dir = fixture / "site"
site_dir.mkdir()
(site_dir / "sitecustomize.py").write_text(
    "import errno, os\n"
    "from pathlib import Path\n"
    "if os.environ.get('INJECT_CONTINUE_ENOSPC') == '1':\n"
    "    _orig_open = Path.open\n"
    "    class _QuotaHandle:\n"
    "        def __init__(self, inner):\n"
    "            self._inner = inner\n"
    "            self._failed = False\n"
    "        def __enter__(self):\n"
    "            self._inner.__enter__()\n"
    "            return self\n"
    "        def __exit__(self, exc_type, exc, tb):\n"
    "            self._inner.__exit__(exc_type, exc, tb)\n"
    "            if not self._failed and exc_type is None:\n"
    "                raise OSError(errno.ENOSPC, 'Disk quota exceeded')\n"
    "            return False\n"
    "        def write(self, text):\n"
    "            self._inner.write(text[:12])\n"
    "            self._inner.flush()\n"
    "            self._failed = True\n"
    "            raise OSError(errno.ENOSPC, 'Disk quota exceeded')\n"
    "        def flush(self):\n"
    "            self._failed = True\n"
    "            raise OSError(errno.ENOSPC, 'Disk quota exceeded')\n"
    "        def fileno(self):\n"
    "            return self._inner.fileno()\n"
    "    def _patched_open(self, *args, **kwargs):\n"
    "        h = _orig_open(self, *args, **kwargs)\n"
    "        mode = kwargs.get('mode', args[0] if args else 'r')\n"
    "        if 'w' in str(mode) and '.continue' in str(self):\n"
    "            return _QuotaHandle(h)\n"
    "        return h\n"
    "    Path.open = _patched_open\n",
    encoding="utf-8",
)


class _StubHandler(http.server.BaseHTTPRequestHandler):
    def log_message(self, _fmt, *_args):
        return

    def _send_json(self, payload):
        raw = json.dumps(payload).encode("utf-8")
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(raw)))
        self.end_headers()
        self.wfile.write(raw)

    def do_GET(self):
        if self.path.startswith("/health"):
            self._send_json({"status": "ok"})
        elif self.path.startswith("/v1/models"):
            self._send_json({"data": [{"id": "served/local-27b"}]})
        else:
            self.send_response(404)
            self.end_headers()

    def do_POST(self):
        length = int(self.headers.get("Content-Length", "0"))
        if length:
            self.rfile.read(length)
        self._send_json({"choices": [{"message": {"content": "ok"}, "text": "ok"}]})


server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), _StubHandler)
thread = threading.Thread(target=server.serve_forever, daemon=True)
thread.start()
host_url = f"http://127.0.0.1:{server.server_address[1]}"

try:
    base_env = dict(os.environ)
    base_env["PYTHONDONTWRITEBYTECODE"] = "1"
    base_env["HOME"] = str(fake_home)
    base_env["USERPROFILE"] = str(fake_home)
    base_env["DREAMFERENCE_VLLM_HOST"] = host_url
    base_env["PATH"] = f"{bin_dir}{os.pathsep}{base_env.get('PATH', '')}"
    base_env["PYTHONPATH"] = os.pathsep.join([str(site_dir), str(repo_root)])
    cli_cmd = [
        sys.executable,
        "-B",
        "-c",
        "from dreamference.cli import main; main()",
        "run",
        "check",
        "--agent",
        "continue",
    ]

    # 1. End-to-end CLI run with ENOSPC injected after opening output: settings must survive intact.
    fail_env = dict(base_env, INJECT_CONTINUE_ENOSPC="1")
    failed = subprocess.run(
        cli_cmd,
        cwd=fixture,
        env=fail_env,
        capture_output=True,
        text=True,
        timeout=30,
    )
    assert failed.returncode != 0, f"expected non-zero exit on ENOSPC, got {failed.returncode}"
    assert "Disk quota exceeded" in failed.stderr, f"unexpected stderr: {failed.stderr}"
    assert not launched_flag.exists(), "VS Code must not launch when config write fails"
    assert config_path.read_bytes() == original_bytes, "original config.json bytes were altered"
    assert json.loads(config_path.read_text(encoding="utf-8"))["userKey"] == 42
    if os.name != "nt":
        assert stat.S_IMODE(config_path.stat().st_mode) == 0o640
    assert [p.name for p in continue_dir.iterdir()] == ["config.json"]

    # 2. End-to-end CLI run once space is available: merges served model while keeping userKey & mode.
    ok = subprocess.run(
        cli_cmd,
        cwd=fixture,
        env=base_env,
        capture_output=True,
        text=True,
        timeout=30,
    )
    assert ok.returncode == 0, f"expected 0 exit, got {ok.returncode}: {ok.stdout}\n{ok.stderr}"
    assert launched_flag.exists(), "expected stub VS Code launch"
    merged = json.loads(config_path.read_text(encoding="utf-8"))
    assert merged["userKey"] == 42
    assert merged["models"][0]["model"] == "served/local-27b"
    assert merged["tabAutocompleteModel"]["model"] == "served/local-27b"
    if os.name != "nt":
        assert stat.S_IMODE(config_path.stat().st_mode) == 0o640
    assert [p.name for p in continue_dir.iterdir()] == ["config.json"]
finally:
    server.shutdown()
    server.server_close()
PY

    if PYTHONPATH="$repo_root${PYTHONPATH:+:$PYTHONPATH}" "$py" -B -c "import pytest" >/dev/null 2>&1; then
        (
            cd "$tmp_dir" && \
            HOME="$tmp_dir/pytest-home" PYTHONPATH="$repo_root${PYTHONPATH:+:$PYTHONPATH}" \
                "$py" -B -m pytest -q -o "cache_dir=$tmp_dir/pytest-cache" \
                "$repo_root/tests/test_continue_runner.py"
        ) || return 1
    fi
    return 0
}

if run_check; then
    result=PASS
    status=0
fi

printf 'RUN-RESULT issue=4825 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
exit "$status"
