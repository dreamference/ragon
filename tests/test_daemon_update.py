"""`ragon app-server daemon update` with the built `ragon` against a real gate (tracker #886).

`RAGON_CONFORM_RAGON` names the binary (remote_conform.binary). The primary is a gate service with
a mock model and the real accounts service behind it, which holds the admin's update switch. The
shell scripts record which launcher they resolved and the update they would run. The Windows
workflow runs the tests that need no running daemon.
"""

import asyncio
import contextlib
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import threading
import urllib.error
import urllib.request
from pathlib import Path
from types import SimpleNamespace

import published_release
import pytest
from remote_conform import MockModel, Rpc, binary, environment, write_config

from dreamference.accounts import AccountsJwt, AccountsOauth, AccountsService, AccountsStore
from dreamference.vllm_server import model_gate_service
from dreamference.vllm_server.model_gate_exec_registry import FEATURE_FILE

pytestmark = pytest.mark.installed_binary
WINDOWS = sys.platform == "win32"
SCRIPT = f"/ragon/v1/install.{'ps1' if WINDOWS else 'sh'}"
SHIPPED_SCRIPT = model_gate_service.INSTALL_SCRIPT
UNSUPPORTED = "This command requires a daemon package selected from its managed releases directory."


class HeldModel(MockModel):
    """Answers a turn only once it is let go, so its chat stays at work."""

    def __init__(self):
        super().__init__()
        self.free = threading.Event()
        self.free.set()

    async def _serve(self, reader, writer):
        head = await reader.readuntil(b"\r\n\r\n")
        if head.startswith(b"POST "):
            while not self.free.is_set():
                await asyncio.sleep(0.05)
        again = asyncio.StreamReader()
        again.feed_data(head)

        async def rest():
            while data := await reader.read(65536):
                again.feed_data(data)
            again.feed_eof()

        feeding = asyncio.create_task(rest())
        try:
            await super()._serve(again, writer)
        finally:
            feeding.cancel()


def client_environment(root, port):
    """The client environment with a second launcher on PATH."""
    env = environment(root, port)
    shim = root / "bin" / ("ragon.cmd" if WINDOWS else "ragon")
    shim.parent.mkdir()
    shim.write_text(
        "@exit /b 99\r\n" if WINDOWS else "#!/bin/sh\nexit 99\n",
        encoding="utf-8",
    )
    shim.chmod(0o755)
    env["PATH"] = f"{shim.parent}{os.pathsep}{env['PATH']}"
    if WINDOWS:
        env["PATHEXT"] = ".COM;.EXE;.BAT;.CMD"
        env["USERPROFILE"] = str(root)
    return env


def fresh_root() -> Path:
    """A new folder under the short temporary base, named as the program names it.

    The program answers with resolved paths, and on macOS `/tmp` is a link to `/private/tmp`.
    """
    # Keep the Unix socket path below the AF_UNIX limit independently of pytest's base temp.
    root = Path(tempfile.mkdtemp(prefix="r886-", dir=None if WINDOWS else "/tmp"))
    return root if WINDOWS else root.resolve()


def test_the_node_folder_is_a_resolved_path(monkeypatch, tmp_path):
    real = tmp_path / "private"
    real.mkdir()
    (tmp_path / "tmp").symlink_to(real)
    made = tmp_path / "tmp" / "r886-x"
    monkeypatch.setattr(tempfile, "mkdtemp", lambda **_: str(made.mkdir() or made))
    if WINDOWS:
        pytest.skip("Windows has no /tmp link")
    assert fresh_root() == real / "r886-x"


def _record_update_target(monkeypatch):
    # Exercise the shipped script's selection and checks. Replace its final update side effect.
    if WINDOWS:
        name = "POWERSHELL_INSTALL_SCRIPT"
        launch = b"& $ragon.Source update\r\nexit $LASTEXITCODE\r\n"
        record = (
            b"Set-Content -LiteralPath $env:RAGON_TEST_UPDATE_TARGET -Value $ragon.Source -Encoding UTF8\r\n"
            b"Set-Content -LiteralPath $env:RAGON_TEST_UPDATE_CALLED -Value 'update' -Encoding ASCII\r\n"
        )
    else:
        name = "INSTALL_SCRIPT"
        launch = b'exec "$ragon_bin" update\n'
        record = (
            b'printf "%s\\n" "$ragon_bin" > "$RAGON_TEST_UPDATE_TARGET"\n'
            b'printf "%s\\n" update > "$RAGON_TEST_UPDATE_CALLED"\n'
        )
    script = getattr(model_gate_service, name)
    assert script.count(launch) == 1
    monkeypatch.setattr(model_gate_service, name, script.replace(launch, record))


def _stage_invoked_launcher(built, root):
    ragon = root / "invoked" / ("ragon.exe" if WINDOWS else "ragon")
    ragon.parent.mkdir()
    try:
        os.link(built, ragon)
    except OSError:
        shutil.copy2(built, ragon)
    return ragon


class Accounts:
    """The primary's real accounts service, with an admin and a member."""

    def __init__(self, folder):
        folder.mkdir()
        store = AccountsStore(
            folder / "accounts.db", primary_name="box", audit_sink=lambda _l: None
        )
        # The first account is the admin.
        self.keys = {}
        for name in ("ada", "bob"):
            store.create_user(name, "first-password-long-enough")
            self.keys[name] = store.mint_key(name)
        signer = AccountsJwt(folder / "key.pem", AccountsService.issuer("box"), "P", "box")
        self.server = AccountsService.server(
            AccountsOauth(store, signer, log=lambda _l: None), port=0
        )
        self.address = ("127.0.0.1", self.server.server_address[1])
        threading.Thread(target=self.server.serve_forever, daemon=True).start()

    def updates(self, on, by="ada"):
        """Turns the switch as the account `by` does, by way of the gate; the HTTP status."""
        request = urllib.request.Request(
            f"http://127.0.0.1:{self.gate_port}/ragon/v1/update-policy",
            data=json.dumps({"enabled": on}).encode(),
            headers={
                "Authorization": f"Bearer {self.keys[by]}",
                "Content-Type": "application/json",
            },
        )
        try:
            with urllib.request.urlopen(request, timeout=20) as answer:
                return answer.status
        except urllib.error.HTTPError as refused:
            return refused.code

    def stop(self):
        if self.server:
            self.server.shutdown()
            self.server.server_close()
        self.server = None


@pytest.fixture
def node(monkeypatch):
    """A client's home and its primary, whose two switches are on."""
    built = Path(binary("ragon")).resolve()
    root = fresh_root()
    ragon = _stage_invoked_launcher(built, root)
    _record_update_target(monkeypatch)
    model = HeldModel()
    asyncio.run(model.start())
    accounts = Accounts(root / "accounts")
    asked = []

    answer = model_gate_service.ModelGateService.answer_node_route

    async def recorded(self, writer, method, path):
        asked.append(path)
        return await answer(self, writer, method, path)

    monkeypatch.setattr(model_gate_service.ModelGateService, "answer_node_route", recorded)
    gate = root / "gate"
    gate.mkdir()
    (gate / FEATURE_FILE).write_text('{"remote_sessions": true}', encoding="utf-8")
    loop = asyncio.new_event_loop()
    service = model_gate_service.ModelGateService(
        ("127.0.0.1", 0), ("127.0.0.1", model.port), str(gate), accounts=accounts.address
    )
    port = accounts.gate_port = loop.run_until_complete(service.start())
    threading.Thread(target=loop.run_forever, daemon=True).start()

    home = root / "codex"
    write_config(root, port)
    called = root / "called"
    target = root / "update-target"
    env = client_environment(root, port)
    env["RAGON_TEST_UPDATE_CALLED"] = str(called)
    env["RAGON_TEST_UPDATE_TARGET"] = str(target)

    def daemon(action):
        return subprocess.run(
            [ragon, "app-server", "daemon", action],
            env=env,
            cwd=root,
            stdin=subprocess.DEVNULL,
            capture_output=True,
            encoding="utf-8",
            errors="replace",
            timeout=90,
            check=False,
        )

    def switch(on):
        config = home / "config.toml"
        text = config.read_text(encoding="utf-8")
        config.write_text(
            text.replace("[features]\n", f"[features]\nremote_sessions = {str(on).lower()}\n"),
            encoding="utf-8",
        )

    def primary():
        """Makes the gate a placed primary: now the switch of its accounts service counts."""
        (gate / "placement.json").write_text('{"role":"primary","node_id":"P"}', encoding="utf-8")

    try:
        yield SimpleNamespace(
            ragon=ragon, home=home, state=home / "app-server-daemon", gate=gate, asked=asked,
            called=called, target=target, env=env, daemon=daemon, switch=switch, primary=primary, model=model,
            accounts=accounts,
        )  # fmt: skip
    finally:
        model.free.set()
        stopped = daemon("stop")
        loop.call_soon_threadsafe(loop.stop)
        asyncio.run(model.stop())
        accounts.stop()
        shutil.rmtree(root, ignore_errors=True)
        assert stopped.returncode == 0, stopped.stderr


def select(node, selection):
    """Puts the built binary where an older installation left its daemon package."""
    folder = "app-server-daemon" if selection == "pinned" else "standalone"
    package = node.home / "packages" / folder
    release = package / "releases" / "0.0.1-test"
    name = "codex.exe" if WINDOWS else "codex"
    daemon = release / "bin" / name
    daemon.parent.mkdir(parents=True)
    if WINDOWS:
        import _winapi

        try:
            os.link(node.ragon, daemon)
        except OSError:
            shutil.copy2(node.ragon, daemon)
        _winapi.CreateJunction(str(release), str(package / "current"))
    else:
        daemon.symlink_to(node.ragon)
        (package / "current").symlink_to(release)
    if selection == "legacy":
        # A `daemon` command makes the folder, private to the user: Windows refuses any other.
        reply(node.daemon("stop"))
        # What a legacy daemon leaves behind is what makes Codex go on using its package.
        (node.state / "app-server.stderr.log").touch()
    return package / "current" / "bin" / name


def reply(done):
    assert done.returncode == 0, done.stderr
    return json.loads(done.stdout)


def record(node, name="daemon.pid"):
    return json.loads((node.state / name).read_text(encoding="utf-8"))["pid"]


def environment_digest(node):
    return (node.state / "environment").read_text(encoding="utf-8").split()


def test_the_invoking_install_is_updated_when_another_is_first_on_path(node):
    node.switch(True)
    reply(node.daemon("update"))
    assert SCRIPT in node.asked
    assert node.called.read_text(encoding="utf-8").strip() == "update"
    target = Path(node.target.read_text(encoding="utf-8-sig").strip())
    assert target.samefile(node.ragon), target


@pytest.mark.parametrize("selection", [None, "pinned", "legacy"])
def test_an_update_hands_a_stopped_daemon_over_to_the_installed_ragon(node, selection):
    node.switch(True)
    if selection:
        select(node, selection)
    answer = reply(node.daemon("update"))
    assert SCRIPT in node.asked
    assert node.called.read_text(encoding="utf-8").strip() == "update"
    assert answer["status"] == ("updated" if selection else "noUpdate")
    assert Path(answer["managedCodexPath"]).samefile(node.ragon)
    assert answer["runningVersion"] is None
    if selection == "pinned":
        assert not os.path.lexists(node.home / "packages/app-server-daemon/current")
    assert not (node.state / "app-server.stderr.log").exists()
    # The old package stays on disk.
    if selection:
        assert list(node.home.glob("packages/*/releases/0.0.1-test/bin/*"))


@pytest.mark.parametrize("selection", ["pinned", "legacy"])
@pytest.mark.parametrize("off", ["updates", "accounts-unknown"] + ["switch"] * WINDOWS)
def test_a_primary_that_refuses_runs_and_changes_nothing(node, selection, off):
    node.switch(True)
    package = select(node, selection)
    node.primary()
    assert node.accounts.updates(off != "updates") == 200
    if off == "accounts-unknown":
        node.accounts.stop()
    if off == "switch":
        (node.gate / FEATURE_FILE).write_text('{"remote_sessions": false}', encoding="utf-8")
    done = node.daemon("update")
    assert SCRIPT in node.asked
    assert done.returncode == 1 and done.stdout == ""
    assert "hands out no updates" in done.stderr
    assert not node.called.exists()
    assert package.exists()
    assert not list(node.state.glob("drop-selection"))


@pytest.mark.parametrize("switch", [None, False])
def test_with_the_switch_off_the_command_is_codexs_and_asks_nobody(node, switch):
    if switch is not None:
        node.switch(switch)
    answer = reply(node.daemon("update"))
    assert answer["status"] == "unsupported" and answer["message"] == UNSUPPORTED
    assert SCRIPT not in node.asked
    assert not node.called.exists()


@contextlib.asynccontextmanager
async def attached(node):
    """A client on the daemon's control socket. Python on Windows has no Unix sockets: `proxy` relays them there."""
    socket = node.home / "app-server-control/app-server-control.sock"
    relay = None
    if WINDOWS:
        relay = await asyncio.create_subprocess_exec(
            node.ragon, "app-server", "proxy", "--sock", socket, env=node.env,
            stdin=asyncio.subprocess.PIPE, stdout=asyncio.subprocess.PIPE,
        )  # fmt: skip
        rpc = await Rpc._upgrade(relay.stdout, relay.stdin, "localhost", None)
    else:
        rpc = await Rpc.attach_unix(socket)
    try:
        yield rpc
    finally:
        await rpc.close()
        if relay:
            with contextlib.suppress(ProcessLookupError):
                relay.kill()
            await relay.wait()


async def session_of(node, thread=None):
    """The running server's own version, and one finished chat of it (a new one without `thread`)."""
    async with attached(node) as rpc:
        hello = (await rpc.initialize())["result"]
        version = hello["userAgent"].split("/", 1)[1].split()[0]
        if thread is None:
            started = await rpc.call("thread/start", {"cwd": str(node.home.parent)})
            thread = started["result"]["thread"]["id"]
            text = [{"type": "text", "text": "hi", "text_elements": []}]
            await rpc.call("turn/start", {"threadId": thread, "input": text})
            done = await rpc.until("turn/completed")
            assert done["params"]["turn"]["status"] == "completed", done
        read = await rpc.call("thread/read", {"threadId": thread, "includeTurns": True})
        return version, read["result"]["thread"]


@pytest.mark.parametrize("selection", [None, "pinned", "legacy"])
def test_an_idle_daemon_is_restarted_from_the_installed_ragon(node, selection):
    node.switch(True)
    package = select(node, selection) if selection else None
    started = reply(node.daemon("start"))
    assert Path(started["managedCodexPath"]) == (package or node.ragon)
    before = record(node, "app-server.pid" if selection == "legacy" else "daemon.pid")
    joined = environment_digest(node)
    if selection is None:
        shown = subprocess.check_output([str(node.ragon), "--version"], text=True, timeout=30)
        ran, chat = asyncio.run(session_of(node))
        assert chat["turns"]

    answer = reply(node.daemon("update"))

    assert node.called.read_text(encoding="utf-8").strip() == "update"
    # The script is given the installed one's name without the prefix of a resolved Windows path (#1357).
    target = node.target.read_text(encoding="utf-8-sig").strip()
    assert not target.startswith("\\\\?\\"), target
    assert Path(target).samefile(node.ragon), target
    running = reply(node.daemon("version"))
    assert running["status"] == "running" and running["backend"] == "pid"
    assert Path(running["managedCodexPath"]) == node.ragon
    after = record(node)
    if selection is None:
        # It already runs what is installed, and the chat is still there.
        now, same = asyncio.run(session_of(node, chat["id"]))
        assert now == ran and (same["id"], same["turns"]) == (chat["id"], chat["turns"])
        if answer["status"] == "noUpdate":
            assert after == before
            return
        # Bug #6631, known in 0.9.12: `--version` of a build with a display version ends in "+gCOMMIT", the
        # server's own word does not, so the two are taken for two versions and the idle server restarts.
        # Only that one difference is let through, and the restart loses nothing.
        installed = answer["installedVersion"]
        assert installed == shown.split()[-1] and answer["runningVersion"] == ran, answer
        assert re.fullmatch(re.escape(ran) + r"\+g[0-9a-f]{12}", installed), answer
        assert answer["status"] == "updated" and "was restarted" in answer["message"]
        assert after != before
        assert environment_digest(node) == [str(after), joined[1]]
        return
    assert answer["status"] == "updated" and "was restarted" in answer["message"]
    assert after != before
    assert not (node.state / "app-server.pid").exists()
    if not WINDOWS:  # there, signal 0 is Ctrl-C
        with pytest.raises(ProcessLookupError):
            os.kill(before, 0)
    # The terminals that shared the old daemon share the new one.
    assert environment_digest(node) == [str(after), joined[1]]


@contextlib.asynccontextmanager
async def chat_at_work(node):
    node.model.free.clear()
    rpc = await Rpc.attach_unix(node.home / "app-server-control/app-server-control.sock")
    try:
        await rpc.initialize()
        started = await rpc.call("thread/start", {"cwd": str(node.home.parent)})
        text = [{"type": "text", "text": "hi", "text_elements": []}]
        await rpc.call("turn/start", {"threadId": started["result"]["thread"]["id"], "input": text})
        yield rpc
    finally:
        await rpc.close()


@pytest.mark.parametrize("selection", ["pinned", "legacy"])
def test_a_chat_at_work_is_not_ended_and_the_next_start_changes_over(node, selection):
    node.switch(True)
    package = select(node, selection)
    reply(node.daemon("start"))
    name = "app-server.pid" if selection == "legacy" else "daemon.pid"
    before = record(node, name)

    async def scenario():
        async with chat_at_work(node) as rpc:
            answer = reply(await asyncio.to_thread(node.daemon, "update"))
            assert answer["status"] == "updated"
            assert "A chat is at work" in answer["message"]
            assert "not restarted" in answer["message"]
            assert record(node, name) == before and package.exists()
            # Starting it again finds it running, and leaves it running.
            again = reply(await asyncio.to_thread(node.daemon, "start"))
            assert again["status"] == "alreadyRunning" and record(node, name) == before
            node.model.free.set()
            done = await rpc.until("turn/completed")
            assert done["params"]["turn"]["status"] == "completed", done

    asyncio.run(scenario())
    reply(node.daemon("stop"))
    started = reply(node.daemon("start"))
    assert started["status"] == "started"
    assert Path(started["managedCodexPath"]) == node.ragon
    assert not (node.state / "drop-selection").exists()


def test_an_admin_lets_the_updates_of_the_primary_through(node):
    """Off from the start, and only an admin's switch lets the idle daemon be updated (#6909)."""
    node.switch(True)
    package = select(node, "legacy")
    node.primary()
    reply(node.daemon("start"))
    before = record(node, "app-server.pid")

    for _ in range(2):
        refused = node.daemon("update")
        assert refused.returncode == 1 and "hands out no updates" in refused.stderr
        assert not node.called.exists() and package.exists()
        assert record(node, "app-server.pid") == before
        # A member cannot turn it on, so the second try is refused as well.
        assert node.accounts.updates(True, by="bob") == 403

    assert node.accounts.updates(True) == 200
    assert reply(node.daemon("update"))["status"] == "updated"
    assert node.called.read_text(encoding="utf-8").strip() == "update"
    running = reply(node.daemon("version"))
    assert running["status"] == "running"
    assert Path(running["managedCodexPath"]) == node.ragon
    assert record(node) != before
    assert not (node.state / "app-server.stderr.log").exists()
    if WINDOWS:
        return

    async def asks():
        rpc = await Rpc.attach_unix(node.home / "app-server-control/app-server-control.sock")
        try:
            await rpc.initialize()
            return await rpc.call("thread/start", {"cwd": str(node.home.parent)})
        finally:
            await rpc.close()

    assert asyncio.run(asks())["result"]["thread"]["id"]

    assert node.accounts.updates(False) == 200
    node.called.unlink()
    assert node.daemon("update").returncode == 1 and not node.called.exists()


@pytest.mark.skipif(sys.platform != "linux", reason="the signed release of the test is for Linux")
def test_the_script_of_the_primary_really_installs_the_offered_release(node, monkeypatch, tmp_path):
    """The gate's own script, its last command included: `ragon update` changes the programs (#6909)."""
    beside = Path(binary("ragon")).resolve()
    missing = [name for name in published_release.PROGRAMS if not beside.with_name(name).is_file()]
    if missing and os.environ.get("RAGON_RELEASE_GATE") != "1":
        pytest.skip(f"the built programs are not beside ragon: {missing}")
    monkeypatch.setenv("RAGON_CANDIDATE_BIN", str(beside))
    monkeypatch.setattr(model_gate_service, "INSTALL_SCRIPT", SHIPPED_SCRIPT)
    offered = published_release.Candidate(tmp_path / "release")
    # The installed one differs from the offered one in the key that it trusts.
    node.ragon.unlink()
    published_release.place(
        node.ragon, published_release.trusting(beside.read_bytes(), offered.public)
    )
    node.switch(True)
    package = select(node, "legacy")
    node.primary()
    reply(node.daemon("start"))
    before, old = record(node, "app-server.pid"), published_release.sha256(node.ragon)

    with published_release.release_host(offered) as (env, asked):
        node.env.update(env)
        refused = node.daemon("update")
        assert refused.returncode == 1 and "hands out no updates" in refused.stderr
        assert not asked and published_release.sha256(node.ragon) == old
        assert record(node, "app-server.pid") == before and package.exists()

        assert node.accounts.updates(True) == 200
        answer = reply(node.daemon("update"))

    assert answer["status"] == "updated", answer
    assert published_release.sha256(node.ragon) == offered.installed()["ragon"] != old
    running = reply(node.daemon("version"))
    assert running["status"] == "running" and Path(running["managedCodexPath"]) == node.ragon
    assert record(node) != before

    async def asks():
        rpc = await Rpc.attach_unix(node.home / "app-server-control/app-server-control.sock")
        try:
            await rpc.initialize()
            return await rpc.call("thread/start", {"cwd": str(node.home.parent)})
        finally:
            await rpc.close()

    assert asyncio.run(asks())["result"]["thread"]["id"]
