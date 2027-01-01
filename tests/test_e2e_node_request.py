"""The second machine's own `ragon-admin node request`, against a real primary (tracker #1241).

The primary is the shipped accounts service behind the shipped TLS gate. The second machine is a
login environment of its own: an OpenSSH server and the command on a terminal, in one sandbox with
its own home. Stand-ins: `avahi-browse`, which names the other side (a test sends no multicast), and
the port of the unprivileged SSH server, which cannot be 22.

RAGON_E2E_REQUIRE=1 turns missing prerequisites into failures.
"""

import asyncio
import json
import os
import re
import select
import shutil
import signal
import subprocess
import sys
import threading
import time
from contextlib import ExitStack, closing, contextmanager
from http import HTTPStatus
from pathlib import Path
from shlex import quote
from tempfile import TemporaryDirectory

import pytest

from dreamference.accounts.accounts_migrate import AccountsMigrate
from dreamference.accounts.accounts_service import AccountsService
from dreamference.accounts.accounts_store import AccountsStore
from dreamference.config.config_path_resolver import ConfigPathResolver
from dreamference.node.cluster_certificate_timer import ClusterCertificateTimer
from dreamference.node.join_transport import PAIRING_APPROVE_PATH, PAIRING_REQUESTS_PATH
from dreamference.node.node_browser import NodeBrowser
from dreamference.node.node_identity import NodeIdentity
from dreamference.node.node_pairing import NodePairing
from dreamference.node.node_pool_timer import NodePoolTimer
from dreamference.node.node_settings import NodeSettings
from dreamference.node.pairing_requests import GRANT_TTL_S, PENDING_TTL_S, PairingRequests
from dreamference.node.secondary_pairing import KEY_GONE
from dreamference.vllm_server.model_gate_service import ModelGateService
from dreamference.vllm_server.model_gate_tls import ModelGateTls
from tests.test_e2e_node_pair import LOOPBACK, NODE_ID, NODE_USER, _missing, _start_node

pytestmark = pytest.mark.loopback_ssh

REPO = Path(__file__).resolve().parents[1]
SWITCH = "[features]\nnode_pairing_v2 = true\n"
PASSWORD = "disposable-fixture-password"
MEMBER = "This machine is now a member."
# conftest.py stubs the browse for every test; here the real one runs the stand-in `avahi-browse`.
BROWSE = NodeBrowser.__dict__["browse"]
AGAIN = "run `ragon-admin node request` again to finish it."


@pytest.fixture(scope="module")
def tools():
    if sys.platform != "linux" or os.getuid() == 0:
        _missing("requires Linux and an unprivileged user")
    names = ("sshd", "ssh", "ssh-keygen", "ssh-keyscan", "bwrap", "getent")
    found = {name: shutil.which(name, path=os.defpath + ":/usr/sbin") for name in names}
    missing = [name for name, path in found.items() if not path]
    if missing:
        _missing(f"missing on this machine: {', '.join(missing)}")
    probe = [found["bwrap"], "--ro-bind", "/", "/", "--unshare-pid", "--unshare-ipc", "true"]
    if subprocess.run(probe, capture_output=True, timeout=15).returncode != 0:
        _missing("bwrap cannot make a sandbox on this machine")
    return found


def _script(path, text):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text)
    path.chmod(0o700)
    return path


def _advert(path, node, port, auth=""):
    cluster = ' "cluster=main"' if auth else ""
    record = f'"node={node}" "auth={auth}"{cluster}'
    line = f"=;eth0;IPv4;box;_ragon-node._tcp;local;box.local;{LOOPBACK};{port};{record}"
    return _script(path / "avahi-browse", f"#!/bin/sh\nprintf '%s\\n' {quote(line)}\n")


async def _shut(server):
    server.close()
    waiting = [task for task in asyncio.all_tasks() if task is not asyncio.current_task()]
    for task in waiting:
        task.cancel()
    await asyncio.gather(*waiting, return_exceptions=True)


@contextmanager
def _gate(state, accounts_port, engine_port=1, port=0, app_server=None):
    loop = asyncio.new_event_loop()
    service = ModelGateService(
        (LOOPBACK, port),
        (LOOPBACK, engine_port),
        str(state),
        accounts=(LOOPBACK, accounts_port),
        tls_dir=str(state / "tls"),
        app_server_socket=app_server,
    )
    port = loop.run_until_complete(service.start())
    thread = threading.Thread(target=loop.run_forever, daemon=True)
    thread.start()
    try:
        yield port
    finally:
        asyncio.run_coroutine_threadsafe(_shut(service.server), loop).result(10)
        loop.call_soon_threadsafe(loop.stop)
        thread.join(10)
        loop.close()


class World:
    """Both machines: the primary in this process, the second one in its sandbox."""

    def __init__(self, service, clock, token, node, bin_):
        self.service, self.clock, self.token = service, clock, token
        self.node, self.bin = node, bin_
        self.home = node["node"]
        self.unreachable = bin_ / "unreachable"  # while it exists, the primary's ssh fails

    def approve(self):
        bearer = {"authorization": f"Bearer {self.token}"}
        _, _, queue = self.service.handle("GET", PAIRING_REQUESTS_PATH, bearer, b"")
        (request,) = queue["requests"]
        assert request["node_id"] == NODE_ID
        body = json.dumps({"id": request["id"]}).encode()
        headers = {**bearer, "content-type": "application/json"}
        status, _, _ = self.service.handle("POST", PAIRING_APPROVE_PATH, headers, body)
        assert status == HTTPStatus.OK
        return request["code"]

    def members(self):
        return [record["node"] for record in NodePairing.paired()]

    def keys(self):
        path = self.home / ".ssh/authorized_keys"
        return path.read_text().splitlines() if path.exists() else []

    def left_over(self):
        folder = self.home / ".config/dreamference"
        return sorted(path.name for path in folder.glob("pairing-*.json"))

    def follows(self):
        path = self.home / ".config/dreamference/node-advertise.json"
        return json.loads(path.read_text()).get("primary") if path.exists() else None


@pytest.fixture
def world(tools, monkeypatch):
    monkeypatch.setattr(ClusterCertificateTimer, "install", classmethod(lambda cls: True))
    monkeypatch.setattr(NodePoolTimer, "look_now", classmethod(lambda cls: True))
    monkeypatch.setattr(NodeBrowser, "browse", BROWSE)
    with TemporaryDirectory(prefix="ragon-request-") as directory, ExitStack() as stack:
        root = Path(directory)
        admin = _script(
            root / "ragon-admin",
            f"#!{sys.executable}\nimport sys\nsys.path.insert(0, {str(REPO)!r})\n"
            # Nothing answers there: 443 of loopback may be the door of the machine that tests.
            "from dreamference.config import ports\nports.DOOR_PORT = 1\n"
            "from dreamference.cli.dreamference_cli_controller import DreamferenceCLIController\n"
            "DreamferenceCLIController.run_cli()\n",
        )
        node = _start_node(stack, {**tools, "ragon-admin": admin}, root, "")
        (node["node"] / ".config/dreamference/config.toml").write_text(SWITCH)

        settings = ConfigPathResolver.user_path()
        settings.parent.mkdir(parents=True, exist_ok=True)
        settings.write_text(SWITCH)
        primary_id = NodeIdentity.ensure()
        NodeSettings.set_self_primary()
        store = AccountsStore(AccountsStore.default_path(), primary_name="box")
        stack.enter_context(closing(store.db))
        store.create_user("fixture-admin", PASSWORD)
        store.set_role("fixture-admin", "admin")
        service = AccountsService.build(store)
        clock = [time.time()]
        service.pairing = PairingRequests(store, now=lambda: clock[0])
        accounts = AccountsService.server(service, port=0)
        threading.Thread(target=accounts.serve_forever, daemon=True).start()
        stack.callback(accounts.server_close)
        stack.callback(accounts.shutdown)
        state = root / "gate"
        state.mkdir()
        assert ModelGateTls.stage(ModelGateTls.ensure(root / "tls", ["box"]), state)
        (state / "node.json").write_text(
            json.dumps({"node_id": primary_id, "name": "box", "primary_id": primary_id})
        )
        port = stack.enter_context(_gate(state, accounts.server_address[1]))

        # What each side finds in its PATH before the system's own tools.
        here, there = root / "primary-bin", node["node"] / "bin"
        _advert(here, NODE_ID, port)
        _advert(there, primary_id, port, auth="primary")
        _script(
            here / "ssh",
            f"#!/bin/sh\n[ -e {quote(str(here / 'unreachable'))} ] && exit 255\n"
            f'exec {quote(tools["ssh"])} -p {node["port"]} "$@"\n',
        )
        _script(
            there / "ssh-keyscan",
            f'#!/bin/sh\nexec {quote(tools["ssh-keyscan"])} -p {node["port"]} "$@"\n',
        )
        monkeypatch.setenv("PATH", f"{here}{os.pathsep}{os.environ['PATH']}")
        login = {
            "grant_type": "password",
            "client_id": "fixture",
            "username": "fixture-admin",
            "password": PASSWORD,
        }
        json_type = {"content-type": "application/json"}
        status, _, answer = service.handle(
            "POST", "/oauth/token", json_type, json.dumps(login).encode()
        )
        assert status == HTTPStatus.OK
        node["primary"] = primary_id
        yield World(service, clock, answer["access_token"], node, here)


class Command:
    """`ragon-admin node request` on a terminal of the second machine."""

    verb = "request"

    def __init__(self, world, *args):
        import pty  # not on Windows, where this file is only collected

        self.terminal, theirs = pty.openpty()
        node = world.node
        self.process = subprocess.Popen(
            [
                *node["sandbox"],
                "--setenv",
                "HOME",
                str(world.home),
                "--setenv",
                "PATH",
                f"{world.home / 'bin'}{os.pathsep}{os.defpath}",
                str(world.home / ".local/bin/ragon-admin"),
                "node",
                self.verb,
                *args,
            ],
            stdin=theirs,
            stdout=theirs,
            stderr=theirs,
        )
        os.close(theirs)
        self.text = ""

    def read_until(self, wanted, seconds=60):
        """Reads the terminal until `wanted` shows, or to the end when it is None."""
        deadline = time.monotonic() + seconds
        while wanted is None or wanted not in self.text:
            ready, _, _ = select.select([self.terminal], [], [], deadline - time.monotonic())
            assert ready, f"timed out waiting for {wanted!r}: {self.text}"
            try:
                chunk = os.read(self.terminal, 4096)
            except OSError:  # EIO: the command has ended
                chunk = b""
            if not chunk:
                assert wanted is None, f"ended without {wanted!r}: {self.text}"
                break
            self.text += chunk.decode(errors="replace").replace("\r\n", "\n")
        return self.text

    def answer(self, prompt, text):
        self.read_until(prompt)
        os.write(self.terminal, text.encode() + b"\n")

    def code(self):
        return re.search(r"Comparison code: (\S+)", self.read_until("(Ctrl-C to cancel)"))[1]

    def end(self):
        text = self.read_until(None)
        code = self.process.wait(timeout=30)
        os.close(self.terminal)
        return code, text

    def kill(self):
        self.process.send_signal(signal.SIGKILL)
        self.end()


def _request(world, *args):
    command = Command(world, *args)
    command.answer("Enter to cancel", "1")
    return command


def _assert_one_member(world):
    assert world.members() == [NODE_ID]
    assert world.follows() == world.node["primary"]
    assert world.left_over() == []
    (key,) = world.keys()
    assert re.search(r'command="[^"]*ragon-admin node serve-job --key [0-9a-f]{16}",restrict', key)
    (record,) = NodePairing.paired()
    assert record["user"] == NODE_USER
    answer = NodePairing.run(record, "info")
    assert answer.returncode == 0, answer.stderr + world.node["sshd_log"].read_text()[-800:]
    assert json.loads(answer.stdout)["node"] == NODE_ID


def _assert_unchanged(world):
    assert world.members() == [] and world.follows() is None
    assert world.keys() == [] and world.left_over() == []
    assert not NodePairing.known_hosts().exists()


@pytest.mark.parametrize("options", [(), ("--installer",)], ids=["command", "installer"])
def test_an_approved_request_makes_the_machine_a_member(world, options):
    command = _request(world, *options)
    shown = command.code()
    assert world.members() == []
    assert world.approve() == shown, "the admin and the second machine compare one code"
    code, text = command.end()
    assert code == 0 and MEMBER in text, text
    _assert_one_member(world)


@pytest.mark.parametrize("options", [(), ("--installer",)], ids=["command", "installer"])
def test_a_command_stopped_after_the_approval_is_finished_by_the_next_run(world, options):
    command = _request(world)
    command.code()
    command.kill()
    world.approve()
    assert world.members() == [] and world.left_over() == ["pairing-request.json"]
    assert (world.home / ".config/dreamference/pairing-request.json").stat().st_mode & 0o077 == 0
    # No question is asked again: the admin has decided.
    code, text = Command(world, *options).end()
    assert code == 0 and MEMBER in text, text
    _assert_one_member(world)


def test_a_primary_that_cannot_log_in_is_named_and_the_next_run_finishes_once(world):
    world.unreachable.touch()
    command = _request(world)
    command.code()
    world.approve()
    code, text = command.end()
    assert code == 1 and "could not log in to this machine over SSH" in text, text
    assert AGAIN in text and world.members() == [] and world.follows() is None
    world.unreachable.unlink()
    code, text = Command(world).end()
    assert code == 0 and MEMBER in text, text
    _assert_one_member(world)
    code, text = Command(world).end()
    assert code == 1 and "without a primary" in text, "a member asks for no second pairing"
    _assert_one_member(world)


def test_an_expired_request_changes_nothing_on_either_machine(world):
    command = _request(world)
    command.code()
    world.clock[0] += PENDING_TTL_S
    code, text = command.end()
    assert code == 1 and "Pairing request expired." in text, text
    _assert_unchanged(world)


def test_a_refused_request_changes_nothing_on_either_machine(world, monkeypatch):
    monkeypatch.setattr(PairingRequests, "enabled", staticmethod(lambda: False))
    code, text = _request(world).end()
    assert code == 1 and "The primary refused the pairing request." in text, text
    _assert_unchanged(world)


def test_an_approval_that_ran_out_is_taken_back_and_a_new_request_is_offered(world):
    world.unreachable.touch()
    command = _request(world)
    command.code()
    world.approve()
    assert command.end()[0] == 1
    assert len(world.keys()) == 1, "the key of the check is staged on the second machine"
    world.clock[0] += GRANT_TTL_S
    command = Command(world)
    command.answer("Enter to cancel", "")
    code, text = command.end()
    assert code == 0 and "That request expired." in text, text
    _assert_unchanged(world)


@pytest.mark.parametrize("record_kept", [True, False], ids=["same-request", "fresh-request"])
def test_a_reply_lost_until_the_grant_ran_out_still_ends_in_one_membership(world, record_kept):
    command = _request(world)
    command.code()
    complete = world.service.pairing.complete

    ended = threading.Event()  # The sandbox is gone before the command in it is (#3704).

    def commit_then_lose_the_reply(fields):
        answer = complete(fields)
        command.process.send_signal(signal.SIGKILL)
        assert ended.wait(30), "the killed command still has the terminal"
        return answer

    world.service.pairing.complete = commit_then_lose_the_reply
    world.approve()
    command.end()  # Its terminal closes when the last process of the command has ended.
    ended.set()
    world.service.pairing.complete = complete
    assert world.members() == [NODE_ID] and world.follows() is None
    world.clock[0] += GRANT_TTL_S + PENDING_TTL_S
    if record_kept:
        command = Command(world)
    else:
        for name in world.left_over():
            (world.home / ".config/dreamference" / name).unlink()
        command = _request(world)
        command.code()
        world.approve()
    code, text = command.end()
    assert code == 0 and MEMBER in text, text
    _assert_one_member(world)


def test_a_migrated_secondary_gets_its_service_key_with_the_admins_approval(world, monkeypatch):
    monkeypatch.setattr(AccountsMigrate, "advertise", classmethod(lambda cls: None))
    store, primary_id = world.service.store, world.node["primary"]
    AccountsMigrate.migrate(store, primary_id, [NODE_ID])
    config = world.home / ".config/dreamference"
    (config / "node-advertise.json").write_text(json.dumps({"primary": primary_id}))

    command = _request(world)
    command.code()
    assert not (config / "service-key").exists(), "nothing comes before the approval"
    world.approve()
    code, text = command.end()
    assert code == 0 and MEMBER in text, text
    _assert_one_member(world)
    key = config / "service-key"
    assert key.stat().st_mode & 0o077 == 0
    holder = store.verify_key(key.read_text().strip())
    assert holder is not None and holder["username"] == store.service_name(NODE_ID)


def test_a_node_whose_service_key_was_revoked_is_told_on_its_terminal_what_to_do(world):
    store = world.service.store
    name = store.ensure_service_account(NODE_ID)["username"]
    store.mint_key(name, "node")
    store.revoke_key(name, "node")
    command = _request(world)
    command.code()
    world.approve()
    code, text = command.end()
    assert code == 0 and MEMBER in text, text
    assert f"ragon-admin node user key {name} --name node" in text, text
    assert not (world.home / ".config/dreamference/service-key").exists()


@pytest.mark.parametrize("member", [False, True], ids=["reply-lost", "member"])
def test_a_used_request_whose_key_was_removed_says_how_to_pair_again(world, member):
    """#1559: each retry got the same answer, and advice about file permissions."""
    command = _request(world)
    command.code()
    record = world.home / ".config/dreamference/pairing-request.json"
    saved, complete = record.read_bytes(), world.service.pairing.complete

    ended = threading.Event()  # The sandbox is gone before the command in it is (#3704).

    def commit_then_lose_the_reply(fields):
        answer = complete(fields)
        command.process.send_signal(signal.SIGKILL)
        assert ended.wait(30), "the killed command still has the terminal"
        return answer

    if not member:
        world.service.pairing.complete = commit_then_lose_the_reply
    world.approve()
    command.end()  # Its terminal closes when the last process of the command has ended.
    ended.set()
    world.service.pairing.complete = complete
    assert world.members() == [NODE_ID] and bool(world.follows()) is member
    record.write_bytes(saved)  # a member's command was stopped just before it forgot its request
    (world.home / ".ssh/authorized_keys").write_text("")

    code, text = Command(world).end()
    assert code == 1 and KEY_GONE.format(command="ragon-admin node request") in text, text
    assert world.left_over() == [] and world.follows() is None
    command = _request(world)
    command.code()
    world.approve()
    code, text = command.end()
    assert code == 0 and MEMBER in text, text
    _assert_one_member(world)


@pytest.mark.xfail(strict=True, reason="bug #6457: a failed write loses the key")
def test_a_service_key_that_could_not_be_written_comes_with_the_next_run(world, monkeypatch):
    monkeypatch.setattr(AccountsMigrate, "advertise", classmethod(lambda cls: None))
    store = world.service.store
    AccountsMigrate.migrate(store, world.node["primary"], [NODE_ID])
    key = world.home / ".config/dreamference/service-key"
    key.mkdir()  # No file can take its place.

    command = _request(world)
    command.code()
    world.approve()
    code, text = command.end()
    assert code == 1 and MEMBER not in text, text
    assert "could not be stored here" in text and "An admin can make a new one" not in text, text
    assert world.left_over() == ["pairing-completion.json", "pairing-request.json"]
    key.rmdir()
    code, text = Command(world).end()
    assert code == 0 and MEMBER in text, text
    _assert_one_member(world)
    assert store.verify_key(key.read_text().strip())["username"] == store.service_name(NODE_ID)
