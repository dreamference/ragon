#!/usr/bin/env python3
"""Drives the quality run of the packed pair from the controlling host (RULE.md, RUN.md): blocks of one hold each.

    run.py ship                    copies the kit's files to both boxes
    run.py pack before|after...    hashes both halves, in one hold
    run.py block NAME gate|night   one block: both locks, the pair, its questions, the records
    run.py loop gate|night         blocks until all is answered, the night's window ends or two in a row fail
    run.py fetch NAME              copies the records of a block or of pack-TAG again, and ends a block that was killed
    run.py unlock NAME             gives the locks of a killed run back
    run.py mend                    sets a cut last line of the ledger aside; every other command does it too

Exit code: 0 done, 1 something failed, 75 not now (a box is taken, or the window is over).
"""

import json
import math
import os
import re
import shutil
import signal
import subprocess
import sys
import time
import uuid
from contextlib import suppress
from datetime import UTC, datetime, timedelta
from pathlib import Path
from typing import Any, Final

import records
from stage import CLOSING_S, REFUSED, read, sha256

HERE: Final = Path(__file__).resolve().parent
RECORDS: Final = HERE / "records"
UNLOCK_S: Final = 60
SHIPPED: Final = ("stage.py", "lease.py", "kit.json", "boxes.json", "gate.jsonl", "night.jsonl")


class NotNowError(Exception):
    """Nothing was started; the same command can be given later."""


def say(text: str) -> None:
    """A line with the time."""
    print(f"{datetime.now(UTC):%H:%M:%SZ} {text}", flush=True)


class Pair:
    """The two boxes, over ssh."""

    def __init__(self) -> None:
        """Checks the kit's own files first."""
        if name := records.broken_seal(HERE):
            raise SystemExit(f"{name} is not the kit's file; nothing was started")
        self.kit, self.boxes = read(HERE / "kit.json"), read(HERE / "boxes.json")
        self.deadline = math.inf
        if torn := records.mend_ledger(HERE):
            say(f"the ledger's last line was cut and is in ledger.torn now: {torn[:80]!r}")

    def within(self, limit: float) -> float:
        """`limit`, or what the hold has left if that is less; every call and copy is bounded by it."""
        return max(1, min(limit, self.deadline - time.monotonic()))

    def words(self, stage: int, *words: str) -> list[str]:
        """The ssh command for one call of stage.py."""
        box = self.boxes["boxes"][stage]
        script = f"{box['folder']}/stage.py"
        return ["ssh", "-o", "BatchMode=yes", "-o", "ServerAliveInterval=15", box["ssh"], box["python"], script,
                words[0], str(stage), *words[1:]]  # fmt: skip

    def call(self, stage: int, *words: str, limit: float = 120) -> subprocess.CompletedProcess:
        """One call; a box that does not answer in time counts as failed."""
        try:
            return subprocess.run(
                self.words(stage, *words),
                stdin=subprocess.DEVNULL,
                capture_output=True,
                text=True,
                timeout=self.within(limit),
            )
        except subprocess.TimeoutExpired as late:
            return subprocess.CompletedProcess(late.cmd, 124, "", "no answer in time")

    def copy(self, stage: int, names: list[str], limit: float = 600) -> bool:
        """Copies files of this folder to a box and says whether all arrived in time."""
        box = self.boxes["boxes"][stage]
        return self._scp(limit, *(str(HERE / n) for n in names), f"{box['ssh']}:{box['folder']}/")

    def _scp(self, limit: float, *words: str) -> bool:
        argv = ["scp", "-q", "-o", "BatchMode=yes", *words]
        try:
            return subprocess.run(argv, check=False, timeout=self.within(limit)).returncode == 0
        except subprocess.TimeoutExpired:
            return False

    def fetch(self, name: str) -> bool:
        """Copies the records of a block again and says whether they are whole. A copy that fails replaces nothing."""
        lines = [line for line in records.ledger(HERE) if line["block"] == name]
        if not lines:
            say(f"{name}: nothing was started")
            return False
        target, fresh = RECORDS / name, RECORDS / ".copy"
        target.mkdir(parents=True, exist_ok=True)
        for stage, box in enumerate(self.boxes["boxes"]):
            shutil.rmtree(fresh, ignore_errors=True)
            fresh.mkdir()
            source = f"{box['ssh']}:{box['folder']}/records/{name}/{stage}"
            if self._scp(600, "-r", source, f"{fresh}/"):
                shutil.rmtree(target / str(stage), ignore_errors=True)
                (fresh / str(stage)).rename(target / str(stage))
        shutil.rmtree(fresh, ignore_errors=True)
        ends = [line for line in lines if line["what"] in ("end", "pack")]
        missing = records.missing(HERE, ends[-1]) if ends else ["its end is not in the ledger"]
        for text in missing:
            say(f"{name}: did not arrive whole: {text}")
        return not missing

    def close(self, name: str) -> None:
        """Gives a block an end in the ledger, or the lists that its end lacks."""
        lines = [line for line in records.ledger(HERE) if line["block"] == name]
        if not lines or lines[0]["what"] != "start":
            return
        had = [line["lists"] for line in lines if line["what"] == "end"]
        lists = had[-1] if had else [None, None]
        if None in lists:
            lists = [
                have or last_line(self.call(i, "mark", name, lines[0]["hold"]).stdout)
                for i, have in enumerate(lists)
            ]
            self.write(
                "end", **{k: lines[0][k] for k in ("block", "run", "hold", "set")}, lists=lists
            )

    @staticmethod
    def write(what: str, **more: Any) -> None:
        """Adds one line to the ledger."""
        RECORDS.mkdir(exist_ok=True)
        now = datetime.now(UTC).isoformat(timespec="seconds")
        with (RECORDS / "ledger.jsonl").open("a", encoding="utf-8") as ledger:
            ledger.write(json.dumps({"what": what, "at": now, **more}) + "\n")
            ledger.flush()
            os.fsync(ledger.fileno())


class Hold:
    """Both lane locks for one block; they go back however the block ends.

    `hold_s` runs from the first lock. The last UNLOCK_S of it are for giving the locks back; everything else ends
    before. Each box measures the same time by itself (stage.py) and gives its own lock back when its work is done.
    """

    def __init__(self, pair: Pair, name: str) -> None:
        """`name` goes into the label, so that nobody else's lock is ever removed."""
        self.pair, self.label, self.held = pair, f"{pair.kit['label']}-{name}", []
        if not re.fullmatch(r"[a-z0-9-]{1,40}", name):
            raise SystemExit("invalid hold name")
        self.journal = HERE / ".leases" / name
        self.token = uuid.uuid4().hex

    def __enter__(self) -> "Hold":
        """Takes stage 1's lock, then stage 0's; without both, neither."""
        (self.journal / self.token).mkdir(parents=True)
        for directory in (self.journal, self.journal.parent, HERE):
            fd = os.open(directory, os.O_RDONLY)
            try:
                os.fsync(fd)
            finally:
                os.close(fd)
        since = time.monotonic()
        self.pair.deadline = since + self.pair.kit["hold_s"] - UNLOCK_S
        expires = time.time() + self.pair.kit["hold_s"]
        for stage in (1, 0):
            done = self.pair.call(stage, "lock", self.label, self.token, str(expires))
            if done.returncode != REFUSED:
                self.held.append(stage)  # also when it did not answer: the lock may be there
            if done.returncode:
                self.__exit__()
                raise NotNowError(f"stage {stage}: {(done.stdout + done.stderr).strip()[-200:]}")
        return self

    def start(self, stage: int, what: str, name: str) -> subprocess.Popen:
        """Ask the owner of this acquisition to start its worker."""
        words = self.pair.words(stage, what, name, self.token)
        return subprocess.Popen(words, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, text=True)

    def release(self) -> bool:
        """Cancel only the acquisition recorded here. Keep its identity while a reply is missing."""
        self.pair.deadline = math.inf
        complete = True
        for stage in self.held:
            done = self.pair.call(stage, "unlock", self.label, self.token, limit=UNLOCK_S / 2)
            if done.returncode:
                complete = False
                say(
                    f"stage {stage}: release was not confirmed: {(done.stdout + done.stderr).strip()[-200:]}"
                )
        if complete:
            with suppress(FileNotFoundError):
                (self.journal / self.token).rmdir()
        self.held = []
        return complete

    def recover(self) -> bool:
        """Recover exactly the acquisition identities previously recorded by this kit."""
        tokens = [
            p.name
            for p in self.journal.glob("*")
            if p.is_dir() and re.fullmatch("[0-9a-f]{32}", p.name)
        ]
        if not tokens:
            say("this folder has no recorded acquisition for that hold")
            return False
        complete = True
        for self.token in tokens:
            self.held = [0, 1]
            complete = self.release() and complete
        return complete

    def __exit__(self, *_: object) -> None:
        self.release()


def window_left(kit: dict[str, Any], now: datetime) -> float:
    """Seconds until the night's window ends; 0 outside it. Equal ends mean the whole day."""
    first, last = (datetime.strptime(t, "%H:%M").time() for t in kit["window"])
    if first == last:
        return 86400
    start = now.replace(hour=first.hour, minute=first.minute, second=0, microsecond=0)
    end = now.replace(hour=last.hour, minute=last.minute, second=0, microsecond=0)
    if end < start:
        start, end = (
            (start - timedelta(days=1), end) if now < end else (start, end + timedelta(days=1))
        )
    return (end - now).total_seconds() if start <= now < end else 0


def new_name(name: str) -> None:
    """Refuses a name that a block or a reading has had."""
    used = {line["block"] for line in records.ledger(HERE)}
    if not re.fullmatch(r"[a-z0-9-]{1,40}", name) or name in used or (RECORDS / name).exists():
        raise SystemExit(f"{name}: used before, or not a name; nothing was started")


def last_line(text: str) -> str | None:
    """The hash in the last line `list SHA256`."""
    found = re.findall(r"^list ([0-9a-f]{64})$", text, re.MULTILINE)
    return found[-1] if found else None


def pack(pair: Pair, tag: str) -> int:
    """Hashes both halves; reading a half takes minutes, so both boxes read at once."""
    name = f"pack-{tag}"
    with Hold(pair, name) as hold:
        new_name(name)
        pair.write("pack-attempt", block=name)
        both = [hold.start(i, "pack", tag) for i in (0, 1)]
        lists = [last_line(said) for said in outputs(pair, both)]
    if None in lists:
        say(f"{name}: a box gave no reading in the time of the hold; read again with another tag")
        return 1
    pair.write("pack", block=name, lists=lists)
    if not pair.fetch(name):
        return 1
    readings = [read(RECORDS / name / str(i) / "pack.json") for i in (0, 1)]
    faults = records.pack_faults({"block": name}, readings, pair.kit["pack"])
    for fault in faults:
        say(fault)
    return 1 if faults else 0


def outputs(pair: Pair, both: list[subprocess.Popen]) -> list[str]:
    """What two calls said before the hold's time was over; one that has not ended then is killed."""
    said = ["", ""]
    try:
        for i, one in enumerate(both):
            with suppress(subprocess.TimeoutExpired):
                said[i] = one.communicate(timeout=pair.within(math.inf))[0]
    finally:
        for one in both:
            one.kill()
    return said


def block(pair: Pair, name: str, which: str) -> int:
    """One block; its answers count only by what records.py finds in them."""
    kit = pair.kit
    new_name(name)
    if why := records.not_ready(HERE, which):
        raise SystemExit(f"{why}; nothing was started")
    if window_left(kit, datetime.now(UTC)) < kit["hold_s"]:
        raise NotNowError("the window has no room for a whole hold")
    ask = records.left(HERE, which)
    if not ask:
        say(f"{which}: every question has its answer")
        return 0
    with Hold(pair, name) as hold:
        ids = {"block": name, "run": uuid.uuid4().hex, "hold": hold.token, "set": which}
        path = HERE / f"{name}.{hold.token}.order.json"
        path.write_text(json.dumps({**ids, "ask": ask}), encoding="utf-8")
        arrived = all([pair.copy(stage, [path.name]) for stage in (0, 1)])
        path.unlink()
        if not arrived:
            raise NotNowError("the order did not reach both boxes")
        pair.write("start", **ids, asked=len(ask), boxes=sha256(HERE / "boxes.json"))
        say(f"{name}: both locks are held; {len(ask)} questions are left")
        # Both halves load at the same time: stage 0 needs the other one only for its first question.
        both = [hold.start(i, "run", name) for i in (0, 1)]
        said = ["", ""]
        try:
            said[0] = both[0].communicate(timeout=pair.within(math.inf))[0]
            pair.call(1, "stop", name, hold.token)
            said[1] = both[1].communicate(timeout=pair.within(2 * CLOSING_S))[0]
        except subprocess.TimeoutExpired:
            say(f"{name}: a stage does not end")
        finally:
            for one in both:
                one.kill()
        lists = [
            last_line(text) or last_line(pair.call(i, "mark", name, hold.token).stdout)
            for i, text in enumerate(said)
        ]
        pair.write("end", **ids, lists=lists)
    whole = pair.fetch(name)
    found = records.load(HERE, which)
    say(f"{name}: {len(found.answers)} of {len(found.jobs)} answers are here; {found.how(name)}")
    return 0 if whole and not found.wrong else 1


def loop(pair: Pair, which: str) -> int:
    """Blocks with the lane's pause between them."""
    failed = 0
    while records.left(HERE, which):
        number = 1 + sum(
            line["what"] == "start" and line["set"] == which for line in records.ledger(HERE)
        )
        before = len(records.load(HERE, which).answers)
        code = block(pair, f"{which}-{number}", which)
        if records.load(HERE, which).wrong:
            say("the records have a fault; verdict.py names it")
            return 1
        failed = 0 if code == 0 and len(records.load(HERE, which).answers) > before else failed + 1
        if failed == 2:
            say("two blocks in a row gave nothing or failed; look at the records")
            return 1
        time.sleep(pair.kit["pause_s"])
    say(f"{which}: every question has its answer")
    return 0


def main(argv: list[str]) -> int:
    """Runs one command."""
    signal.signal(signal.SIGTERM, lambda *_: sys.exit(143))  # so that the locks go back
    os.chdir(HERE)
    pair = Pair()
    try:
        match argv:
            case ["ship"]:
                for stage in (0, 1):
                    if not pair.copy(stage, list(SHIPPED)):
                        say(f"stage {stage}: the files did not arrive")
                        return 1
                return 0
            case ["pack", tag]:
                return pack(pair, tag)
            case ["block", name, ("gate" | "night") as which]:
                return block(pair, name, which)
            case ["loop", ("gate" | "night") as which]:
                return loop(pair, which)
            case ["fetch", name]:
                pair.close(name)
                return 0 if pair.fetch(name) else 1
            case ["mend"]:
                return 0
            case ["unlock", name]:
                return 0 if Hold(pair, name).recover() else 1
    except records.LedgerError as why:
        say(f"{why}; nothing was started")
        return 1
    except NotNowError as why:
        say(f"not now: {why}")
        return REFUSED
    print(__doc__)
    return 2


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
