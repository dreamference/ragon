#!/usr/bin/env python3
"""Gets the night's missing reference answers from the DGX Spark pair (RUN.md, section 5).

    spark.py ship          copies the program and its files to both boxes and gives them their link keys
    spark.py run UNTIL     holds of both boxes until every answer is here or the booking ends (2026-12-27T08:00Z)
    spark.py restore       makes sure that the model servers of both boxes answer
    spark.py add           puts the whole set of answers into refs/more and into MANIFEST

One hold: both GPU locks, both model servers stopped, both halves of the program, the servers back, the locks back.
spark_box.py does it on each box and ends it there by its own clock, whatever happens here.
Every answer comes here as soon as it is written, is checked, and is kept in spark/answers.jsonl.

Exit code: 0 done, 1 something is wrong (it is said what), 75 not now: give the same command again.
"""

import fcntl
import hashlib
import base64
import io
import json
import math
import os
import queue
import re
import shlex
import signal
import subprocess
import sys
import select
import tarfile
import tempfile
import threading
import time
from collections.abc import Iterable
from concurrent.futures import ThreadPoolExecutor
from contextlib import suppress
from datetime import UTC, datetime
from pathlib import Path
from typing import Any, Final

import records
from records import SAME, Row
from spark_box import RESTORE_LIMIT_S, SHIPPED
from stage import read, sha256

HERE: Final = Path(__file__).resolve().parent
FOLDER: Final = HERE / "spark"
KEPT: Final = FOLDER / "answers.jsonl"
MORE: Final = "refs/more/spark-376-600.jsonl"
NOT_NOW: Final = 75
CLOCK_S: Final = 5
STOP_S: Final = 330
SSH: Final = (
    "-o",
    "BatchMode=yes",
    "-o",
    "ConnectTimeout=15",
    "-o",
    "ServerAliveInterval=15",
    "-o",
    "ServerAliveCountMax=4",
)


class EndError(Exception):
    """The hold ends here: `wrong`, `not now` (a box is in use) or `well` (its time is over)."""

    def __init__(self, why: str, how: str = "wrong") -> None:
        """Why."""
        super().__init__(why)
        self.how = how


def say(text: str) -> None:
    """A line with the time, also in spark/log.txt."""
    line = f"{datetime.now(UTC):%m-%d %H:%M:%SZ} {text}"
    print(line, flush=True)
    with suppress(OSError), (FOLDER / "log.txt").open("a", encoding="utf-8") as log:
        log.write(line + "\n")


def replace(path: Path, data: bytes) -> None:
    """Writes a file whole or not at all."""
    fresh = path.with_name(path.name + ".new")
    with fresh.open("wb") as out:
        out.write(data)
        out.flush()
        os.fsync(out.fileno())
    fresh.replace(path)
    directory = os.open(path.parent, os.O_RDONLY | os.O_DIRECTORY)
    try:
        os.fsync(directory)
    finally:
        os.close(directory)


def source(name: str) -> Path:
    """Where a shipped file is in this folder."""
    here = {
        "items.jsonl": FOLDER / "items-376-600.jsonl",
        "ragon-glm53-pair": FOLDER / "ragon-glm53-pair",
    }
    return here.get(name, HERE / name)


class Answers:
    """The answers that are here. A row that is not what was asked, or not what was recorded, gets no place."""

    def __init__(self) -> None:
        """Reads the items, the recorded answers and what is kept."""
        items = [f"{row['id']} high" for row in records.rows(source("items.jsonl"))]
        asked = {job["id"]: job for job in records.rows(HERE / "night.jsonl")}
        self.jobs = {name: asked[name] for name in items}
        recorded = records.rows(HERE / "refs/night.jsonl")
        self.recorded = {f"{row['prompt_id']} {row['effort']}": row for row in recorded}
        self.run, self.stops = recorded[0]["run"], read(HERE / "kit.json")["stop"]
        self.lines: dict[str, tuple[str, Row]] = {}
        self.rejection = FOLDER / "rejected.txt"
        self.wrong = [self.rejection.read_text()] if self.rejection.exists() else []
        if KEPT.exists():
            self.take(KEPT.read_text(encoding="utf-8").splitlines())

    def take(self, lines: Iterable[str]) -> int:
        """Checks and keeps rows; returns how many are new. A cut line is no row: its question is asked again."""
        fresh = 0
        for line in lines:
            try:
                row = json.loads(line)
            except ValueError:
                self.wrong.append("unreadable complete answer row")
                continue
            if faults := records.reference_faults(row, self.jobs, self.run, self.stops):
                self.wrong += faults
                continue
            name = f"{row['prompt_id']} {row['effort']}"
            for before in (self.recorded.get(name), self.lines.get(name, ("", None))[1]):
                if before and any(before[field] != row[field] for field in SAME):
                    self.wrong.append(f"{name}: another answer than before")
                    break
            else:
                fresh += name not in self.lines
                self.lines.setdefault(name, (line, row))
        if self.wrong and not self.rejection.exists():
            replace(self.rejection, self.wrong[0].encode())
        if fresh:
            replace(KEPT, self.data())
        return fresh

    def data(self) -> bytes:
        """Every answer, in the order of the questions."""
        return "".join(self.lines[n][0] + "\n" for n in self.jobs if n in self.lines).encode()

    def left(self) -> int:
        """How many questions have no answer yet."""
        return len(self.jobs) - len(self.lines)


class Line:
    """The open call of one box's hold. What it says goes into the queue of both; None when the call has ended."""

    def __init__(self, pair: "Pair", stage: int, said: queue.Queue, *words: str) -> None:
        """Starts the hold on the box."""
        self.stage, self.queue = stage, said
        self.call = subprocess.Popen(
            pair.words(stage, "hold", str(stage), *words),
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
        )
        self.beat_s = pair.facts["silent_s"] / 6
        self.writing, self.open = threading.Lock(), True
        threading.Thread(target=self._read, daemon=True).start()
        threading.Thread(target=self._beat, daemon=True).start()

    def _read(self) -> None:
        for raw in self.call.stdout:
            with suppress(ValueError):
                self.queue.put((self.stage, json.loads(raw)))
        self.queue.put((self.stage, None))

    def _beat(self) -> None:
        while self.open:
            self.order("beat")
            time.sleep(self.beat_s)

    def order(self, word: str) -> None:
        """One order; a call that has ended takes none, and `_read` says so."""
        with self.writing, suppress(OSError, ValueError):
            os.set_blocking(self.call.stdin.fileno(), False)
            pending = memoryview(word.encode() + b"\n")
            fd, end = self.call.stdin.fileno(), time.monotonic() + 120
            while pending:
                if not select.select([], [fd], [], max(0, end - time.monotonic()))[1]:
                    raise EndError("the box stopped reading its orders")
                pending = pending[os.write(fd, pending) :]

    def close(self) -> None:
        """Ends the box's work. The box reads the end of its input also when the order is lost."""
        self.open = False
        self.order("end")
        with self.writing, suppress(OSError):
            self.call.stdin.close()


class Boxes:
    """Connection details for recovery even if local measurement files are incomplete."""

    def __init__(self) -> None:
        self.facts = read(HERE / "kit.json")["spark"]
        self.boxes = read(HERE / "spark.json")["boxes"]

    def words(self, stage: int, *words: str) -> list[str]:
        """The ssh command for one call of spark_box.py."""
        box = self.boxes[stage]
        return [
            "ssh",
            *SSH,
            box["ssh"],
            box.get("python", "python3"),
            f"{box['folder']}/spark_box.py",
            *words,
        ]

    def restore(self, stages: Iterable[int], until: float, command: str = "restore") -> bool:
        """Makes sure that the model servers answer; asks a box again that cannot be reached."""

        def recover(stage: int) -> bool:
            state: dict[str, Any] = {"state": "not reached"}
            while state["state"] == "not reached":
                try:
                    words = self.words(stage, command, str(int(self.facts["hold_s"])))
                    done = subprocess.run(words, stdin=subprocess.DEVNULL, capture_output=True, text=True,
                                          timeout=self.facts["hold_s"] + RESTORE_LIMIT_S, check=False)  # fmt: skip
                    found = [json.loads(x) for x in done.stdout.splitlines() if x.startswith("{")]
                    state = found[-1] if found else state
                except (subprocess.TimeoutExpired, ValueError):
                    state = {"state": "not reached"}
                if time.time() > until:
                    break
                if state["state"] == "not reached":
                    time.sleep(min(20, self.facts["silent_s"]))
            say(f"stage {stage}: model server {state['state']} {state.get('text', '')}")
            return state["state"] in ("restored", "untouched")

        with ThreadPoolExecutor(max_workers=2) as pool:
            return all(list(pool.map(recover, stages)))


class Pair(Boxes):
    """Both boxes and the answers collected across their holds."""

    def __init__(self) -> None:
        if name := records.broken_seal(HERE):
            raise SystemExit(f"{name} is not the kit's file; nothing was started")
        super().__init__()
        self.answers = Answers()

    def call(self, stage: int, *words: str, limit: float = 60, given: bytes = b"") -> bytes | None:
        """One short call; None when it failed or did not end in time."""
        try:
            done = subprocess.run(
                self.words(stage, *words),
                input=given,
                capture_output=True,
                timeout=limit,
                check=False,
            )
        except subprocess.TimeoutExpired:
            return None
        return done.stdout if done.returncode == 0 else None

    def ship(self) -> int:
        """Install the files under each GPU lock before exchanging public link keys."""
        install = """
            set -eu
            folder=$1; shift
            test ! -e "$folder/hold.json"
            mkdir -p "$folder"
            tmp=$(mktemp -d "$folder/.ship-XXXXXXXX")
            trap 'rm -rf -- "$tmp"' EXIT
            tar -xf - -C "$tmp"
            (cd "$tmp" && sha256sum -c MANIFEST >/dev/null)
            for name in "$@"; do mv -- "$tmp/$name" "$folder/$name"; done
        """
        with tempfile.TemporaryFile() as packet:
            with tarfile.open(fileobj=packet, mode="w", dereference=True) as archive:
                sums = []
                for name in SHIPPED:
                    path = source(name)
                    sums.append(f"{sha256(path)}  {name}\n")
                    archive.add(path, arcname=name, recursive=False)
                data = "".join(sums).encode()
                entry = tarfile.TarInfo("MANIFEST")
                entry.size = len(data)
                archive.addfile(entry, io.BytesIO(data))
            for stage, box in enumerate(self.boxes):
                packet.seek(0)
                command = shlex.join(["bash", "-c", install, "ship", box["folder"], *SHIPPED])
                remote = 'flock -n "$HOME/.ling-gpu.lock" timeout 300 ' + command
                done = subprocess.run(["ssh", *SSH, box["ssh"], remote], stdin=packet, timeout=330, check=False)
                if done.returncode:
                    say(f"stage {stage}: the locked file installation failed")
                    return 1
        keys = [self.call(stage, "key") for stage in (0, 1)]
        if not all(keys) or None in [
            self.call(1 - i, "peer", given=key) for i, key in enumerate(keys)
        ]:
            say("the link keys are not in place")
            return 1
        return self.ready()

    def ready(self) -> int:
        """Whether both boxes hold the kit's files, room and the same time; says what is not so."""
        wanted, faults = {name: sha256(source(name)) for name in SHIPPED}, []
        for stage in (0, 1):
            before = time.time()
            said = self.call(stage, "ready", str(stage))
            if said is None:
                faults.append(f"stage {stage} does not answer")
                continue
            box = json.loads(said)
            faults += [
                f"stage {stage}: {n} is not the kit's file"
                for n, digest in wanted.items()
                if box.get("files", {}).get(n) != digest
            ]
            for good, text in (
                (box["keys"], "no link keys"),
                (box["ckpt"], "no checkpoint"),
                (box["loads"], "the program does not start; is a library missing?"),
                (
                    box["disk_mb"] >= self.facts["disk_mb"],
                    f"only {box['disk_mb']} MB of disk are free",
                ),
                (
                    before - CLOCK_S <= box["time"] <= time.time() + CLOCK_S,
                    "its clock is another one",
                ),
                (not box["stopped"], "a hold left its model server stopped: spark.py restore"),
            ):
                faults += [] if good else [f"stage {stage}: {text}"]
        for fault in faults:
            say(fault)
        return 1 if faults else 0

    def collect(self) -> bool:
        """Takes the rows that box 0 has in its file, also those of a hold whose link was lost."""
        said = self.call(0, "rows", limit=120)
        if said is None:
            return False
        whole = said[: said.rfind(b"\n") + 1].decode(errors="replace")
        self.answers.take(whole.splitlines())
        return True


class Hold:
    """One hold of both boxes."""

    def __init__(self, pair: Pair, until: float) -> None:
        """`until` is the end of the booking."""
        self.pair, self.until, self.facts = pair, until, pair.facts
        self.said: queue.Queue = queue.Queue()
        self.lines: dict[int, Line] = {}
        self.heard: dict[int, float] = {}
        self.back: dict[int, str] = {}

    def next(self, limit: float) -> tuple[int, Row | None] | None:
        """The next word of a box, after its rows and log lines were taken; None after `limit` seconds."""
        try:
            stage, word = self.said.get(timeout=max(0.01, limit))
        except queue.Empty:
            return None
        self.heard[stage] = time.monotonic()
        if word is None:
            return stage, None
        if "row" in word:
            self.pair.answers.take([word["row"]])
        elif "log" in word:
            say(f"  stage {stage}: {word['log']}")
        elif word.get("state") in ("restored", "not restored", "untouched"):
            self.back[stage] = word["state"]
            say(f"stage {stage}: model server {word['state']} {word['text']}")
        return stage, word

    def wait(self, wanted: dict[int, str], limit: float, silent: float = math.inf) -> Row:
        """Waits until each box has said its word. A box whose work ends, or that is silent, ends the hold."""
        began, last, missing = time.monotonic(), {}, dict(wanted)
        self.heard = dict.fromkeys(self.lines, began)
        while missing:
            found, now = self.next(min(1, limit)), time.monotonic()
            if self.pair.answers.wrong:
                raise EndError(f"WRONG {self.pair.answers.wrong[0]}")
            if now - began > limit:
                raise EndError(f"no word in {limit:.0f} s from {missing}")
            if quiet := [stage for stage, at in self.heard.items() if now - at > silent]:
                raise EndError(f"stage {quiet[0]}: silent for {silent} s")
            if found is None:
                continue
            stage, word = found
            if word is None or stage in self.back:
                raise EndError(f"stage {stage}: its call has ended")
            if stage in missing and word.get("state") == missing[stage]:
                last = word
                del missing[stage]
            elif word.get("state") == "ended":
                why = word["why"]
                # `time` may come from stage 1 first: it was locked first.
                how = {"time": "well", "busy": "not now"}.get(why.split(":")[0], "wrong")
                raise EndError(f"stage {stage}: {why}, exit code {word.get('rc')}", how)
        return last

    def work(self) -> None:
        """The steps of the hold; stage 1 is locked first and is ready before stage 0 loads."""
        facts, end = self.facts, self.until
        for stage in (1, 0):
            wait = min(facts["lock_s"][stage], max(1, self.until - time.time() - self.shortest()))
            self.lines[stage] = Line(self.pair, stage, self.said, str(int(wait)), f"{end:.0f}")
            self.wait({stage: "locked"}, wait + 60)
            end = min(end, time.time() + facts["hold_s"])
        # A previous holder may have added rows while this controller waited for the lock.
        if not self.pair.collect() or self.pair.answers.wrong:
            raise EndError("cannot reconcile the current stage 0 answers")
        front = self.lines[0]
        data = self.pair.answers.data()
        front.order("resume-begin")
        for at in range(0, len(data), 32768):
            front.order("resume-row " + base64.b64encode(data[at : at + 32768]).decode("ascii"))
        front.order("resume-end " + hashlib.sha256(data).hexdigest())
        self.wait({0: "resumed"}, 120)
        both = self.lines.values()
        for word, answer, limit in (
            ("free", "free", facts["idle_s"] + STOP_S),
            ("stop", "stopped", STOP_S),
        ):
            for line in both:
                line.order(word)
            self.wait({0: answer, 1: answer}, limit)
        say(
            f"both locks are held, both servers are stopped; {self.pair.answers.left()} answers are left"
        )
        self.lines[1].order("start")
        self.wait({1: "listening"}, facts["listen_s"])
        self.lines[0].order("start")
        said = self.wait({0: "ended"}, math.inf, facts["silent_s"])
        how = f"stage 0: {said['why']}, exit code {said['rc']}"
        if said["why"] != "time" and (said["why"], said["rc"]) not in (("exit", 0), ("exit", 4)):
            raise EndError(how)
        say(f"{how}; {self.pair.answers.left()} answers are left")

    def shortest(self) -> float:
        """The time below which a hold gives nothing: the way there and back and a few answers."""
        return (
            self.facts["restore_s"] + 2 * self.facts["load_s"] + 5 * self.facts["last_question_s"]
        )

    def run(self) -> tuple[bool, str]:
        """The whole hold; whether the servers answer, and whether it went well, went wrong or could not be."""
        how = "well"
        try:
            self.work()
        except EndError as why:
            say(f"the hold ends: {why}")
            how = why.how
        finally:
            for line in self.lines.values():
                line.close()
            end, gone = time.monotonic() + self.facts["restore_s"], set()
            while self.lines.keys() - self.back.keys() - gone and time.monotonic() < end:
                found = self.next(1)
                gone |= {found[0]} if found and found[1] is None else set()
            for line in self.lines.values():
                line.call.kill()
            unsure = self.lines.keys() - self.back.keys()
            back = (
                self.pair.restore(unsure, time.time() + RESTORE_LIMIT_S, "verify")
                and "not restored" not in self.back.values()
            )
        return back, how


def booking_end(text: str) -> float:
    """The end of the booking as seconds since 1970; only a time in UTC is taken."""
    if not re.fullmatch(r"\d{4}-\d\d-\d\dT\d\d:\d\d(:\d\d)?Z", text):
        raise SystemExit("UNTIL is a time like 2026-12-27T08:00Z; nothing was started")
    return datetime.fromisoformat(text).timestamp()


def run(pair: Pair, until: float) -> int:
    """Holds with the lane's pause between them. Two holds in a row that failed or gave nothing end it."""
    failed = 0
    while True:
        if pair.ready() or not pair.collect():
            return 1
        if pair.answers.wrong:
            say(f"WRONG {pair.answers.wrong[0]}")
            return 1
        before = pair.answers.left()
        if not before:
            say(f"every answer is here; spark.py add puts them into {MORE}")
            return 0
        hold = Hold(pair, until)
        if until - time.time() < hold.shortest():
            say(f"the booking has no room for a hold; {before} answers are left")
            return NOT_NOW
        back, how = hold.run()
        pair.collect()
        say(f"{before - pair.answers.left()} new answers, {pair.answers.left()} left")
        if not back:
            say("A MODEL SERVER IS NOT BACK: spark.py restore")
            return 1
        if pair.answers.wrong:
            say(f"WRONG {pair.answers.wrong[0]}")
            return 1
        if how != "not now":
            failed = 0 if how == "well" and pair.answers.left() < before else failed + 1
        if failed == 2:
            say("two holds in a row failed or gave nothing; look at spark/log.txt")
            return 1
        if pair.answers.left():
            time.sleep(pair.facts["pause_s"])


def add(pair: Pair) -> int:
    """The file that verdict.py reads, and its line in MANIFEST."""
    if pair.answers.left() or pair.answers.wrong:
        say(
            f"{pair.answers.left()} answers are left, {len(pair.answers.wrong)} are wrong; nothing was added"
        )
        return 1
    path, manifest = HERE / MORE, HERE / "MANIFEST"
    path.parent.mkdir(exist_ok=True)
    if path.exists():
        if path.read_bytes() != pair.answers.data():
            say("the sealed reference differs from these answers")
            return 1
        return 0
    data = pair.answers.data()
    before = manifest.read_bytes()
    after = before.rstrip(b"\n") + f"\n{hashlib.sha256(data).hexdigest()}  {MORE}\n".encode()
    journal = FOLDER / "install.json"
    replace(journal, json.dumps([sha256(manifest), hashlib.sha256(after).hexdigest(),
                                 hashlib.sha256(data).hexdigest()]).encode())
    replace(path, data)
    replace(manifest, after)
    journal.unlink()
    say(f"{MORE} sha256 {sha256(path)}, MANIFEST sha256 {sha256(manifest)}")
    return 0


def resume_install() -> None:
    """Finish the exact manifest update recorded before publishing a new reference."""
    journal = FOLDER / "install.json"
    if not journal.exists():
        return
    old, new, content = read(journal)
    manifest, target = HERE / "MANIFEST", HERE / MORE
    if sha256(manifest) == new and sha256(target) == content:
        journal.unlink()
        return
    if sha256(manifest) != old:
        raise SystemExit("manifest changed during reference installation")
    if target.exists():
        if sha256(target) != content:
            raise SystemExit("reference changed during installation")
        after = manifest.read_bytes().rstrip(b"\n") + f"\n{content}  {MORE}\n".encode()
        if hashlib.sha256(after).hexdigest() != new:
            raise SystemExit("inconsistent reference installation record")
        replace(manifest, after)
    journal.unlink()


def end_once(*_: object) -> None:
    """The first signal ends the hold in order; a second one does not disturb that."""
    for sign in (signal.SIGTERM, signal.SIGINT, signal.SIGHUP):
        signal.signal(sign, signal.SIG_IGN)
    sys.exit(143)


def main(argv: list[str]) -> int:
    """Runs one command."""
    for sign in (signal.SIGTERM, signal.SIGINT, signal.SIGHUP):
        signal.signal(sign, end_once)
    if argv == ["restore"]:
        return 0 if Boxes().restore((0, 1), time.time() + RESTORE_LIMIT_S) else 1
    with (FOLDER / "controller.lock").open("a") as controller:
        try:
            fcntl.flock(controller, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            say("another controller is writing this kit")
            return NOT_NOW
        match argv:
            case ["ship"]:
                return Pair().ship()
            case ["run", until]:
                return run(Pair(), booking_end(until))
            case ["add"]:
                resume_install()
                return add(Pair())
    print(__doc__)
    return 2


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
