"""#3883 on a real supervisor: `advisor setup`, `status` and `remove` drive the built `ragon-supervisor`
and its stand-in engine. Only the model stage, the peer and the download are the suite's stand-ins.
runs/3883.sh copies this file into tests/ of its own copy. RAGON_3883_MODE is `hand` (a server
started by hand) or `agent` (a LaunchAgent in the login session; macOS, one root write)."""

import json
import os
import plistlib
import subprocess
import sys
import time
import urllib.error
import urllib.request
import uuid
from pathlib import Path
from socket import socket

import pytest

from dreamference.advisor.state import AdvisorState
from tests.test_advisor_command import *  # noqa: F403  (its fixtures: env, native_stage, ...)
from tests.test_advisor_command import run

for _name in [name for name in globals() if name.startswith("test_")]:
    del globals()[_name]  # the suite's own tests run in their own step

# The suite refuses sudo and launchctl to every test. This one changes one agent, of its own random label.
REAL_RUN, REAL_POPEN = subprocess.run, subprocess.Popen
BIN = Path(os.environ["RAGON_3883_BIN"])
AGENT = os.environ.get("RAGON_3883_MODE") == "agent"
MAC = sys.platform == "darwin"


def alive(pid):
    try:
        os.kill(pid, 0)
    except ProcessLookupError:
        return False
    return True


def wait(seconds, what, condition):
    until = time.monotonic() + seconds
    while not condition():
        assert time.monotonic() < until, f"no {what} within {seconds} s"
        time.sleep(0.1)


class Server:
    """The real supervisor behind the `ragon server` commands of the Advisor."""

    def __init__(self, native, tmp):
        self.native, self.original = native, native.original_run
        self.name = f"drill-3883-{uuid.uuid4().hex[:8]}"
        self.dir, self.home, self.loading = tmp / "node", tmp / "home", tmp / "loading"
        self.dir.mkdir()
        profile = self.home / ".local/share/dreamference"
        profile.mkdir(parents=True)
        native.env.root.mkdir(parents=True, exist_ok=True)
        (profile / "advisor").symlink_to(native.env.root)  # the record that the supervisor reads
        with socket() as free:
            free.bind(("127.0.0.1", 0))
            self.port = free.getsockname()[1]
        self.common = ["--name", self.name, "--state-dir", str(self.dir), "--host", "127.0.0.1"]
        self.common += ["--port", str(self.port)]
        self.engine = ["--", str(BIN / "ragon-standin-engine"), "--port", str(self.port)]
        self.engine += ["--hold-file", str(self.loading)]
        self.operations, self.pids, self.failure = [], set(), None
        self.label = f"ai.dreamference.{self.name}"
        self.target = f"gui/{os.getuid()}/{self.label}"
        self.plist = Path("/Library/LaunchAgents") / f"{self.label}.plist"
        if AGENT:
            self.register(tmp)

    def register(self, tmp):
        """The production agent's keys (macos_launchd.rs, plist), with the drill's own HOME."""
        log = str(self.dir / "launchd.log")
        words = [str(BIN / "ragon-supervisor"), "server", "run", *self.common, *self.engine]
        job = {
            "Label": self.label,
            "ProgramArguments": words,
            "EnvironmentVariables": {"HOME": str(self.home)},
            "LimitLoadToSessionType": "Aqua",
            "WorkingDirectory": str(self.dir),
            "RunAtLoad": True,
            "KeepAlive": {"SuccessfulExit": False},
            "ThrottleInterval": 10,
            "ProcessType": "Standard",
            "StandardOutPath": log,
            "StandardErrorPath": log,
        }
        made = tmp / "agent.plist"
        made.write_bytes(plistlib.dumps(job))
        install = ["sudo", "-n", "/usr/bin/install", "-o", "root", "-g", "wheel", "-m", "644"]
        self.own_agent([*install, str(made), str(self.plist)], check=True)

    def own_agent(self, words, **options):
        """sudo or launchctl on this test's own agent, past the suite's guard."""
        assert any(self.name in word for word in words), words
        with pytest.MonkeyPatch.context() as guard:
            guard.setattr(subprocess, "Popen", REAL_POPEN)
            return REAL_RUN(words, **options)

    def launchctl(self, *words):
        return self.own_agent(["/bin/launchctl", *words], capture_output=True, text=True, check=False)

    def ragon(self, operation, *extra, timeout=90):
        words = [str(BIN / "ragon-supervisor"), "server", operation, *extra, *self.common]
        if operation == "start" and not AGENT:
            words += self.engine
        env = {**os.environ, "HOME": str(self.home)}
        done = self.original(
            words, capture_output=True, text=True, timeout=timeout, check=False, env=env
        )
        if not MAC:  # the preflight on Linux: a supervisor there knows no service manager
            done.stdout = done.stdout.replace("service_state: n/a", "service_state: not installed")
        return done

    def command(self, words, *args, **options):
        """What the Advisor runs: `ragon server ...` goes to the real binary."""
        if list(words[1:2]) != ["server"]:
            return self.original(words, *args, **options)
        if words[2] != "status":
            self.operations.append(words[2])
        done = self.ragon(*words[2:], timeout=options.get("timeout", 90))
        print(f"$ ragon {' '.join(words[1:])} -> {done.returncode}\n{done.stdout}{done.stderr}")
        return done

    def answers(self):
        try:
            with urllib.request.urlopen(f"http://127.0.0.1:{self.port}/v1/models", timeout=2) as r:
                return r.status == 200
        except (urllib.error.URLError, OSError):
            return False

    def field(self, name):
        rows = self.ragon("status").stdout.splitlines()
        return next((row.split(": ", 1)[1] for row in rows if row.startswith(f"{name}: ")), None)

    def healthy(self):
        done = self.ragon("status")
        return done.returncode == 0 and self.answers()

    def processes(self):
        """The supervisor and engine that run now, as the supervisor's own file names them."""
        found = {}
        for path in self.dir.iterdir():
            if path.is_file() and path.stat().st_size < 100_000:
                for row in path.read_text(errors="replace").splitlines():
                    key, _, value = row.partition(": ")
                    if key in ("supervisor_pid", "engine_pid") and value.isdigit():
                        found[key] = int(value)
        self.pids |= set(found.values())
        return found

    def start(self):
        done = self.ragon("start", "--wait", "20")
        assert done.returncode == 0, done.stdout + done.stderr
        wait(20, "healthy server", self.healthy)
        found = self.processes()
        assert len(found) == 2 and all(map(alive, found.values())), found
        return found

    def load(self, original, *args):
        """The stage loads: the real server must have ended by now, engine and supervisor."""
        self.operations.append("stage")
        assert not [pid for pid in self.pids if alive(pid)], "the stage loaded beside the server"
        assert not self.answers()
        assert self.native.hold.readlink() == self.native.env.root.resolve()
        if self.failure:
            raise self.failure
        return original(*args)

    def end(self):
        self.loading.unlink(missing_ok=True)
        if AGENT:
            self.launchctl("bootout", self.target)
            self.own_agent(["sudo", "-n", "/bin/rm", "-f", str(self.plist)], check=True)
        else:
            self.ragon("stop", "--wait", "30")
        self.processes()
        wait(30, "end of every process", lambda: not [pid for pid in self.pids if alive(pid)])
        if AGENT:
            assert self.launchctl("print", self.target).returncode == 113
            assert not self.plist.exists()


@pytest.fixture
def server(native_stage, tmp_path, monkeypatch):
    real = Server(native_stage, tmp_path)
    native_stage.load = real.load
    monkeypatch.setattr(subprocess, "run", real.command)
    try:
        yield real
    finally:
        real.end()


pytestmark = pytest.mark.parametrize("native_stage", ["darwin"], indirect=True)


def record(server):
    return AdvisorState.read(server.native.env.root)


def test_setup_stops_the_server_and_removal_brings_it_back(server, capsys):
    before = server.start()
    assert server.native.setup() == 0
    assert server.operations == ["stop", "stage"]
    assert not any(map(alive, before.values())) and record(server).services_off
    capsys.readouterr()
    run(server.native.env, "status")
    off = [row for row in capsys.readouterr().out.splitlines() if row.startswith("off here:")]
    assert off and "model server" in off[0], off
    refused = server.ragon("start", "--wait", "5")
    assert refused.returncode == 1 and "ragon-admin advisor remove" in refused.stderr
    assert not server.answers()
    assert server.native.remove() == 0
    wait(20, "restored server", server.healthy)
    after = server.processes()
    assert set(after.values()).isdisjoint(before.values())
    assert not record(server).services_off and not server.native.hold.is_symlink()
    assert server.native.remove() == 0
    assert server.processes() == after and server.operations == ["stop", "stage", "start"]


def test_a_stage_that_fails_brings_the_server_back(server):
    server.start()
    server.failure = OSError("stage did not start")
    assert server.native.setup() == 1
    wait(20, "restored server", server.healthy)
    assert server.operations == ["stop", "stage", "start"] and not record(server).services_off


def test_a_server_that_the_user_stopped_stays_stopped(server):
    server.start()
    assert server.ragon("stop", "--wait", "30").returncode == 0
    assert server.native.setup() == 0 and not record(server).services_off
    assert server.native.remove() == 0
    assert server.operations == ["stage"] and not server.answers()


def test_removal_says_that_a_loading_server_is_starting(server, capsys):
    server.start()
    assert server.native.setup() == 0
    server.loading.touch()  # the engine runs and does not answer yet
    capsys.readouterr()
    assert server.native.remove() == 0
    said = capsys.readouterr().out
    assert "The model server is starting." in said and "Could not start" not in said
    assert not record(server).services_off and not server.answers()
    server.loading.unlink()
    wait(30, "loaded server", server.healthy)


@pytest.mark.skipif(not AGENT, reason="needs launchd")
def test_after_a_login_the_waiting_agent_stays_off_until_the_removal(server, capsys):
    """The round 2 and round 3 points that were only read: launchd retries a held agent."""
    server.start()
    assert server.native.setup() == 0
    loaded = server.launchctl("bootstrap", f"gui/{os.getuid()}", str(server.plist))  # as a login does
    assert loaded.returncode == 0, loaded.stderr
    wait(30, "waiting agent", lambda: server.field("service_state") == "waiting")
    until, seen = time.monotonic() + 25, set()  # two launchd retries, 10 s apart
    while time.monotonic() < until:
        seen.add(server.field("service_state"))
        assert not server.answers(), "launchd started the server beside the half"
        time.sleep(0.5)
    print("service_state seen under the half:", sorted(map(str, seen)))
    wait(15, "waiting agent", lambda: server.field("service_state") == "waiting")
    capsys.readouterr()
    run(server.native.env, "status")
    off = [row for row in capsys.readouterr().out.splitlines() if row.startswith("off here:")]
    assert off and "model server" in off[0], off
    assert server.native.remove() == 0
    if record(server).services_off:  # known: a removal that meets a retry says so and is repeated
        print("RACE: the first removal met a launchd retry and kept the record")
        assert server.native.remove() == 0
    wait(30, "restored server", server.healthy)
    assert not record(server).services_off
    print(json.dumps({"operations": server.operations}))
