"""Carry-over regression cases for #6358. Every process uses the pytest temporary home."""

import asyncio
import hashlib
import os
import shutil
import socket
import sqlite3
import subprocess
from contextlib import asynccontextmanager, closing
from ipaddress import IPv4Address
from pathlib import Path
from unittest.mock import patch

import pytest
import remote_conform as wire
from remote_conform_runs import listens

pytestmark = pytest.mark.installed_binary
LOOPBACK = IPv4Address(socket.INADDR_LOOPBACK)


LAUNCHER_ENTRIES = {
    ".lock",
    "apply_patch",
    "apply_patch.bat",
    "applypatch",
    "applypatch.bat",
    "codex-execve-wrapper",
    "codex-linux-sandbox",
}


def content_digest(path, digests):
    """The hash of the file behind `path`; each file on the disk is read once per snapshot."""
    if not path.is_file():
        return None
    physical = path.resolve()
    if physical not in digests:
        with path.open("rb") as stream:
            digests[physical] = hashlib.file_digest(stream, "sha256").digest()
    return digests[physical]


def files(root, *, repeat_start=False):
    snapshot = {}
    digests = {}
    launcher_dirs = set()
    for path in root.rglob("*"):
        if not (path.is_file() or path.is_symlink()):
            continue
        name = path.relative_to(root)
        # Each launcher invocation replaces its private arg0 directory.
        if (
            repeat_start
            and name.match("tmp/arg0/codex-arg0*/*")
            and len(name.parts) == 4
            and name.name in LAUNCHER_ENTRIES
        ):
            launcher_dirs.add(name.parent)
            assert len(launcher_dirs) == 1, sorted(launcher_dirs)
            name = Path("tmp/arg0/<invocation>") / name.name
            assert name not in snapshot, name
        target = path.readlink() if path.is_symlink() else None
        snapshot[name] = (target, content_digest(path, digests))
    return snapshot


def assert_files(root, expected, *, repeat_start=False):
    actual = files(root, repeat_start=repeat_start)
    changed = sorted(
        str(p) for p in actual.keys() | expected.keys() if actual.get(p) != expected.get(p)
    )
    assert not changed, changed


class Homes:
    def __init__(self, root, port, claim):
        self.root = root
        self.old = root / ".codex"
        self.new = root / ".ragon"
        self.port = port
        self.claim = claim
        self.exe = wire.binary("ragon")
        wire.write_config(root, port)
        (root / "codex").rename(self.old)
        self.token = root / "rpc-token"
        self.token.write_text("test-only")

    def env(self, explicit=None):
        env = {
            "HOME": str(self.root),
            "USERPROFILE": str(self.root),
            "PATH": os.defpath,
            "DREAMFERENCE_VLLM_HOST": f"{LOOPBACK}:{self.port}",
        }
        if explicit:
            env["CODEX_HOME"] = str(explicit)
        return env

    @asynccontextmanager
    async def session(self, explicit=None):
        port = self.claim()
        with (
            patch.object(wire, "environment", return_value=self.env(explicit)),
            wire.app_server(
                self.exe,
                self.root,
                "--listen",
                f"ws://{LOOPBACK}:{port}",
                "--ws-auth",
                "capability-token",
                "--ws-token-file",
                str(self.token),
                wait_for=lambda: listens(port),
                timeout=60,
                model_port=self.port,
            ),
        ):
            rpc = await wire.Rpc.attach(port, "test-only")
            try:
                await rpc.initialize(experimental_api=True)
                yield rpc
            finally:
                await rpc.close()

    def start(self, **kwargs):
        return subprocess.run(
            [self.exe, "--version"], env=self.env(), capture_output=True, timeout=60, **kwargs
        )

    def prior_copy(self):
        for p in self.old.iterdir():
            if p.name in ("sessions", "archived_sessions"):
                shutil.copytree(p, self.new / p.name)
            elif p.name == "config.toml" or p.name.startswith(
                ("state_", "thread_history_", "memories_", "goals_", "queue_")
            ):
                shutil.copyfile(p, self.new / p.name)
        names = sorted(p.name for p in self.new.iterdir())
        (self.new / ".migrated-from-codex").write_text("\n".join([f"from {self.old}", *names, ""]))

    def selected(self, home, thread, replace=None):
        with closing(sqlite3.connect(next(home.glob("state_*.sqlite")))) as db:
            if replace is not None:
                db.execute("UPDATE threads SET rollout_path=? WHERE id=?", (str(replace), thread))
                db.commit()
            return Path(
                db.execute("SELECT rollout_path FROM threads WHERE id=?", (thread,)).fetchone()[0]
            )


async def call(rpc, method, **params):
    response = await rpc.call(method, params)
    assert "result" in response, response
    return response["result"]


async def turn(rpc, thread, text):
    await call(rpc, "turn/start", threadId=thread, input=[{"type": "text", "text": text}])
    done = await rpc.until("turn/completed", timeout=60)
    assert done["params"]["turn"]["status"] == "completed", done


async def seeded(h, mode):
    async with h.session(h.old) as rpc:
        result = await call(rpc, "thread/start", cwd=str(h.root), historyMode=mode)
        thread = result["thread"]["id"]
        await turn(rpc, thread, "initial-turn")
    return thread


async def resumed_turn(rpc, thread, text):
    await call(rpc, "thread/resume", threadId=thread)
    await turn(rpc, thread, text)


async def fresh_import(case, h, thread, local):
    """The first start copies the old home; the sessions then live in the new one."""
    before = files(h.old)
    h.start(check=True)
    if case == "old_removed":
        shutil.rmtree(h.old)
    if case == "repeat":
        snapshot = files(h.new, repeat_start=True)
        assert h.selected(h.new, thread) == local
        h.start(check=True)
        assert_files(h.new, snapshot, repeat_start=True)
        return
    async with h.session() as rpc:
        if case == "archive_delete":
            await call(rpc, "thread/archive", threadId=thread)
            assert not local.exists()
            assert list((h.new / "archived_sessions").rglob("*" + thread + "*"))
            await call(rpc, "thread/delete", threadId=thread)
            assert not list((h.new / "archived_sessions").rglob("*" + thread + "*"))
        else:
            await resumed_turn(rpc, thread, "new-home-turn")
    if case != "archive_delete":
        assert b"new-home-turn" in local.read_bytes()
    if case != "old_removed":
        assert_files(h.old, before)


def outside_stays(h, thread, old):
    """A session file outside both homes keeps its place and its bytes."""
    outside = h.root / old.name
    shutil.copyfile(old, outside)
    h.selected(h.new, thread, outside)
    before = outside.read_bytes()
    h.start(check=True)
    assert h.selected(h.new, thread) == outside
    assert outside.read_bytes() == before


async def turn_in_the_copy(h, thread, old, local):
    """A turn that only the copy has, and a fork of it: the fork and the turns it inherited."""
    h.selected(h.new, thread, local)
    async with h.session(h.new) as rpc:
        await resumed_turn(rpc, thread, "destination-only-turn")
        fork = (await call(rpc, "thread/fork", threadId=thread))["thread"]["id"]
        inherited = (await call(rpc, "thread/turns/list", threadId=fork))["data"]
        assert "destination-only-turn" in str(inherited)
    h.selected(h.new, thread, old)
    return fork, inherited


async def both_histories_stay(h, thread, first, fork, inherited):
    """The start names the session with two histories once, and the fork keeps its turns."""
    assert str(h.old).encode() in first.stderr
    assert thread.encode() in first.stderr
    assert thread.encode() not in h.start(check=True).stderr
    async with h.session() as rpc:
        result = await call(rpc, "thread/turns/list", threadId=fork)
        assert result["data"] == inherited


async def exercise(case, h, mode):
    thread = await seeded(h, mode)
    old = h.selected(h.old, thread)
    local = h.new / old.relative_to(h.old)
    if case in {"resume", "archive_delete", "old_removed", "repeat"}:
        await fresh_import(case, h, thread, local)
        return

    h.new.mkdir()
    h.prior_copy()
    if case == "outside":
        outside_stays(h, thread, old)
        return
    forked = await turn_in_the_copy(h, thread, old, local) if case == "diverged" else None

    async with h.session(h.old) as rpc:
        await resumed_turn(rpc, thread, "source-only-turn")
    source = files(h.old)
    previous = local.read_bytes()
    if case == "interrupted":
        import resource

        def limit_file_size():
            resource.setrlimit(resource.RLIMIT_FSIZE, (512, 512))

        h.start(preexec_fn=limit_file_size)
        assert_files(h.old, source)
        assert local.read_bytes() in (previous, old.read_bytes())
    first = h.start(check=True)
    assert_files(h.old, source)
    if forked:
        assert h.selected(h.new, thread) == old
        assert local.read_bytes() == previous
        await both_histories_stay(h, thread, first, *forked)
        return
    assert h.selected(h.new, thread) == local
    assert local.read_bytes() == old.read_bytes()
    async with h.session() as rpc:
        await resumed_turn(rpc, thread, "after-repair")
    assert b"after-repair" in local.read_bytes()
    assert_files(h.old, source)


@pytest.mark.parametrize(
    ("case", "mode"),
    [
        ("resume", "paginated"),
        ("archive_delete", "paginated"),
        ("old_removed", "legacy"),
        ("old_removed", "paginated"),
        ("later_turns", "paginated"),
        ("diverged", "paginated"),
        ("outside", "paginated"),
        ("repeat", "paginated"),
        pytest.param(
            "interrupted",
            "paginated",
            marks=pytest.mark.skipif(os.name == "nt", reason="requires POSIX RLIMIT_FSIZE"),
        ),
    ],
)
def test_migrated_rollout(case, mode, tmp_path, claim):
    async def run():
        model = await wire.MockModel().start()
        try:
            await exercise(case, Homes(tmp_path, model.port, claim), mode)
        finally:
            await model.stop()

    asyncio.run(run())


@pytest.mark.skipif(os.name == "nt", reason="requires POSIX directory permission bits")
def test_whole_import_failure_needs_manual_retry(tmp_path, claim):
    h = Homes(tmp_path, 1, claim)
    (h.old / "history.jsonl").write_text('{"text":"old turn"}\n')
    before = files(h.old)
    mode = h.old.stat().st_mode
    h.old.chmod(0)
    try:
        assert not os.access(h.old, os.R_OK), "run disposable permission fixture unprivileged"
        first = h.start(check=True).stderr.decode()
    finally:
        h.old.chmod(mode)
    assert h.new.is_dir() and h.new.stat().st_mode & 0o077 == 0
    reason = os.strerror(13)
    for expected in [reason, str(h.old), str(h.new), "untouched", "move"]:
        assert expected.lower() in first.lower(), first
    assert first.count(reason) == 1
    marker = h.new / ".codex-import-failed"
    assert reason in marker.read_text() and str(h.old) in marker.read_text()
    assert not (h.new / ".migrated-from-codex").exists()
    snapshot = files(h.new, repeat_start=True)
    assert not h.start(check=True).stderr
    assert_files(h.new, snapshot, repeat_start=True)
    assert_files(h.old, before)
    h.new.rename(tmp_path / "saved-private-home")
    h.start(check=True)
    assert (h.new / ".migrated-from-codex").is_file()
    assert not marker.exists()
    assert (h.new / "history.jsonl").read_bytes() == (h.old / "history.jsonl").read_bytes()
    assert_files(h.old, before)


@pytest.mark.parametrize("layout", ["linked_home", "missing_database"])
def test_repair_continues_in_home(tmp_path, claim, layout):
    h = Homes(tmp_path, 1, claim)
    thread = "0abdaa12-09ac-47bf-8ad5-29dc63c54b42"
    relative = Path("sessions") / f"rollout-{thread}.jsonl"
    source = h.old / relative
    source.parent.mkdir(exist_ok=True)
    source.write_text(f'{{"type":"session_meta","payload":{{"id":"{thread}"}}}}\n')
    with closing(sqlite3.connect(h.old / "state_5.sqlite")) as db:
        db.execute("CREATE TABLE threads(id TEXT PRIMARY KEY, title TEXT, rollout_path TEXT)")
        db.execute("INSERT INTO threads VALUES(?, 'local session', ?)", (thread, str(source)))
        db.commit()
    if layout == "linked_home":
        target = tmp_path / "private-home"
        target.mkdir()
        h.new.symlink_to(target, target_is_directory=True)
    else:
        h.new.mkdir()
    h.prior_copy()
    if layout == "missing_database":
        receipt = h.new / ".migrated-from-codex"
        receipt.write_text(
            receipt.read_text().replace("state_5.sqlite", "state_4.sqlite\nstate_5.sqlite")
        )
    before = files(h.old)
    first = h.start(check=True)
    assert h.selected(h.new, thread).samefile(h.new / relative), first.stderr
    assert (h.new / ".migrated-rollout-paths-v1").is_file()
    assert not (h.new / "state_4.sqlite").exists()
    snapshot = files(h.new, repeat_start=True)
    assert not h.start(check=True).stderr
    assert_files(h.new, snapshot, repeat_start=True)
    assert_files(h.old, before)
