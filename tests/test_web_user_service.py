"""`ragon web start`, `status` and `stop` with a real systemd user manager (tracker #1014, #697).

The manager is one of the test's own: its own runtime folder and HOME, and only the unit folder the
candidate writes to plus systemd's basic targets, so nothing of this machine's user services is seen
or started. The candidate finds it as any user's `systemctl --user` does, through XDG_RUNTIME_DIR.
Accounts are a real accounts service, as the sign-in page needs one.

Gated: RAGON_E2E_RAGON is the candidate binary. RAGON_E2E_REQUIRE=1 turns a missing gate into a failure.
"""

import json
import os
import runpy
import shutil
import signal
import socket
import subprocess
import sys
import tempfile
import time
import urllib.request
from contextlib import contextmanager
from datetime import datetime, timedelta
from pathlib import Path
from threading import Thread

import pytest
from test_e2e_node_pair import LOOPBACK, NODE_ID, pair_node
from test_e2e_node_pair import tools as tools
from test_e2e_node_pair import world as world
from test_night_shift import night_release_binary as night_release_binary
from test_night_shift import night_release_model as night_release_model
from test_night_shift import night_release_repo as night_release_repo

from dreamference.accounts import AccountsJwt, AccountsOauth, AccountsService, AccountsStore
from dreamference.night_shift import NightShiftSettings
from dreamference.runner.codex_branded_builder import CodexBrandedBuilder

RAGON = os.environ.get("RAGON_E2E_RAGON", "")
REQUIRED = os.environ.get("RAGON_E2E_REQUIRE") == "1"
MANAGER = Path("/usr/lib/systemd/systemd")
STOCK = Path("/usr/lib/systemd/user")
TARGETS = (
    "basic.target",
    "default.target",
    "exit.target",
    "paths.target",
    "shutdown.target",
    "sockets.target",
    "timers.target",
    "systemd-exit.service",
)

pytestmark = [
    pytest.mark.installed_binary,
    pytest.mark.skipif(sys.platform != "linux", reason="systemd user units are Linux's"),
    pytest.mark.skipif(not RAGON and not REQUIRED, reason="needs RAGON_E2E_RAGON"),
]


def _until(what, holds, seconds=30.0):
    deadline = time.monotonic() + seconds
    while not holds():
        assert time.monotonic() < deadline, f"not within {seconds:.0f} s: {what}"
        time.sleep(0.1)


def _listening(port: int) -> bool:
    with socket.socket() as s:
        s.settimeout(1)
        return s.connect_ex(("127.0.0.1", port)) == 0


@contextmanager
def _private_systemd(tmp_path, *, extra_env=None):
    assert MANAGER.is_file(), "this machine has no systemd user manager"

    home = tmp_path / "home"
    units = home / ".config" / "systemd" / "user"
    units.mkdir(parents=True)
    stock = tmp_path / "stock-units"
    stock.mkdir()
    for name in TARGETS:
        shutil.copy(STOCK / name, stock / name)
    # A socket path has 107 bytes at most, which pytest's own folder can use up.
    runtime = Path(tempfile.mkdtemp(prefix="rws-", dir="/tmp"))
    env = {
        name: value
        for name, value in os.environ.items()
        if name != "DBUS_SESSION_BUS_ADDRESS" and not name.startswith(("XDG_", "SYSTEMD_"))
    }
    env.update(extra_env or {})
    env.update(
        HOME=str(home),
        XDG_RUNTIME_DIR=str(runtime),
        SYSTEMD_UNIT_PATH=f"{units}:{stock}",
    )
    log = (tmp_path / "manager.log").open("w")
    # A manager needs a control group it may write to, which a login session or a service does not
    # have: the machine's own user manager gives it one. A scope is this very process, so its signals
    # and its exit are the manager's.
    machine = os.environ.get("XDG_RUNTIME_DIR") or f"/run/user/{os.getuid()}"
    scope = ["systemd-run", "--user", "--scope", "--quiet", "--property=Delegate=yes"]
    inner = [f"{name}={env[name]}" for name in ("XDG_RUNTIME_DIR", "SYSTEMD_UNIT_PATH")]
    own = [str(MANAGER), "--user", "--unit=basic.target", "--log-target=console"]
    manager = subprocess.Popen(
        [*scope, "env", *inner, *own],
        env={**env, "XDG_RUNTIME_DIR": machine},
        stdout=log,
        stderr=log,
    )
    try:
        _until(
            "the test's own systemd user manager answers",
            lambda: manager.poll() is not None or (runtime / "systemd" / "private").exists(),
        )
        assert manager.poll() is None, (tmp_path / "manager.log").read_text()[-3000:]

        yield env
    finally:
        # SIGTERM reaches the manager's exit target: every service it runs is stopped first.
        manager.send_signal(signal.SIGTERM)
        try:
            manager.wait(timeout=30)
        except subprocess.TimeoutExpired:
            manager.kill()
            manager.wait()
        log.close()
        # The manager keeps a folder nobody may open there, which would keep the rest from going.
        closed = runtime / "systemd" / "inaccessible" / "dir"
        if closed.is_dir():
            closed.chmod(0o700)
        shutil.rmtree(runtime, ignore_errors=True)


@pytest.fixture
def private_systemd(tmp_path):
    with _private_systemd(tmp_path) as env:
        yield env


@pytest.fixture
def user(tmp_path):
    assert RAGON and Path(RAGON).is_file(), "RAGON_E2E_REQUIRE=1 but RAGON_E2E_RAGON is no file"
    store = AccountsStore(tmp_path / "accounts.db", primary_name="box", audit_sink=lambda _l: None)
    signer = AccountsJwt(tmp_path / "key.pem", AccountsService.issuer("box"), "node-1", "box")
    with AccountsService.server(
        AccountsOauth(store, signer, log=lambda _l: None), port=0
    ) as accounts:
        thread = Thread(target=accounts.serve_forever)
        thread.start()
        try:
            accounts_env = {
                "RAGON_ACCOUNTS_URL": f"http://127.0.0.1:{accounts.server_address[1]}",
            }
            with _private_systemd(tmp_path, extra_env=accounts_env) as env:

                def ragon(*args):
                    return subprocess.run(
                        [RAGON, "web", *args],
                        env=env,
                        capture_output=True,
                        text=True,
                        timeout=60,
                        check=False,
                    )

                yield ragon
        finally:
            accounts.shutdown()
            thread.join()


def test_the_service_starts_serves_sign_in_stops_and_starts_again(claim, user):
    port = claim()

    def started():
        done = user("start", "--port", str(port))
        assert done.returncode == 0, done.stderr
        assert f"http://127.0.0.1:{port}/" in done.stdout
        _until("the web server listens", lambda: _listening(port))
        with urllib.request.urlopen(f"http://127.0.0.1:{port}/signin", timeout=10) as page:
            assert page.status == 200
            text = page.read().decode()
        assert 'id="username"' in text and 'id="password"' in text
        status = user("status")
        assert status.returncode == 0, status.stdout + status.stderr
        assert f"running on port {port} (loopback only), pid " in status.stdout
        return int(status.stdout.split("pid ", 1)[1].split(";", 1)[0])

    first = started()

    stopped = user("stop")
    assert (stopped.returncode, stopped.stdout) == (0, "Stopped the Ragon web server.\n")
    assert not _listening(port)
    assert not Path(f"/proc/{first}").exists()
    status = user("status")
    assert status.returncode == 3
    assert "not running" in status.stdout

    assert started() != first


def _pair_loopback_primary(world):
    pair_node(world)
    # The disposable node has no LAN advertisement, so use a fixed loopback address.
    record_path = world["known"].with_name(f"{NODE_ID}.json")
    record = json.loads(record_path.read_text(encoding="utf-8"))
    record.update(address=LOOPBACK, address_fixed=True)
    record_path.write_text(json.dumps(record), encoding="utf-8")


@pytest.mark.skipif(
    os.environ.get("RAGON_E2E_NIGHT") != "1", reason="requires a Night Shift-capable Linux runner"
)
@pytest.mark.loopback_ssh
def test_a_night_task_runs_on_the_paired_primary_and_its_branch_comes_back(private_systemd, world):
    _pair_loopback_primary(world)
    client = world["client"]
    node = world["node"]
    repo = client / "repo"
    repo.mkdir()
    client_env = {
        "HOME": str(client),
        "PATH": f"{client / 'bin'}{os.pathsep}{os.defpath}",
        "SSH_AUTH_SOCK": world["agent"],
        "GIT_CONFIG_GLOBAL": os.devnull,
        "LC_ALL": "C",
    }

    def run(args, *, env=client_env, cwd=repo, timeout=30):
        result = subprocess.run(
            args, env=env, cwd=cwd, timeout=timeout, capture_output=True, text=True, check=False
        )
        assert result.returncode == 0, (result.stdout, result.stderr)
        return result.stdout.strip()

    run(["git", "init", "-q"])
    run(["git", "config", "user.name", "Night Test"])
    run(["git", "config", "user.email", "night@test"])
    run(["git", "commit", "--allow-empty", "-qm", "base"])
    base = run(["git", "rev-parse", "HEAD"])

    queued = run(
        [
            RAGON,
            "night",
            "add",
            "--on",
            NODE_ID,
            "--test",
            "grep -qx worked-on-primary primary.txt",
            "Write primary.txt",
        ],
        timeout=60,
    )
    (client_task,) = (client / ".ragon/night/tasks").glob("*.json")
    sent = json.loads(client_task.read_text(encoding="utf-8"))
    assert sent["status"] == "sent", f"{queued}\n{world['sshd_log'].read_text()[-2000:]}"
    node_task = node / ".ragon/night/tasks" / client_task.name
    assert json.loads(node_task.read_text(encoding="utf-8"))["status"] == "queued"

    stub = Path(__file__).resolve().parents[1] / ".github/scripts/stub_model_server.py"
    make_server = runpy.run_path(str(stub))["make_server"]
    with make_server(0, command="echo worked-on-primary > primary.txt", metrics=True) as server:
        thread = Thread(target=server.serve_forever)
        thread.start()
        try:
            model = f"http://{LOOPBACK}:{server.server_port}"
            config = node / ".config/dreamference/config.toml"
            installed = Path(CodexBrandedBuilder.executable_path(node))
            installed.parent.mkdir(parents=True, exist_ok=True)
            installed.symlink_to(RAGON)
            config.write_text(
                f'vllm_host = "{model}"\n'
                'ragon_airgapped = "off"\n'
                '[night]\nnodes = "none"\nbest_of = 1\nindex = false\nrefine = false\n',
                encoding="utf-8",
            )
            run(
                [
                    str(world["tools"]["ragon-admin"]),
                    "night",
                    "run",
                    "--minutes",
                    "2",
                    "--idle-minutes",
                    "0",
                ],
                cwd=node,
                env={
                    **client_env,
                    "HOME": str(node),
                    "PATH": os.defpath,
                    "XDG_RUNTIME_DIR": private_systemd["XDG_RUNTIME_DIR"],
                    "RAGON_NIGHT_RAGON_BIN": RAGON,
                    "DREAMFERENCE_VLLM_HOST": model,
                },
                timeout=150,
            )
        finally:
            server.shutdown()
            thread.join()

    finished = json.loads(node_task.read_text(encoding="utf-8"))
    assert finished["status"] == "done", (
        finished,
        [
            log.read_text(encoding="utf-8", errors="replace")[-2000:]
            for log in (node / ".ragon/night/logs").glob("*.jsonl")
        ],
    )
    run([RAGON, "night", "list"], timeout=60)
    received = json.loads(client_task.read_text(encoding="utf-8"))
    assert received["status"] == "done", received
    assert run(["git", "show", f"{sent['branch']}:primary.txt"]) == "worked-on-primary"
    assert run(["git", "rev-parse", f"{sent['branch']}^"]) == base
    assert run(["git", "rev-parse", "HEAD"]) == base


@pytest.mark.skipif(
    os.environ.get("RAGON_E2E_NIGHT") != "1", reason="requires a Night Shift-capable Linux runner"
)
def test_the_enabled_night_runs_through_the_release_web_scheduler(
    private_systemd, night_release_binary, night_release_model, night_release_repo, claim
):
    repo, base, _ = night_release_repo
    model_host, _ = night_release_model
    home = Path(private_systemd["HOME"])
    codex_home = home / ".ragon"
    env = {
        **private_systemd,
        "CODEX_HOME": str(codex_home),
        "DREAMFERENCE_VLLM_HOST": model_host,
        "DREAMFERENCE_RAGON_DOCS": "0",
    }
    installed = Path(CodexBrandedBuilder.executable_path(home))
    installed.parent.mkdir(parents=True, exist_ok=True)
    installed.symlink_to(night_release_binary)
    admin = Path(sys.executable).with_name("ragon-admin")
    admin_link = home / ".local/bin/ragon-admin"
    admin_link.parent.mkdir(parents=True, exist_ok=True)
    admin_link.symlink_to(admin)
    config = home / ".config/dreamference/config.toml"
    config.parent.mkdir(parents=True, exist_ok=True)
    config.write_text(
        f'vllm_host = "{model_host}"\n'
        '[night]\nbest_of = 1\nidle_minutes = 0\nnodes = "none"\nindex = false\nrefine = false\n',
        encoding="utf-8",
    )

    def run(*args):
        result = subprocess.run(
            args, env=env, cwd=repo, capture_output=True, text=True, timeout=60, check=False
        )
        assert result.returncode == 0, (result.stdout, result.stderr)
        return result.stdout

    run(
        night_release_binary,
        "night",
        "add",
        "--test",
        "test -s sandbox-namespace.txt",
        "Record the sandbox namespace",
    )
    port = claim()
    web = run(night_release_binary, "web", "start", "--port", str(port))
    assert f"http://{LOOPBACK}:{port}/" in web, web
    try:
        start = (datetime.now().astimezone() + timedelta(seconds=90)).replace(
            second=0, microsecond=0
        )
        end = start + timedelta(minutes=5)
        window = f"{start:%H:%M}-{end:%H:%M}"
        assert f"Night Shift enabled: {window}" in run(admin, "night", "enable", "--window", window)
        (task_path,) = (codex_home / "night/tasks").glob("*.json")
        runs = codex_home / "ragon-automations/night-shift/runs"

        def completed_window():
            records = [json.loads(path.read_text(encoding="utf-8")) for path in runs.glob("*.json")]
            return any(
                not record.get("night_task_id") and record["state"] in {"done", "failed", "skipped"}
                for record in records
            )

        _until("the real web scheduler settles the night window", completed_window, seconds=150)
        task = json.loads(task_path.read_text(encoding="utf-8"))
        logs = [
            log.read_text(encoding="utf-8", errors="replace")[-2000:]
            for log in (codex_home / "night/logs").glob("*.jsonl")
        ]
        assert task["status"] == "done", (task, logs)
        (record,) = (
            record
            for path in runs.glob("*.json")
            if not (record := json.loads(path.read_text(encoding="utf-8"))).get("night_task_id")
        )
        assert record["state"] == "done", record
        started = next(item["at"] for item in task["history"] if item["status"] == "running")
        assert start <= datetime.fromisoformat(started) < end
        assert run("git", "show", f"{task['branch']}:sandbox-namespace.txt").startswith("mnt:[")
        assert run("git", "rev-parse", "HEAD").strip() == base
    finally:
        run(night_release_binary, "web", "stop")


@pytest.mark.skipif(
    os.environ.get("RAGON_NIGHT_DEFAULT_SYSTEMD") != "1",
    reason="set RAGON_NIGHT_DEFAULT_SYSTEMD=1 to run a full default idle window",
)
def test_a_release_night_uses_three_attempts_and_the_default_systemd_limit(
    private_systemd, night_release_binary, night_release_repo
):
    repo, base, night = night_release_repo
    installed = Path(CodexBrandedBuilder.executable_path(Path.home()))
    installed.parent.mkdir(parents=True, exist_ok=True)
    installed.symlink_to(night_release_binary)
    stub = Path(__file__).resolve().parents[1] / ".github/scripts/stub_model_server.py"
    make_server = runpy.run_path(str(stub))["make_server"]
    command = (
        "group=$(cut -d: -f3 /proc/self/cgroup); "
        'cat "/sys/fs/cgroup${group}/memory.max" > scope-limit.txt'
    )

    with make_server(
        0,
        command=command,
        metrics=True,
        judge_reply="Both solutions work.\nRATING_A: 8\nRATING_B: 8",
    ) as server:
        thread = Thread(target=server.serve_forever)
        thread.start()
        try:
            env = {
                **os.environ,
                "DREAMFERENCE_VLLM_HOST": f"http://{LOOPBACK}:{server.server_port}",
                "XDG_RUNTIME_DIR": private_systemd["XDG_RUNTIME_DIR"],
            }
            env.pop("DBUS_SESSION_BUS_ADDRESS", None)
            added = subprocess.run(
                [
                    night_release_binary,
                    "night",
                    "add",
                    "--test",
                    "test -s scope-limit.txt",
                    "Record the agent scope memory limit",
                ],
                cwd=repo,
                env=env,
                capture_output=True,
                text=True,
                timeout=20,
                check=False,
            )
            assert added.returncode == 0, (added.stdout, added.stderr)
            # Run the real runner in a fresh process with the fixture's private systemd manager.
            result = subprocess.run(
                [sys.executable, "-c", _RUN_DEFAULT_NIGHT, night_release_binary, str(night)],
                cwd=repo,
                env=env,
                capture_output=True,
                text=True,
                timeout=900,
                check=False,
            )
        finally:
            server.shutdown()
            thread.join()

    assert result.returncode == 0, (result.stdout, result.stderr)
    (task_file,) = (night / "tasks").glob("*.json")
    finished = json.loads(task_file.read_text(encoding="utf-8"))
    logs = "\n".join(
        log.read_text(encoding="utf-8", errors="replace")[-2000:]
        for log in sorted((night / "logs").glob("*.log"))
    )
    assert finished["status"] == "done", (finished, logs, result.stdout, result.stderr)
    choice = finished["result"]["best_of"]
    assert choice["ran"] == NightShiftSettings({}).best_of == 3 and choice["chosen"] in {1, 2, 3}
    assert choice["judge_calls"] > 0 and choice["judge_errors"] == 0, choice
    branch = finished["result"]["branch"]

    def git(*args):
        return subprocess.check_output(["git", "-C", str(repo), *args], text=True).strip()

    assert git("rev-parse", f"{branch}^") == base
    assert git("show", f"{branch}:scope-limit.txt") == str(8 * 1024**3)
    assert git("rev-parse", "HEAD") == base


_RUN_DEFAULT_NIGHT = """
import os
import sys
from pathlib import Path

from dreamference.night_shift import NightShiftRunner, NightShiftSettings
from dreamference.night_shift.night_shift_host import NightShiftHost

NightShiftHost.mem_available_bytes = classmethod(lambda cls: 40 * 1024**3)
raise SystemExit(NightShiftRunner.run(
    minutes=14,
    night_dir=Path(sys.argv[2]),
    ragon_bin=sys.argv[1],
    vllm_host=os.environ["DREAMFERENCE_VLLM_HOST"],
    settings=NightShiftSettings({}),
))
"""
