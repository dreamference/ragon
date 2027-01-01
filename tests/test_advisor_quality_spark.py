"""The Spark part of the packed pair's quality run on two stand-in boxes: every end brings both model servers back.

The boxes' own programs are real (spark_box.py, prod.sh); ssh, docker, ragon-admin and the advisor program are not.
"""

import json
import os
import re
import shutil
import signal
import subprocess
import sys
import threading
import time
from collections.abc import Callable, Iterator
from contextlib import suppress
from datetime import UTC, datetime, timedelta
from pathlib import Path
from types import SimpleNamespace
from typing import Any

import pytest
from test_advisor_quality_run import NIGHT, SOURCE, Kit, dump, pytestmark, records  # noqa: F401

fcntl = pytest.importorskip("fcntl")

ITEMS = NIGHT[375:]
NEW = NIGHT[385:]
FACTS = {
    "hold_s": 180, "restore_s": 25, "pause_s": 0, "lock_s": [5, 5], "listen_s": 90, "load_s": 0,
    "last_question_s": 0, "silent_s": 60, "available_mb": 0, "disk_mb": 1, "idle_s": 1, "memory_s": 5,
}  # fmt: skip

# The far end runs in its own session. Killed, this end closes both pipes; stopped (SIGSTOP), it is a silent link.
SSH = """#!{python}
import os, subprocess, sys, threading
from pathlib import Path
words, root = sys.argv[1:], Path(__file__).resolve().parent.parent
while words[0] == "-o":
    words = words[2:]
if (root / "down").exists():
    sys.exit(255)
home = root / words[0]
far = subprocess.Popen(["bash", "-c", " ".join(words[1:])], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                       start_new_session=True, cwd=home, env={**os.environ, "HOME": str(home)})
def there():
    while data := os.read(0, 65536):
        try:
            os.write(far.stdin.fileno(), data)
        except OSError:
            break
    far.stdin.close()
threading.Thread(target=there, daemon=True).start()
while data := os.read(far.stdout.fileno(), 65536):
    os.write(1, data)
sys.exit(far.wait())
"""
SCP = """#!{python}
import shutil, sys
from pathlib import Path
source, target = sys.argv[-2:]
if (Path(__file__).resolve().parent.parent / "down").exists():
    sys.exit(255)
shutil.copy(source, target.split(":", 1)[1])
"""
TOOLS = {
    "docker": """case "$*" in
*StartedAt*) for c in v g; do [ -e ~/server ] && echo "$c 1 running 0" || echo "$c 1 exited 0"; done;;
*.Args*) echo "$2 $([ -e ~/server ] && echo true || echo false) image [\\"--sessions\\",\\"4\\"]";;
inspect*) [ -e ~/server ] && echo true || echo false;;
exec*) echo "abc  file";;
logs*) echo "drafter head: sparse";;
esac""",
    "curl": "[ -e ~/server ] && printf 200 || printf 000",
    "id": "echo docker",
    "sleep": "exec /bin/sleep 0.02",
    "ssh-keygen": 'while [ "$1" != -f ]; do shift; done; echo secret > "$2"; echo "ssh-ed25519 $HOME" > "$2.pub"',
    "nvidia-smi": ":", "ss": ":", "systemctl": '[ "$2" = is-active ] && echo inactive; exit 0', "ps": ":",
}  # fmt: skip
# The installed command of the node. Nobody may use it while the GPU lock is free.
ADMIN = """#!/bin/bash
flock -n ~/.ling-gpu.lock true && echo "$* without the lock" >> ~/violations
[ -e ~/broken ] && { echo "no server"; exit 1; }
if [ -e ~/slow ]; then
 echo "$2" > ~/doing
 while [ -e ~/slow ]; do /bin/sleep 0.05; done
fi
[ "$2" = stop ] && rm -f ~/server || touch ~/server
flock -n ~/.ling-gpu.lock true && echo "$* ended without the lock" >> ~/violations
"""
# Ends, exit codes and lines are those of tools/ragon_glm53_pair.cpp at the recorded build. Like that program it does
# not look at what a write returned, prints `generated` all the same, and stops with 2 at a cut line in --out.
PROGRAM = """#!{python}
import json, os, sys, time
from pathlib import Path
here = Path(__file__).resolve().parent
args = dict(zip(sys.argv[1::2], sys.argv[2::2]))
if not args:
    sys.exit(64)
act = json.loads((here / "act.json").read_text())
def say(text):
    print(text, file=sys.stderr, flush=True)
if act.get("refuse"):
    say("ragon-glm53-pair: refused: too little memory")
    sys.exit(75)
stage = int(args["--stage"])
assert args["--layers"] == ("0-23", "24-44")[stage] and Path(args["--link-key"]).exists()
assert str(here.parent) not in Path(args["--link-peers"]).read_text()
link = here.parent.parent / "link"
if stage:
    link.write_text(str(os.getpid()))
    say("stage 1 listening on port " + args["--listen"])
    if act.get("lose_at"):
        while not Path(act["lose_at"]).exists():
            time.sleep(0.05)
    else:
        time.sleep(act.get("lives", 10**6))
    sys.exit(2)
done, out = set(), Path(args["--out"])
try:
    for line in out.read_text().splitlines() if out.exists() else []:
        done.add(json.loads(line)["prompt_id"])
except ValueError as error:
    say(f"ragon-glm53-pair: {error}")
    sys.exit(2)
def write(data):
    try:
        os.write(file, data)
    except OSError:
        pass
file, began, failed, left = os.open(out, os.O_WRONLY | os.O_APPEND | os.O_CREAT, 0o644), time.monotonic(), 0, 0
rows = json.loads((here / "rows.json").read_text())
for count, item in enumerate(json.loads(line)["id"] for line in open(args["--prompts"])):
    if item in done:
        continue
    if time.monotonic() - began > float(args["--max-seconds"]):
        left += 1
        continue
    with open(here.parent / "asked", "a") as asked:
        asked.write(item + "\\n")
    if item == act.get("pause_at"):
        while not Path(act["resume"]).exists():
            time.sleep(0.05)
    time.sleep(act.get("slow", {}).get(item, act.get("each", 0)))
    try:
        os.kill(int(link.read_text()), 0)
    except OSError:
        say(json.dumps({"prompt_id": item, "error": "peer lost"}))
        failed += 1
        continue
    data = (json.dumps(rows[item]) + "\\n").encode()
    if item == act.get("fill_at"):
        with open(here / "ballast", "wb", 0) as ballast:
            try:
                while ballast.write(bytes(4096)):
                    pass
            except OSError:
                pass
    if item == act.get("full_at"):
        write(data[: len(data) // 2])
    elif not (act.get("full_at") in rows and count > list(rows).index(act["full_at"])):
        write(data)
    say(f"{item} high: 5 prompt tokens, 9 generated (stop), prefill 1 ms, decode 9.0 tok/s")
sys.exit(3 if failed else 4 if left else 0)
"""


class Spark(Kit):
    """A sealed kit with 385 recorded answers, and two boxes whose model servers run."""

    def make(self) -> "Spark":
        super().make()
        for name in ("spark.py", "spark_box.py", "prod.sh"):
            shutil.copy(SOURCE / name, self.home)
        recorded = records.rows(self.home / "refs/night.jsonl")
        dump(self.home / "refs/night.jsonl", recorded[:385])
        folder = self.home / "spark"
        folder.mkdir()
        dump(folder / "items-376-600.jsonl", [{"id": n.split()[0]} for n in ITEMS])
        self.script(folder / "ragon-glm53-pair", PROGRAM)
        self.rows = {row["prompt_id"]: row for row in recorded[375:]}
        for name, body in (("ssh", SSH), ("scp", SCP)):
            self.script(self.root / "bin" / name, body)
        for name, body in TOOLS.items():
            self.script(self.root / "bin" / name, f"#!/bin/bash\n{body}\n")
        self.write(
            "spark.json", {"address": "10.0.0.2:18210", "boxes": [self.spark(i) for i in (0, 1)]}
        )
        self.times()
        self.act()
        return self

    def times(self, **more: Any) -> None:
        self.facts(spark=FACTS | more)

    def spark(self, stage: int) -> dict[str, Any]:
        """A box with a checkpoint, a running model server and the node's command."""
        home = self.root / f"spark{stage}"
        for path in ("ckpt", "quality", ".local/bin"):
            (home / path).mkdir(parents=True)
        (home / "ckpt/config.json").write_text("{}")
        (home / "server").touch()
        self.script(home / ".local/bin/ragon-admin", ADMIN)
        (home / "quality/rows.json").write_text(json.dumps(self.rows))
        return {
            "ssh": home.name,
            "python": sys.executable,
            "folder": str(home / "quality"),
            "ckpt": str(home / "ckpt"),
        }

    def act(self, stage: int | None = None, /, **what: Any) -> None:
        for one in (0, 1) if stage is None else (stage,):
            (self.root / f"spark{one}/quality/act.json").write_text(json.dumps(what))

    def reseal(self) -> None:
        super().reseal()
        path = self.home / "MANIFEST"
        lines = path.read_text().splitlines(keepends=True)
        path.write_text(
            "".join(
                x
                for x in lines
                if not x.endswith(("spark.json\n", "spark/answers.jsonl\n", "spark/log.txt\n"))
            )
        )

    def start(self, *words: str) -> subprocess.Popen:
        """spark.py in the background."""
        env = {**os.environ, "PATH": f"{self.root / 'bin'}{os.pathsep}{os.environ['PATH']}"}
        with (self.root / "said").open("a") as out:
            return subprocess.Popen(
                [sys.executable, self.home / "spark.py", *words], stdout=out, stderr=out, env=env
            )

    def __call__(self, *words: str) -> tuple[int, str]:
        (self.root / "said").write_text("")
        program = self.start(*words)
        try:
            code = program.wait(200)
        except subprocess.TimeoutExpired:
            program.kill()
            code = -1
        return code, (self.root / "said").read_text()

    def run(self, minutes: float = 60) -> tuple[int, str]:
        return self("run", booked(minutes))

    def kept(self) -> list[str]:
        path = self.home / "spark/answers.jsonl"
        return [row["prompt_id"] for row in records.rows(path)]

    def asked(self) -> list[str]:
        path = self.root / "spark0/asked"
        return path.read_text().splitlines() if path.exists() else []

    def processes(self, name: str, *words: str, stage: int | None = None) -> list[int]:
        """The processes of one program of this kit, by its path and its first words."""
        root = self.root if stage is None else self.root / f"spark{stage}"
        out = []
        for folder in Path("/proc").glob("[0-9]*"):
            argv: list[str] = []
            with suppress(OSError):
                argv = (folder / "cmdline").read_bytes().decode(errors="replace").split("\0")
            if len(argv) < 2:
                continue
            # Use this snapshot for both program and stage before the process can exit.
            program = Path(argv[1])
            if (
                program.name == name
                and program.is_relative_to(root)
                and set(words) <= set(argv[2:])
            ):
                out.append(int(folder.name))
        return sorted(out)

    def holders(self, stage: int) -> tuple[int, int]:
        """The guard and the worker of a box's hold."""
        guard = next(iter(self.processes("spark_box.py", "hold", stage=stage)))
        children = self.processes("spark_box.py", "owner", stage=stage)
        owners = {pid: (Path(f"/proc/{pid}/stat").read_text().split()[3:5]) for pid in children}
        owner = next(pid for pid, (parent, _) in owners.items() if int(parent) == guard)
        worker = next(
            pid for pid, (parent, group) in owners.items() if parent == group == str(owner)
        )
        return guard, worker

    def free(self, stage: int) -> bool:
        """Whether the box's GPU lock can be taken now."""
        with (self.root / f"spark{stage}/.ling-gpu.lock").open("a") as lock:
            try:
                fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
            except BlockingIOError:
                return False
        return True

    def faults(self) -> list[str]:
        """What is not as it was before the first hold."""
        out = [f"the program still runs: {p}" for p in self.processes("ragon-glm53-pair")]
        for stage in (0, 1):
            home = self.root / f"spark{stage}"
            out += [f"{home.name}: no model server"] if not (home / "server").exists() else []
            out += (
                [f"{home.name}: hold.json is there"]
                if (home / "quality/hold.json").exists()
                else []
            )
            out += [] if self.free(stage) else [f"{home.name}: the lock is held"]
        return out

    def back(self, seconds: float = 60) -> None:
        """Both boxes become as they were, by themselves."""
        until(
            lambda: not self.faults(),
            seconds,
            lambda: f"{self.faults()} {(self.root / 'said').read_text()}",
        )

    def complete(self) -> None:
        """The same command again gives the whole set, and nothing was made twice."""
        self.act()
        code, said = self.run()
        assert code == 0, said
        assert sorted(self.kept()) == sorted(n.split()[0] for n in ITEMS)
        assert not self.faults()


@pytest.mark.skipif(sys.platform != "linux", reason="the rig reads Linux /proc")
def test_an_exited_process_is_no_process_of_the_rig(tmp_path: Path) -> None:
    with subprocess.Popen([sys.executable, "-c", "pass"]) as process:
        os.waitid(os.P_PID, process.pid, os.WEXITED | os.WNOWAIT)
        assert Path(f"/proc/{process.pid}/cmdline").read_bytes() == b""
        rig = SimpleNamespace(root=tmp_path)
        assert Spark.processes(rig, "spark_box.py") == []


def booked(minutes: float) -> str:
    return f"{datetime.now(UTC) + timedelta(minutes=minutes):%Y-%m-%dT%H:%M:%SZ}"


def until(done: Callable[[], bool], seconds: float, why: Callable[[], str] = str) -> None:
    end = time.monotonic() + seconds
    while not done():
        assert time.monotonic() < end, why()
        time.sleep(0.05)


@pytest.fixture
def pair(tmp_path: Path) -> Iterator[Spark]:
    """A shipped kit, watched: the GPU lock of a box may never be free while its model server is stopped."""
    if sys.platform != "linux":
        pytest.skip("the Spark fixture requires Linux")
    kit = Spark(tmp_path).make()
    code, said = kit("ship")
    assert code == 0, said
    stop, look = threading.Event(), threading.Lock()
    kit.seen = []

    def once() -> None:
        with look:
            for stage in (0, 1):
                server = tmp_path / f"spark{stage}/server"
                if not server.exists() and kit.free(stage) and not server.exists():
                    kit.seen.append(stage)

    def watch() -> None:
        while not stop.wait(0.02):
            once()

    def forget(*stages: int) -> None:
        """Drop what the watcher saw of these boxes (of both without a number), also in a look under way.

        Put the servers back first.
        """
        with look:
            kit.seen[:] = [stage for stage in kit.seen if stages and stage not in stages]

    watcher = threading.Thread(target=watch)
    watcher.start()
    kit.forget = forget
    yield kit
    stop.set()
    watcher.join()
    for name in ("ssh", "spark_box.py", "ragon-glm53-pair"):
        for pid in kit.processes(name):
            with suppress(OSError):
                os.kill(pid, signal.SIGKILL)
    assert not kit.seen, "a lock was free while its server was stopped"
    assert not list(tmp_path.glob("spark*/violations"))


def test_a_look_under_way_adds_nothing_after_forget(pair: Spark) -> None:
    """#5031: the watcher saw a stopped server and had not noted it yet when the test forgot."""
    saw, note = threading.Event(), threading.Event()

    class Slow(list):
        def append(self, stage: int) -> None:
            saw.set()
            note.wait(20)
            super().append(stage)

    pair.seen = Slow()
    server = pair.root / "spark1/server"
    forgetting = threading.Thread(target=pair.forget)
    try:
        server.unlink()
        assert saw.wait(20)
        server.touch()
        forgetting.start()
        forgetting.join(0.3)
        waited = forgetting.is_alive()
    finally:
        note.set()
    forgetting.join(20)
    assert waited and not forgetting.is_alive() and not pair.seen


def test_forgetting_one_box_keeps_what_was_seen_of_the_other(pair: Spark) -> None:
    """#5031: a test that stops one box on purpose must not hide a free lock on the other."""
    pair.seen.extend([0, 1, 1])
    pair.forget(1)
    kept = list(pair.seen)
    pair.forget()
    assert kept == [0] and not pair.seen


def running(kit: Spark, answers: int = 20) -> subprocess.Popen:
    """A hold in the middle of its answers."""
    kit.act(each=0.05)
    driver = kit.start("run", booked(60))
    until(lambda: len(kit.kept()) >= answers if (kit.home / "spark/answers.jsonl").exists() else False, 60,
          (kit.root / "said").read_text)  # fmt: skip
    return driver


def test_one_hold_gives_every_answer_and_the_night_reads_them(pair: Spark) -> None:
    code, said = pair.run()
    assert code == 0, said
    assert said.count("both locks are held, both servers are stopped;") == 1, said
    pair.back()
    assert pair.asked() == [n.split()[0] for n in ITEMS]
    assert "stage 0: exit, exit code 0; 0 answers are left" in said, said
    assert "model server restored" in said
    code, said = pair("add")
    assert code == 0, said
    assert records.broken_seal(pair.home) is None
    more = records.rows(pair.home / "refs/more/spark-376-600.jsonl")
    assert [row["prompt_id"] for row in more] == [n.split()[0] for n in ITEMS]
    assert pair("add")[0] == 0 and records.broken_seal(pair.home) is None


def test_ship_leaves_a_busy_box_unchanged(pair: Spark) -> None:
    program = pair.root / "spark0/quality/ragon-glm53-pair"
    before = program.read_bytes()
    source = pair.home / "spark/ragon-glm53-pair"
    source.write_bytes(before + b"\n# new build\n")
    pair.reseal()
    with (pair.root / "spark0/.ling-gpu.lock").open("a") as other:
        fcntl.flock(other, fcntl.LOCK_EX)
        code, said = pair("ship")
    assert code != 0, said
    assert program.read_bytes() == before


def test_resume_keeps_rows_written_while_waiting_for_the_lock(pair: Spark) -> None:
    pair.times(lock_s=[30, 30])
    assert pair("ship")[0] == 0
    row = pair.rows[ITEMS[0].split()[0]]
    with (pair.root / "spark0/.ling-gpu.lock").open("a") as writer:
        fcntl.flock(writer, fcntl.LOCK_EX)
        driver = pair.start("run", booked(60))
        until(lambda: len(pair.processes("spark_box.py", "hold")) >= 2, 20)
        dump(pair.root / "spark0/quality/answers.jsonl", [row])
    assert driver.wait(90) == 0, (pair.root / "said").read_text()
    assert row["prompt_id"] in pair.kept()
    assert row["prompt_id"] not in pair.asked()


def test_every_answer_is_here_before_the_next_one_ends(pair: Spark) -> None:
    pair.act(slow={ITEMS[30].split()[0]: 300})
    driver = pair.start("run", booked(60))
    until(
        lambda: len(pair.asked()) == 31 and len(pair.kept()) == 30,
        60,
        (pair.root / "said").read_text,
    )
    driver.kill()
    pair.back()


def test_the_deadline_ends_a_running_question_and_it_is_asked_again(pair: Spark) -> None:
    slow = ITEMS[30].split()[0]
    pair.times(hold_s=33)
    assert pair("ship")[0] == 0
    pair.act(slow={slow: 1000})
    began = time.monotonic()
    driver = pair.start("run", booked(60))
    until(lambda: slow in pair.asked(), 40, (pair.root / "said").read_text)
    pair.act()
    assert driver.wait(100) == 0, (pair.root / "said").read_text()
    said = (pair.root / "said").read_text()
    assert re.search(r"stage [01]: time, exit code -9", said), said
    assert "30 new answers, 195 left" in said
    assert pair.asked().count(slow) == 2
    assert len(pair.asked()) == len(ITEMS) + 1
    assert time.monotonic() - began > 33 - 25, "the first hold ended before its time"
    pair.complete()


def test_the_program_ends_by_itself_when_its_time_is_over(pair: Spark) -> None:
    pair.times(hold_s=33, last_question_s=4)
    assert pair("ship")[0] == 0
    pair.act(each=0.03)
    code, said = pair.run()
    assert code == 0, said
    assert "stage 0: exit, exit code 4" in said
    assert len(pair.asked()) == len(set(pair.asked())) == len(ITEMS)


def test_a_killed_driver(pair: Spark) -> None:
    """The boxes see it at once; they do not wait for the silence of a lost network."""
    pair.times(silent_s=30)
    assert pair("ship")[0] == 0
    driver = running(pair)
    driver.kill()
    pair.back(15)
    pair.complete()


def test_a_driver_that_is_told_to_end_waits_for_the_servers(pair: Spark) -> None:
    driver = running(pair)
    driver.terminate()
    assert driver.wait(60) == 143
    assert not pair.faults()
    pair.complete()


@pytest.mark.parametrize("stage", [0, 1])
@pytest.mark.parametrize("who", ["guard", "worker"])
def test_a_killed_holder(pair: Spark, stage: int, who: str) -> None:
    driver = running(pair)
    os.kill(pair.holders(stage)[who == "worker"], signal.SIGKILL)
    if who == "guard":  # a worker alone may not go on: after it nobody would bring the server back
        until(lambda: f"stage {stage}: the guard is gone" in (pair.root / "said").read_text(), 5)
    driver.kill()  # so that the box is alone with it
    pair.back()
    pair.complete()


@pytest.mark.parametrize("step", ["stop", "start"])
@pytest.mark.parametrize("who", ["guard", "worker"])
def test_a_holder_killed_while_the_server_stops_or_starts(pair: Spark, who: str, step: str) -> None:
    """The call that the dead process had begun may not go on beside the one that brings the server back."""
    home = pair.root / "spark1"
    if step == "start":
        driver = running(pair, 5)
    (home / "slow").touch()
    try:
        if step == "start":
            driver.kill()
        else:
            driver = pair.start("run", booked(60))
        until(lambda: (home / "doing").exists() and (home / "doing").read_text() == f"{step}\n", 60)
        os.kill(pair.holders(1)[who == "worker"], signal.SIGKILL)
        driver.kill()
    finally:
        (home / "slow").unlink()
    pair.back()
    until(lambda: not pair.processes("ragon-admin", stage=1), 60)
    assert not pair.faults()
    pair.complete()


@pytest.mark.parametrize("stage", [0, 1])
def test_a_holder_killed_whole_is_recovered_by_the_box(pair: Spark, stage: int) -> None:
    pair.act(slow={ITEMS[20].split()[0]: 300})
    driver = pair.start("run", booked(60))
    until(lambda: len(pair.kept()) == 20, 60, (pair.root / "said").read_text)
    assert len(pair.processes("ragon-glm53-pair")) == 2
    os.kill(driver.pid, signal.SIGSTOP)  # so that nobody but the box itself ends the program
    try:
        for pid in pair.holders(stage):
            os.kill(pid, signal.SIGKILL)
        # Observe exit before the workload's independent hold deadline can stop it.
        until(lambda: not pair.processes("ragon-glm53-pair", stage=stage), 60)
        pair.back(90)
        pair.act()
    finally:
        os.kill(driver.pid, signal.SIGCONT)
    assert driver.wait(200) == 0, (pair.root / "said").read_text()
    pair.back()
    pair.complete()


def test_a_hung_worker_does_not_outlast_the_hold(pair: Spark) -> None:
    pair.times(hold_s=33)
    assert pair("ship")[0] == 0
    driver = running(pair, 5)
    os.kill(pair.holders(1)[1], signal.SIGSTOP)
    driver.kill()
    pair.back(33 + 20)
    pair.complete()


def test_a_lost_network(pair: Spark) -> None:
    """The link says nothing more, and nothing new gets through: both boxes end the hold by themselves."""
    silent = 10
    pair.times(hold_s=90, silent_s=silent)
    assert pair("ship")[0] == 0
    pending = ITEMS[20].split()[0]
    resume = pair.root / "resume"
    pair.act(each=0.05, pause_at=pending, resume=str(resume))
    driver = pair.start("run", booked(60))
    said = (pair.root / "said").read_text
    until(lambda: pending in pair.asked(), 60, said)
    # Give the rig time to advance while the test thread is descheduled.
    with suppress(subprocess.TimeoutExpired):
        driver.wait(20)
    links: list[int] = []

    def both_links_are_running() -> bool:
        links[:] = pair.processes("ssh", "hold")
        return len(links) == 2

    until(both_links_are_running, 20, said)
    (pair.root / "down").touch()
    for pid in links:
        os.kill(pid, signal.SIGSTOP)
    resume.touch()
    pair.back(silent + 20)  # before the hold's own end (90 s)
    before = set(pair.kept())
    made = {row["prompt_id"] for row in records.rows(pair.root / "spark0/quality/answers.jsonl")}
    assert before <= made
    pair.act()
    (pair.root / "down").unlink()
    assert driver.wait(150) == 0, (pair.root / "said").read_text()
    assert f"silent for {silent} s" in (pair.root / "said").read_text()
    assert [n for n in made if pair.asked().count(n) != 1] == [], (
        "answers made without a link were lost"
    )
    pair.complete()


def test_a_full_disk_is_noticed_at_the_first_lost_answer(pair: Spark) -> None:
    full = ITEMS[40].split()[0]
    pair.act(full_at=full, each=0.02)
    code, said = pair.run()
    assert code == 1, said
    assert f"lost: {full} was answered and is not whole in the file" in said
    assert len(pair.kept()) == 40
    assert "two holds in a row failed" in said
    pair.back(1)
    pair.complete()


def test_a_disk_that_is_really_full_does_not_keep_the_server_down(pair: Spark) -> None:
    """The box's folder is a small file system of its own; the program fills it in the middle of its answers."""
    probe = ["unshare", "-rm", "sh", "-c", "mount -t tmpfs none /mnt"]
    if (
        not shutil.which("unshare")
        or subprocess.run(probe, capture_output=True, check=False).returncode
    ):
        pytest.skip(
            "this host lets no user mount a small file system; the full disk of the test above runs here too"
        )
    box, copy = pair.root / "spark0/quality", pair.root / "copy"
    pair.act(0, fill_at=ITEMS[40].split()[0], each=0.02)
    shutil.copytree(box, copy)
    script = (
        f"mount -t tmpfs -o size=48m full {box} && cp -a {copy}/. {box} || exit 9\n"
        f"{sys.executable} {pair.home}/spark.py run {booked(60)}; code=$?\n"
        f"[ -e {box}/hold.json ] || echo no mark is left; [ -e {box}/ballast ] && echo it was full; exit $code"
    )
    env = {**os.environ, "PATH": f"{pair.root / 'bin'}{os.pathsep}{os.environ['PATH']}"}
    done = subprocess.run(
        ["unshare", "-rm", "sh", "-c", script], env=env, capture_output=True, text=True, timeout=200
    )
    said = done.stdout + done.stderr
    assert done.returncode == 1, said
    assert re.search(r"lost: \S+ was answered and is not whole in the file", said), said
    assert "stage 0: model server restored" in said, said
    assert "no mark is left" in said and "it was full" in said
    assert len(pair.kept()) >= 40
    pair.back(1)
    pair.complete()


def test_too_little_room_on_the_disk_starts_nothing(pair: Spark) -> None:
    pair.times(disk_mb=10**9)
    assert pair("ship")[0] == 1
    code, said = pair.run()
    assert code == 1 and "MB of disk are free" in said, said
    assert not pair.asked()


def test_a_torn_last_line_and_an_answer_that_did_not_arrive(pair: Spark) -> None:
    rows = [json.dumps(pair.rows[n.split()[0]]) for n in ITEMS[:12]]
    (pair.root / "spark0/quality/answers.jsonl").write_text("\n".join(rows) + '\n{"prompt_id": "mm')
    code, said = pair.run()
    assert code == 0, said
    assert pair.asked() == [n.split()[0] for n in ITEMS[12:]]
    pair.complete()


@pytest.mark.parametrize("fault", ["repeat", "program", "stop"])
def test_an_answer_that_is_not_the_programs_ends_the_booking(pair: Spark, fault: str) -> None:
    name, change = {
        "repeat": (ITEMS[3], {"digests": ["1" * 16] * 24}),
        "program": (ITEMS[20], {"run": {"build": "c"}}),
        "stop": (ITEMS[20], {"end": "max_new"}),
    }[fault]
    row = pair.rows[name.split()[0]]
    row |= change | ({"digests": ["1" * 16] * len(row["ids"])} if fault == "repeat" else {})
    (pair.root / "spark0/quality/rows.json").write_text(json.dumps(pair.rows))
    pair.act(
        each=0.25
    )  # 60 questions take 15 s, longer than a loaded runner may keep a hold waiting
    code, said = pair.run()
    assert code == 1 and f"WRONG {name}: " in said, said
    assert len(pair.asked()) < 60, "the hold went on"
    assert name.split()[0] not in pair.kept()
    pair.back(1)
    assert pair.run()[0] == 1, "a later run forgot the fault"
    assert pair("add")[0] == 1


def test_a_lost_stage_1_ends_the_hold_and_the_next_one_goes_on(pair: Spark) -> None:
    lose = pair.root / "lose-stage-1"
    question = ITEMS[0].split()[0]
    pair.act(0, slow={question: 300})
    pair.act(1, lose_at=str(lose))
    driver = pair.start("run", booked(60))
    until(lambda: question in pair.asked(), 60, (pair.root / "said").read_text)
    pair.act()
    lose.touch()
    until(lambda: "stage 1: exit, exit code 2" in (pair.root / "said").read_text(), 60)
    assert driver.wait(200) == 0, (pair.root / "said").read_text()
    pair.complete()


def test_holds_that_end_with_a_long_question_are_no_failures(pair: Spark) -> None:
    """Three holds in a row whose last question was cut; each gave answers."""
    pair.times(hold_s=55)
    assert pair("ship")[0] == 0
    slow = [ITEMS[i].split()[0] for i in (30, 60, 90)]
    pair.act(slow=dict.fromkeys(slow, 1000))
    driver = pair.start("run", booked(60))
    for i, one in enumerate(slow, 1):
        until(lambda name=one: name in pair.asked(), 60, (pair.root / "said").read_text)
        pair.act(slow=dict.fromkeys(slow[i:], 1000))
    assert driver.wait(240) == 0, (pair.root / "said").read_text()
    assert len(pair.kept()) == len(ITEMS)


@pytest.mark.parametrize("stage", [0, 1])
def test_two_refusals_for_memory_end_the_booking(pair: Spark, stage: int) -> None:
    pair.act(stage, refuse=True)
    code, said = pair.run()
    assert code == 1, said
    assert said.count(f"stage {stage}: exit, exit code 75") == 2
    pair.back(1)


@pytest.mark.parametrize("stage", [0, 1])
def test_a_taken_lock_or_a_used_server_is_left_alone(pair: Spark, stage: int) -> None:
    with (pair.root / f"spark{stage}/.ling-gpu.lock").open("a") as other:
        fcntl.flock(other, fcntl.LOCK_EX)
        code, said = pair.run(0.6)
    assert code == 75 and "the GPU lock is taken" in said, said
    (pair.root / "bin/ss").write_text("#!/bin/bash\necho one\n")
    code, said = pair.run(0.6)
    assert code == 75 and "open connections on port 8000" in said, said
    assert "all 0" not in said and not pair.asked()
    assert not list(pair.root.glob("spark*/quality/facts.before")), "a server was stopped"
    pair.back(1)


def test_restore_uses_the_service_configuration_of_this_hold(pair: Spark) -> None:
    for stage in (0, 1):
        history = pair.root / f"spark{stage}/quality/facts.original"
        history.write_text('["--sessions","999"]\n')
    assert pair.run()[0] == 0
    for stage in (0, 1):
        log = (pair.root / f"spark{stage}/quality/prod.log").read_text()
        assert log.count("start, try") == 1, log


@pytest.mark.parametrize("stage", [0, 1])
def test_a_server_that_does_not_come_back_is_said_and_can_be_brought_back(
    pair: Spark, stage: int
) -> None:
    driver = running(pair)
    broken = pair.root / f"spark{stage}/broken"
    broken.touch()
    driver.terminate()
    driver.wait(100)
    assert f"stage {stage}: model server not restored" in (pair.root / "said").read_text()
    code, said = pair.run()
    assert code == 1 and "a hold left its model server stopped: spark.py restore" in said, said
    broken.unlink()
    code, said = pair("restore")
    assert code == 0, said
    pair.forget()  # a server that does not start cannot keep the lock for ever
    pair.complete()


def test_a_box_that_another_job_holds_has_nothing_to_restore(pair: Spark) -> None:
    pair.times(hold_s=2)
    assert pair("ship")[0] == 0
    with (pair.root / "spark0/.ling-gpu.lock").open("a") as other:
        fcntl.flock(other, fcntl.LOCK_EX)
        code, said = pair("restore")
    assert code == 0 and "stage 0: model server untouched the GPU lock is another job's" in said, (
        said
    )


def test_a_box_without_a_model_server_is_left_without_one(pair: Spark) -> None:
    server = pair.root / "spark1/server"
    path = pair.home / "spark.json"
    server.unlink()
    pair.forget()
    try:
        said = pair.root / "said"
        said.write_text("")
        driver = pair.start("run", booked(60))
        try:
            until(lambda: "stage 1: busy: check" in said.read_text(), 60, said.read_text)
        finally:
            driver.terminate()
            driver.wait(60)
        assert "/models" not in said.read_text()
        assert not pair.asked(), "a server that should answer did not, and the hold went on"
        both = json.loads(path.read_text())
        both["boxes"][1]["server"] = False
        path.write_text(json.dumps(both))
        assert pair("ship")[0] == 0
        code, said = pair.run()
        assert code == 0, said
        assert "no server ran before, left as found" in said
        assert not server.exists()
    finally:
        server.touch()
        pair.forget()


def test_a_changed_file_or_a_wrong_time_starts_nothing(pair: Spark) -> None:
    assert pair("run", "2026-12-27")[0] == 1
    code, said = pair.run(0.1)
    assert code == 75 and "no room for a hold" in said, said
    (pair.root / "spark1/quality/prod.sh").write_text("")
    code, said = pair.run()
    assert code == 1 and "stage 1: prod.sh is not the kit's file" in said, said
    assert not pair.asked()


def test_a_program_without_its_libraries_stops_no_server(pair: Spark) -> None:
    pair.script(pair.home / "spark/ragon-glm53-pair", "#!/bin/bash\nexit 127\n")
    pair.reseal()
    code, said = pair("ship")
    assert code == 1 and said.count("the program does not start") == 2, said
    assert pair.run()[0] == 1
    assert not list(pair.root.glob("spark*/quality/facts.before"))


def test_a_box_that_waits_for_its_memory_is_not_silent(pair: Spark) -> None:
    # Both starts wait longer than a silent link can last. Leave room for both waits and the answers.
    wait = FACTS["silent_s"] + 5
    pair.times(available_mb=10**9, memory_s=wait, hold_s=260, listen_s=wait + 60)
    assert pair("ship")[0] == 0
    code, said = pair.run()
    assert code == 0, said
    assert "the hold ends" not in said, said


def test_a_whole_hold_and_its_pause_keep_the_lanes_rule() -> None:
    facts = json.loads((SOURCE / "kit.json").read_text())["spark"]
    assert facts["hold_s"] <= 3600
    assert facts["pause_s"] >= 120
    assert facts["restore_s"] >= 12 * 60 + 10, "the slowest return that was seen"


def test_the_run_sheet_names_the_one_command() -> None:
    sheet = (SOURCE / "RUN.md").read_text()
    assert re.search(r"^python3 spark\.py run ", sheet, re.MULTILINE)
    assert "--max-seconds" not in sheet, "the bare program is not to be started by hand"
