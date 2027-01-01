"""The reset command, with a stand-in web server on the seeded home's own account store."""

import contextlib
import json
import os
import random
import runpy
import shlex
import shutil
import socket
import subprocess
import sys
from pathlib import Path
from types import SimpleNamespace

import pytest

ROOT = Path(__file__).resolve().parent.parent
NODE = runpy.run_path(str(ROOT / "scripts" / "ask_conformance_node.py"))
RUN = runpy.run_path(str(ROOT / "scripts" / "ask_conformance_run.py"))

# Signs in only the accounts that are in the home it was started with.
SERVER = """
import json, os, pathlib, sys
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
sys.path.insert(0, sys.argv[3])
from dreamference.accounts.accounts_store import AccountsStore
from dreamference.admin.accounts import AdminAccounts

class Node(BaseHTTPRequestHandler):
    def reply(self, status, body):
        self.send_response(status)
        self.end_headers()
        self.wfile.write(json.dumps(body).encode())

    def do_POST(self):
        if self.headers["origin"] != "http://" + self.headers["host"]:
            return self.reply(403, {})
        asked = json.loads(self.rfile.read(int(self.headers["content-length"])))
        store = AccountsStore(AdminAccounts(pathlib.Path(os.environ["HOME"])).store_path)
        try:
            good = store.verify_password(asked["username"], asked["password"])
        finally:
            store.db.close()
        self.reply(200 if good else 401, {"access_token": "token-" + asked["username"]})

    def do_GET(self):
        if not self.headers["authorization"]:
            return self.reply(401, {})
        self.reply(200, {"items": [{"id": "n1", "name": sys.argv[2], "role": "primary"}]})

print(os.environ.get("DREAMFERENCE_VLLM_HOST", "no model"), flush=True)
ThreadingHTTPServer(("127.0.0.1", int(sys.argv[1])), Node).serve_forever()
"""


def port_nobody_is_given() -> int:
    """A free loopback port below the ranges from which systems give a socket one unasked.

    The server binds it only after the second node is paired: a port from such a range could be
    given to any other socket of the machine in between (bug #3542).
    """
    for port in random.sample(range(20000, 30000), 100):
        with socket.socket() as free, contextlib.suppress(OSError):
            free.bind(("127.0.0.1", port))
            return port
    raise RuntimeError("no free port between 20000 and 30000")


# How the stand-in ends a login it does not answer.
CLOSED = "self.close_connection = True"
RESET = (
    "import socket, struct; "
    'linger = struct.pack("hh" if os.name == "nt" else "ii", 1, 0); '
    "self.connection.setsockopt(socket.SOL_SOCKET, socket.SO_LINGER, linger); "
    "socket.close(self.connection.detach())"
)
EXITED = "os._exit(3)"


def arguments(tmp_path, name="askconf-a", *, dropped_logins=0, drop=CLOSED):
    port = port_nobody_is_given()
    script = tmp_path / "server.py"
    source = SERVER
    if dropped_logins:
        source = source.replace(
            "    def do_POST(self):",
            "    dropped = 0\n\n    def do_POST(self):\n"
            f"        if Node.dropped < {dropped_logins}:\n"
            "            Node.dropped += 1\n"
            '            print("fixture closed the login connection", flush=True)\n'
            f"            {drop}\n            return",
            1,
        )
    script.write_text(source, encoding="utf-8")
    serve = [sys.executable, str(script), str(port), name, str(ROOT)]
    joined = subprocess.list2cmdline(serve) if os.name == "nt" else shlex.join(serve)
    argv = ["--home", str(tmp_path / "home"), "--url", f"http://127.0.0.1:{port}"]
    return [*argv, "--log", str(tmp_path / "node.log"), "--serve", joined, "--wait", "30"]


@pytest.fixture
def ends_by_id():
    """Skips where Windows refuses to end a process this session started (a reduced token)."""
    if os.name != "nt":
        return
    probe = subprocess.Popen([sys.executable, "-c", "import time; time.sleep(60)"])
    try:
        end = ["taskkill", "/T", "/F", "/PID", str(probe.pid)]
        refused = subprocess.run(end, capture_output=True, check=False).returncode != 0
    finally:
        probe.kill()
        probe.wait()
    if refused:
        pytest.skip("this session may not end its own process by id (taskkill: Access denied)")


def server_of(home):
    return json.loads(NODE["pid_file"](home).read_text(encoding="utf-8"))[0]


def test_a_rebuild_replaces_the_server_and_the_home(ends_by_id, tmp_path, monkeypatch, capsys):
    monkeypatch.setenv("HOME", str(tmp_path))
    monkeypatch.setenv("RAGON_ASK_MODEL_URL", "http://127.0.0.1:9")
    argv, home = arguments(tmp_path), tmp_path / "home"
    try:
        assert NODE["main"](argv) == 0
        first, old = json.loads(capsys.readouterr().out), server_of(home)
        (home / "left-over").write_text("x", encoding="utf-8")
        assert NODE["main"](argv) == 0
        second = json.loads(capsys.readouterr().out)
        assert not (home / "left-over").exists()
        assert not NODE["started"](old)
        assert first["$step_up_password"] != second["$step_up_password"]
        assert (second["$node_primary"], second["$name_primary"]) == ("n1", "askconf-a")
        assert second["token"] == "token-askconf-owner"
        assert second["page_token"] == f"token-{second['$admin_user']}"
        assert "http://127.0.0.1:9" in (tmp_path / "node.log").read_text(encoding="utf-8")
    finally:
        NODE["main"](["--home", str(home), "--stop"])
    assert not NODE["pid_file"](home).exists()


def test_a_server_that_windows_does_not_end_is_named_and_stays_on_record(tmp_path, monkeypatch):
    """Tracker #2873: taskkill is refused in a session with a reduced token."""
    home = tmp_path / "home"
    record = json.dumps([4242, "639337885642885683"])
    NODE["pid_file"](home).write_text(record, encoding="utf-8")
    alive = {"4242"}

    def run(argv, **kwargs):
        if argv[0] == "taskkill":
            if refused:
                return subprocess.CompletedProcess(argv, 1, "", "ERROR: Access is denied.")
            alive.remove(argv[-1])
            return subprocess.CompletedProcess(argv, 0, "", "")
        assert argv[0] == "powershell"
        return subprocess.CompletedProcess(argv, 0, "639337885642885683\n" if alive else "", "")

    node = NODE["stop"].__globals__
    monkeypatch.setitem(node, "WINDOWS", os.name)
    monkeypatch.setitem(node, "subprocess", SimpleNamespace(run=run))
    refused = True
    with pytest.raises(PermissionError, match=r"4242.*Access is denied"):
        NODE["stop"](home)
    assert NODE["pid_file"](home).read_text(encoding="utf-8") == record
    refused = False
    NODE["stop"](home)
    assert not NODE["pid_file"](home).exists()


def test_a_node_that_is_not_a_seeded_one_is_stopped_and_refused(tmp_path, monkeypatch):
    monkeypatch.setenv("HOME", str(tmp_path))
    # The stand-in logs its model's address and a failure shows that log: not the machine's own.
    monkeypatch.setenv("RAGON_ASK_MODEL_URL", "fixture-model")
    _assert_unseeded_node_refused(arguments(tmp_path, "attic"), tmp_path)


def _assert_unseeded_node_refused(argv, tmp_path):
    try:
        with pytest.raises(RuntimeError, match="not a seeded test node"):
            NODE["main"](argv)
    except OSError as error:  # a dropped connection has several names, by system and by moment
        # The stand-in's log is fixture output. Keep the original error and its traceback.
        with contextlib.suppress(OSError), (tmp_path / "node.log").open("rb") as log:
            log.seek(max(0, os.fstat(log.fileno()).st_size - 4096))
            error.add_note(log.read().decode("utf-8", errors="replace"))
        raise
    assert not NODE["pid_file"](tmp_path / "home").exists()


def test_a_login_whose_connection_is_dropped_once_is_asked_again(tmp_path, monkeypatch):
    """Bug #6541: on a loaded host the node closed one login without an answer."""
    monkeypatch.setenv("HOME", str(tmp_path))
    monkeypatch.setenv("RAGON_ASK_MODEL_URL", "fixture-model")
    _assert_unseeded_node_refused(arguments(tmp_path, "attic", dropped_logins=1), tmp_path)
    log = (tmp_path / "node.log").read_text(encoding="utf-8")
    assert log.count("fixture closed the login connection") == 1


def test_a_server_that_exits_at_the_login_is_named_and_not_asked_again(tmp_path, monkeypatch):
    monkeypatch.setenv("HOME", str(tmp_path))
    argv = arguments(tmp_path, "attic", dropped_logins=1, drop=EXITED)
    with pytest.raises(RuntimeError, match="the server exited with 3"):
        NODE["main"](argv)
    assert not NODE["pid_file"](tmp_path / "home").exists()


@pytest.mark.parametrize("drop", [CLOSED, RESET], ids=["closed", "reset"])
def test_a_login_disconnect_includes_the_fixture_server_log(tmp_path, monkeypatch, drop):
    monkeypatch.setenv("HOME", str(tmp_path))
    monkeypatch.setenv("RAGON_ASK_MODEL_URL", "fixture-model")
    argv = arguments(tmp_path, "attic", dropped_logins=1000, drop=drop)
    with pytest.raises(ConnectionError) as disconnected:
        _assert_unseeded_node_refused(argv, tmp_path)
    assert not NODE["pid_file"](tmp_path / "home").exists()
    notes = "".join(getattr(disconnected.value, "__notes__", []))
    # Asked again a few times only: a node that always drops the login is still a failure.
    assert notes.count("fixture closed the login connection") == 3


def test_a_failed_rebuild_ends_its_own_server_where_windows_refuses_the_id(tmp_path, monkeypatch):
    """Its reason stays the rebuild's, and neither the server nor its record is left (#2873)."""
    monkeypatch.setenv("HOME", str(tmp_path))
    node = NODE["stop"].__globals__
    servers = []

    def run(argv, **kwargs):
        refused = argv[0] == "taskkill"
        said = "" if refused else "639337885642885683"
        return subprocess.CompletedProcess(argv, int(refused), said, "ERROR: Access is denied.")

    def start(home, *_):
        servers.append(subprocess.Popen([sys.executable, "-c", "import time; time.sleep(60)"]))
        record = json.dumps([servers[0].pid, "639337885642885683"])
        NODE["pid_file"](home).write_text(record, encoding="utf-8")
        monkeypatch.setitem(node, "WINDOWS", os.name)
        monkeypatch.setitem(node, "subprocess", SimpleNamespace(run=run))
        return servers[0]

    def never_up(*_):
        raise RuntimeError("not a seeded test node")

    monkeypatch.setitem(node, "start", start)
    monkeypatch.setitem(node, "wait_until_up", never_up)
    try:
        with pytest.raises(RuntimeError, match="not a seeded test node"):
            NODE["main"](arguments(tmp_path))
        assert servers[0].poll() is not None
        assert not NODE["pid_file"](tmp_path / "home").exists()
    finally:
        servers[0].kill()
        servers[0].wait()


def test_a_used_home_is_never_removed_and_a_reused_pid_is_left_alone(tmp_path):
    used = tmp_path / "home"
    (used / ".local" / "share" / "dreamference").mkdir(parents=True)
    with pytest.raises(PermissionError):
        NODE["main"](arguments(tmp_path))
    assert (used / ".local").exists()
    # A record naming a live process that started at another time: not the one we started.
    bystander = subprocess.Popen([sys.executable, "-c", "import time; time.sleep(30)"])
    try:
        NODE["pid_file"](used).write_text(
            json.dumps([bystander.pid, "another time"]), encoding="utf-8"
        )
        NODE["stop"](used)
        assert bystander.poll() is None
    finally:
        bystander.kill()
        bystander.wait()


@pytest.mark.parametrize("entry", ["node", "run"])
def test_a_directory_with_anything_in_it_is_refused_and_left_as_it_was(tmp_path, entry):
    work = tmp_path / "home"
    work.mkdir()
    (work / "notes.txt").write_text("keep", encoding="utf-8")
    with pytest.raises(PermissionError, match="not empty"):
        if entry == "node":
            NODE["main"](arguments(tmp_path))
        else:
            argv = ["--home", str(work), "--log", str(tmp_path / "log"), "--values", "unused"]
            argv += ["--out", str(tmp_path / "out"), "--url", "http://node.invalid"]
            RUN["main"]([*argv, "--platform", "linux", "--surface", "browser"])
    assert [(path.name, path.read_text(encoding="utf-8")) for path in work.iterdir()] == [
        ("notes.txt", "keep")
    ]


def test_the_run_starts_the_node_itself_and_tells_it_where_the_model_is(tmp_path, monkeypatch):
    # No node behind this address.
    monkeypatch.setattr(RUN["Run"], "require_mode", lambda self: None)
    seen = []

    def record(command, **kwargs):
        seen.append(kwargs["env"]["RAGON_ASK_MODEL_URL"])
        values = json.dumps({"$node_primary": "n1", "$name_primary": "askconf-a"})
        return subprocess.CompletedProcess(command, 0, stdout=values)

    monkeypatch.setattr(RUN["subprocess"], "run", record)
    monkeypatch.setitem(RUN["main"].__globals__, "write_rows", lambda run, path: None)
    # No node answers here; the mode check has its own tests (test_ask_conformance_run.py).
    monkeypatch.setattr(RUN["Run"], "require_mode", lambda self: None)
    argv = ["--home", str(tmp_path / "home"), "--log", str(tmp_path / "log"), "--reset", "node"]
    argv += ["--out", str(tmp_path / "out"), "--url", "http://node.invalid", "--platform", "linux"]
    argv += ["--surface", "browser", "--model-upstream", "http://127.0.0.1:9"]
    assert RUN["main"](argv) == 0
    assert seen and seen[0].startswith("http://127.0.0.1:")
    with pytest.raises(SystemExit):
        RUN["arguments"](argv[: argv.index("--reset")] + argv[argv.index("--reset") + 2 :])


def member_arguments(tmp_path, name="askconf-second"):
    admin = tmp_path / "ragon-admin"
    admin.write_text("#!/bin/sh\n", encoding="utf-8")
    return [*arguments(tmp_path), "--member-admin", str(admin), "--member-name", name]


def test_the_second_node_is_refused_unless_its_name_starts_askconf(tmp_path, monkeypatch):
    monkeypatch.setenv("HOME", str(tmp_path))
    home = tmp_path / "home"
    with pytest.raises(ValueError, match="must start askconf-"):
        NODE["main"](member_arguments(tmp_path, "attic"))
    member = NODE["stage_a"].member_home(home)
    assert not NODE["pid_file"](home).exists() and not NODE["pid_file"](member).exists()
    assert not member.exists()


def test_rig_pairing_rejects_authorization_without_a_wipe_token(tmp_path, monkeypatch):
    keys = tmp_path / "member" / ".ssh" / "authorized_keys"
    keys.parent.mkdir(parents=True)
    keys.touch()
    (tmp_path / "admin").touch()
    monkeypatch.setattr(NODE["NodePairing"], "ensure_key", lambda: "fixture-public-key")
    monkeypatch.setattr(NODE["NodeAdminRuntime"], "pairing_key", lambda key, node: key)
    monkeypatch.setattr(NODE["NodeAdminRuntime"], "choose_primary", lambda node: None)
    monkeypatch.setattr(NODE["NodeServe"], "authorize", lambda key: True)
    with pytest.raises(RuntimeError, match="did not issue a wipe token"):
        NODE["authorize"](tmp_path / "home", tmp_path / "member", tmp_path / "admin", "a", "b")


@pytest.mark.skipif(os.name == "nt", reason="the second node needs a POSIX sshd")
@pytest.mark.skipif(shutil.which("ssh-keygen") is None, reason="needs ssh-keygen")
def test_the_second_node_is_paired_as_node_add_pairs_and_waits_outside_the_fleet(
    tmp_path, monkeypatch, capsys
):
    monkeypatch.setenv("HOME", str(tmp_path))
    started = []
    real_start = NODE["start"]

    def start(home, serve, log, admin=None):
        if home.name.endswith("-member"):
            started.append((serve, log.name))
            return None
        # The member is paired before the primary's server starts.
        assert started, "the member is paired before the primary server starts"
        return real_start(home, serve, log, admin)

    globals_ = NODE["second_node"].__globals__
    monkeypatch.setitem(globals_, "start", start)
    monkeypatch.setitem(globals_, "answers", lambda home, record, member_id, seconds: None)
    home = tmp_path / "home"
    try:
        assert NODE["main"](member_arguments(tmp_path)) == 0
        values = json.loads(capsys.readouterr().out)
    finally:
        NODE["main"](["--home", str(home), "--stop"])
    member = NODE["stage_a"].member_home(home)
    record = json.loads(NODE["stage_a"].member_record(home).read_text(encoding="utf-8"))
    assert (values["$node_member"], values["$name_member"]) == (record["node"], "askconf-second")
    assert record["address_fixed"] and record["address"] == "127.0.0.1"
    # The one-time wipe token the member printed is kept, as `node add` keeps it.
    assert record["wipe_token"]
    assert NODE["stage_a"].member_record(home).stat().st_mode & 0o777 == 0o600
    # Not in the fleet until a row names it.
    assert not (home / ".config" / "dreamference" / "nodes" / f"{record['node']}.json").exists()
    # The member pinned the primary, and its one key line runs serve-job in its own home.
    assert (member / ".config" / "dreamference" / "primary-jwt.pub.pem").is_file()
    [line] = (member / ".ssh" / "authorized_keys").read_text(encoding="utf-8").splitlines()
    forced = f'environment="HOME={member}",command="{member}/.local/bin/ragon-admin node serve-job'
    assert line.startswith(forced)
    known = (home / ".config" / "dreamference" / "nodes" / "known_hosts").read_text()
    assert known.startswith(f"ragon-node-{record['node']} ssh-ed25519 ")
    [(serve, log)] = started
    assert serve.startswith("/usr/sbin/sshd -D -e -f ") and log == "node.log.member"
    config = (member / ".askconf-sshd" / "sshd_config").read_text(encoding="utf-8")
    assert f"Port {record['ssh_port']}\nListenAddress 127.0.0.1\n" in config
    assert "PermitUserEnvironment HOME\n" in config and "PasswordAuthentication no\n" in config
    # A rebuild removes the member's home with the primary's.
    (member / "left-over").write_text("x")
    try:
        assert NODE["main"](member_arguments(tmp_path)) == 0
    finally:
        NODE["main"](["--home", str(home), "--stop"])
    assert not (member / "left-over").exists()
    # --stop alone leaves the member's home for a look; --stop --teardown ends the fixture.
    assert member.is_dir()
    NODE["main"](["--home", str(home), "--stop", "--teardown"])
    assert not member.exists()


def test_the_info_answer_is_read_for_the_node_id():
    assert NODE["told_id"]('{"node": "n2", "name": "x"}\n') == "n2"
    assert NODE["told_id"]("not json") is None


def test_a_node_whose_serve_script_dropped_the_primary_setting_is_refused(tmp_path):
    config = tmp_path / ".config" / "dreamference"
    config.mkdir(parents=True)
    advertised = config / "node-advertise.json"
    advertised.write_text(
        json.dumps({"name": "askconf-node", "auth": "primary", "advertise": True})
    )
    NODE["still_primary"](tmp_path)
    advertised.write_text(json.dumps({"advertise": True, "name": "askconf-node"}))
    with pytest.raises(RuntimeError, match="not the authentication primary"):
        NODE["still_primary"](tmp_path)
    advertised.unlink()
    with pytest.raises(RuntimeError, match="not the authentication primary"):
        NODE["still_primary"](tmp_path)


def test_the_server_is_given_a_port_that_no_other_socket_gets_unasked(tmp_path) -> None:
    """Bug #3542: another process was given the port before the server bound it."""
    argv = arguments(tmp_path)
    port = int(argv[argv.index("--url") + 1].rsplit(":", 1)[1])
    given = Path("/proc/sys/net/ipv4/ip_local_port_range")
    lowest = int(given.read_text().split()[0]) if given.exists() else 49152
    assert port < lowest


def test_the_member_sshd_port_is_below_the_range_systems_give_a_socket_unasked():
    """The port is not one the kernel gives away unasked (bug #3832).

    free_port() used to probe port 0 and close it, so another socket could be given the same
    ephemeral port before sshd bound it.
    """
    given = Path("/proc/sys/net/ipv4/ip_local_port_range")
    lowest = int(given.read_text().split()[0]) if given.exists() else 49152
    for _ in range(20):
        port = NODE["free_port"]()
        assert 20000 <= port < 30000
        assert port < lowest
