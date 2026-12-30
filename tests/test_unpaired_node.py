"""A node that is not paired only waits (FRONTDOOR R4): no model, no client, and it says how to pair.

The gate runs as its container runs it: the files `ModelGate.start` copies, isolated, in a process of
its own, with the `node.json` that the settings of this machine give it.
"""

import json
import pathlib
import shlex
import socket
import sqlite3
import subprocess
import sys
import time
from contextlib import closing

import pytest

from dreamference.accounts.accounts_store import AccountsStore
from dreamference.chat.searxng_sidecar import SearxngSidecar
from dreamference.cli.dreamference_cli_controller import DreamferenceCLIController
from dreamference.config.config_path_resolver import ConfigPathResolver
from dreamference.node import node_advertiser, unpaired_node
from dreamference.node.node_admin_runtime import PIN_COMMENT, NodeAdminRuntime
from dreamference.node.node_advertiser import NodeAdvertiser
from dreamference.node.node_identity import NodeIdentity
from dreamference.node.node_serve import NodeServe
from dreamference.node.node_service_file import NodeServiceFile
from dreamference.node.node_settings import EVERY_INTERFACE, LOOPBACK, NodeSettings
from dreamference.node.unpaired_node import UnpairedNode
from dreamference.vllm_server import model_gate
from dreamference.vllm_server.model_gate import ModelGate
from dreamference.vllm_server.vllm_server_manager import VLLMServerManager
from tests.test_node_report import (  # noqa: F401 - `started` is a fixture
    Engine,
    _free_port,
    _raw,
    end_process,
    left_running,
    release,
    started,
)

PRIMARY = "0f0e0d0c-1111-4222-8333-444455556666"
REPOSITORY = pathlib.Path(__file__).resolve().parents[1]
UPGRADE = "Connection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Version: 13\r\n"
# One of every kind of request the gate answers or passes on.
REQUESTS = [
    ("GET", "/v1/models", ""),
    ("POST", "/v1/chat/completions", ""),
    ("POST", "/v1/responses", ""),
    ("POST", "/v1/messages", ""),
    ("GET", "/metrics", ""),
    ("GET", "/", UPGRADE + "Sec-WebSocket-Key: AAAAAAAAAAAAAAAAAAAAAA==\r\n"),
    ("POST", "/ragon/v1/login", ""),
    ("GET", "/ragon/v1/sessions/placement", ""),
    ("POST", "/ragon/v1/sessions/place", ""),
    ("GET", "/ragon/v1/install.sh", ""),
    ("GET", "/ragon/v1/desktop/Ragon.dmg", ""),
    ("GET", "/anything", ""),
]


@pytest.fixture(autouse=True)
def advert(tmp_path, monkeypatch):
    path = tmp_path / "ragon-node.service"
    monkeypatch.setattr(NodeServiceFile, "service_path", path)
    NodeIdentity.ensure()
    text = NodeServiceFile.render(8000, NodeIdentity.read(), "0.9.12", "ready", main=True)
    path.write_text(text, encoding="utf-8")
    monkeypatch.setattr(node_advertiser.shutil, "which", lambda name: None)  # no Docker here
    no_search = classmethod(lambda cls: "")
    monkeypatch.setattr(NodeAdvertiser, "searxng_published_address", no_search)
    return path


class Gate:
    """The gate of this machine, in front of an engine."""

    def __init__(self, folder):
        self.engine, self.port = Engine(), _free_port()
        # As in its container: no installed `dreamference` counts, only the folder (#3691).
        command = [sys.executable, "-I", "-S", str(folder / "model_gate_service.py")]
        command += ["--listen", f"127.0.0.1:{self.port}", "--state", str(folder)]
        command += ["--upstream", f"127.0.0.1:{self.engine.port}"]
        self.process = subprocess.Popen(command, cwd=folder)
        try:
            deadline = time.time() + 20
            while not self.is_open():
                assert self.process.poll() is None and time.time() < deadline
                time.sleep(0.05)
        except BaseException:  # the fixture gets no gate to close (#2979)
            self.close()
            raise

    def is_open(self):
        with socket.socket() as probe:
            return probe.connect_ex(("127.0.0.1", self.port)) == 0

    def ask(self, method, path, headers="", body="{}"):
        """The status and the body of an answer."""
        head = f"{method} {path} HTTP/1.1\r\nHost: x\r\nContent-Length: {len(body)}\r\n{headers}"
        if "Upgrade" not in headers:
            head += "Connection: close\r\n"
        answer = _raw(self.port, f"{head}\r\n{body}".encode())
        top, _, rest = answer.partition(b"\r\n\r\n")
        return int(top.split()[1]), rest

    def close(self):
        try:
            end_process(self.process)
        finally:
            release(self.port)
            self.engine.stop()


@pytest.fixture
def gate(tmp_path, monkeypatch):
    folder = tmp_path / "gate"
    monkeypatch.setattr(model_gate, "GATE_DIR", folder)
    with monkeypatch.context() as patched:
        for name in ("stage_tls", "app_server_launcher"):
            patched.setattr(ModelGate, name, classmethod(lambda cls: None))
        patched.setattr(ModelGate, "remove", classmethod(lambda cls, port: None))
        patched.setattr(model_gate.subprocess, "run", lambda *_, **__: None)
        assert ModelGate.start(8000, "image") is False  # no container here: files only
    made = Gate(folder)
    yield made
    made.close()


def admin(*words):
    """The exit code of `ragon-admin <words>`."""
    with pytest.raises(SystemExit) as ended:
        DreamferenceCLIController.run_cli(list(words))
    return ended.value.code


def place():
    return NodeServiceFile.read().get("role")


def test_an_unpaired_node_refuses_every_request_and_says_how_to_pair(gate, capsys):
    assert gate.ask("GET", "/v1/models")[0] == 200
    assert admin("node", "wait") == 0
    assert "ragon-admin node add" in capsys.readouterr().out
    for method, path, headers in REQUESTS:
        status, body = gate.ask(method, path, headers)
        assert status == 403, (method, path)
        error = json.loads(body)["error"]
        assert error["code"] == "node_not_paired", (method, path)
        assert "not paired" in error["message"] and "ragon-admin node add" in error["message"]
    # What it is can still be asked, and it is nobody's primary.
    for path in ("/ragon-gate", "/healthz"):
        assert gate.ask("GET", path)[0] == 200
    status, body = gate.ask("GET", "/ragon/v1/info")
    assert status == 200 and json.loads(body)["primary_id"] is None
    assert gate.ask("POST", "/ragon/v1/info")[0] == 403


@pytest.mark.parametrize(
    "paired",
    [
        lambda: NodeSettings.set_pinned_primary(PRIMARY),
        lambda: admin("node", "primary", "--self"),
    ],
)
def test_pairing_or_becoming_a_primary_ends_it_at_once(gate, paired, monkeypatch):
    monkeypatch.setattr(
        "dreamference.accounts.accounts_migrate.AccountsMigrate.provision_service_key",
        classmethod(lambda cls, own: None),
    )
    assert admin("node", "wait") == 0
    assert gate.ask("GET", "/v1/models")[0] == 403
    paired()
    assert not NodeSettings.unpaired() and UnpairedNode.line() is None
    assert gate.ask("GET", "/v1/models")[0] != 403
    assert place() != "unpaired"


def test_a_single_box_and_its_gate_are_as_before(gate):
    assert gate.ask("GET", "/v1/models")[0] == 200
    assert "unpaired" not in ModelGate.node_info()
    assert UnpairedNode.line() is None and place() is None
    UnpairedNode.refuse_start()  # does not end


def test_an_unpaired_node_starts_no_model(monkeypatch, capsys):
    looked = []
    monkeypatch.setattr(
        VLLMServerManager, "is_docker_available", lambda self: looked.append(1) or False
    )
    with pytest.raises(RuntimeError, match="Docker"):
        VLLMServerManager().start_server()
    assert admin("node", "wait") == 0
    for start in (
        lambda: VLLMServerManager().start_server(),
        lambda: DreamferenceCLIController.run_cli(["server", "start"]),
    ):
        with pytest.raises(SystemExit) as ended:
            start()
        assert "not paired" in str(ended.value) and "Nothing was started" in str(ended.value)
    assert looked == [1]


def test_it_is_advertised_as_unpaired_and_shares_no_search(monkeypatch):
    NodeSettings.save(advertise=True)
    assert place() is None and NodeSettings.search_bind_address() == EVERY_INTERFACE
    assert admin("node", "wait") == 0
    assert place() == "unpaired" and NodeSettings.search_bind_address() == LOOPBACK
    NodeServiceFile.update(state="ready")
    assert place() == "unpaired"
    NodeSettings.set_pinned_primary(PRIMARY)
    assert place() == "node"
    monkeypatch.setattr(node_advertiser.NodeBrowser, "browse", classmethod(lambda cls: []))
    assert "not paired" not in NodeAdvertiser.status()
    NodeSettings.clear_pinned_primary()  # it leaves the cluster: it waits again
    assert place() == "unpaired" and "not paired" in NodeAdvertiser.status()


def test_a_waiting_nodes_status_does_not_put_its_web_ui_on_the_network(monkeypatch):
    NodeSettings.save(advertise=True, web=True)
    monkeypatch.setattr(node_advertiser.NodeBrowser, "browse", classmethod(lambda cls: []))
    monkeypatch.setattr(NodeAdvertiser, "ragon_web_available", classmethod(lambda cls: True))
    assert admin("node", "wait") == 0
    status = NodeAdvertiser.status()
    assert "accepts no client" in status
    assert "the local network, after signing in" not in status
    assert "Web UI (ragon web, port 3100): none while the node waits to be paired" in status
    assert "this machine only" not in status


@pytest.fixture
def services(monkeypatch):
    """This machine's web page unit and its search container, as systemd and Docker see them."""
    unit = pathlib.Path.home() / ".config/systemd/user/ragon-web.service"
    unit.parent.mkdir(parents=True, exist_ok=True)
    unit.write_text("[Service]\n", encoding="utf-8")
    seen = {"address": EVERY_INTERFACE, "running": "true", "web": 0, "started": 0, "code": 0}

    def run(command, **_options):
        if command[0] == "systemctl":
            assert command[1:] == ["--user", "--no-block", "try-restart", "ragon-web.service"]
            seen["web"] += 1
            return subprocess.CompletedProcess(command, seen["code"], "", "no bus")
        assert command[:2] == ["docker", "inspect"], command
        answer = seen["running"] if "State.Running" in command[-1] else seen["address"]
        return subprocess.CompletedProcess(command, 0, answer, "")

    def start(cls, say=None):
        seen["started"] += 1
        seen["address"] = NodeSettings.search_bind_address()
        return True

    monkeypatch.setattr(subprocess, "run", run)
    monkeypatch.setattr(SearxngSidecar, "start", classmethod(start))
    monkeypatch.setattr(node_advertiser.shutil, "which", lambda name: f"/usr/bin/{name}")
    monkeypatch.setattr(NodeAdvertiser, "_user_bus_environment", classmethod(lambda cls: {}))
    return seen


def test_the_page_that_runs_opens_the_door_when_its_node_becomes_the_primary(services):
    """#1360: it opens the door and the public page at its start, and only on a primary."""
    NodeSettings.set_pinned_primary(PRIMARY)
    assert services["web"] == 0  # its pages send people to the primary already, at each request
    NodeSettings.set_pinned_primary("2" * 32)
    NodeSettings.save(advertise=True)
    assert services["web"] == 0  # it still follows
    NodeSettings.set_self_primary()
    assert services["web"] == 1
    NodeSettings.set_self_primary()
    assert services["web"] == 1


def test_the_page_and_the_search_that_run_follow_the_waiting_both_ways(services, capsys):
    assert admin("node", "wait") == 0
    assert services["web"] == 1 and services["started"] == 0  # not advertised: loopback already
    NodeSettings.save(advertise=True)
    NodeSettings.set_self_primary()
    assert services["web"] == 2
    NodeSettings.write_value("auth", None)  # it waits again
    assert services["address"] == LOOPBACK and services["web"] == 3
    NodeSettings.set_pinned_primary(PRIMARY)
    assert services["address"] == EVERY_INTERFACE and services["web"] == 4
    NodeSettings.set_self_primary()  # its page opens the door; the search is where it was (#1360)
    assert services["web"] == 5 and services["started"] == 2

    services.update(running="false", code=1)
    capsys.readouterr()
    NodeSettings.write_value("auth", None)
    assert services["started"] == 2 and NodeSettings.unpaired()  # a stopped one stays stopped
    out, err = capsys.readouterr()
    assert out == "" and "web page that runs here did not follow: no bus" in err


def test_the_web_page_of_an_unpaired_node_says_the_same_words():
    page = (REPOSITORY / "ragon-rs/web/src/primary_only.rs").read_text(encoding="utf-8")
    for words in (unpaired_node.WAITS, unpaired_node.ASK_HERE, unpaired_node.ADD_THERE):
        assert f'"{words}"' in page


def test_the_command_it_names_exists_with_the_pairing_switch_on_and_off():
    NodeSettings.set_unpaired()
    for text in ("", "[features]\nnode_pairing_v2 = true\n"):
        path = ConfigPathResolver.user_path()
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text)
        commands = [part for part in UnpairedNode.line().split("`") if part.startswith("ragon")]
        assert len(commands) == 2 and ("request" in commands[0]) is bool(text)
        for command in commands:
            words = shlex.split(command.replace("<this machine's name or address>", "box"))
            assert DreamferenceCLIController.build_parser().parse_args(words[1:])


@pytest.mark.xfail(
    strict=True, reason="bug #5619: an accounts file that was never filled counts as unreadable"
)
def test_interrupted_empty_accounts_initialization_is_recoverable(capsys):
    store = AccountsStore.default_path()
    store.parent.mkdir(parents=True, exist_ok=True)
    store.touch(mode=0o600)  # what a start leaves that ends before the first table
    assert admin("node", "wait") == 0, capsys.readouterr().out
    assert NodeSettings.unpaired() and store.stat().st_size == 0
    assert AccountsStore(store).list_users() == []


@pytest.mark.parametrize("damage", [b"\0", b"SQLite format 3\0", b"no database" * 100])
def test_a_damaged_accounts_file_is_not_an_empty_one(damage, capsys):
    store = AccountsStore.default_path()
    store.parent.mkdir(parents=True, exist_ok=True)
    store.write_bytes(damage)
    assert admin("node", "wait") == 1 and not NodeSettings.unpaired()
    assert "cannot be read" in capsys.readouterr().out
    assert store.read_bytes() == damage


def test_a_primary_a_paired_node_and_a_box_with_accounts_do_not_become_one(capsys):
    NodeSettings.set_self_primary()
    assert admin("node", "wait") == 1 and not NodeSettings.unpaired()
    NodeSettings.set_pinned_primary(PRIMARY)
    assert admin("node", "wait") == 1 and not NodeSettings.unpaired()
    NodeSettings.write_value("primary", None)

    store = AccountsStore.default_path()
    AccountsStore(store).create_user("alice", "correct horse battery")
    assert admin("node", "wait") == 1 and not NodeSettings.unpaired()
    assert "have accounts" in capsys.readouterr().out
    with closing(sqlite3.connect(store)) as db, db:
        db.execute("UPDATE users SET removed = 1")
    assert admin("node", "wait") == 0 and NodeSettings.unpaired()
    assert admin("node", "wait") == 0  # once more changes nothing


def test_damaged_settings_never_make_a_box_an_unpaired_node(capsys):
    path = NodeSettings.path()
    path.parent.mkdir(parents=True, exist_ok=True)
    for text in ('{"unpaired": true', '{"unpaired": "yes"}', "[]"):
        path.write_text(text)
        assert not NodeSettings.unpaired(), text
    path.write_text("{broken")
    assert admin("node", "wait") == 1
    assert path.read_text() == "{broken"


def test_only_the_primary_that_came_with_its_key_ends_the_waiting(monkeypatch, capsys):
    pin = (PRIMARY, b"key")
    monkeypatch.setattr(
        NodeAdminRuntime, "decode_pairing_pin", staticmethod(lambda comment, member: pin)
    )
    key = f"ssh-ed25519 AAAA {PIN_COMMENT}:x"
    tag = NodeServe.key_tag(key)
    # A box that waits for nobody keeps its role, as before.
    assert NodeServe.authorize(key) and NodeServe.serve("info", key_tag=tag) == 0
    assert NodeSettings.pinned_primary() is None
    NodeServe.unauthorize(tag)
    NodeSettings.set_unpaired()
    pairing = NodeSettings.pairing()

    def full_disk(*_arguments, **_options):
        raise OSError("No space left on device")

    with monkeypatch.context() as broken:
        broken.setattr(NodeServe, "authorized_keys", full_disk)
        with pytest.raises(OSError, match="No space"):
            NodeServe.authorize(key)
    assert NodeSettings.unpaired()  # the key is not in place: it still says how to pair
    assert NodeServe.authorize(key) and NodeSettings.unpaired()  # nobody has used it yet
    assert NodeServe.serve("info", key_tag=None) == 0 and NodeSettings.unpaired()
    capsys.readouterr()
    assert NodeServe.serve("info", key_tag=tag) == 0
    assert NodeSettings.pinned_primary() == PRIMARY and not NodeSettings.unpaired()
    assert NodeSettings.pairing() not in ("", pairing)  # the id the primary has in its record
    assert json.loads(capsys.readouterr().out)["node"] == NodeIdentity.read()


def test_a_gate_that_never_opens_its_port_is_stopped(tmp_path, monkeypatch, started):  # noqa: F811 - the fixture
    """#2979: the fixture gets no gate to close."""

    def never(self):
        raise AssertionError("the port never opened")

    monkeypatch.setattr(Gate, "is_open", never)
    (tmp_path / "model_gate_service.py").write_text("import time\ntime.sleep(60)\n")
    with pytest.raises(AssertionError, match="never opened"):
        Gate(tmp_path)
    assert left_running(started) == [False]


def test_closing_a_gate_that_will_not_end_kills_it_and_stops_the_engine(
    tmp_path,
    monkeypatch,
    started,  # noqa: F811 - the fixture
):
    (tmp_path / "model_gate_service.py").write_text("import time\ntime.sleep(60)\n")
    monkeypatch.setattr(Gate, "is_open", lambda self: True)
    made = Gate(tmp_path)
    stopped, stop = [], made.engine.stop
    monkeypatch.setattr(made.engine, "stop", lambda: stopped.append(1) or stop())
    wait = made.process.wait

    def stuck(timeout=None):
        if timeout:
            raise subprocess.TimeoutExpired("gate", timeout)
        return wait()

    monkeypatch.setattr(made.process, "terminate", lambda: None)
    monkeypatch.setattr(made.process, "wait", stuck)
    made.close()
    assert left_running(started) == [False]
    assert stopped == [1]
