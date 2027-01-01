"""Which platform runs/920.sh and runs/920.ps1 name in a receipt (tracker #920).

The scripts run here as they are, with stand-ins for what they ask: the engine, the card tools and
the interpreter that would put the table to the gate. That one only prints what it was started with.
"""

import os
import shutil
import socket
import subprocess
import sys
import time
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parents[1]
PWSH = os.environ.get("RAGON_TEST_PWSH") or shutil.which("pwsh")
ENGINE = """
import http.server, sys

class Engine(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        self.send_response(200)
        self.end_headers()
        self.wfile.write(b'{"data": [{"id": "m", "owned_by": "ragon-engine"}]}')

    do_POST = do_GET

    def log_message(self, *args):
        pass

http.server.HTTPServer(("127.0.0.1", int(sys.argv[sys.argv.index("--port") + 1])), Engine).serve_forever()
"""
PYTHON = """#!/usr/bin/env bash
case "$*" in
    '-m venv '*) mkdir -p "$3/bin" && cp "$0" "$3/bin/python3" ;;
    '-m pip '*) ;;
    '- '* | *'920.py run '*) echo "PROVES ${!#}" ;;
    *) exec "$REAL_PYTHON" "$@" ;;
esac
"""


def program(path, text):
    path.write_text(text)
    path.chmod(0o755)


@pytest.fixture
def engine(tmp_path):
    """A process named ragon-serve that answers as the engine does; it and its port."""
    with socket.socket() as free:
        free.bind(("127.0.0.1", 0))
        port = free.getsockname()[1]
    (tmp_path / "engine.py").write_text(ENGINE)
    (tmp_path / "ragon-serve").symlink_to(sys.executable)
    running = subprocess.Popen(
        [str(tmp_path / "ragon-serve"), str(tmp_path / "engine.py"), "--port", str(port)]
    )
    for _ in range(100):
        with socket.socket() as probe:
            if probe.connect_ex(("127.0.0.1", port)) == 0:
                break
        time.sleep(0.1)
    yield running.pid, port
    running.kill()
    running.wait()


@pytest.mark.skipif(sys.platform != "linux", reason="reads the engine's process under /proc")
@pytest.mark.xfail(strict=True, reason="bug #920: any NVIDIA card in the box made it linux-rtx")
@pytest.mark.parametrize(
    ("on_amd", "on_nvidia", "code", "expected"),
    [
        (True, False, 0, "PROVES linux-amd"),
        (False, False, 75, "BLOCKED: "),
        (True, True, 75, "BLOCKED: "),
    ],
    ids=["amd-engine-beside-an-nvidia-card", "engine-on-neither", "engine-on-both"],
)
def test_the_receipt_names_the_card_the_engine_runs_on(
    tmp_path, engine, on_amd, on_nvidia, code, expected
):
    done = run_sh(tmp_path, engine, on_amd, on_nvidia)
    assert expected in done.stdout, done.stdout + done.stderr
    assert done.returncode == code
    assert ("RUN-RESULT issue=920 result=PASS" in done.stdout) is (code == 0)


@pytest.mark.skipif(sys.platform != "linux", reason="reads the engine's process under /proc")
def test_an_engine_on_the_nvidia_card_is_linux_rtx(tmp_path, engine):
    done = run_sh(tmp_path, engine, False, True)
    assert done.returncode == 0 and "PROVES linux-rtx" in done.stdout, done.stdout + done.stderr


def run_sh(tmp_path, engine, on_amd, on_nvidia):
    pid, port = engine
    shims = tmp_path / "bin"
    shims.mkdir()
    program(shims / "uname", '#!/bin/sh\n[ "$1" = -s ] && echo Linux || echo x86_64\n')
    program(
        shims / "nvidia-smi",
        '#!/bin/sh\ncase "$1" in\n-L) echo "GPU 0: a card" ;;\n'
        f"*) echo {pid if on_nvidia else 1} ;;\nesac\n",
    )
    program(shims / "python3", PYTHON)
    (tmp_path / "kfd" / (str(pid) if on_amd else "1")).mkdir(parents=True)
    return subprocess.run(
        ["bash", str(ROOT / "runs" / "920.sh")],
        env={
            **os.environ,
            "PATH": f"{shims}:{os.environ['PATH']}",
            "REAL_PYTHON": sys.executable,
            "RUN_PYTHON": str(shims / "python3"),
            "RAGON_RUN_KFD_PROCESSES": str(tmp_path / "kfd"),
            "RAGON_RUN_ENGINE_PORT": str(port),
            "RUN_REPO": str(ROOT),
            "RUN_ISSUE": "920",
            "RUN_PLATFORM": "linux",
            "RUN_HEAD": "a" * 40,
            "RUN_EVIDENCE": str(tmp_path / "evidence"),
        },
        capture_output=True,
        text=True,
        timeout=120,
        check=False,
    )


@pytest.mark.skipif(
    not PWSH and not os.environ.get("RAGON_REQUIRE_PWSH"),
    reason="pwsh is not installed (CI sets RAGON_REQUIRE_PWSH=1)",
)
@pytest.mark.xfail(strict=True, reason="bug #920: Windows has no run script")
@pytest.mark.parametrize(
    ("module", "expected"),
    [
        ("amdhip64_7.dll", "Platform: windows-amd"),
        ("nvcuda.dll", "Platform: windows-rtx"),
        ("kernel32.dll", "BLOCKED: "),
    ],
)
def test_windows_names_the_card_by_what_the_engine_loaded(tmp_path, module, expected):
    script = f"""
function Invoke-RestMethod {{ [pscustomobject]@{{ data = @([pscustomobject]@{{ owned_by = 'ragon-engine' }}) }} }}
function Get-NetTCPConnection {{ [pscustomobject]@{{ OwningProcess = 4 }} }}
function Get-Process {{ [pscustomobject]@{{ Modules = @([pscustomobject]@{{ ModuleName = '{module}' }}) }} }}
. '{ROOT / "runs" / "920.ps1"}'
"""
    (tmp_path / "start.ps1").write_text(script)
    done = subprocess.run(
        [PWSH, "-NoProfile", "-NonInteractive", "-File", str(tmp_path / "start.ps1")],
        cwd=tmp_path,
        # No valid run: after the platform is named, the script refuses to go on.
        env={**os.environ, "RUN_REPO": str(ROOT), "RUN_ISSUE": "0", "RUN_PLATFORM": "windows"}
        | {"RUN_HEAD": "", "RUN_EVIDENCE": str(tmp_path / "evidence")},
        capture_output=True,
        text=True,
        timeout=120,
        check=False,
    )
    assert expected in done.stdout, done.stdout + done.stderr
    assert done.returncode == (75 if expected == "BLOCKED: " else 1)
