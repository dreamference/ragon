#!/usr/bin/env python3
"""One DGX Spark of the pair that gives the missing reference answers (RUN.md, section 5). spark.py calls it over ssh.

    spark_box.py ready STAGE               what is in the folder, as one line
    spark_box.py key | peer                makes and prints this box's link key; keeps the other box's from the input
    spark_box.py rows                      the answers' file as it is
    spark_box.py hold STAGE WAIT UNTIL     one hold of the GPU lock; its orders come line by line on the input
    spark_box.py restore WAIT              after a hold that was killed: brings the model server back

The box's independent recovery owner holds the GPU lock, watches its guard and worker, and
reaps their workload process group before restoring its model server. Loss of the guard,
worker, input, heartbeat or deadline ends the hold.

It stands alone (Python 3.11, no packages) beside prod.sh and the files of SHIPPED.
"""

import base64
import ctypes
import fcntl
import hashlib
import json
import os
import re
import select
import signal
import subprocess
import sys
import tempfile
import time
from collections.abc import Callable
from contextlib import suppress
from pathlib import Path
from typing import Any, Final

HERE: Final = Path(__file__).resolve().parent
LOCK: Final = Path.home() / ".ling-gpu.lock"
PROGRAM: Final = HERE / "ragon-glm53-pair"
PROD: Final = HERE / "prod.sh"
ANSWERS: Final = HERE / "answers.jsonl"
STOPPED: Final = (
    HERE / "hold.json"
)  # there from before the model server is stopped until it answers again
SPARE: Final = HERE / "spare"
SHIPPED: Final = (
    "spark_box.py",
    PROD.name,
    "kit.json",
    "spark.json",
    "items.jsonl",
    "tokenizer.json",
    PROGRAM.name,
)
LAYERS: Final = ("0-23", "24-44")
SPARE_BYTES: Final = 32 << 20
LATE_S: Final = 20
USAGE: Final = 64  # the exit code of the program without options
RESTORE_LIMIT_S: Final = 2400
ANSWERED: Final = re.compile(r"^(\S+) (\S+): \d+ prompt tokens, \d+ generated ")


class GoneError(Exception):
    """spark.py does not read any more."""


def tell(seconds: float = 20, **what: Any) -> None:
    """One line to spark.py. A link that takes nothing for `seconds` is gone; nobody waits for it."""
    data = b"\n" + json.dumps(what).encode() + b"\n"
    os.set_blocking(1, False)
    end = time.monotonic() + seconds
    while data:
        if not select.select([], [1], [], max(0, end - time.monotonic()))[1]:
            raise GoneError
        try:
            data = data[os.write(1, data) :]
        except BlockingIOError:
            continue
        except OSError as error:
            raise GoneError from error


def prod(what: str, limit: float | None = 300, group: int = 0) -> tuple[bool, str]:
    """Run prod.sh in its workload group and return the outcome and reported facts."""
    try:
        call = subprocess.Popen(["bash", str(PROD), what], stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                                stderr=subprocess.STDOUT, text=True, process_group=group)  # fmt: skip
        said = call.communicate(timeout=limit)[0]
    except subprocess.TimeoutExpired:
        with suppress(ProcessLookupError):
            os.killpg(group or call.pid, signal.SIGKILL)
        call.wait()
        return False, f"prod.sh {what}: timed out"
    except OSError as error:
        return False, f"prod.sh {what}: {error}"
    return call.returncode == 0, " / ".join(said.split("\n")).strip(" /")


def finish(group: int | None = None) -> bool:
    """End this hold's private group before restoring its service under the GPU lock."""
    for sign in (signal.SIGTERM, signal.SIGINT):
        signal.signal(sign, signal.SIG_IGN)
    # Serialize teardown with the service stop, including a stop whose worker died.
    with (HERE / ".stop.lock").open("a") as barrier:
        fcntl.flock(barrier, fcntl.LOCK_EX)
        if group is not None:
            with suppress(ProcessLookupError):
                os.killpg(group, signal.SIGKILL)
    SPARE.unlink(missing_ok=True)  # so that prod.sh can write its facts on a full disk
    if not STOPPED.exists():
        state, text = "untouched", ""
    else:
        good, text = prod("restore", RESTORE_LIMIT_S)
        state = "restored" if good else "not restored"
        if good:
            STOPPED.unlink()
    with suppress(GoneError):
        tell(5, state=state, text=text)
    return state != "not restored"


def available_mb() -> int:
    """The memory that the program's own check counts."""
    found = re.search(r"^MemAvailable: +(\d+)", Path("/proc/meminfo").read_text(), re.MULTILINE)
    return int(found[1]) // 1024 if found else 0


def with_the_worker(seconds: float) -> Callable[[], None]:
    """For the program between fork and exec: it is killed when its parent dies, and by a timer after `seconds`."""
    libc = ctypes.CDLL(None)

    def prepare() -> None:
        libc.prctl(1, signal.SIGKILL)  # 1 = PR_SET_PDEATHSIG
        signal.alarm(max(1, int(seconds)))  # the timer stays over exec

    return prepare


class Worker:
    """Does the orders of one hold until `stop_at`, a time of this box's steady clock."""

    def __init__(self, stage: int, guard: int, stop_at: float, group: int) -> None:
        """Nothing is touched yet."""
        self.facts = json.loads((HERE / "kit.json").read_text())["spark"]
        pair = json.loads((HERE / "spark.json").read_text())
        self.address, self.box = pair["address"], pair["boxes"][stage]
        self.group = group
        self.stage, self.guard, self.stop_at = stage, guard, stop_at
        self.program: subprocess.Popen | None = None
        self.heard, self.input, self.errors = time.monotonic(), b"", b""
        self.spoke, self.whole = self.heard, []
        self.sent = ANSWERS.stat().st_size if ANSWERS.exists() else 0

    def tell(self, **what: Any) -> None:
        """A stalled output link must not delay local recovery beyond the silence limit."""
        tell(min(20, self.facts["silent_s"]), **what)

    def work(self) -> None:
        """Takes orders until the end; says why it ended."""
        why = ""
        while not why:
            why = self.over() or self.listen()
        if self.program:
            self.program.kill()
            self.program.wait()
            self.rows()
        self.tell(state="ended", why=why, rc=self.program.returncode if self.program else None)

    def over(self) -> str:
        """Why the work has to end now, if it has to. Also lets spark.py hear that this box is there."""
        now = time.monotonic()
        if now - self.spoke > self.facts["silent_s"] / 6:
            self.spoke = now
            self.tell(state="here")
        if os.getppid() != self.guard:
            return "the guard is gone"
        if now >= self.stop_at:
            return "time"
        return "silence" if now - self.heard > self.facts["silent_s"] else ""

    def listen(self) -> str:
        """Waits a second at most for an order or a line of the program; says why the work ends, if it does."""
        sources = [0] + ([self.program.stderr.fileno()] if self.program else [])
        for source in select.select(sources, [], [], 1)[0]:
            data = os.read(source, 65536)
            if source == 0:
                if not data:
                    return "input closed"
                self.heard = time.monotonic()
                *lines, self.input = (self.input + data).split(b"\n")
                whys = [self.order(line.decode()) for line in lines]
            else:
                *lines, self.errors = (self.errors + data).split(b"\n")
                whys = [self.said(line.decode(errors="replace")) for line in lines]
                if not data:
                    self.program.wait()
                    whys.append("exit")
            if why := next(filter(None, whys), ""):
                return why
        return ""

    def order(self, word: str) -> str:
        """One order of spark.py."""
        if word in ("", "beat"):
            return ""
        partial = ANSWERS.with_suffix(".tmp")
        if self.stage == 0 and word == "resume-begin":
            partial.write_bytes(b"")
            return ""
        if self.stage == 0 and word.startswith("resume-row "):
            with partial.open("ab") as saved:
                saved.write(base64.b64decode(word.split(" ", 1)[1], validate=True))
            return ""
        if self.stage == 0 and word.startswith("resume-end "):
            with partial.open("rb") as saved:
                if hashlib.file_digest(saved, "sha256").hexdigest() != word.split(" ", 1)[1]:
                    return "the resume data did not arrive whole"
                os.fsync(saved.fileno())
            partial.replace(ANSWERS)
            self.sent = ANSWERS.stat().st_size
            self.tell(state="resumed")
            return ""
        if word == "end":
            return "end"
        why = {"free": self.free, "stop": self.stop, "start": self.start}[word]()
        self.heard = time.monotonic()  # nothing was read meanwhile
        return why

    def free(self) -> str:
        """Whether the box may be taken: nobody uses its model server, and the server answers."""
        if not self.box.get("server", True):
            good, text = prod("found", group=self.group)
            if not good:
                return f"not as spark.json says: {text}"
        end = time.monotonic() + self.facts["idle_s"]
        while True:
            for what in ("idle", "check"):
                good, text = prod(what, group=self.group)
                if not good:
                    break
            if good:
                self.tell(state="free")
                return ""
            if time.monotonic() > end:
                return f"busy: {what}: {text}"
            time.sleep(5)

    def stop(self) -> str:
        """Stops the model server. From here on somebody has to bring it back, so that is written first."""
        with SPARE.open("wb") as spare:
            os.posix_fallocate(spare.fileno(), 0, SPARE_BYTES)
        # The owner enforces the hold deadline and waits out the protected service stop.
        good, text = prod("stop", limit=None, group=self.group)
        if not good:
            return f"the model server did not stop: {text}"
        self.tell(state="stopped")
        return ""

    def start(self) -> str:
        """Starts this stage as soon as the server's memory is back; the program's own check decides."""
        end = min(self.stop_at, time.monotonic() + self.facts["memory_s"])
        while available_mb() < self.facts["available_mb"] and time.monotonic() < end:
            self.tell(state="here")
            time.sleep(1)
        left = self.stop_at - time.monotonic()
        seconds = left - self.facts["load_s"] - self.facts["last_question_s"]
        if seconds <= 0:
            return "no time is left for a question"
        self.program = subprocess.Popen(
            self.command(int(seconds)),
            cwd=HERE,
            stdin=subprocess.DEVNULL,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.PIPE,
            process_group=self.group,
            preexec_fn=with_the_worker(left + LATE_S),
        )
        self.tell(state="started")
        return ""

    def command(self, seconds: int) -> list[str]:
        """The command of the recorded answers."""
        out = [
            str(PROGRAM), "--ckpt", self.box["ckpt"], "--stage", str(self.stage), "--layers", LAYERS[self.stage],
            "--link-key", str(HERE / "keys/own"), "--link-peers", str(HERE / "keys/peers"),
        ]  # fmt: skip
        if self.stage:
            return [*out, "--listen", self.address.rsplit(":", 1)[1]]
        return [
            *out, "--peer", self.address, "--prompts", str(HERE / "items.jsonl"),
            "--tokenizer", str(HERE / "tokenizer.json"), "--efforts", "high", "--max-new", "2048",
            "--max-seconds", str(seconds), "--out", str(ANSWERS),
        ]  # fmt: skip

    def said(self, line: str) -> str:
        """One line of the program. After `answered` the answer has to be in the file, whole and on its own line."""
        if not line:
            return ""
        self.tell(log=line)
        if "listening on port" in line:
            self.tell(state="listening")
        if not (name := ANSWERED.match(line)):
            return ""
        self.whole += self.rows()
        if self.whole[:1] == [name.groups()]:
            self.whole.pop(0)
            return ""
        return f"lost: {name[1]} was answered and is not whole in the file"

    def rows(self) -> list[tuple[str, str]]:
        """Sends the whole lines that are new in the file and returns whose answers they are."""
        if self.stage or not ANSWERS.exists():
            return []
        with ANSWERS.open("rb") as stream:
            stream.seek(self.sent)
            data = stream.read()
        data = data[: data.rfind(b"\n") + 1]
        self.sent += len(data)
        out = []
        for line in data.splitlines():
            try:
                row = json.loads(line)
                out.append((row["prompt_id"], row["effort"]))
            except (ValueError, KeyError, TypeError):
                out.append(("", ""))
                continue
            self.tell(row=line.decode())
        return out


def take_lock(wait: float) -> int | None:
    """The GPU lock's open file, or none after `wait` seconds. It is waited for like `flock` does."""

    def late(*_: object) -> None:
        raise TimeoutError

    handle = os.open(LOCK, os.O_RDWR | os.O_CREAT, 0o644)
    signal.signal(signal.SIGALRM, late)
    signal.alarm(max(1, int(wait)))
    try:
        fcntl.flock(handle, fcntl.LOCK_EX)
    except TimeoutError:
        os.close(handle)
        return None
    finally:
        signal.alarm(0)
    return handle


def hold(stage: int, wait: float, until: float) -> int:
    """One hold: at most `hold_s` from the lock on and not after `until`, the way back included."""
    guard = os.pidfd_open(os.getpid())
    command = [sys.executable, __file__, "owner", str(stage), str(wait), str(until), str(guard)]
    return subprocess.call(command, start_new_session=True, pass_fds=(guard,))


def owner(stage: int, wait: float, until: float, guard: int) -> int:
    """Hold the lock in an independent session until the worker has stopped and restoration has ended."""
    signal.signal(signal.SIGHUP, signal.SIG_IGN)
    signal.signal(signal.SIGPIPE, signal.SIG_IGN)
    facts = json.loads((HERE / "kit.json").read_text())["spark"]
    if (lock := take_lock(wait)) is None:
        tell(state="ended", why="busy: the GPU lock is taken")
        tell(state="untouched", text="")
        return 75
    if STOPPED.exists():
        tell(state="not restored", text="the previous hold requires recovery")
        return 1
    (HERE / "off.before").unlink(missing_ok=True)
    now = time.time()
    stop_at = time.monotonic() + min(facts["hold_s"], until - now) - facts["restore_s"]
    group = os.fork()
    if group == 0:
        os.close(lock)
        os.setpgid(0, 0)
        while True:
            signal.pause()
    os.setpgid(group, group)
    mine, theirs = os.pipe()
    if (worker := os.fork()) == 0:
        os.close(lock)
        os.close(mine)
        work(Worker(stage, os.getppid(), stop_at, group), theirs)
        os._exit(0)
    os.close(theirs)
    worker_fd = os.pidfd_open(worker)
    try:
        # Either process can disappear without taking the recovery owner or its lock with it.
        heard = select.select(
            [mine, guard, worker_fd], [], [], max(0, stop_at + LATE_S - time.monotonic())
        )[0]
        if guard in heard:
            with suppress(GoneError):
                tell(min(20, facts["silent_s"]), state="ended", why="the guard is gone", rc=None)
    finally:
        with suppress(ProcessLookupError):
            signal.pidfd_send_signal(worker_fd, signal.SIGSTOP)
        os.waitpid(worker, os.WUNTRACED)
        try:
            good = finish(group)
        finally:
            with suppress(ProcessLookupError):
                signal.pidfd_send_signal(worker_fd, signal.SIGKILL)
            with suppress(ChildProcessError):
                os.waitpid(worker, 0)
            os.waitpid(group, 0)
            os.close(lock)
    return 0 if good else 1


def work(worker: Worker, done: int) -> None:
    """Signal completion to the local lock owner, which reaps the private group and restores service."""
    try:
        with suppress(GoneError):
            worker.tell(state="locked", time=time.time())
            worker.work()
    except Exception as error:  # noqa: BLE001 - restoration must run after any worker failure
        with suppress(GoneError):
            worker.tell(state="ended", why=f"{type(error).__name__} {error}")
    finally:
        with suppress(OSError):
            os.write(done, b".")
        while True:
            signal.pause()


def loads() -> bool:
    """Whether the system can start the program: without options it says how it is used."""
    try:
        done = subprocess.run(
            [PROGRAM], stdin=subprocess.DEVNULL, capture_output=True, timeout=30, check=False
        )
    except (OSError, subprocess.TimeoutExpired):
        return False
    return done.returncode == USAGE


def ready(stage: int) -> dict[str, Any]:
    """What spark.py looks at before it takes a lock."""
    box = json.loads((HERE / "spark.json").read_text())["boxes"][stage]
    place = os.statvfs(HERE)
    return {
        "files": {
            n: hashlib.sha256((HERE / n).read_bytes()).hexdigest() if (HERE / n).exists() else ""
            for n in SHIPPED
        },
        "keys": all((HERE / "keys" / n).exists() for n in ("own", "peers")),
        "ckpt": Path(box["ckpt"], "config.json").exists(),
        "loads": loads(),
        "disk_mb": place.f_bavail * place.f_frsize >> 20,
        "stopped": STOPPED.exists(),
        "time": time.time(),
    }


def restore(wait: float, verify_only: bool = False) -> int:
    """Brings the model server back after a hold that was killed, or says that it answers."""
    if take_lock(wait) is None:
        if not STOPPED.exists():
            tell(state="untouched", text="the GPU lock is another job's")
            return 0
        tell(state="not restored", text="the GPU lock is taken")
        return 1
    if STOPPED.exists():
        if verify_only:
            tell(state="not restored", text="the hold needs an explicit recovery")
            return 1
        return 0 if finish() else 1
    good, text = prod("check")
    tell(state="restored" if good else "not restored", text=text or "nothing was stopped")
    return 0 if good else 1


def key() -> None:
    """Makes this box's link key once and prints its public half."""
    own = HERE / "keys/own"
    own.parent.mkdir(mode=0o700, exist_ok=True)
    if not own.exists():
        with tempfile.TemporaryDirectory(dir=own.parent) as temp:
            path = Path(temp) / "own"
            subprocess.run(
                ["ssh-keygen", "-q", "-t", "ed25519", "-N", "", "-C", "link", "-f", str(path)],
                check=True,
            )
            path.with_suffix(".pub").replace(own.with_suffix(".pub"))
            path.replace(own)
    print(own.with_suffix(".pub").read_text().strip())


def main(argv: list[str]) -> int:
    """Runs one command."""
    match argv:
        case ["ready", stage]:
            print(json.dumps(ready(int(stage))))
        case ["key" | "peer" as action]:
            if take_lock(1) is None or STOPPED.exists():
                return 75
            if action == "key":
                key()
            else:
                peer = HERE / "keys/peers.tmp"
                peer.write_text(sys.stdin.read())
                peer.replace(peer.with_suffix(""))
        case ["rows"]:
            sys.stdout.buffer.write(ANSWERS.read_bytes() if ANSWERS.exists() else b"")
        case ["hold", stage, wait, until]:
            return hold(int(stage), float(wait), float(until))
        case ["owner", stage, wait, until, guard]:
            return owner(int(stage), float(wait), float(until), int(guard))
        case ["verify", wait]:
            return restore(float(wait), verify_only=True)
        case ["restore", wait]:
            return restore(float(wait))
        case _:
            print(__doc__)
            return 2
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
