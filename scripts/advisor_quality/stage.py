#!/usr/bin/env python3
"""One box of the packed pair during a block of the quality run (RULE.md). run.py calls it over ssh.

    stage.py lock STAGE LABEL      takes the box's lane lock
    stage.py unlock STAGE LABEL    gives it back, only if LABEL took it
    stage.py pack STAGE TAG        hashes every file of the half against the manifest
    stage.py run STAGE BLOCK       runs the program as BLOCK.order.json says, writes the records and their list
    stage.py stop STAGE BLOCK      ends stage 1's block
    stage.py mark STAGE BLOCK      says the hash of a block's list again; lists what a killed block left

It stands alone (Python 3.11, no packages) beside boxes.json, kit.json and the job files.
"""

import hashlib
import json
import os
import queue
import subprocess
import sys
import threading
import time
from collections.abc import Callable
from concurrent.futures import ThreadPoolExecutor
from contextlib import suppress
from pathlib import Path
from typing import Any, Final

HERE: Final = Path(__file__).resolve().parent
RECORDS: Final = HERE / "records"
REFUSED: Final = 75
CLOSING_S: Final = 60
QUIET_S: Final = 30


def sha256(path: Path) -> str:
    """The hash of a file, or an empty text when it is not there."""
    if not path.is_file():
        return ""
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def told(path: Path) -> list[Any]:
    """Bytes, lines and hash of a record file."""
    data = path.read_bytes() if path.is_file() else b""
    return [len(data), data.count(b"\n"), hashlib.sha256(data).hexdigest()]


def read(path: Path) -> Any:
    """A JSON file."""
    return json.loads(path.read_text(encoding="utf-8"))


def ids_sha256(ids: list[int]) -> str:
    """The hash that the reference rows give for a prompt."""
    return hashlib.sha256(json.dumps(ids).encode()).hexdigest()


def command(kit: dict[str, Any], boxes: dict[str, Any], stage: int) -> list[str]:
    """The one command of a stage (docs/advisor-packed-windows.md of the engine, "The pair in service").

    The program is started directly: its launcher would stay between, and ending that leaves the program running.
    """
    box = boxes["boxes"][stage]
    return [
        box["engine"], "--mode", "serve" if stage else "drive", "--stage", str(stage), "--stage-cuts", "24",
        "--manifest-sha256", kit["pack"], "--ckpt", box["pack"], "--listen" if stage else "--peer", boxes["address"],
        "--link-key", box["key"], "--link-peers", box["peers"],
    ]  # fmt: skip


def assigned(pack: Path, stage: int) -> list[dict[str, Any]]:
    """The manifest's entries of this half: its own and those of both."""
    return [e for e in read(pack / "manifest.json")["files"] if e["half"] in (stage, None)]


def stat(pack: Path, stage: int) -> str:
    """One hash over name, size and time of every file of the half; empty when one is missing."""
    try:
        names = ["manifest.json", *sorted(e["name"] for e in assigned(pack, stage))]
        found = [(n, (s := (pack / n).stat()).st_size, s.st_mtime_ns) for n in names]
    except (OSError, ValueError, KeyError):
        return ""
    return hashlib.sha256(json.dumps(found).encode()).hexdigest()


class Block:
    """One start of the program on this box, with everything it said and when."""

    def __init__(self, stage: int, name: str) -> None:
        """The order has block, run, hold, set, ask (names of questions), and load_s, ask_s, end_s from now."""
        order = read(HERE / f"{name}.order.json")
        self.kit, self.boxes = read(HERE / "kit.json"), read(HERE / "boxes.json")
        self.stage, self.order, self.box = stage, order, self.boxes["boxes"][stage]
        self.folder = RECORDS / order["block"] / str(stage)
        self.folder.mkdir(parents=True)
        self.lines = (self.folder / "lines.jsonl").open("w", encoding="utf-8", newline="\n")
        self.began, self.said, self.writing = time.monotonic(), queue.Queue(), threading.Lock()
        self.loaded: float | None = None
        self.silent = False

    def now(self) -> float:
        """Seconds since the block began on this box."""
        return round(time.monotonic() - self.began, 3)

    def keep(self, **what: Any) -> None:
        """Writes one record line."""
        with self.writing:
            self.lines.write(json.dumps({"t": self.now(), **what}) + "\n")
            self.lines.flush()

    def _listen(self) -> None:
        for raw in self.program.stdout:
            try:
                line = json.loads(raw)
                self.keep(said=line)
            except ValueError:
                line = {"error": "not JSON"}
                self.keep(other=raw.decode(errors="replace"))
            self.said.put(line)
        self.silent = True
        self.said.put(None)

    def _sample(self) -> None:
        with (self.folder / "memory.jsonl").open("w", encoding="utf-8", newline="\n") as out:
            for raw in self.sampler.stdout:
                if text := raw.decode(errors="replace").strip():
                    out.write(json.dumps({"t": self.now(), "row": text}) + "\n")

    def wait(self, wanted: Callable[[dict], bool], until: float) -> dict[str, Any] | None:
        """The first line that is wanted; none when the time is up or the program has ended."""
        while (left := until - self.now()) > 0:
            try:
                line = self.said.get(timeout=left)
            except queue.Empty:
                return None
            if line is None:
                return None
            if line.get("state") == "loaded":
                self.loaded = self.now()
            if wanted(line):
                return line
        return None

    def tell(self, job: bytes) -> None:
        """Gives the program one question."""
        self.program.stdin.write(job + b"\n")
        self.program.stdin.flush()

    def ask(self) -> str:
        """Asks what the order lists until the time for questions is over; says how it ended."""
        text = (HERE / f"{self.order['set']}.jsonl").read_bytes().splitlines()
        jobs = {json.loads(line)["id"]: line for line in text}
        if not self.wait(lambda line: line.get("state") == "up", self.order["load_s"]):
            return "no link"
        for name in self.order["ask"]:
            if self.now() >= self.order["ask_s"]:
                return "time"
            self.keep(ask=name, prompt_sha256=ids_sha256(json.loads(jobs[name])["tokens"]))
            self.tell(jobs[name])
            answer = self.wait(lambda line: "id" in line or "error" in line, self.order["end_s"])
            if answer is None:
                return "died" if self.silent else "cut"
            if "error" in answer:
                return "error"
        return "done"

    def serve(self) -> str:
        """Holds stage 1 until run.py says stop."""
        while self.now() < self.order["end_s"] + CLOSING_S:
            if (RECORDS / f"{self.order['block']}.stop").exists():
                return "done"
            if self.program.poll() is not None:
                return "died"
            time.sleep(0.2)
        return "time"

    def _started(self) -> str:
        ready = "listening" if self.stage else "loaded"
        if self.wait(lambda line: line.get("state") == ready, self.order["load_s"]):
            return self.serve() if self.stage else self.ask()
        try:
            code = self.program.wait(1)
        except subprocess.TimeoutExpired:
            return "load not seen"
        return "refused" if code == REFUSED and self.loaded is None else "died"

    def _end(self, how: str) -> int:
        """Closes the program's input, which ends it; one that does not end is killed."""
        if how in ("cut", "load not seen"):
            self.program.kill()
        with suppress(OSError):  # it may have ended already
            self.program.stdin.close()
        try:
            return self.program.wait(CLOSING_S)
        except subprocess.TimeoutExpired:
            self.program.kill()
            return self.program.wait()

    def run(self) -> str:
        """The whole block; returns the hash of the list of its records."""
        pack, engine = Path(self.box["pack"]), Path(self.box["engine"])

        def identity() -> dict[str, str]:
            return {
                "program": sha256(engine),
                "pin": sha256(pack / "manifest.json"),
                "stat": stat(pack, self.stage),
            }

        before, argv = identity(), command(self.kit, self.boxes, self.stage)
        path = os.pathsep.join([*self.box["path"], os.environ["PATH"]])
        env = {**os.environ, "RAGON_ADVISOR_WINDOWS_PAIR": "1", "PATH": path}
        self.sampler = subprocess.Popen(
            self.box["sampler"], stdout=subprocess.PIPE, stdin=subprocess.DEVNULL, env=env
        )
        sampling = threading.Thread(target=self._sample)
        sampling.start()
        with (self.folder / "program.log").open("wb") as log:
            self.program = subprocess.Popen(
                argv,
                stdin=subprocess.PIPE,
                stdout=subprocess.PIPE,
                stderr=log,
                env=env,
                cwd=self.folder,
            )
            self.keep(started=argv)
            listening = threading.Thread(target=self._listen)
            listening.start()
            try:
                how = self._started()
            except OSError:
                how = "died"  # its input is gone
            code = self._end(how)
            listening.join()
        ended = self.now()
        time.sleep(self.kit["sample_s"])
        self.sampler.kill()
        self.sampler.wait()
        sampling.join()
        self.lines.close()
        facts = {
            "how": how,
            "rc": code,
            "loaded_s": self.loaded,
            "ended_s": ended,
            "before": before,
        }
        return write_list(self.stage, self.order, **facts, after=identity())


def write_list(stage: int, order: dict[str, Any], **facts: Any) -> str:
    """Writes the one list of a block's record files on this box and returns its hash."""
    folder = RECORDS / order["block"] / str(stage)
    files = {p.name: told(p) for p in sorted(folder.iterdir())}
    mark = {k: order[k] for k in ("block", "run", "hold", "set")} | {
        "stage": stage,
        **facts,
        "files": files,
    }
    (folder / "list.json").write_text(json.dumps(mark) + "\n", encoding="utf-8", newline="\n")
    return sha256(folder / "list.json")


def mark(stage: int, name: str) -> str:
    """The hash of the block's list. A block that was killed has none: what it left is listed as broken."""
    folder = RECORDS / name / str(stage)
    if (folder / "list.json").exists():
        return sha256(folder / "list.json")
    folder.mkdir(parents=True, exist_ok=True)
    if any(time.time() - p.stat().st_mtime < QUIET_S for p in folder.iterdir()):
        print("the block is still writing")
        return ""
    return write_list(stage, read(HERE / f"{name}.order.json"), how="broken")


def check_pack(stage: int, tag: str) -> str:
    """Hashes the whole half and writes what is wrong with it; returns the hash of that record."""
    kit, box = read(HERE / "kit.json"), read(HERE / "boxes.json")["boxes"][stage]
    pack, folder = Path(box["pack"]), RECORDS / f"pack-{tag}" / str(stage)
    folder.mkdir(parents=True)
    before, pin = stat(pack, stage), sha256(pack / "manifest.json")
    files = assigned(pack, stage) if pin == kit["pack"] else []
    with ThreadPoolExecutor(4) as pool:
        sums = pool.map(lambda e: sha256(pack / e["name"]), files)
        bad = [e["name"] for e, found in zip(files, sums, strict=True) if found != e["sha256"]]
    record = {"tag": tag, "stage": stage, "pin": pin, "files": len(files), "bad": bad, "stat": before,
              "stat_after": stat(pack, stage)}  # fmt: skip
    (folder / "pack.json").write_text(json.dumps(record) + "\n", encoding="utf-8", newline="\n")
    return sha256(folder / "pack.json")


def lock(stage: int, label: str) -> int:
    """Takes the lane lock, a folder that only one can make."""
    folder = Path(read(HERE / "boxes.json")["boxes"][stage]["lock"])
    try:
        folder.mkdir()
    except FileExistsError:
        print("the box is taken")
        return REFUSED
    (folder / "label.txt").write_text(label, encoding="utf-8")
    return 0


def unlock(stage: int, label: str) -> int:
    """Gives the lane lock back; the lock of another label stays."""
    folder = Path(read(HERE / "boxes.json")["boxes"][stage]["lock"])
    mine = folder / "label.txt"
    if not mine.is_file() or mine.read_text(encoding="utf-8") != label:
        print("not our lock; it stays")
        return 1
    mine.unlink()
    folder.rmdir()
    return 0


def main(argv: list[str]) -> int:
    """Runs one command. The last line of pack, run and mark is `list SHA256`."""
    what, stage, name = argv[0], int(argv[1]), argv[2]
    if what in ("lock", "unlock"):
        return (lock if what == "lock" else unlock)(stage, name)
    if what == "stop":
        (RECORDS / f"{name}.stop").touch()
        return 0
    made = {
        "pack": lambda: check_pack(stage, name),
        "run": lambda: Block(stage, name).run(),
        "mark": lambda: mark(stage, name),
    }[what]()
    print(f"list {made}", flush=True)
    return 0 if made else 1


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
