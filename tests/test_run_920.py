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

NEEDS_PWSH = pytest.mark.skipif(
    not PWSH and not os.environ.get("RAGON_REQUIRE_PWSH"),
    reason="pwsh is not installed (CI sets RAGON_REQUIRE_PWSH=1)",
)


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


@NEEDS_PWSH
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
function Get-NetTCPConnection {{ [pscustomobject]@{{ LocalAddress = '127.0.0.1'; OwningProcess = 4 }} }}
function Get-Process {{ [pscustomobject]@{{ Modules = @([pscustomobject]@{{ ModuleName = '{module}' }}) }} }}
. '{ROOT / "runs" / "920.ps1"}'
exit $LASTEXITCODE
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


# Stands for runs/common.ps1, whose fixture needs a real Windows: it names the issue and runs the proof.
COMMON = """
function Invoke-IssueRun([string]$Issue, [string]$Receipt, [scriptblock]$Proof) {
    $evidence = $env:RUN_EVIDENCE
    $fixture = Join-Path $evidence 'fixture'
    & $Proof
    Write-Output ($Receipt -f $Issue, 'PASS', 'windows', 'x')
    exit 7
}
function Copy-RunSource { $env:RUN_EVIDENCE }
function Invoke-Logged([string]$Log) {
    Set-Content -Path (Join-Path $evidence $Log) -Value 'log'
    Write-Output "LOG $(Join-Path $evidence $Log)"
}
"""


def run_windows(tmp_path, script, owners, name="start"):
    """A script of runs/ on a box whose listeners are (address, process, module); its code and words."""
    runs = tmp_path / "repo" / "runs"
    runs.mkdir(parents=True, exist_ok=True)
    (runs / "common.ps1").write_text(COMMON)
    for file in ("920.ps1", "6929.ps1"):
        if (ROOT / "runs" / file).exists():
            shutil.copy(ROOT / "runs" / file, runs)
    (tmp_path / "evidence").mkdir(exist_ok=True)
    rows = ", ".join(
        f"[pscustomobject]@{{ LocalAddress = '{address}'; OwningProcess = {process} }}"
        for address, process, _ in owners
    )
    modules = "; ".join(f"{process} = '{module}'" for _, process, module in owners)
    (tmp_path / f"{name}.ps1").write_text(f"""
Set-StrictMode -Version Latest
function Invoke-RestMethod {{ [pscustomobject]@{{ data = @([pscustomobject]@{{ owned_by = 'ragon-engine' }}) }} }}
function Get-NetTCPConnection {{ {rows} }}
$held = @{{ {modules} }}
function Get-Process($Id) {{ [pscustomobject]@{{ Modules = @([pscustomobject]@{{ ModuleName = $held[[int]$Id] }}) }} }}
& '{runs / script}'
exit $LASTEXITCODE
""")
    done = subprocess.run(
        [PWSH, "-NoProfile", "-NonInteractive", "-File", str(tmp_path / f"{name}.ps1")],
        cwd=tmp_path,
        env={**os.environ, "RUN_REPO": str(tmp_path / "repo"), "HOME": str(tmp_path)}
        | {"RUN_EVIDENCE": str(tmp_path / "evidence")},
        capture_output=True,
        text=True,
        timeout=120,
        check=False,
    )
    return done.returncode, done.stdout + done.stderr


@NEEDS_PWSH
def test_the_windows_amd_proof_gives_a_receipt_for_its_own_issue(tmp_path):
    amd = [("127.0.0.1", 4, "amdhip64_7.dll")]
    code, said = run_windows(tmp_path, "6929.ps1", amd)
    assert "RUN-RESULT issue=6929 result=PASS" in said, said
    assert code == 7, "the exit code of the run comes through"
    code, said = run_windows(tmp_path, "920.ps1", amd)
    assert "RUN-RESULT issue=920 result=PASS" in said, said


@NEEDS_PWSH
def test_the_windows_amd_proof_gives_no_receipt_on_another_card(tmp_path):
    code, said = run_windows(tmp_path, "6929.ps1", [("127.0.0.1", 4, "nvcuda.dll")])
    assert code == 75 and "BLOCKED: " in said and "RUN-RESULT" not in said, said


@NEEDS_PWSH
def test_the_windows_amd_proof_uses_the_loopback_owner_and_isolates_evidence(tmp_path):
    owners = [
        ("127.0.0.2", 5, "nvcuda.dll"),
        ("127.0.0.1", 4, "amdhip64_7.dll"),
    ]
    evidence = tmp_path / "evidence"
    for name in ("first", "second"):
        code, said = run_windows(tmp_path, "6929.ps1", owners, name)
        assert code == 7 and "RUN-RESULT issue=6929 result=PASS" in said, said
    runs = list(evidence.glob("run-*/run.log"))
    assert len(runs) == 2, runs

    wrong = [
        ("127.0.0.2", 5, "amdhip64_7.dll"),
        ("127.0.0.1", 4, "nvcuda.dll"),
    ]
    code, said = run_windows(tmp_path, "6929.ps1", wrong, "wrong")
    assert code == 75 and "BLOCKED: " in said and "RUN-RESULT" not in said, said
