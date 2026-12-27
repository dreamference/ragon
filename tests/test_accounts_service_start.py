"""`ragon-admin server start` brings up the accounts service, `server stop` takes it down.

The service (specs/DREAMFERENCE_AUTH.md §9, port 18100 on loopback) runs beside the gate as the
user unit `ragon-accounts.service`; a gate whose `/ragon/v1/info` says `accounts` with nothing on
that port answers every sign-in 503 `accounts_unavailable` (the 0.9.9 release blocker of 11-23).
Every `systemctl` call is recorded by a fake `subprocess.run`: nothing reaches the real machine.
"""

import http.client
import json
import shutil
import subprocess
import sys
import threading
import time
from collections.abc import Iterator
from contextlib import AbstractContextManager
from http.server import BaseHTTPRequestHandler, HTTPServer
from pathlib import Path
from types import SimpleNamespace

import pytest

from dreamference.accounts import accounts_service
from dreamference.accounts.accounts_error import AccountsError
from dreamference.accounts.accounts_feedback_store import FEEDBACK_DAYS
from dreamference.accounts.accounts_oauth import AccountsOauth
from dreamference.accounts.accounts_parallel_server import AccountsParallelServer
from dreamference.accounts.accounts_secondary import AccountsSecondary
from dreamference.accounts.accounts_service import AccountsService
from dreamference.accounts.accounts_store import AccountsStore
from dreamference.accounts.lifecycle import AccountLifecycle
from dreamference.accounts.primary_writer import PrimaryWriter
from dreamference.node.node_settings import ACCOUNTS_ENABLED_VARIABLE, NodeSettings
from dreamference.vllm_server.model_gate import ModelGate
from dreamference.vllm_server.vllm_server_manager import VLLMServerManager

UNIT = accounts_service.UNIT


@pytest.fixture
def calls(monkeypatch):
    """Every command `subprocess.run` is given; each one succeeds."""
    seen: list[list[str]] = []
    monkeypatch.setattr(
        subprocess,
        "run",
        lambda command, **kwargs: (
            seen.append(list(command)) or subprocess.CompletedProcess(command, 0, "", "")
        ),
    )
    monkeypatch.setattr(shutil, "which", lambda name, *a, **k: f"/usr/bin/{name}")
    monkeypatch.setattr(
        ModelGate,
        "probe",
        classmethod(lambda cls, host, timeout=2.0: {"gate": "ragon", "state": "open"}),
    )
    return seen


def systemctl(calls: list[list[str]]) -> list[list[str]]:
    """The `systemctl --user` calls that name the accounts unit, their verbs and unit only."""
    return [c[2:] for c in calls if c[:2] == ["systemctl", "--user"] and UNIT in c]


def unit_file():
    return AccountsService.unit_dir() / UNIT


def test_server_start_writes_enables_and_starts_the_accounts_unit(calls, monkeypatch):
    monkeypatch.setenv(ACCOUNTS_ENABLED_VARIABLE, "1")
    assert ModelGate.start(8000, "image")
    text = unit_file().read_text(encoding="utf-8")
    assert f"ExecStart={sys.executable} -m dreamference.accounts.accounts_service" in text
    assert "--secondary" not in text
    assert "MemoryMax=" in text  # bounded beside the resident model server
    assert "Restart=on-failure" in text
    assert "WantedBy=default.target" in text  # back at boot, as the gate's container is
    assert "SyslogIdentifier=ragon-gate" in text  # logged with the gate it answers behind
    verbs = [c[0] for c in systemctl(calls)]
    assert verbs.index("enable") < verbs.index("restart"), verbs


def test_the_unit_starts_after_the_gate_answers_not_before(calls, monkeypatch):
    monkeypatch.setenv(ACCOUNTS_ENABLED_VARIABLE, "1")
    assert ModelGate.start(8000, "image")
    gate_run = next(i for i, c in enumerate(calls) if c[:3] == ["docker", "run", "-d"])
    first_unit = next(i for i, c in enumerate(calls) if UNIT in c)
    assert gate_run < first_unit


def test_a_secondary_runs_the_service_as_a_forwarder(calls, monkeypatch):
    monkeypatch.setenv(ACCOUNTS_ENABLED_VARIABLE, "1")
    NodeSettings.set_pinned_primary("6f1d2c3b-4a59-4e68-9f70-8a1b2c3d4e5f")
    assert ModelGate.start(8000, "image")
    assert "-m dreamference.accounts.accounts_service --secondary" in unit_file().read_text(
        encoding="utf-8"
    )


def test_with_accounts_off_server_start_leaves_the_unit_alone(calls, monkeypatch):
    monkeypatch.setenv(ACCOUNTS_ENABLED_VARIABLE, "0")
    assert ModelGate.start(8000, "image")
    assert systemctl(calls) == []
    assert ModelGate.node_info()["accounts"] is False


def test_every_gate_start_restarts_the_service_so_an_update_runs_its_new_code(calls, monkeypatch):
    """An unchanged unit is restarted too.

    The unit's text names only the interpreter: after `ragon update` it is unchanged while the
    package under it is new, so a start that restarts only on a changed unit keeps the old code.
    """
    monkeypatch.setenv(ACCOUNTS_ENABLED_VARIABLE, "1")
    assert ModelGate.start(8000, "image")
    calls.clear()
    assert ModelGate.start(8000, "image")  # the unit file is unchanged now
    verbs = [c[0] for c in systemctl(calls)]
    assert {"restart", "try-restart"} & set(verbs), verbs


def test_server_stop_stops_the_accounts_service(calls, monkeypatch):
    monkeypatch.setenv(ACCOUNTS_ENABLED_VARIABLE, "1")
    assert ModelGate.start(8000, "image")
    calls.clear()
    VLLMServerManager().stop_server(8000)
    assert ["docker", "stop", "dreamference-gate-8000"] in calls
    assert any(c[0] in ("stop", "disable") for c in systemctl(calls)), systemctl(calls)


def test_server_stop_on_a_node_that_never_ran_the_service_calls_no_systemctl(calls):
    VLLMServerManager().stop_server(8000)
    assert systemctl(calls) == []


def test_server_remove_stops_the_accounts_service_too(calls, monkeypatch):
    monkeypatch.setenv(ACCOUNTS_ENABLED_VARIABLE, "1")
    assert ModelGate.start(8000, "image")
    calls.clear()
    VLLMServerManager().remove_server(8000)
    assert any(c[0] in ("stop", "disable") for c in systemctl(calls)), systemctl(calls)


@pytest.mark.parametrize("enabled", ["0", "1"])
@pytest.mark.parametrize("role", ["none", "primary", "secondary"])
@pytest.mark.parametrize("store", [False, True])
def test_a_node_never_advertises_accounts_it_does_not_start(monkeypatch, enabled, role, store):
    """The invariant behind the blocker: no `"accounts": true` without the service.

    `"accounts": true` in the gate's info means the same `server start` configured the service
    behind the gate's sign-in routes.
    """
    monkeypatch.setenv(ACCOUNTS_ENABLED_VARIABLE, enabled)
    if role == "primary":
        NodeSettings.set_self_primary()
    elif role == "secondary":
        NodeSettings.set_pinned_primary("6f1d2c3b-4a59-4e68-9f70-8a1b2c3d4e5f")
    if store:
        AccountsStore(AccountsStore.default_path(), primary_name="box", audit_sink=[].append)
    started: list[bool] = []
    monkeypatch.setattr(
        AccountsService, "ensure_running", classmethod(lambda cls: started.append(True) or True)
    )
    ModelGate.start_accounts()
    if ModelGate.node_info()["accounts"]:
        assert started, f"advertises accounts but starts no service ({enabled=}, {role=}, {store=})"


def test_the_started_service_answers_its_health_route_on_loopback_only(tmp_path):
    """What the unit runs: discovery answers 200 with the issuer, bound to 127.0.0.1."""
    store = AccountsStore(tmp_path / "s" / "accounts.db", primary_name="box", audit_sink=[].append)
    httpd = AccountsService.server(AccountsService.build(store), port=0)
    assert httpd.server_address[0] == "127.0.0.1"
    thread = threading.Thread(target=httpd.serve_forever, daemon=True)
    thread.start()
    try:
        connection = http.client.HTTPConnection("127.0.0.1", httpd.server_address[1], timeout=10)
        connection.request("GET", "/.well-known/openid-configuration")
        response = connection.getresponse()
        document = json.loads(response.read())
        connection.close()
    finally:
        httpd.shutdown()
        httpd.server_close()
    assert response.status == 200
    assert document["issuer"] == AccountsService.issuer("box")


# ----- `node primary` after `server start` (the w48s test pair, 11-24) ------------------------


def _pin(monkeypatch):
    from dreamference.accounts.accounts_migrate import AccountsMigrate

    monkeypatch.setattr(AccountsMigrate, "advertise", classmethod(lambda cls: None))
    entry = {
        "node": "6f1d2c3b-4a59-4e68-9f70-8a1b2c3d4e5f",
        "name": "alpha",
        "address": "192.0.2.7",
    }
    from dreamference.vllm_server.model_gate_tls import CA_CERT, ModelGateTls

    pem = (ModelGateTls.ensure(Path.home() / "alpha-tls", ["alpha.example"]) / CA_CERT).read_bytes()
    AccountsMigrate.pin(entry, lambda address, port, node_id: pem)


def test_pinning_after_server_start_turns_the_running_service_into_a_forwarder(calls, monkeypatch):
    """The pair's cause: the unit kept its primary mode and answered from an empty store."""
    monkeypatch.setenv(ACCOUNTS_ENABLED_VARIABLE, "1")
    assert ModelGate.start(8000, "image")
    assert "--secondary" not in unit_file().read_text(encoding="utf-8")
    calls.clear()
    _pin(monkeypatch)
    assert "-m dreamference.accounts.accounts_service --secondary" in unit_file().read_text(
        encoding="utf-8"
    )
    verbs = [c[0] for c in systemctl(calls)]
    assert verbs == ["try-restart"], verbs  # a stopped service stays stopped
    assert ["systemctl", "--user", "daemon-reload"] in calls


def test_pinning_before_any_server_start_calls_no_systemctl(calls, monkeypatch):
    _pin(monkeypatch)
    assert systemctl(calls) == []
    assert not unit_file().exists()


def test_the_service_forwards_when_pinned_even_from_an_old_unit(monkeypatch):
    """A unit written without `--secondary` still runs as the forwarder on a pinned node."""
    NodeSettings.set_pinned_primary("6f1d2c3b-4a59-4e68-9f70-8a1b2c3d4e5f")
    built: list[str] = []

    class Server:
        server_address = ("127.0.0.1", 18100)

        def serve_forever(self):
            return None

        def server_close(self):
            return None

    monkeypatch.setattr(
        AccountsService,
        "build_secondary",
        classmethod(lambda cls, url=None, ca_file=None: built.append("secondary") or object()),
    )
    monkeypatch.setattr(
        AccountsService, "build", classmethod(lambda cls, store: built.append("primary"))
    )
    monkeypatch.setattr(AccountsService, "server", classmethod(lambda cls, oauth, port: Server()))
    assert AccountsService.main([]) == 0
    assert built == ["secondary"]


def test_feedback_retention_runs_without_requests(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    path = tmp_path / "accounts.db"
    oauth = AccountsService.build(AccountsStore(path, primary_name="test-node"))
    store = oauth.store
    store.create_user("admin", "adminpw")
    uid = store.create_user("expired", "expiredpw")["user_id"]
    AccountLifecycle(store, clock=lambda: 1.0).remove("expired", "admin")
    feedback = oauth.remote_policy.feedback
    now = 1_000_000_000
    monkeypatch.setattr(feedback, "clock", lambda: now)
    feedback.submit("u1", "fixture", "expires at startup")
    now += 60
    later = feedback.submit("u1", "fixture", "expires on the next sweep")
    now += 60
    recent = feedback.submit("u1", "fixture", "still retained")
    now += FEEDBACK_DAYS * 86400 - 120

    def disk_ids() -> list[str]:
        return [row["id"] for row in json.loads(feedback.path.read_text())]

    stop = threading.Event()
    snapshots: list[list[str]] = []

    def next_sweep(seconds: float) -> None:
        nonlocal now
        snapshots.append(disk_ids())
        now += seconds
        if len(snapshots) == 2:
            stop.set()

    monkeypatch.setattr(stop, "wait", next_sweep)
    monkeypatch.setattr(accounts_service, "Event", lambda: stop)
    monkeypatch.setattr(
        accounts_service,
        "Thread",
        lambda target, args, **kwargs: SimpleNamespace(start=lambda: target(*args)),
    )
    monkeypatch.setattr(
        accounts_service.AccountsEnterpriseRecheckRunner, "start", lambda self: None
    )
    monkeypatch.setattr(oauth.control_watch, "start_sweeper", lambda log: None)
    monkeypatch.setattr(AccountsService, "build", classmethod(lambda cls, store: oauth))
    server = SimpleNamespace(
        server_address=("127.0.0.1", 0), serve_forever=lambda: None, server_close=lambda: None
    )
    monkeypatch.setattr(AccountsService, "server", classmethod(lambda cls, oauth, port: server))

    assert AccountsService.main(["--store", str(path)]) == 0
    assert snapshots == [[later, recent], [recent]]
    assert disk_ids() == [recent]
    assert store.db.execute("SELECT 1 FROM users WHERE user_id = ?", (uid,)).fetchone() is None


def _join_maintenance(server: AccountsParallelServer) -> None:
    """Wait for the server's maintenance thread, where one was started."""
    maintainer = getattr(server, "_maintainer", None)
    if maintainer is not None:
        maintainer.join(10)
        assert not maintainer.is_alive()


class DueSweep:
    """A served primary whose hourly erasure is due and waits for the held account lock."""

    def __init__(self, monkeypatch: pytest.MonkeyPatch) -> None:
        self.replaced = threading.Event()
        self.refused = threading.Event()
        self.statuses: list[int] = []
        waiting = threading.Event()
        serving = threading.Event()
        store = AccountsStore(primary_name="test-node", audit_sink=lambda line: True)
        self.store = store
        store.create_user("admin", "adminpw")
        self.uid = store.create_user("expired", "expiredpw")["user_id"]
        home = store.path.parent.parent / "users" / self.uid
        self.voice = home / "ask/voice"
        self.voice.parent.mkdir(parents=True)
        self.voice.write_bytes(b"fixture")
        (home / "web").mkdir()
        (home / "web/served-account.json").write_text(json.dumps({"user_id": self.uid}))

        def check(log: object) -> None:
            if self.replaced.is_set():
                raise AccountsError("another node is the primary")

        def log(line: str) -> None:
            if line.startswith("accounts service on"):
                serving.set()
            elif line.startswith("the accounts service stopped"):
                self.refused.set()

        monkeypatch.setattr(PrimaryWriter, "check", check)
        monkeypatch.setattr(accounts_service, "WRITER_CHECK_SECONDS", 0.01)
        monkeypatch.setattr(AccountsService, "log", log)
        monkeypatch.setattr(
            accounts_service.AccountsEnterpriseRecheckRunner, "start", lambda self: None
        )
        oauth = AccountsService.build(store)
        monkeypatch.setattr(oauth.control_watch, "start_sweeper", lambda log: None)
        httpd = AccountsService.server(oauth, 0)
        assert isinstance(httpd, AccountsParallelServer)
        self.httpd = httpd
        monkeypatch.setattr(AccountsService, "server", lambda oauth, port: httpd)
        admit = httpd.account_request

        def announced(*, callback: bool) -> AbstractContextManager[bool]:
            waiting.set()
            return admit(callback=callback)

        monkeypatch.setattr(httpd, "account_request", announced)
        self.thread = threading.Thread(
            target=lambda: self.statuses.append(AccountsService.serve(oauth, 0)), daemon=True
        )
        self.thread.start()
        assert serving.wait(10)
        self._let_the_startup_run_end()
        waiting.clear()
        self.httpd._accounts.acquire()
        try:
            # Removed after the sweep at startup, so only the hourly one can erase it.
            AccountLifecycle(store, clock=lambda: 1.0).remove("expired", "admin")
            httpd._next_maintenance = 0
            assert waiting.wait(10)
        except BaseException:
            self.httpd._accounts.release()
            raise

    def _let_the_startup_run_end(self) -> None:
        """The run at startup has its own thread; it is over before the account is removed."""
        deadline = time.monotonic() + 10
        while getattr(self.httpd, "_maintainer", None) is None and time.monotonic() < deadline:
            time.sleep(0.01)
        _join_maintenance(self.httpd)

    def finish(self) -> int:
        """Release the account lock and return the service's exit status once it has stopped."""
        self.httpd._accounts.release()
        self.httpd.shutdown()
        self.thread.join(10)
        # The hourly run has its own thread; it is over before the rows and files are read.
        _join_maintenance(self.httpd)
        assert not self.thread.is_alive()
        return self.statuses[0]

    def rows(self) -> list[int]:
        """How many rows the account has in the user table and in the queue of removals."""
        return [
            self.store.db.execute(
                f"SELECT COUNT(*) FROM {table} WHERE user_id = ?", (self.uid,)
            ).fetchone()[0]
            for table in ("users", "lifecycle_removed")
        ]


@pytest.fixture
def due_sweep(monkeypatch: pytest.MonkeyPatch) -> Iterator[DueSweep]:
    """The waiting sweep; the store is closed after the test."""
    sweep = DueSweep(monkeypatch)
    yield sweep
    sweep.store.db.close()


def test_a_replaced_primary_does_not_start_the_erasure_it_was_waiting_for(
    due_sweep: DueSweep,
) -> None:
    due_sweep.replaced.set()
    assert due_sweep.refused.wait(10)

    assert due_sweep.finish() == 1
    assert due_sweep.voice.read_bytes() == b"fixture"
    assert due_sweep.rows() == [1, 1]


def test_the_current_primary_erases_an_expired_account_hourly(due_sweep: DueSweep) -> None:
    assert due_sweep.finish() == 0
    assert not due_sweep.voice.exists()
    assert due_sweep.rows() == [0, 0]


def test_a_pinned_node_with_a_stray_store_is_not_its_own_primary(monkeypatch):
    """Third's info said `primary: true` from the store its primary-mode start had left."""
    AccountsStore(AccountsStore.default_path(), primary_name="box", audit_sink=[].append)
    NodeSettings.set_pinned_primary("6f1d2c3b-4a59-4e68-9f70-8a1b2c3d4e5f")
    info = ModelGate.node_info()
    assert info["primary_id"] is None and info["issuer"] is None
    assert info["follows"] == "6f1d2c3b-4a59-4e68-9f70-8a1b2c3d4e5f"


def test_a_secondary_whose_primary_is_not_advertised_waits_with_growing_pauses(
    monkeypatch, capsys
) -> None:
    """Tracker #1555: the service looks again itself; it never exits for systemd to restart."""
    answers: list[str | None] = [None] * 8 + ["https://192.0.2.1:8000"]
    pauses: list[float] = []
    monkeypatch.setattr(NodeSettings, "pinned_primary", staticmethod(lambda: "other-node"))
    monkeypatch.setattr(
        AccountsSecondary, "find_primary", classmethod(lambda _cls, _node_id: answers.pop(0))
    )
    monkeypatch.setattr("time.sleep", pauses.append)

    secondary = AccountsService.build_secondary()

    assert secondary.primary_url == "https://192.0.2.1:8000"
    assert pauses == [5, 10, 20, 40, 80, 160, 300, 300]
    # Tracker #2177: one notice for the whole outage, not one for each new pause.
    told = [line for line in capsys.readouterr().err.splitlines() if "not advertised" in line]
    assert len(told) == 1 and "other-node" in told[0]


def test_primary_listener_erases_on_the_hour_without_requests(tmp_path, monkeypatch):
    from dreamference.accounts import accounts_parallel_server

    path = tmp_path / "accounts.db"
    store = AccountsStore(path, primary_name="fixture", audit_sink=[].append)
    store.create_user("admin", "adminpw")
    uid = store.create_user("person", "personpw")["user_id"]
    moment = 100.0
    monkeypatch.setattr(accounts_parallel_server, "time", SimpleNamespace(monotonic=lambda: moment))
    monkeypatch.setattr(
        accounts_service.AccountsEnterpriseRecheckRunner, "start", lambda self: None
    )
    oauth = AccountsService.build(store)
    monkeypatch.setattr(oauth.control_watch, "start_sweeper", lambda log: None)
    monkeypatch.setattr(AccountsService, "build", classmethod(lambda cls, store: oauth))

    def serve(server):
        nonlocal moment
        _join_maintenance(server)
        AccountLifecycle(store, clock=lambda: 1.0).remove("person", "admin")
        moment += 3599
        server.service_actions()
        assert store.db.execute("SELECT 1 FROM users WHERE user_id = ?", (uid,)).fetchone()
        moment += 1
        server.service_actions()
        _join_maintenance(server)
        assert not store.db.execute("SELECT 1 FROM users WHERE user_id = ?", (uid,)).fetchone()

    monkeypatch.setattr(accounts_parallel_server.AccountsParallelServer, "serve_forever", serve)
    assert AccountsService.main(["--port", "0", "--store", str(path)]) == 0


def test_the_listener_serves_while_the_startup_erasure_wipes(tmp_path, monkeypatch):
    from dreamference.accounts import accounts_parallel_server

    path = tmp_path / "accounts.db"
    store = AccountsStore(path, primary_name="fixture", audit_sink=[].append)
    store.create_user("admin", "adminpw")
    uid = store.create_user("person", "personpw")["user_id"]
    AccountLifecycle(store, clock=lambda: 1.0).remove("person", "admin")
    release = threading.Event()
    released_in_time: list[bool] = []
    served: list[bool] = []

    def wipe(self: AccountLifecycle, user_id: str, username: str) -> None:
        released_in_time.append(release.wait(5))

    monkeypatch.setattr(AccountLifecycle, "_wipe_home", wipe)
    monkeypatch.setattr(
        accounts_service.AccountsEnterpriseRecheckRunner, "start", lambda self: None
    )
    oauth = AccountsService.build(store)
    monkeypatch.setattr(oauth.control_watch, "start_sweeper", lambda log: None)
    monkeypatch.setattr(AccountsService, "build", classmethod(lambda cls, store: oauth))

    def serve(server):
        served.append(not released_in_time)
        release.set()
        _join_maintenance(server)

    monkeypatch.setattr(accounts_parallel_server.AccountsParallelServer, "serve_forever", serve)
    assert AccountsService.main(["--port", "0", "--store", str(path)]) == 0
    assert served == [True], "the listener waited for the wipe"
    assert released_in_time == [True]
    assert not store.db.execute("SELECT 1 FROM users WHERE user_id = ?", (uid,)).fetchone()


@pytest.fixture
def maintained(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> tuple[AccountsOauth, list[str]]:
    """A primary's sign-in service whose maintenance steps are only written down, in order."""
    store = AccountsStore(tmp_path / "accounts.db", primary_name="fixture", audit_sink=[].append)
    monkeypatch.setattr(
        accounts_service.AccountsEnterpriseRecheckRunner, "start", lambda self: None
    )
    oauth = AccountsService.build(store)
    assert isinstance(oauth, AccountsOauth)
    steps: list[str] = []
    monkeypatch.setattr(oauth.control_watch, "start_sweeper", lambda log: None)
    monkeypatch.setattr(AccountLifecycle, "sweep", lambda self: steps.append("erase"))
    monkeypatch.setattr(oauth, "sample_usage", lambda: steps.append("usage"))
    return oauth, steps


def test_maintenance_erases_and_then_samples_usage_at_the_start_and_on_the_hour(
    maintained: tuple[AccountsOauth, list[str]], monkeypatch: pytest.MonkeyPatch
) -> None:
    from dreamference.accounts import accounts_parallel_server

    oauth, steps = maintained
    moment = 100.0
    seen: list[list[str]] = []
    monkeypatch.setattr(accounts_parallel_server, "time", SimpleNamespace(monotonic=lambda: moment))

    def serve(server: AccountsParallelServer) -> None:
        nonlocal moment
        for later in (0, 3599, 1):
            moment += later
            if later:
                server.service_actions()
            _join_maintenance(server)
            seen.append(list(steps))

    monkeypatch.setattr(AccountsParallelServer, "serve_forever", serve)
    assert AccountsService.serve(oauth, 0) == 0
    once = ["erase", "usage"]
    assert seen == [once, once, once * 2]


def test_a_plain_listener_of_a_primary_is_maintained_once_before_it_serves(
    maintained: tuple[AccountsOauth, list[str]], monkeypatch: pytest.MonkeyPatch
) -> None:
    oauth, steps = maintained
    seen: list[list[str]] = []
    httpd = HTTPServer(("127.0.0.1", 0), BaseHTTPRequestHandler)
    monkeypatch.setattr(httpd, "serve_forever", lambda: seen.append(list(steps)))
    monkeypatch.setattr(AccountsService, "server", lambda oauth, port: httpd)
    assert AccountsService.serve(oauth, 0) == 0
    assert seen == [["erase", "usage"]]
    assert steps == ["erase", "usage"]
