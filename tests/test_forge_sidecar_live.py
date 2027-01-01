"""tests/forge_sidecar_live.py, the Windows forge job's driver, run for real against a stand-in forge.

The stand-in is a separate program with the recorded forge answers and an SSH greeting, laid out
like stage.sh's folder, so the boot, the ports, the listener check and the stop are the real ones.
The driver must pass on a good forge and fail on every way the job could be green for nothing.
"""

import os
import subprocess
import sys
from pathlib import Path

import forge_sidecar_live as driver
import psutil
import pytest

ROOT = Path(__file__).resolve().parent.parent
posix_only = pytest.mark.skipif(sys.platform == "win32", reason="the stand-in is a #! script")

STAND_IN = """#!{python}
import os, socket, sys, threading
from http.server import HTTPServer
sys.path.insert(0, {tests!r})
import sidecar_conformance as sc
args = sys.argv[1:]
flag = lambda name: args[args.index(name) + 1]
assert args[0] == "serve" and open(flag("--found")).read() == "[]"
assert os.path.isdir(os.environ["RAGON_FORGE_INSTALL"])
open({pidfile!r}, "w").write(str(os.getpid()))
fault = {fault!r}
if fault == "dies":
    sys.exit(3)
ssh = socket.create_server((sc.LOOPBACK, int(flag("--ssh"))))
def greet():
    while True:
        conn, _ = ssh.accept()
        conn.sendall(b"HTTP/1.1 400\\r\\n" if fault == "no ssh" else b"SSH-2.0-Go\\r\\n")
        conn.close()
threading.Thread(target=greet, daemon=True).start()
if fault == "drifted":
    answer = sc._Handler._forge
    sc._Handler._forge = lambda self: (
        self._reply(200, {{}}) if self.path == "/api/v1/version" else answer(self)
    )
server = HTTPServer((sc.LOOPBACK, int(flag("--http"))), sc._Handler)
server.kind = "forge"
server.serve_forever()
"""


NETSTAT_STAND_IN = """#!{python}
import psutil, sys
options = sys.argv[1:]
assert options[-2:] == ["-p", "tcp"] and set(options[:-2]) in ({{"-an"}}, {{"-an", "-l"}}), options
def row(proto, ip, port):
    # Like macOS, an IPv6 address is cut to 16 characters unless -l asks for all of it.
    local = f"{{ip if '-l' in options else ip[:16]}}.{{port}}"
    print(f"{{proto:<5}}      0      0  {{local:<45}} {{'*.*':<45}} LISTEN")
print("Active Internet connections (including servers)")
print("Proto Recv-Q Send-Q  Local Address          Foreign Address        (state)")
row("tcp4", "*", 22)
row("tcp4", "*", 8888)
row("tcp6", "fe80::1234:5678:9abc:def0%en0", 7000)  # another program's link-local listener
seen = set()
for pid in psutil.pids():
    try:
        conns = psutil.Process(pid).net_connections(kind="tcp")
    except psutil.Error:
        continue
    for conn in conns:
        if conn.status != "LISTEN" or (conn.laddr.ip, conn.laddr.port) in seen:
            continue
        seen.add((conn.laddr.ip, conn.laddr.port))
        ip = "*" if conn.laddr.ip in ("0.0.0.0", "::") else conn.laddr.ip
        proto = "tcp6" if ":" in conn.laddr.ip else "tcp4"
        row(proto, ip, conn.laddr.port)
"""


def _run(
    tmp_path: Path,
    fault: str,
    platform: str = "linux",
    extra_env: dict[str, str] | None = None,
    options: tuple[str, ...] = (),
) -> tuple[subprocess.CompletedProcess[str], Path]:
    """The driver's result over a stand-in with this fault, and the stand-in's pid file."""
    stage, pidfile = tmp_path / "stage", tmp_path / "pid"
    (stage / "forge").mkdir(parents=True)
    program = stage / "ragon-forge"
    program.write_text(
        STAND_IN.format(
            python=sys.executable, tests=str(ROOT / "tests"), pidfile=str(pidfile), fault=fault
        )
    )
    program.chmod(0o755)
    if fault != "no forgejo":
        (stage / "forge" / "forgejo").touch()
    env = {k: v for k, v in os.environ.items() if not k.startswith(("RAGON_SIDECAR", "PYTEST"))}
    if extra_env:
        env.update(extra_env)
    command = [sys.executable, str(ROOT / "tests/forge_sidecar_live.py")]
    result = subprocess.run(
        [*command, "--stage", str(stage), "--platform", platform, *options],
        capture_output=True,
        text=True,
        env=env,
        timeout=240,
    )
    return result, pidfile


@pytest.mark.xfail(strict=True, raises=AssertionError, reason="bug #6701: driver imports stale package")
def test_the_driver_imports_its_own_checkout(tmp_path):
    stale = tmp_path / "dreamference"
    stale.mkdir()
    (stale / "__init__.py").write_text('raise ImportError("stale package")\n', encoding="utf-8")
    result = subprocess.run(
        [sys.executable, str(ROOT / "tests/forge_sidecar_live.py"), "--help"],
        cwd=tmp_path,
        env={**os.environ, "PYTHONPATH": str(tmp_path)},
        capture_output=True,
        text=True,
        check=False,
        timeout=30,
    )
    assert result.returncode == 0, result.stderr
    assert "--stage" in result.stdout


@posix_only
def test_a_good_forge_passes_every_case_and_is_stopped(tmp_path):
    result, pidfile = _run(tmp_path, "")
    assert result.returncode == 0, result.stdout[-3000:] + result.stderr[-3000:]
    count = len(driver.wanted("linux"))
    assert f"forge conformance: {count} live tests passed" in result.stdout
    assert "SKIPPED" not in result.stdout
    assert not psutil.pid_exists(int(pidfile.read_text()))


@posix_only
def test_the_forge_is_booted_on_the_ports_the_caller_names(tmp_path, claim):
    http, ssh = claim(), claim()
    result, _ = _run(tmp_path, "", options=("--http", str(http), "--ssh", str(ssh)))
    assert result.returncode == 0, result.stdout[-3000:] + result.stderr[-3000:]
    assert f"live tests passed on ports {http} and {ssh}" in result.stdout


@posix_only
@pytest.mark.parametrize(
    "stand_in", [NETSTAT_STAND_IN, "#!/bin/sh\n"], ids=["netstat-lists", "netstat-silent"]
)
def test_a_good_forge_passes_without_root_system_socket_scan(tmp_path, stand_in):
    hooks, bins = tmp_path / "hooks", tmp_path / "bin"
    hooks.mkdir()
    bins.mkdir()
    (hooks / "sitecustomize.py").write_text(
        "import psutil\n"
        "def _needs_root(kind='inet'):\n"
        "    raise psutil.AccessDenied(0)\n"
        "psutil.net_connections = _needs_root\n"
    )
    netstat = bins / "netstat"
    netstat.write_text(stand_in.format(python=sys.executable))
    netstat.chmod(0o755)
    pythonpath = os.environ.get("PYTHONPATH", "")
    extra_env = {
        "PYTHONPATH": f"{hooks}{os.pathsep}{pythonpath}" if pythonpath else str(hooks),
        "PATH": f"{bins}{os.pathsep}{os.environ.get('PATH', '')}",
    }
    result, pidfile = _run(tmp_path, "", platform="macos", extra_env=extra_env)
    assert result.returncode == 0, result.stdout[-3000:] + result.stderr[-3000:]
    count = len(driver.wanted("macos"))
    assert f"forge conformance: {count} live tests passed" in result.stdout
    assert "SKIPPED" not in result.stdout
    assert not psutil.pid_exists(int(pidfile.read_text()))


@posix_only
@pytest.mark.parametrize(
    ("fault", "said"),
    [
        ("drifted", "[linux-forge-api needs sign-in]: failure"),
        ("no ssh", "test_live_forge_answers_git_over_ssh: failure"),
        ("dies", "ragon-forge ended with exit 3 before it answered"),
        ("no forgejo", "the stage is incomplete"),
    ],
)
def test_a_broken_forge_fails_the_run(tmp_path, fault, said):
    result, pidfile = _run(tmp_path, fault)
    assert result.returncode != 0
    assert said in result.stdout + result.stderr
    assert not pidfile.exists() or not psutil.pid_exists(int(pidfile.read_text()))


@pytest.mark.parametrize(
    ("body", "expected", "said"),
    [
        ('<testcase name="a"/><testcase name="b"/>', 2, ""),
        ('<testcase name="a"/><testcase name="b"><skipped/></testcase>', 2, "b: skipped"),
        ('<testcase name="a"/>', 2, "1 tests ran, 2 are expected"),
    ],
)
def test_a_skipped_or_missing_case_is_a_failure(tmp_path, body, expected, said):
    report = tmp_path / "report.xml"
    report.write_text(f"<testsuites><testsuite>{body}</testsuite></testsuites>")
    why = driver.verdict(report, expected)
    assert said in why
    assert bool(why) == bool(said)


def test_the_run_covers_every_recorded_forge_case():
    cases = driver.sc.load()["sidecars"]["forge"]["cases"]
    tests = driver.wanted("windows")
    assert len(tests) == len(set(tests)) == len(cases) + 2
    assert all(any(f"[windows-forge-{case['name']}]" in test for test in tests) for case in cases)
