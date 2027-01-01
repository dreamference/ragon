r"""The code index as a node has it, in scopes of a real systemd user manager.

What a model load stops, and what the morning report counts.

`tests/test_code_index.py` runs the built router with stand-ins for `systemd-run` and `systemctl`,
and `tests/test_night_shift_index.py` reads canned output. Here the router, the scopes, the sandbox
and (for the morning report) the indexers are the real ones, in a user manager that belongs to the
test: no unit of the machine's own is started, stopped or seen.

    RAGON_TEST_CODE_BINARY=<ragon-code> systemd-run --user --scope --quiet \
        python -m pytest tests/test_code_index_scope.py

A process can enter a scope only from inside the same user manager's tree, so pytest itself is
started as one; `runs/7165.sh` does all of this.
"""

import asyncio
import gzip
import hashlib
import json
import os
import platform
import shutil
import signal
import subprocess
import sys
import tempfile
import threading
import time
from datetime import UTC, datetime, timedelta
from http.server import BaseHTTPRequestHandler, HTTPServer
from pathlib import Path
from types import SimpleNamespace

import pytest
from built_ragon import scratch_folder
from conftest import REAL_HOME, REAL_STOP_INDEX_SCOPES
from remote_conform import MockModel
from test_code_index import _setup_fixture_indexer, _wait_for_fixture_index

from dreamference.cli.code_index_setup import CodeIndexSetup
from dreamference.hardware.hardware_manager import HardwareManager
from dreamference.night_shift import night_shift_index
from dreamference.night_shift.night_shift_index import NightShiftIndex
from dreamference.night_shift.night_shift_runner import NightShiftRunner
from dreamference.night_shift.night_shift_settings import NightShiftSettings
from dreamference.vllm_server.vllm_server_manager import VLLMServerManager

BINARY = os.environ.get("RAGON_TEST_CODE_BINARY", "")
# Folders with the files of a release, `install.sh` among them: the one to test, and an older one.
KIT = os.environ.get("RAGON_TEST_KIT", "")
PREVIOUS_KIT = os.environ.get("RAGON_TEST_PREVIOUS_KIT", "")
INSTALL = Path(REAL_HOME, ".local", "share", "dreamference", "ragon")
TOOLS = Path(os.environ.get("RAGON_CODE_TOOLS_DIR") or INSTALL / "bin")
INDEXERS = Path(os.environ.get("RAGON_CODE_INDEXERS_DIR") or INSTALL / "indexers")
STOCK = Path("/usr/lib/systemd/user")
MANAGER = Path("/usr/lib/systemd/systemd")
STOCK_UNITS = (
    *(f"{name}.target" for name in ("basic", "default", "exit", "paths", "shutdown", "sockets")),
    *("timers.target", "systemd-exit.service"),
)

pytestmark = pytest.mark.skipif(
    not BINARY,
    reason="set RAGON_TEST_CODE_BINARY to the ragon-code binary built from this checkout",
)


class IdleModel(BaseHTTPRequestHandler):
    """A model server that is up and has no request: the router asks for its metrics first."""

    def do_GET(self):
        self.send_response(200)
        self.send_header("Content-Length", "0")
        self.end_headers()

    def log_message(self, *_args):
        pass


class IndexHost:
    """What the test's own user manager says about its index scopes."""

    def __init__(self, ended: Path):
        self.ended = ended

    def scopes(self) -> list[str]:
        listed = subprocess.run(
            ["systemctl", "--user", "list-units", "--plain", "--no-legend", "ragon-index-*.scope"],
            capture_output=True,
            text=True,
            timeout=30,
            check=True,
        )
        return [line.split()[0] for line in listed.stdout.splitlines() if line.strip()]

    def processes(self, scope: str) -> dict[int, str]:
        """The processes in a scope's control group, by pid, each with its command line."""
        shown = subprocess.run(
            ["systemctl", "--user", "show", scope, "-p", "ControlGroup", "--value"],
            capture_output=True,
            text=True,
            timeout=30,
            check=True,
        )
        group = Path("/sys/fs/cgroup" + shown.stdout.strip())
        return {
            int(pid): Path("/proc", pid, "cmdline").read_bytes().replace(b"\0", b" ").decode()
            for pid in (group / "cgroup.procs").read_text().split()
        }


def _alive(pid: int) -> bool:
    """Whether a process still runs; one that only waits for its parent to read its exit does not."""
    try:
        stat = Path("/proc", str(pid), "stat").read_text()
    except (FileNotFoundError, ProcessLookupError):
        return False
    return stat.rpartition(")")[2].split()[0] not in ("Z", "X")


def _stock_units(folder: Path) -> Path:
    """The units a user manager cannot do without, and no other of the machine's."""
    folder.mkdir()
    for name in STOCK_UNITS:
        shutil.copy(STOCK / name, folder / name)
    return folder


@pytest.fixture
def idle_model():
    """The port of an idle model server."""
    model = HTTPServer(("127.0.0.1", 0), IdleModel)
    threading.Thread(target=model.serve_forever, daemon=True).start()
    yield model.server_port
    model.shutdown()
    model.server_close()


def _end_manager(manager: subprocess.Popen, runtime: Path) -> None:
    """Ends the test's user manager with all it runs, and removes its runtime folder."""
    # SIGTERM reaches the manager's exit target: every scope it still has is stopped first.
    manager.send_signal(signal.SIGTERM)
    try:
        manager.wait(timeout=30)
    except subprocess.TimeoutExpired:
        manager.kill()
        manager.wait()
    # The manager keeps a folder nobody may open there, which would keep the rest from going.
    closed = runtime / "systemd" / "inaccessible" / "dir"
    if closed.is_dir():
        closed.chmod(0o700)
    shutil.rmtree(runtime, ignore_errors=True)


@pytest.fixture
def index_host(tmp_path, monkeypatch, idle_model):
    assert Path(BINARY).is_file(), f"RAGON_TEST_CODE_BINARY is no file: {BINARY}"
    assert MANAGER.is_file(), "this machine has no systemd user manager"
    own = Path("/proc/self/cgroup").read_text()
    assert f"/user@{os.getuid()}.service/" in own, (
        "a scope takes a process only from its own user manager's tree: start pytest with "
        f"`systemd-run --user --scope --quiet` (now in {own.strip()})"
    )
    machine = os.environ.get("XDG_RUNTIME_DIR") or f"/run/user/{os.getuid()}"
    home = tmp_path / "home"
    units = home / ".config" / "systemd" / "user"
    units.mkdir(parents=True)
    stock = _stock_units(tmp_path / "stock-units")
    shims = tmp_path / "shims"
    shims.mkdir()
    ended = tmp_path / "ended-scopes"
    commands = {
        # The router asks docker which containers run; none of the machine's may count here.
        "docker": "exit 0\n",
        # The real command, which starts the real scope and ends with the exit of what ran in it.
        "systemd-run": f"""for word do
    case "$word" in --unit=*) unit=${{word#--unit=}};; esac
done
/usr/bin/systemd-run "$@"
code=$?
[ -z "$unit" ] || echo "$unit $code" >> '{ended}'
exit $code
""",
    }
    for name, script in commands.items():
        (shims / name).write_text("#!/bin/sh\n" + script)
        (shims / name).chmod(0o755)
    # A socket path has 107 bytes at most, which pytest's own folder can use up.
    runtime = Path(tempfile.mkdtemp(prefix="rws-", dir="/tmp"))

    for name in list(os.environ):
        if name == "DBUS_SESSION_BUS_ADDRESS" or name.startswith(("XDG_", "SYSTEMD_")):
            monkeypatch.delenv(name)
    monkeypatch.setenv("HOME", str(home))
    monkeypatch.setenv("PATH", f"{shims}:/usr/bin:/bin")
    monkeypatch.setenv("XDG_RUNTIME_DIR", str(runtime))
    monkeypatch.setenv("SYSTEMD_UNIT_PATH", f"{units}:{stock}")
    monkeypatch.setenv("DREAMFERENCE_VLLM_HOST", f"http://127.0.0.1:{idle_model}")
    monkeypatch.setenv("RAGON_CODE_SCRATCH_DIR", str(tmp_path / "scratch"))
    monkeypatch.delenv("RAGON_NIGHT_RUN", raising=False)

    log = tmp_path / "manager.log"
    scope = ["systemd-run", "--user", "--scope", "--quiet", "--property=Delegate=yes"]
    inner = [f"{name}={os.environ[name]}" for name in ("XDG_RUNTIME_DIR", "SYSTEMD_UNIT_PATH")]
    manager_options = ("--user", "--unit=basic.target", "--log-target=console")
    with log.open("w") as output:
        # Not the shim: a scope is then this very process, and the signal below is the manager's.
        manager = subprocess.Popen(
            [*scope, "env", *inner, str(MANAGER), *manager_options],
            executable="/usr/bin/systemd-run",
            env={**os.environ, "XDG_RUNTIME_DIR": machine},
            stdout=output,
            stderr=output,
        )
    try:
        deadline = time.monotonic() + 30
        while manager.poll() is None and not (runtime / "systemd" / "private").exists():
            assert time.monotonic() < deadline, "the test's user manager did not answer in 30 s"
            time.sleep(0.05)
        assert manager.poll() is None, log.read_text()[-3000:]
        running = Path(f"/proc/{manager.pid}/cmdline").read_bytes()
        assert running.startswith(os.fsencode(MANAGER)), (
            f"the manager would outlive us: {running!r}"
        )
        yield IndexHost(ended)
    finally:
        _end_manager(manager, runtime)


def _router(tmp_path, monkeypatch) -> str:
    """Installs the built router as the node has it, where the night run looks for it."""
    bin_dir = tmp_path / "install" / "bin"
    bin_dir.mkdir(parents=True, exist_ok=True)
    shutil.copy2(BINARY, bin_dir / "ragon-code")
    monkeypatch.setattr(night_shift_index, "INSTALL_DIR", str(tmp_path / "install"))
    return NightShiftIndex.executable()


def _commit(repo: Path, files: dict[str, str]) -> None:
    """Writes the files into `repo` and makes it a git repository with one commit."""
    for name, text in files.items():
        (repo / name).parent.mkdir(parents=True, exist_ok=True)
        (repo / name).write_text(text)
    for command in (
        ["init", "-q"],
        ["add", "-A"],
        ["-c", "user.name=t", "-c", "user.email=t@example.com", "commit", "-qm", "fixture"],
    ):
        subprocess.run(["git", *command], cwd=repo, check=True, timeout=30)


class PreflightReachedError(Exception):
    """Ends the load where it would look at the host's memory."""


def test_a_model_load_waits_until_the_running_index_scope_is_gone(
    index_host, tmp_path, monkeypatch
):
    repo = tmp_path / "repo"
    repo.mkdir()
    (repo / "sample.py").write_text("def indexed_symbol(): pass\n")
    cache = tmp_path / "cache"
    _setup_fixture_indexer(tmp_path, monkeypatch)
    monkeypatch.setenv("RAGON_CODE_TOOLS_DIR", CodeIndexSetup.bin_dir())
    monkeypatch.setenv("RAGON_CODE_INDEXERS_DIR", str(tmp_path / "indexers"))
    monkeypatch.setenv("CBM_CACHE_DIR", str(cache))

    manager = VLLMServerManager()
    monkeypatch.setattr(manager, "is_docker_available", lambda: True)
    monkeypatch.setattr(manager, "ensure_docker_image", lambda image: True)
    monkeypatch.setattr(
        HardwareManager, "detect_gb10_hardware", lambda: SimpleNamespace(is_gb10=True)
    )
    monkeypatch.setattr(VLLMServerManager, "_stop_index_scopes", REAL_STOP_INDEX_SCOPES)
    at_preflight = {}

    def preflight():
        at_preflight["scopes"] = index_host.scopes()
        at_preflight["alive"] = {pid: command for pid, command in running.items() if _alive(pid)}
        raise PreflightReachedError

    monkeypatch.setattr(manager, "check_host_safety", preflight)
    log = tmp_path / "router.log"
    with (
        log.open("w") as output,
        subprocess.Popen(
            [_router(tmp_path, monkeypatch), "index", "--wait"],
            cwd=repo,
            stdout=output,
            stderr=subprocess.STDOUT,
            start_new_session=True,
        ) as index,
    ):
        try:
            _wait_for_fixture_index(index, cache / "symbols", log)
            [scope] = index_host.scopes()
            running = index_host.processes(scope)
            assert any("index_repository" in command for command in running.values()), running

            with pytest.raises(PreflightReachedError):
                manager.start_server(model="fixture", docker_image="fixture")

            assert at_preflight == {"scopes": [], "alive": {}}
            assert index.wait(timeout=10) == 0, log.read_text()
            assert "deferred: stopped" in log.read_text()
        finally:
            if index.poll() is None:
                os.killpg(index.pid, signal.SIGKILL)
                index.wait(timeout=5)


def test_the_morning_report_counts_the_runs_that_left_an_index(index_host, tmp_path, monkeypatch):
    router = _router(tmp_path, monkeypatch)
    monkeypatch.setenv("RAGON_CODE_TOOLS_DIR", str(TOOLS))
    monkeypatch.setenv("RAGON_CODE_INDEXERS_DIR", str(INDEXERS))
    repo = tmp_path / "repo"
    files = {
        "pkg/__init__.py": "def area(r):\n    return 3.14 * r * r\n",
        "main.py": "from pkg import area\n\ndef total():\n    return area(2)\n",
        "web/package.json": '{"name": "web", "version": "1.0.0"}\n',
        "web/math.ts": "export function square(n: number): number { return n * n; }\n",
        "web/index.ts": 'import { square } from "./math";\nconsole.log(square(3));\n',
        "broken/package.json": '{"name": "broken", "version": "1.0.0"}\n',
        "broken/tsconfig.json": '{"extends": "./absent.json", "files": ["absent.ts"]}\n',
        "broken/cube.ts": "export function cube(n: number): number { return n * n * n; }\n",
    }
    _commit(repo, files)

    started = datetime.now(UTC)
    notes = []
    NightShiftRunner.refresh_indexes(
        [{"repo": str(repo)}],
        NightShiftSettings({"index": True, "index_timeout": "5m"}),
        started + timedelta(minutes=10),
        notes,
    )
    report = NightShiftRunner._write_report(tmp_path, started, [], notes)
    assert report is not None

    # What happened, seen without the router's own account of it: the exit of each scope ...
    runs = dict(line.rsplit(" ", 1) for line in index_host.ended.read_text().splitlines())
    left = [unit for unit, code in runs.items() if code == "0"]
    [broken] = [unit for unit, code in runs.items() if code != "0"]
    assert broken.endswith("-scip-typescript-broken"), runs
    assert index_host.scopes() == []
    # ... and the index each one left, or did not leave, behind.
    answers = {
        "area": "exact pkg/__init__.py:1",
        "total": "exact main.py:3",
        "square": "exact web/math.ts:1",
        "cube": "heuristic broken/cube.ts:1",
    }
    for name, row in answers.items():
        found = subprocess.run(
            [router, "def", name], cwd=repo, capture_output=True, text=True, timeout=60, check=True
        )
        assert any(line.startswith(row) for line in found.stdout.splitlines()), found.stdout
    assert len(left) == len(answers), runs

    expected = (
        f"- Code index of {repo}: {len(left)} ok, 1 failed (scip-typescript-broken failed: exit 1;"
    )
    assert any(line.startswith(expected) for line in report.read_text().splitlines())


# What an indexer or its setup would look for, and a clean machine may lack.
TOOLCHAINS = frozenset(
    ["node", "nodejs", "npm", "npx", "go", "java", "javac", "dotnet", "mvn", "gradle"]
)


def _said(command: list, cwd: Path, *, timeout: int = 300) -> str:
    """What a command that succeeds prints, both streams together."""
    done = subprocess.run(
        [str(word) for word in command],
        cwd=cwd,
        stdin=subprocess.DEVNULL,
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        text=True,
        timeout=timeout,
        check=False,
    )
    assert done.returncode == 0, f"{command} ended with {done.returncode}:\n{done.stdout[-3000:]}"
    return done.stdout


def _only_scopes_path(tmp_path: Path) -> str:
    """A PATH with this machine's programs and the fixture's stand-ins, and no toolchain."""
    programs = tmp_path / "no-toolchain"
    programs.mkdir()
    for folder in (Path("/usr/bin"), Path("/bin")):
        for program in folder.iterdir():
            link = programs / program.name
            if program.name not in TOOLCHAINS and not link.is_symlink():
                link.symlink_to(program)
    return f"{tmp_path / 'shims'}:{programs}"


def test_without_a_toolchain_setup_leaves_a_working_universal_index(
    index_host, tmp_path, monkeypatch
):
    """A node that has no Node.js, Go, Java or .NET: what setup says, and what the index answers."""
    monkeypatch.setenv("PATH", _only_scopes_path(tmp_path))
    for name in ("JAVA_HOME", "GOROOT", "DOTNET_ROOT"):
        monkeypatch.delenv(name, raising=False)
    for name in [name for name in os.environ if name.startswith("RAGON_CODE_")]:
        monkeypatch.delenv(name)
    assert not [name for name in TOOLCHAINS if shutil.which(name)]
    installed = Path(os.environ["HOME"], ".local", "share", "dreamference", "ragon", "bin")
    installed.mkdir(parents=True)
    shutil.copy2(BINARY, installed / "ragon-code")

    # The command the package installs. Its exit is not asked: without Node.js it is 1 today.
    setup = subprocess.run(
        [Path(sys.executable).with_name("ragon-admin"), "code", "setup"],
        cwd=tmp_path,
        capture_output=True,
        text=True,
        timeout=300,
        check=False,
    ).stdout

    for told in (
        "scip-go: no Go toolchain found; not installed",
        "scip-java: no JDK 17 or newer found; not installed",
        "scip-dotnet: no .NET SDK 8 or newer found; not installed",
        "Node.js is not installed: Python, TypeScript and JavaScript will be indexed by the "
        "universal layer only",
        "Installed codebase-memory-mcp",
    ):
        assert told in setup, setup
    repo = tmp_path / "repo"
    _commit(
        repo,
        {
            "main.py": "def area(r):\n    return 3.14 * r * r\n\ndef total():\n    return area(2)\n",
            "go.mod": "module example.com/fixture\n\ngo 1.22\n",
            "main.go": "package main\n\nfunc Perimeter() int { return 4 }\n\nfunc main() {}\n",
        },
    )
    router = installed / "ragon-code"
    _said([router, "index", "--wait"], repo)

    # Every run was the universal layer's, and it left a working index ...
    runs = dict(line.rsplit(" ", 1) for line in index_host.ended.read_text().splitlines())
    assert runs and set(runs.values()) == {"0"}, runs
    for name, row in {"total": "heuristic main.py:4", "Perimeter": "heuristic main.go:3"}.items():
        found = _said([router, "def", name], repo, timeout=60)
        assert any(line.startswith(row) for line in found.splitlines()), found
    # ... and the index says which languages it lacks the exact layer for, and why.
    status = _said([router, "status"], repo, timeout=60)
    for indexer, needs in {"scip-python": "Node.js", "scip-go": "a Go toolchain"}.items():
        why = f"{indexer} is not installed: it needs {needs}, then `ragon-admin code setup`"
        assert why in status, status


def _install_kit(kit: Path, home: Path, log: Path) -> None:
    """Installs a release's files into `home` the way a person does, over what is there."""
    options = ("--role", "node", "--no-host-setup", "--no-advertise", "--no-model", "--no-app")
    with log.open("w") as output:
        done = subprocess.run(
            ["bash", str(kit / "install.sh"), "--from", str(kit), *options],
            cwd=home,
            stdin=subprocess.DEVNULL,
            stdout=output,
            stderr=subprocess.STDOUT,
            timeout=900,
            check=False,
        )
    assert done.returncode == 0, log.read_text()[-3000:]


def _helper_in(kit: Path) -> str:
    """The digest of the `ragon-code` a release carries."""
    packed = kit / f"ragon-code-{platform.machine()}-unknown-linux-gnu.gz"
    return hashlib.sha256(gzip.decompress(packed.read_bytes())).hexdigest()


def _navigate(ragon: Path, repo: Path, monkeypatch, name: str) -> tuple[str, str]:
    """One `ragon exec` of the installed launcher, whose model asks the index for a definition.

    Returns the first request, which has the prompt, and what the tool answered.
    """
    call = {
        "type": "function_call",
        "id": "fc_1",
        "call_id": "call_1",
        "name": "code_def",
        "arguments": json.dumps({"name": name}),
    }
    model = asyncio.run(MockModel(text="done", items=[[call]]).start())
    try:
        monkeypatch.setenv("DREAMFERENCE_VLLM_HOST", f"http://127.0.0.1:{model.port}")
        said = _said([ragon, "exec", "--skip-git-repo-check", f"Where is {name}?"], repo)
    finally:
        asyncio.run(model.stop())
    assert len(model.requests) == 2, said
    answers = [
        item
        for item in json.loads(model.requests[1])["input"]
        if item.get("type") == "function_call_output" and item.get("call_id") == "call_1"
    ]
    assert len(answers) == 1, said
    return model.requests[0].decode(), json.dumps(answers[0]["output"])


def _processes_of(folder: Path) -> list[str]:
    """The command lines that name something in `folder`."""
    lines = []
    for process in Path("/proc").glob("[0-9]*"):
        try:
            line = (process / "cmdline").read_bytes().replace(b"\0", b" ").decode(errors="replace")
        except OSError:
            continue
        if str(folder) in line:
            lines.append(line)
    return lines


@pytest.fixture
def kit_home(index_host, tmp_path, monkeypatch):
    """A home folder for an installed release, with no setting that names a helper."""
    home = scratch_folder("code-index-kit-")
    monkeypatch.setenv("HOME", str(home))
    for name in [n for n in os.environ if n.startswith("RAGON_") and "_TEST_" not in n]:
        monkeypatch.delenv(name)
    sudo = tmp_path / "shims" / "sudo"
    sudo.write_text("#!/bin/sh\nexit 1\n")
    sudo.chmod(0o755)
    yield home
    # The launcher leaves `ragon-code session` behind, which ends by itself once it sees it gone.
    deadline = time.monotonic() + 60
    while (left := _processes_of(home)) and time.monotonic() < deadline:
        time.sleep(0.2)
    shutil.rmtree(home)
    assert not left, left


@pytest.mark.skipif(
    not (KIT and PREVIOUS_KIT),
    reason="set RAGON_TEST_KIT and RAGON_TEST_PREVIOUS_KIT to the files of two releases",
)
def test_an_update_keeps_the_index_helper_the_launcher_finds(
    kit_home, idle_model, tmp_path, monkeypatch
):
    """The installed launcher finds the helper of its own release, before an update and after it."""
    installed = kit_home / ".local" / "share" / "dreamference" / "ragon" / "bin"
    ragon = kit_home / ".local" / "bin" / "ragon"
    repo = kit_home / "repo"
    _commit(
        repo, {"main.py": "def area(r):\n    return r * r\n\ndef total():\n    return area(2)\n"}
    )
    versions = []
    for kit in (Path(PREVIOUS_KIT), Path(KIT)):
        _install_kit(kit, kit_home, tmp_path / f"install-{len(versions)}.log")
        helper = installed / "ragon-code"
        assert hashlib.sha256(helper.read_bytes()).hexdigest() == _helper_in(kit), kit
        # What `ragon-admin code setup` fetches, from where this machine already has it.
        for name in ("codebase-memory-mcp", ".codebase-memory-mcp.sha256", "scip", ".scip.sha256"):
            shutil.copy2(TOOLS / name, installed / name)
        monkeypatch.setenv("DREAMFERENCE_VLLM_HOST", f"http://127.0.0.1:{idle_model}")
        symbol, line = "total", 4
        if versions:
            # Keep the old index in place and ask for a definition only the refreshed index can have.
            source = (repo / "main.py").read_text()
            _commit(repo, {"main.py": source + "\n\ndef updated_total():\n    return area(3)\n"})
            symbol, line = "updated_total", 8
        _said([helper, "index", "--wait"], repo)

        prompt, answer = _navigate(ragon, repo, monkeypatch, symbol)

        assert "# Code navigation" in prompt, kit
        assert "index for this repository is being built" not in prompt, kit
        assert f"main.py:{line}" in answer, answer
        versions.append(_said([ragon, "--version"], repo))
    # Two releases, or the second install proved nothing.
    assert versions[0] != versions[1]
    assert _helper_in(Path(PREVIOUS_KIT)) != _helper_in(Path(KIT))
