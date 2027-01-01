"""Which folders a run of the bridges' self-test removes, and which it leaves alone (tracker #6846).

ST-31 and ST-32 of specs/DREAMFERENCE_RAGON_CHAT.md, on the prototype `tests/self_test_server.py`. A
run that fails removes its folder at once. A start removes only what the record of the runs shows as
over. `tests/test_self_test_gate.py` has the killed program, and says how to run this.
"""

import multiprocessing
import os
import signal
import sqlite3
import sys
import threading
import time
from contextlib import closing
from pathlib import Path

import pytest

from tests.self_test_server import claim, isolated, record
from tests.test_self_test_gate import (
    TICKET,
    Node,
    asks_and_waits,
    completes,
    left,
    node,
    programs_of,
)

__all__ = ["node"]

pytestmark = [
    pytest.mark.installed_binary,
    pytest.mark.skipif(sys.platform != "linux", reason="needs a ragon built on this machine"),
]

# Refuses the first request, and writes into its home until it is killed.
REFUSES = """#!/bin/sh
read -r _
echo '{"id": 1, "error": {"message": "refused"}}'
: > "%s"
while :; do n=$((n + 1)); : > "$CODEX_HOME/$n"; done
"""


@pytest.mark.parametrize("what", ["the caller", "the server"])
def test_a_run_that_fails_in_its_turn_leaves_nothing(node: Node, what: str) -> None:
    with node.server():
        pass
    before = node.files("run-none")
    with pytest.raises(ValueError, match="no answer"), node.run("run-1") as run:
        thread = asks_and_waits(node, run)
        if what == "the server":
            run.server.proc.kill()
            run.server.proc.wait()
        raise ValueError("no answer")
    assert not node.folder("run-1").exists()
    assert left(node, "run-none", before, [thread, TICKET]) == []
    assert programs_of(node.folder("run-1")) == []


def test_a_run_that_fails_at_its_start_leaves_nothing(
    node: Node, monkeypatch: pytest.MonkeyPatch
) -> None:
    program, wrote = node.base / "refuses", node.marks / "wrote"
    program.write_text(REFUSES % wrote)
    program.chmod(0o700)
    kill, killed = os.kill, []

    def kill_late(pid: int, sent: int) -> None:
        """A killed program may take a while to end, and writes until then."""
        if pid not in killed:
            killed.append(pid)
            threading.Timer(1, kill, [pid, sent]).start()

    monkeypatch.setattr(os, "kill", kill_late)
    started = isolated(program, node.home, "run-1", node.host, TICKET)
    with pytest.raises(AssertionError, match="refused"), started:
        pass
    assert wrote.exists()
    assert len(killed) == 1
    assert programs_of(node.folder("run-1")) == []
    assert not node.folder("run-1").exists()


def test_a_start_leaves_a_live_run_alone(node: Node, monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setattr("tests.self_test_server.RENEW_S", 0.1, raising=False)
    now = time.time
    with node.run("run-1") as run:
        thread = asks_and_waits(node, run)
        # Longer than a lease, which the run renews on the way.
        for later in (60, 120):
            monkeypatch.setattr(time, "time", lambda later=later: now() + later)
            time.sleep(2)
        with node.run("run-2"):
            assert list(node.folder("run-1").iterdir())
        assert list(node.folder("run-1").iterdir())
        node.gate.go_on.set()
        completes(run.server, thread)
    assert not node.folder("run-1").exists()


def test_a_folder_that_was_there_before_the_run_stays(
    node: Node, monkeypatch: pytest.MonkeyPatch
) -> None:
    note = node.folder("run-1") / "note"
    note.parent.mkdir()
    note.write_text("a person's")
    with pytest.raises(FileExistsError), node.run("run-1"):
        pass
    now = time.time
    monkeypatch.setattr(time, "time", lambda: now() + 91)
    with node.run("run-2"):
        pass
    assert note.read_text() == "a person's"


def dies_at_its_folder(home: Path, host: str, run_id: str, when: str) -> None:
    """A program killed before or after it records ownership of its folder."""
    folder, mkdir = home / "self-test" / run_id, Path.mkdir

    if when == "owned":
        claim(home, run_id)
        os.kill(os.getpid(), signal.SIGKILL)

    def dying(path: Path, *given: int, **more: int) -> None:
        if path == folder:
            if when == "another makes it first":
                mkdir(path)
                (path / "note").write_text("a person's")
            if when == "made":
                mkdir(path, *given, **more)
            os.kill(os.getpid(), signal.SIGKILL)
        mkdir(path, *given, **more)

    pytest.MonkeyPatch().setattr(Path, "mkdir", dying)
    with isolated(Path("none"), home, run_id, host, TICKET):
        pass


def crash_and_start(node: Node, when: str, monkeypatch: pytest.MonkeyPatch) -> int | None:
    """Starts a run that is killed at its folder, and one after its lease; how the first ended."""
    given = (node.home, node.host, "run-1", when)
    spawn = multiprocessing.get_context("spawn")
    program = spawn.Process(target=dies_at_its_folder, args=given)
    program.start()
    program.join()
    now = time.time
    monkeypatch.setattr(time, "time", lambda: now() + 91)
    with node.run("run-2"):
        pass
    return program.exitcode


@pytest.mark.parametrize("names", [[], ["note"]], ids=["empty", "with a note"])
def test_a_crash_never_costs_a_folder_that_was_there_before(
    node: Node, monkeypatch: pytest.MonkeyPatch, names: list[str]
) -> None:
    folder = node.folder("run-1")
    folder.mkdir()
    for name in names:
        (folder / name).write_text("a person's")
    ended = crash_and_start(node, "not made", monkeypatch)
    assert folder.is_dir()
    assert [path.name for path in folder.iterdir()] == names
    # Refused before it was on record, so it never came to where it would have been killed.
    assert ended == 1


def test_a_crash_never_costs_a_folder_that_came_just_before_the_runs_own(
    node: Node, monkeypatch: pytest.MonkeyPatch
) -> None:
    ended = crash_and_start(node, "another makes it first", monkeypatch)
    assert ended == -signal.SIGKILL
    assert (node.folder("run-1") / "note").is_file()


def test_an_expired_pending_run_leaves_an_unowned_empty_folder(tmp_path: Path) -> None:
    with record(tmp_path) as db:
        db.execute("INSERT INTO runs VALUES (?, ?, ?)", ("old-run", 0, 0))
    unrelated = tmp_path / "self-test" / "old-run"
    unrelated.mkdir()

    next_folder = claim(tmp_path, "next-run")

    assert unrelated.is_dir()
    assert next_folder.is_dir()


def test_a_start_accepts_a_legacy_record_without_claiming_its_folders(tmp_path: Path) -> None:
    runs = tmp_path / "self-test"
    unrelated = runs / "old-run"
    unrelated.mkdir(parents=True)
    with closing(sqlite3.connect(runs / "self-test.sqlite3")) as db, db:
        db.execute("CREATE TABLE runs (id TEXT PRIMARY KEY, lease_until REAL)")
        db.execute("INSERT INTO runs VALUES (?, ?)", ("old-run", 0))

    next_folder = claim(tmp_path, "next-run")

    assert unrelated.is_dir()
    assert next_folder.is_dir()


@pytest.mark.parametrize("when", ["not made", "made", "owned"])
def test_a_restart_leaves_a_folder_if_the_crash_preceded_ownership(
    node: Node, monkeypatch: pytest.MonkeyPatch, when: str
) -> None:
    ended = crash_and_start(node, when, monkeypatch)
    assert ended == -signal.SIGKILL
    folder = node.folder("run-1")
    if when == "made":
        assert folder.is_dir()
        assert not list(folder.iterdir())
    else:
        assert not folder.exists()


def test_a_link_in_the_place_of_the_runs_folder_is_refused(node: Node) -> None:
    with node.run("run-0"):
        pass
    runs, elsewhere = node.home / "self-test", node.person / "elsewhere"
    runs.rename(elsewhere)
    (elsewhere / "run-0").mkdir()
    (elsewhere / "run-0" / "note").write_text("a person's")
    runs.symlink_to(elsewhere)
    before = node.files("run-none")
    with pytest.raises(NotADirectoryError), node.run("run-1"):
        pass
    assert node.files("run-none") == before


def test_the_first_run_makes_the_folder_of_the_runs(node: Node) -> None:
    runs = node.home / "self-test"
    runs.rmdir()
    with node.run("run-1"):
        assert node.folder("run-1").is_dir()
    assert runs.stat().st_mode & 0o777 == 0o700
