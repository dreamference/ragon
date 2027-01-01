"""The node's shared app-server, started with the gate (spec §7.1 A3, A4, A7).

All mocked: systemctl is the gate's seam, the socket folders live in the test's tmp dir.
"""

import asyncio
import json
import os
import re
import shlex
import shutil
import socket
import stat
import subprocess
import sys
import tempfile
import threading
import time
from pathlib import Path

import pytest

from dreamference.accounts import AccountsService, AccountsStore
from dreamference.config import ConfigPathResolver
from dreamference.node.node_settings import ROLE_PRIMARY, ROLE_SECONDARY, NodeSettings
from dreamference.runner.codex_installer import CodexInstaller
from dreamference.vllm_server import model_gate, model_gate_turns
from dreamference.vllm_server.model_gate import ModelGate
from dreamference.vllm_server.model_gate_heard import ModelGateHeard
from dreamference.vllm_server.model_gate_placement import SETTINGS_FILE
from dreamference.vllm_server.model_gate_turns import (
    CREDENTIAL_FILE,
    CREDENTIAL_KEY,
    CREDENTIAL_LINE,
    ModelGateTurns,
)
from tests.test_cluster_certificates import pytestmark as needs_a_cluster
from tests.test_front_door_gate import (  # noqa: F401 - fixtures
    authority,
    machines,
    nodes,
    primary,
)
from tests.test_model_gate_session_ws import CLOSE, TEXT, AppServer, frame, read_frame, upgrade

APP_SERVER_RS = Path(__file__).resolve().parents[1] / "ragon-rs" / "web" / "src" / "app_server.rs"


@pytest.fixture
def folders(tmp_path, monkeypatch):
    runtime = tmp_path / "run"
    runtime.mkdir(mode=0o700)
    daemon = tmp_path / "codex-daemon"
    monkeypatch.setenv("XDG_RUNTIME_DIR", str(runtime))
    monkeypatch.setattr(ModelGate, "app_server_daemon_dir", classmethod(lambda cls: daemon))
    return runtime / "ragon", daemon


@pytest.fixture
def systemd(tmp_path, monkeypatch, folders):
    calls: list[tuple[str, ...]] = []
    ragon = tmp_path / "bin" / "ragon"
    monkeypatch.setattr(CodexInstaller, "get_codex_executable", classmethod(lambda cls: str(ragon)))
    monkeypatch.setattr(model_gate.shutil, "which", lambda name: f"/usr/bin/{name}")
    monkeypatch.setattr(ModelGate, "systemctl", classmethod(lambda cls, *a: calls.append(a) or 0))
    return calls


def stage_switch(tmp_path, monkeypatch, agent: str):
    """What a start of the gate stages from the agent's configuration."""
    home = tmp_path / "agent"
    home.mkdir()
    (home / "config.toml").write_text(f"[features]\nremote_sessions = {agent}\n", encoding="utf-8")
    monkeypatch.setenv("CODEX_HOME", str(home))
    monkeypatch.setattr(model_gate, "GATE_DIR", tmp_path / "gate")
    ModelGate.write_remote_session_features()


def unit_file() -> Path:
    return Path.home() / ".config" / "systemd" / "user" / model_gate.APP_SERVER_UNIT


def test_the_shared_server_is_a_user_unit_of_the_gates_user(systemd, folders):
    assert ModelGate.start_app_server(8000)
    # A user unit (no User=, under ~/.config/systemd/user) runs as the user who ran the gate's start,
    # and the gate's container runs as that same uid:gid (A4).
    text = unit_file().read_text(encoding="utf-8")
    assert "User=" not in text and "Group=" not in text
    gate = ModelGate.run_command(8000, "image")
    if hasattr(os, "getuid") and hasattr(os, "getgid"):
        assert gate[gate.index("--user") + 1] == f"{os.getuid()}:{os.getgid()}"
    else:
        assert "--user" not in gate
    assert ("enable", model_gate.APP_SERVER_UNIT) in systemd
    assert ("restart", model_gate.APP_SERVER_UNIT) in systemd
    assert "Environment=DREAMFERENCE_VLLM_HOST=http://localhost:8000" in text
    assert "Environment=RAGON_SHARED_REALTIME_PORT=0" in text
    assert "SyslogIdentifier=ragon-app-server" in text


@pytest.mark.xfail(strict=True, reason="bug #5722: a downgraded relay retries without its module")
def test_the_gate_relay_skips_start_when_the_installed_release_has_no_relay(systemd, tmp_path):
    assert ModelGate.start_app_server(8000)
    unit = unit_file().with_name(model_gate.RELAY_UNIT).read_text(encoding="utf-8")
    condition = next((line for line in unit.splitlines() if line.startswith("ExecCondition=")), "")
    assert condition, "The relay starts and retries even when its Python module is missing"

    installed = tmp_path / "dreamference" / "node"
    installed.mkdir(parents=True)
    for package in (installed.parent, installed):
        (package / "__init__.py").touch()
    command = shlex.split(condition.removeprefix("ExecCondition="))
    after_downgrade = subprocess.run(command, cwd=tmp_path, check=False, timeout=10)
    assert after_downgrade.returncode == 1

    (installed / "gate_app_server_relay.py").touch()
    after_upgrade = subprocess.run(command, cwd=tmp_path, check=False, timeout=10)
    assert after_upgrade.returncode == 0


@pytest.mark.parametrize(
    ("config", "role", "expected"),
    [
        (("true", "8166"), ROLE_PRIMARY, 8166),
        (("true", '"8166"'), ROLE_PRIMARY, 0),
        (("false", "8166"), ROLE_PRIMARY, 0),
        (("true", "true"), ROLE_PRIMARY, 0),
        (("true", "65536"), ROLE_PRIMARY, 0),
        (("true", "8166"), ROLE_SECONDARY, 0),
    ],
)
def test_shared_realtime_takes_the_agents_switch_and_the_primary_users_port(
    systemd, tmp_path, monkeypatch, config, role, expected
):
    enabled, port = config
    stage_switch(tmp_path, monkeypatch, enabled)
    # The node's own configuration says the opposite: only its port counts.
    other = "false" if enabled == "true" else "true"
    user_config = tmp_path / "user.toml"
    user_config.write_text(
        f"[features]\nremote_sessions = {other}\n[remote_sessions]\nrealtime_port = {port}\n",
        encoding="utf-8",
    )
    repository_config = tmp_path / "dreamference.toml"
    repository_config.write_text(
        "[features]\nremote_sessions = true\n[remote_sessions]\nrealtime_port = 8199\n",
        encoding="utf-8",
    )
    monkeypatch.chdir(tmp_path)
    monkeypatch.setattr(ConfigPathResolver, "user_path", lambda: user_config)
    monkeypatch.setattr(NodeSettings, "role", lambda: role)
    assert ModelGate.start_app_server(8000)
    assert f"Environment=RAGON_SHARED_REALTIME_PORT={expected}\n" in unit_file().read_text(
        encoding="utf-8"
    )


@pytest.mark.parametrize(
    ("setting", "named"),
    [
        (('realtime_port = "8166"', ROLE_PRIMARY), "'8166'"),
        (("realtime_port = true", ROLE_PRIMARY), "'True'"),
        (("realtime_port = 65536", ROLE_PRIMARY), "'65536'"),
        (("realtime_port = 0", ROLE_PRIMARY), "'0'"),
        (("realtime_port = 8166", ROLE_PRIMARY), None),
        (("", ROLE_PRIMARY), None),
        (('realtime_port = "8166"', ROLE_SECONDARY), None),
    ],
)
def test_a_start_names_a_realtime_port_that_is_not_a_port(
    systemd, tmp_path, monkeypatch, capsys, setting, named
):
    line, role = setting
    user_config = tmp_path / "user.toml"
    user_config.write_text(f"[remote_sessions]\n{line}\n", encoding="utf-8")
    stage_switch(tmp_path, monkeypatch, "true")
    monkeypatch.setattr(ConfigPathResolver, "user_path", lambda: user_config)
    monkeypatch.setattr(NodeSettings, "role", lambda: role)
    assert ModelGate.start_app_server(8000)
    said = [row for row in capsys.readouterr().out.splitlines() if "realtime_port" in row]
    if named is None:
        assert said == []
    else:
        assert (
            len(said) == 1 and f"realtime_port = {named} in {user_config} is not a port" in said[0]
        )


@pytest.mark.skipif(
    sys.platform == "win32",
    reason="ModelGate shared app-server systemd user unit and Unix domain socket path are Linux-only",
)
def test_the_shared_server_listens_where_ragon_web_looks_with_feedback_and_realtime_off(
    systemd, folders
):
    ModelGate.start_app_server(8000)
    runtime, _ = folders
    exec_start = next(
        line
        for line in unit_file().read_text(encoding="utf-8").splitlines()
        if line.startswith("ExecStart=")
    )
    assert "-c feedback.enabled=false" in exec_start
    assert "-c features.realtime_conversation=false" in exec_start
    assert exec_start.endswith(f"app-server --listen unix://{runtime / 'app-server.sock'}")


@pytest.mark.skipif(
    sys.platform == "win32",
    reason="ModelGate shared app-server systemd user unit lifecycle is Linux-only",
)
def test_an_unchanged_unit_is_started_not_restarted(systemd):
    ModelGate.start_app_server(8000)
    systemd.clear()
    assert ModelGate.start_app_server(8000)
    assert ("start", model_gate.APP_SERVER_UNIT) in systemd
    assert all(call[0] not in {"restart", "daemon-reload"} for call in systemd)


def test_the_socket_folders_are_private_and_not_mounted_into_the_gate(systemd, folders):
    # A restart policy would make Docker recreate a missing mount source as root after a reboot.
    runtime, daemon = folders
    assert ModelGate.prepare_app_server_dirs()
    for folder in (runtime, daemon):
        assert folder.is_dir()
        if os.name == "posix":
            assert stat.S_IMODE(folder.stat().st_mode) == 0o700
    command = ModelGate.run_command(8000, "image")
    assert not any(str(folder) in word for folder in (runtime, daemon) for word in command)
    # The container is given the relay's socket instead, in the gate's own folder on disk. Off POSIX
    # there is no shared app-server to name.
    named = [word for word in command if "RAGON_APP_SERVER_SOCKET" in word]
    relay = "RAGON_APP_SERVER_SOCKET=/ragon-gate/runtime/app-server.sock"
    assert named == ([relay] if os.name == "posix" else [])
    assert not hasattr(ModelGate, "app_server_mounts")


def test_without_a_launcher_the_gate_creates_no_folder(folders):
    # Installed nowhere (as in every test): the gate's command does not depend on the host.
    runtime, daemon = folders
    assert ModelGate.app_server_launcher() is None
    assert not runtime.exists() and not daemon.exists()


def test_unit_words_escape_specifiers_variables_and_quotes():
    assert ModelGate.unit_word("/opt/ragon") == "/opt/ragon"
    assert ModelGate.unit_word("/a b/100%$x") == '"/a b/100%%$$x"'
    assert ModelGate.unit_word('a"b\\c') == '"a\\"b\\\\c"'


def test_without_ragon_or_systemd_nothing_is_written(systemd, monkeypatch):
    monkeypatch.setattr(CodexInstaller, "get_codex_executable", classmethod(lambda cls: None))
    assert not ModelGate.start_app_server(8000)
    assert systemd == []
    assert not unit_file().exists()


@pytest.mark.skipif(not APP_SERVER_RS.is_file(), reason="release install: no ragon-rs source")
def test_the_gate_and_ragon_web_pass_the_same_settings():
    source = APP_SERVER_RS.read_text(encoding="utf-8")
    block = re.search(r"pub const SHARED_SETTINGS[^=]*=\s*\[(.*?)\];", source, re.S)
    assert block is not None
    assert tuple(re.findall(r'"([^"]+)"', block.group(1))) == model_gate.APP_SERVER_SETTINGS


CREDENTIAL = "c" * 64
ACCOUNTS = ("t-alice", "t-bob")


class TurnServer(AppServer):
    """A stand-in app-server that accepts every turn, under the ids `T1`, `T2`, ... or a set one."""

    def __init__(self, path):
        super().__init__(path)
        self.turns, self.running = 0, None

    async def converse(self, reader, writer):
        while True:
            opcode, payload = await read_frame(reader)
            if opcode == CLOSE:
                return
            asked = json.loads(payload)
            self.turns += 1
            turn = {"id": self.running or f"T{self.turns}", "status": "inProgress", "items": []}
            answer = {"id": asked["id"], "result": {"turn": turn}}
            writer.write(frame(TEXT, json.dumps(answer).encode(), masked=False))
            await writer.drain()


@pytest.fixture
def primary_with_accounts(machines, tmp_path, monkeypatch):  # noqa: F811 - the fixture above
    """A primary with nodes, a cap of one session for each user, two accounts and an app-server."""
    front = machines[0]
    front.stop()
    short = Path(tempfile.mkdtemp(prefix="mg", dir="/tmp" if Path("/tmp").is_dir() else None))
    loop = asyncio.new_event_loop()
    threading.Thread(target=loop.run_forever, daemon=True).start()
    app = TurnServer(short / "app.sock")
    asyncio.run_coroutine_threadsafe(app.start(), loop).result(10)
    monkeypatch.setenv("RAGON_APP_SERVER_SOCKET", app.path)
    store = AccountsStore(tmp_path / "accounts.db", primary_name="box", audit_sink=id)
    front.keys = {}
    for name in ACCOUNTS:
        store.create_user(name, "correct horse battery")
        front.keys[name] = store.mint_key(name, "work")
    accounts = AccountsService.server(AccountsService.build(store), port=0)
    threading.Thread(target=accounts.serve_forever, daemon=True).start()
    front.accounts = accounts.server_address[1]
    (front.folder / SETTINGS_FILE).write_text('{"version": 1, "user_cap": 1, "nodes": {}}')
    # What the start of the shared app-server leaves for it and for the gate.
    secret = front.folder / "app-server.env"
    secret.write_text(f"RAGON_APP_SERVER_TOKEN={CREDENTIAL}\n", encoding="utf-8")
    secret.chmod(0o600)
    front.start()
    front.turn()  # the nodes are known
    front.app = app
    yield machines
    for machine in machines:
        machine.engine.free.set()
    asyncio.run_coroutine_threadsafe(app.stop(), loop).result(10)
    loop.call_soon_threadsafe(loop.stop)
    accounts.shutdown()
    accounts.server_close()
    shutil.rmtree(short, ignore_errors=True)


def begun(front, name):
    """The id of a turn that an account begins over a session attach of its own."""

    async def attached():
        reader, writer = await asyncio.open_connection("127.0.0.1", front.port)
        writer.write(upgrade(token=front.keys[name]))
        head = await reader.readuntil(b"\r\n\r\n")
        assert head.startswith(b"HTTP/1.1 101 "), head
        asked = {"id": 1, "method": "turn/start", "params": {"threadId": "t", "input": []}}
        writer.write(frame(TEXT, json.dumps(asked).encode(), masked=True))
        _, answer = await read_frame(reader)
        writer.close()
        return json.loads(answer)["result"]["turn"]["id"]

    return asyncio.run(asyncio.wait_for(attached(), 20))


def model_request(front, thread, turn, credential=CREDENTIAL):
    """What the app-server sends for a turn: its own identity, and the turn in Codex's metadata."""
    told = json.dumps({"thread_id": thread, "turn_id": turn, "root_turn_id": turn})
    headers = [f"thread-id: {thread}", f"x-codex-turn-metadata: {told}"]
    if credential:
        headers.append(f"X-Ragon-App-Server: {credential}")
    return front.send({"model": "m", "input": "hi", "stream": True}, *headers)


def seats(machines, wanted):  # noqa: F811 - the fixture above
    """The sessions that run, once they are as many as wanted or a while has passed."""
    deadline = time.monotonic() + 4
    while (now := sum(m.engine.running for m in machines)) != wanted:
        if time.monotonic() > deadline:
            break
        time.sleep(0.05)
    return now


def held(machines):  # noqa: F811 - the fixture above
    for machine in machines:
        machine.engine.free.clear()


def finished(machines, *links):  # noqa: F811 - the fixture above
    """Lets every engine answer; each request must have a whole answer."""
    for machine in machines:
        machine.engine.free.set()
    for link in links:
        with link:
            assert b"Hello" in b"".join(iter(lambda link=link: link.recv(65536), b""))


@needs_a_cluster
def test_two_remote_accounts_use_separate_frontdoor_caps(primary_with_accounts):
    cluster = primary_with_accounts
    front = cluster[0]
    held(cluster)
    first = model_request(front, "t1", begun(front, "t-alice"))
    assert seats(cluster, 1) == 1
    second = model_request(front, "t2", begun(front, "t-bob"))
    assert seats(cluster, 2) == 2, "the second account waits on the first account's cap"
    third = model_request(front, "t3", begun(front, "t-alice"))
    time.sleep(0.5)
    assert seats(cluster, 2) == 2, "a second session of the first account is over its cap"
    finished(cluster, first, second, third)


@needs_a_cluster
@pytest.mark.parametrize("credential", [None, "d" * 64])
def test_a_turn_named_without_the_app_servers_credential_is_its_senders(
    primary_with_accounts, credential
):
    cluster = primary_with_accounts
    front = cluster[0]
    held(cluster)
    first = model_request(front, "t1", begun(front, "t-alice"), credential)
    assert seats(cluster, 1) == 1
    second = model_request(front, "t2", begun(front, "t-bob"), credential)
    time.sleep(0.5)
    assert seats(cluster, 1) == 1, "both are requests of this machine without an account"
    finished(cluster, first, second)
    assert not any("app-server" in head.lower() for m in cluster for head in m.engine.heads)


@needs_a_cluster
def test_a_call_into_a_running_turn_leaves_it_with_who_began_it(primary_with_accounts):
    cluster = primary_with_accounts
    front = cluster[0]
    held(cluster)
    front.app.running = begun(front, "t-alice")
    assert begun(front, "t-bob") == front.app.running
    first = model_request(front, "t1", front.app.running)
    assert seats(cluster, 1) == 1
    front.app.running = None
    second = model_request(front, "t2", begun(front, "t-bob"))
    assert seats(cluster, 2) == 2, "the running turn took the seat of the account that joined it"
    finished(cluster, first, second)


@needs_a_cluster
def test_the_app_server_learns_the_place_of_a_turn_that_waits(primary_with_accounts):
    cluster = primary_with_accounts
    front = cluster[0]
    (front.folder / SETTINGS_FILE).write_text('{"version": 1, "user_cap": 9, "nodes": {}}')
    held(cluster)
    busy = [
        front.send({"model": "m", "input": "hi", "stream": True}, f"thread-id: b{n}")
        for n in range(6)
    ]
    assert seats(cluster, 6) == 6
    waits = model_request(front, "t1", begun(front, "t-alice"))

    def place(*headers):
        lines = ["GET /ragon/v1/queue HTTP/1.1", "Host: gate", "thread-id: t1", *headers, "", ""]
        with socket.create_connection(("127.0.0.1", front.port), timeout=20) as link:
            link.sendall("\r\n".join(lines).encode())
            whole = b"".join(iter(lambda: link.recv(65536), b""))
        return json.loads(whole.partition(b"\r\n\r\n")[2])["position"]

    front.until(lambda: place(f"X-Ragon-App-Server: {CREDENTIAL}") == 1)
    assert place() is None, "without the credential it is another user's question"
    finished(cluster, *busy, waits)


ALICE, BOB = ("alice", "u1"), ("bob", "u2")


def told(**names):
    return [(b"x-codex-turn-metadata", json.dumps(names).encode()), (b"thread-id", b"t")]


def answer(turn):
    return json.dumps({"id": 1, "result": {"turn": {"id": turn}}}).encode()


def start(call, thread):
    asked = {"id": call, "method": "turn/start", "params": {"threadId": thread, "input": []}}
    return json.dumps(asked).encode()


def test_a_request_ahead_of_the_answer_to_its_start_waits_for_it(tmp_path):
    async def played():
        turns, attach = ModelGateTurns(str(tmp_path)), object()
        turns.asked(attach, start(1, "t"))
        early = asyncio.ensure_future(turns.account(told(turn_id="T1")))
        await asyncio.sleep(0.05)
        assert not early.done()
        turns.answered(attach, answer("T1"), ALICE)
        assert await asyncio.wait_for(early, 1) == ALICE
        assert turns.waiting(told()) == ALICE

    asyncio.run(played())


def test_a_start_that_is_refused_or_on_another_thread_delays_no_request(tmp_path):
    async def played():
        turns, attach = ModelGateTurns(str(tmp_path)), object()
        turns.asked(attach, start(1, "other"))
        assert await asyncio.wait_for(turns.account(told(turn_id="local-1")), 0.5) is None
        turns.asked(attach, start(2, "t"))
        turns.answered(attach, b'{"id":2,"error":{"code":-32600,"message":"no"}}', ALICE)
        assert await asyncio.wait_for(turns.account(told(turn_id="local-2")), 0.5) is None

    asyncio.run(played())


def test_starts_without_end_hold_a_request_for_one_wait_only(tmp_path, monkeypatch):
    monkeypatch.setattr(model_gate_turns, "START_WAIT_S", 0.3)

    async def played():
        turns, attach = ModelGateTurns(str(tmp_path)), object()

        async def again():
            for call in range(100):
                turns.asked(attach, start(call, "t"))
                await asyncio.sleep(0.05)

        turns.asked(attach, start("first", "t"))
        flood = asyncio.ensure_future(again())
        assert await asyncio.wait_for(turns.account(told(turn_id="T1")), 2) is None
        flood.cancel()
        turns.answered(attach, answer("T1"), ALICE)  # late, and still right for the next request
        assert await turns.account(told(turn_id="T1")) == ALICE

    asyncio.run(played())


def test_a_turn_the_gate_did_not_see_begin_waits_for_nothing_and_stays_nobodys(tmp_path):
    async def played():
        turns = ModelGateTurns(str(tmp_path))
        assert await asyncio.wait_for(turns.account(told(turn_id="local")), 0.5) is None
        turns.answered(object(), answer("local"), BOB)  # a remote call into that turn
        assert await turns.account(told(turn_id="local")) is None

    asyncio.run(played())


def test_a_sub_agents_request_is_of_the_turn_that_began_its_work(tmp_path):
    async def played():
        turns = ModelGateTurns(str(tmp_path))
        turns.answered(object(), answer("root"), ALICE)
        assert await turns.account(told(turn_id="own", root_turn_id="root")) == ALICE

    asyncio.run(played())


@pytest.mark.parametrize("masked", [True, False])
def test_messages_are_read_however_the_bytes_are_cut(masked):
    def part(flags, payload):
        whole = bytearray(frame(TEXT, payload, masked))
        whole[0] = flags
        return bytes(whole)

    long = os.urandom(40_000).hex().encode() * 2
    stream = (
        part(0x81, b"one")
        + part(0x01, b"tw")
        + part(0x89, b"ping")
        + part(0x80, b"o")
        + part(0x82, b"binary")
        + part(0x81, long)
        + part(0x81, b"")
        + part(0x81, b"last")
    )
    for size in (1, 7, 4096, len(stream)):
        heard = []
        reader = ModelGateHeard(None, heard.append)
        for start in range(0, len(stream), size):
            reader.feed(stream[start : start + size])
        assert heard == [b"one", b"two", long[: 1 << 16], b"", b"last"]


@pytest.mark.skipif(
    sys.platform == "win32",
    reason="ModelGate shared app-server systemd user unit lifecycle is Linux-only",
)
def test_the_app_server_and_the_gate_share_one_private_credential(systemd, tmp_path, monkeypatch):
    monkeypatch.setattr(model_gate, "GATE_DIR", tmp_path / "gate")
    ModelGate.start_app_server(8000)
    path = tmp_path / "gate" / CREDENTIAL_FILE
    line = path.read_text(encoding="ascii")
    secret = CREDENTIAL_LINE.fullmatch(line)[1]
    assert stat.S_IMODE(path.stat().st_mode) == 0o600
    unit = unit_file().read_text(encoding="utf-8")
    assert f"EnvironmentFile=-{path}\n" in unit
    assert secret not in unit
    header = "model_providers.ragon.env_http_headers.X-Ragon-App-Server=RAGON_APP_SERVER_TOKEN"
    assert f"-c {header} app-server" in unit
    turns = ModelGateTurns(str(tmp_path / "gate"))
    assert turns.is_app_server([(CREDENTIAL_KEY, secret.encode())])
    assert not turns.is_app_server([(CREDENTIAL_KEY, b"0" * 64)])
    assert not turns.is_app_server([])
    ModelGate.start_app_server(8000)  # the next start keeps it, and so the running app-server
    assert path.read_text(encoding="ascii") == line
    assert systemd[-1] != ("restart", model_gate.APP_SERVER_UNIT)
    assert ("start", model_gate.APP_SERVER_UNIT) in systemd
