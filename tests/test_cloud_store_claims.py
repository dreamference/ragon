"""Two real processes at one cloud store: a Windows host and the Linux gate container it shares.

Each process takes the lock of its own system, so only the claim file is between them (tracker #2713).
The host is a process whose module has no `fcntl` and no `O_NOFOLLOW`; its `msvcrt` locks one file.
"""

import contextlib
import json
import os
import subprocess
import sys
import time
from pathlib import Path

import pytest

from dreamference.vllm_server import model_gate_cloud as mgc
from dreamference.vllm_server.model_gate_cloud import CloudTasks

pytestmark = pytest.mark.skipif(sys.platform == "win32", reason="the two systems are played here")

LATER = 3600.0
# How a process of either system starts.
SYSTEM = """
import errno, os, sys, types
from pathlib import Path
from dreamference.vllm_server import model_gate_cloud as mgc

if sys.argv[1] == "windows":
    import fcntl
    def locking(descriptor, mode, _size):
        try:
            fcntl.flock(descriptor, mode)
        except BlockingIOError as error:
            raise PermissionError(errno.EACCES, "held") from error
    sys.modules["msvcrt"] = types.SimpleNamespace(
        LK_NBLCK=fcntl.LOCK_EX | fcntl.LOCK_NB, LK_UNLCK=fcntl.LOCK_UN, locking=locking
    )
    mgc.fcntl = None
    del os.O_NOFOLLOW
"""
# Says one word for each step and waits for a line before it goes on.
USER = """
side, store, pause = sys.argv[1:]

def said(word):
    print(word, flush=True)
    return sys.stdin.readline().strip()


unlink = os.unlink

def slow_unlink(path, *args, **options):
    # A slow disk: the claim was found dead, and is not removed yet.
    if Path(path).name == mgc.CLAIM_FILE:
        os.unlink = unlink
        said("removing")
    unlink(path, *args, **options)

create, replace, steps = os.open, os.replace, 0

def slow_open(path, flags, *args, **options):
    # The holder has not made its new state file yet.
    if str(path).startswith(str(Path(store) / mgc.STATE_FILE) + "."):
        os.open = create
        said("writing")
    return create(path, flags, *args, **options)


def slow_replace(source, target, **options):
    # The very last step: all that comes before it is done.
    if Path(target).name == mgc.STATE_FILE:
        os.replace = replace
        said("replacing")
    replace(source, target, **options)


def dying(call):
    # Its process ends before the step with the number `pause` that changes the folder.
    def step(path, *args, **options):
        global steps
        if call is not create or args[0] & os.O_EXCL:
            steps += 1
            if steps == int(pause):
                os._exit(9)
        return call(path, *args, **options)
    return step


if pause == "slow":
    os.unlink = slow_unlink
elif pause == "writing":
    os.open = slow_open
elif pause == "replacing":
    os.replace = slow_replace
elif pause.isdigit():
    os.open, os.replace, os.unlink = dying(create), dying(replace), dying(unlink)
tasks = mgc.CloudTasks(store)
said("ready")
try:
    with tasks.changing(wait=0.3) as state:
        while said("in") == "save":
            state["environments"][side] = {}
            try:
                tasks.save(state)
            except OSError:
                said("not saved")
            else:
                said("saved")
    said("out")
except OSError:
    said("refused")
"""


class Side:
    """One of the two processes."""

    def __init__(self, name: str, store: Path, pause: str = "") -> None:
        self.process = subprocess.Popen(
            [sys.executable, "-c", SYSTEM + USER, name, str(store), pause],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            text=True,
            cwd=Path(__file__).parents[1],
        )
        assert self.hears() == "ready"

    def hears(self) -> str:
        """Its next word."""
        assert self.process.stdout is not None
        return self.process.stdout.readline().strip()

    def tell(self, line: str = "") -> None:
        """Let it go on, without waiting for its next word."""
        assert self.process.stdin is not None
        self.process.stdin.write(line + "\n")
        self.process.stdin.flush()

    def goes_on(self, line: str = "") -> str:
        """Let it go on; its next word."""
        self.tell(line)
        return self.hears()


@pytest.fixture
def sides(tmp_path):
    """Starts the processes of a test at a store that a Windows host has used."""
    (tmp_path / mgc.LOCK_FILE).touch()
    started: list[Side] = []

    def start(name: str, pause: str = "") -> Side:
        started.append(Side(name, tmp_path, pause))
        return started[-1]

    yield start
    for side in started:
        side.process.kill()
        side.process.wait(timeout=30)
        for pipe in (side.process.stdin, side.process.stdout):
            with contextlib.suppress(OSError):
                pipe.close()


def dead_claim(store: Path, side: str) -> Path:
    claim = store / mgc.CLAIM_FILE
    claim.write_text(side)
    age(claim)
    return claim


def age(claim: Path) -> None:
    os.utime(claim, (time.time() - LATER,) * 2)


def age_all(store: Path) -> None:
    """Nobody has touched a claim, or a right to one, for longer than it lives."""
    for path in store.glob(mgc.CLAIM_FILE + "*"):
        age(path)


def files(store: Path) -> list[str]:
    return sorted(path.name for path in store.iterdir())


def saved_by(store: Path) -> list[str]:
    return sorted(CloudTasks(str(store)).load()["environments"])


def claims(store: Path) -> list[str]:
    return sorted(path.name for path in store.glob(mgc.CLAIM_FILE + "*"))


@pytest.mark.parametrize(("slow", "fast"), [("linux", "windows"), ("windows", "linux")])
@pytest.mark.parametrize("dead", ["linux", "windows"])
def test_one_of_two_takers_gets_a_dead_claim(tmp_path, sides, slow, fast, dead):
    """#2839: the slow one removed the claim that the fast one had made meanwhile."""
    dead_claim(tmp_path, dead)
    first, second = sides(slow, "slow"), sides(fast)
    assert first.goes_on() == "removing"
    heard = [second.goes_on(), first.goes_on()]
    assert sorted(heard) == ["in", "refused"], heard
    winner = second if heard[0] == "in" else first
    assert winner.goes_on("save") == "saved" and winner.goes_on() == "in"
    assert winner.goes_on() == "out"
    assert claims(tmp_path) == []


@pytest.mark.parametrize(("slow", "other"), [("linux", "windows"), ("windows", "linux")])
def test_a_holder_that_lost_its_claim_writes_nothing(tmp_path, sides, slow, other):
    """It stood still for longer than a claim lives; the other side went on without it."""
    holder, taker = sides(slow), sides(other)
    assert holder.goes_on() == "in"
    age(tmp_path / mgc.CLAIM_FILE)
    assert taker.goes_on() == "in"
    assert holder.goes_on("save") == "not saved"
    assert holder.goes_on() == "in" and holder.goes_on() == "out"
    assert claims(tmp_path) == [mgc.CLAIM_FILE], "the taker's claim stays"
    assert taker.goes_on("save") == "saved"
    assert list(json.loads((tmp_path / mgc.STATE_FILE).read_text())["environments"]) == [other]
    assert taker.goes_on() == "in" and taker.goes_on() == "out"
    assert claims(tmp_path) == []


@pytest.mark.parametrize("step", ["writing", "replacing"])
@pytest.mark.parametrize(("slow", "other"), [("linux", "windows"), ("windows", "linux")])
def test_a_writer_that_stood_still_in_its_save_replaces_nothing(tmp_path, sides, slow, other, step):
    """#2713: its claim and its right to it were too old, and it wrote over its successor's state."""
    first, second = sides(slow, step), sides(other)
    assert first.goes_on() == "in" and first.goes_on("save") == step
    age_all(tmp_path)
    assert second.goes_on() == "in"
    assert second.goes_on("save") == "saved"
    assert second.goes_on() == "in" and second.goes_on() == "out"
    assert first.goes_on() == "not saved"
    assert first.goes_on() == "in" and first.goes_on() == "out"
    assert saved_by(tmp_path) == [other]
    assert files(tmp_path) == [mgc.LOCK_FILE, mgc.STATE_FILE]


@pytest.mark.parametrize(("slow", "other"), [("linux", "windows"), ("windows", "linux")])
def test_a_slow_taker_that_removes_a_living_claim_loses_no_change(tmp_path, sides, slow, other):
    """The right to remove a claim grows too old as well: then the claim of a writer goes away."""
    dead_claim(tmp_path, other)
    taker, writer = sides(slow, "slow"), sides(other, "replacing")
    assert taker.goes_on() == "removing"
    age_all(tmp_path)
    assert writer.goes_on() == "in" and writer.goes_on("save") == "replacing"
    assert taker.goes_on() == "in"
    assert taker.goes_on("save") == "saved"
    assert writer.goes_on() == "not saved"
    assert writer.goes_on() == "in" and writer.goes_on() == "out"
    assert taker.goes_on() == "in" and taker.goes_on() == "out"
    assert saved_by(tmp_path) == [slow]


def test_the_first_windows_host_at_a_store_loses_nothing_to_a_writer_without_a_claim(
    tmp_path, sides
):
    """A container alone at its store makes no claim; the host comes while it writes."""
    (tmp_path / mgc.LOCK_FILE).unlink()
    container, host = sides("linux", "replacing"), sides("windows")
    assert container.goes_on() == "in" and container.goes_on("save") == "replacing"
    assert host.goes_on() == "in" and host.goes_on("save") == "saved"
    assert container.goes_on() == "not saved"
    assert saved_by(tmp_path) == ["windows"]


@pytest.mark.parametrize("next_one", ["linux", "windows"])
@pytest.mark.parametrize("dying", ["linux", "windows"])
def test_a_writer_that_dies_at_any_step_leaves_a_whole_store(tmp_path, sides, dying, next_one):
    """The next turn gets in, finds the old state or the new one, and clears what was left."""
    for step in range(1, 40):
        (tmp_path / mgc.STATE_FILE).write_text('{"environments": {"before": {}}, "tasks": {}}')
        writer = sides(dying, str(step))
        heard = []
        for line in ("", "save", "", "", ""):
            with contextlib.suppress(BrokenPipeError):
                writer.tell(line)
            heard.append(writer.hears())
        ended = writer.process.wait(timeout=30)
        assert saved_by(tmp_path) in (["before"], sorted(["before", dying]))
        if "saved" in heard:
            assert dying in saved_by(tmp_path)
        if next_one != dying:  # It cannot know of the death before the claim's time is over.
            age_all(tmp_path)
        after = sides(next_one)
        assert after.goes_on() == "in" and after.goes_on("save") == "saved", (step, heard)
        assert after.goes_on() == "in" and after.goes_on() == "out"
        assert {"before", next_one} <= set(saved_by(tmp_path))
        age_all(tmp_path)
        last = sides(next_one)
        assert last.goes_on() == "in" and last.goes_on() == "out"
        assert files(tmp_path) == [mgc.LOCK_FILE, mgc.STATE_FILE], (step, heard)
        if ended == 0:
            break
        assert ended == 9
    assert step > 6 and heard == ["in", "saved", "in", "out", ""], "every step was tried"


def test_a_turn_does_not_begin_while_an_older_writers_file_cannot_be_removed(tmp_path, monkeypatch):
    """Windows keeps an open file: its writer could still put it in place of the state."""
    (tmp_path / mgc.LOCK_FILE).touch()
    left = tmp_path / f"{mgc.STATE_FILE}.0123abcd"
    left.touch()
    unlink = os.unlink

    def refusing(path, *args, **options):
        if Path(path) == left:
            raise PermissionError(13, "in use")
        unlink(path, *args, **options)

    with monkeypatch.context() as patch:
        patch.setattr(os, "unlink", refusing)
        with pytest.raises(BlockingIOError), CloudTasks(str(tmp_path)).changing(wait=0.05):
            pass
    assert claims(tmp_path) == []
    with CloudTasks(str(tmp_path)).changing(wait=0.05):
        assert not left.exists()


@pytest.mark.parametrize("next_one", ["linux", "windows"])
def test_a_taker_that_dies_while_it_removes_a_claim_holds_nobody_up(tmp_path, sides, next_one):
    dead_claim(tmp_path, "windows")
    dying = sides("linux", "slow")
    assert dying.goes_on() == "removing"
    dying.process.kill()
    dying.process.wait(timeout=30)
    if next_one == "windows":  # The other side cannot know that it is dead before its time is over.
        for path in tmp_path.glob(mgc.CLAIM_FILE + "*"):
            age(path)
    after = sides(next_one)
    assert after.goes_on() == "in" and after.goes_on() == "out"
    assert claims(tmp_path) == []


def test_a_claim_of_the_future_clock_of_the_other_side_is_judged_by_the_disks(
    tmp_path, monkeypatch
):
    """The container's own clock may be ahead: it would find every claim of the host dead."""
    (tmp_path / mgc.LOCK_FILE).touch()
    (tmp_path / mgc.CLAIM_FILE).write_text("windows")
    now = time.time
    monkeypatch.setattr(mgc.time, "time", lambda: now() + LATER)
    with pytest.raises(BlockingIOError), CloudTasks(str(tmp_path)).changing(wait=0.05):
        pass


RACER = """
side, store, rounds = sys.argv[1], Path(sys.argv[2]), int(sys.argv[3])
tasks, inside = mgc.CloudTasks(str(store)), store / "inside"
for _ in range(rounds):
    with tasks.changing(wait=30) as state:
        os.close(os.open(inside, os.O_CREAT | os.O_EXCL))  # Fails when the other one is in here.
        state["environments"][side] = state["environments"].get(side, 0) + 1
        tasks.save(state)
        inside.unlink()
"""


def test_two_processes_that_race_for_the_store_lose_no_change(tmp_path):
    (tmp_path / mgc.LOCK_FILE).touch()
    dead_claim(tmp_path, "linux")
    racers = [
        subprocess.Popen(
            [sys.executable, "-c", SYSTEM + RACER, side, str(tmp_path), "150"],
            cwd=Path(__file__).parents[1],
        )
        for side in ("linux", "windows")
    ]
    assert [racer.wait(timeout=120) for racer in racers] == [0, 0]
    stored = json.loads((tmp_path / mgc.STATE_FILE).read_text())
    assert stored["environments"] == {"linux": 150, "windows": 150}
    assert claims(tmp_path) == []


@pytest.mark.parametrize("leads_to", ["nothing", "a file"])
def test_a_link_in_the_place_of_the_lock_lets_no_windows_process_in(tmp_path, sides, leads_to):
    """#2713: it looked like a missing store, which needs no lock, or led two processes apart."""
    elsewhere = tmp_path / "elsewhere"
    if leads_to == "a file":
        elsewhere.mkdir()
        (elsewhere / "lock").touch()
    lock = tmp_path / mgc.LOCK_FILE
    lock.unlink()
    lock.symlink_to(elsewhere / "lock")
    assert sides("windows").goes_on() == "refused"
    # The other side still sees that a Windows host uses the store.
    container = sides("linux")
    assert container.goes_on() == "in" and claims(tmp_path) == [mgc.CLAIM_FILE]
    assert container.goes_on() == "out"
