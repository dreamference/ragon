"""The real advisor engine: one detached process per box over the stage program."""

import calendar
import json
import os
import re
import shutil
import signal
import subprocess
import sys
import time
import urllib.request
from collections.abc import Callable
from contextlib import suppress
from functools import partial
from pathlib import Path
from typing import Final

from dreamference.advisor.draft_admission import DraftAdmission
from dreamference.advisor.draft_check import DRAFT, OFFERED, OLD_PROGRAM, WITHOUT, DraftCheck
from dreamference.advisor.http_constants import DEFAULT_PORT, HOST, MODELS_PATH
from dreamference.advisor.installed_stage import InstalledStage
from dreamference.advisor.link_binding import KEY_NAME, NEXT_NAME, PEERS_NAME
from dreamference.advisor.mac_processes import MACOS, MacProcesses
from dreamference.advisor.native_model_server import NativeModelServer
from dreamference.advisor.pair_settings import OFFERED as WEIGHTS_OFFERED
from dreamference.advisor.pair_settings import OLD_PROGRAM as NO_EIGHT_BIT
from dreamference.advisor.pair_settings import WEIGHTS, PairSettings
from dreamference.advisor.released_program import ReleasedProgram
from dreamference.advisor.stage_hello import StageHello
from dreamference.advisor.stage_log import NO_MEMORY, StageLog
from dreamference.advisor.stage_record import StageRecord
from dreamference.advisor.start_memory import StartMemory
from dreamference.advisor.state import AdvisorState
from dreamference.config.port_claim import SERVING, PortClaim, PortTakenError
from dreamference.config.ports import NODE_LINK_PORT_OFFSET
from dreamference.node.cluster_tls import ClusterTls

LINK_PORT: Final[int] = 7611
STOP_WAIT_S: Final[float] = 10.0
KILL_WAIT_S: Final[float] = 60.0  # after SIGKILL the system still frees tens of GB of weights
START_WAIT_S: Final[float] = 900.0  # a stage listens only once its weights are loaded
NEXT_WAIT_S: Final[int] = 300  # how long a stage of a chain waits for the next one, after its load
# What setup waits beyond that: a stage that gave up says why, and then frees tens of GB of weights.
GIVE_UP_S: Final[float] = 60.0
# The line with which a stage says that its load is over; its wait for the next one starts there.
LOADED: Final[re.Pattern[bytes]] = re.compile(rb"^stage \d+: .* loaded in ", re.MULTILINE)
POLL_S: Final[float] = 0.1
ZOMBIE: Final[str] = "Z"
LINK_BIND: Final[str] = "0.0.0.0"  # as the front binds the port for its primary
PEER: Final[str] = "--peer"  # the option with the next stage's address
PID_NAME: Final[str] = "engine.pid"
LOG_NAME: Final[str] = "engine.log"
IDENTITY_FIELD: Final[int] = 19  # starttime, counted from the field after the command name
GROUP_FIELD: Final[int] = 2  # pgrp, counted the same way
# The engine's process waits here until its pid is recorded; `exec` keeps the pid and the start time.
# A setup that dies first closes the pipe, `read` fails and nothing was ever started.
GATE: Final[tuple[str, ...]] = (
    "/bin/sh", "-c", 'read -r go || exit 1; exec "$@" </dev/null', "advisor-engine",
)  # fmt: skip
PS_TIMEOUT_S: Final[int] = 5
PS_TIME: Final[str] = "%a %b %d %H:%M:%S %Y"  # `lstart` of `ps` in the C locale
NUMBERS: Final[re.Pattern[str]] = re.compile(r"[\d:]+")
CLOCK_S: Final[int] = 1  # `ps` says whole seconds
PROBE_TIMEOUT_S: Final[float] = 3.0  # above the front's own 2 s probe of the peer
STATE_READY: Final[str] = "ready"
KILL_SIGNAL: Final[int] = getattr(signal, "SIGKILL", signal.SIGTERM)  # Windows has no SIGKILL


class ProcessAdvisorEngine:
    """Starts this box's stage as a detached process and finds it again by its pid file.

    Stage 0 is the loopback HTTP front (`http_server`), which runs the stage-0 program once per
    question. Every other stage is the stage program itself, listening for the stage before it.

    Setup, status and remove are separate commands, so the engine's identity lives in
    `<root>/engine.pid`, not in this object.
    """

    def __init__(
        self,
        root: Path,
        peer_address: Callable[[], str | None],
        binary: str | None = None,
        spawn: Callable[[list[str], Path], int] | None = None,
        alive: Callable[[int], bool] | None = None,
        identity: Callable[[int], str | None] | None = None,
    ) -> None:
        """Binds the state directory and the seams.

        Args:
            root (Path): The advisor state directory.
            peer_address (Callable[[], str | None]): The address the next stage answers at now.
            binary (str | None): The engine's stage program; the layout's when None.
            spawn (Callable | None): Starts argv, logging to a path; returns the pid.
            alive (Callable | None): Whether a pid is a running process.
            identity (Callable | None): The process's start identity (None when it is gone).
        """
        self.root = root
        self.peer_address = peer_address
        self.layout = AdvisorState.read(root).layout()  # what the stages run; replaceable
        self._binary = binary
        self._spawn = spawn or self._spawn_detached
        self._alive = alive or self._pid_alive
        self._identity = identity or self._start_identity
        self.port = DEFAULT_PORT  # the loopback port of half 0's front; replaceable
        self.link_port = LINK_PORT  # of a pair with neither drafts nor 8-bit weights; replaceable
        self.start_wait_s = START_WAIT_S  # how long a stage may load; replaceable
        # Whether stage 0 calls all stages ready, asked by the others, and what the other machines'
        # stages run; both replaceable, "no" and nothing until they are set.
        self.peer_ready: Callable[[], bool] = lambda: False
        self.others: Callable[[], dict[int, StageRecord | None]] = dict
        self.memory = StartMemory(root)
        self._held: subprocess.Popen[bytes] | None = None  # spawned, still behind its gate

    @property
    def binary(self) -> str:
        """The stage program; "" when the version of Ragon in use has none."""
        if self._binary or not self.layout.released:
            return self._binary or self.layout.program
        return ReleasedProgram.path(self.layout.program)

    def unavailable(self) -> str:
        """Why this box has no engine to run, or "" when the stage program is installed."""
        if shutil.which(self.binary):
            return ""
        return f"its engine program ({self._binary or self.layout.program}) is not installed"

    def cannot_draft(self, model_dir: Path | None, half: int) -> str:
        """Why this box cannot draft, or ""; without `model_dir` only the program is asked."""
        if model_dir:
            return DraftCheck(self.layout).model_refusal(model_dir, half)
        return "" if PairSettings.program_offers(self.binary, OFFERED) else OLD_PROGRAM

    def cannot_hold_8bit(self) -> str:
        """Why the program here cannot hold its weights at 8 bits, or ""."""
        return "" if PairSettings.program_offers(self.binary, WEIGHTS_OFFERED) else NO_EIGHT_BIT

    def port_refusal(self, half: int) -> str:
        """Why another program keeps half 0's front from its ports, or "".

        Asked before a running engine is stopped, so a start that cannot succeed costs nothing.
        The ports that engine holds itself are free for the next one.
        """
        if half != 0:
            return ""
        wanted = [(HOST, self.port)]
        if ClusterTls.has_node_files():
            wanted.append((LINK_BIND, self.port + NODE_LINK_PORT_OFFSET))
        own = self._pid()
        for address, port in wanted:
            if PortClaim.taken(address, port) and not (own and self._holds(own, address, port)):
                return str(PortTakenError(port))
        return ""

    def _spawn_detached(self, argv: list[str], log: Path) -> int:
        """Starts the process behind its gate; `_release` lets it run."""
        with log.open("ab") as out:
            self._held = subprocess.Popen(
                [*GATE, *argv],
                stdin=subprocess.PIPE,
                stdout=out,
                stderr=out,
                start_new_session=True,
                env={**os.environ, **dict(self.layout.environment)},
            )
        return self._held.pid

    def _release(self) -> None:
        """Opens the gate: the process's pid is recorded, so every later command can stop it."""
        held, self._held = self._held, None
        if held and held.stdin:
            with suppress(BrokenPipeError):  # it died already; the wait for its port says why
                held.stdin.write(b"\n")
                held.stdin.close()

    def _drop_held(self) -> None:
        """Ends a process that was spawned but never let through its gate."""
        held, self._held = self._held, None
        if held:
            held.kill()
            held.communicate()

    def _register(self, pid: int) -> None:
        """Records the process in the pid file, the only way a later command finds it.

        Raises:
            RuntimeError: The process runs but has no start time to tell it from a reused number.
        """
        started = self._identity(pid)
        if not started and self._alive(pid):
            raise RuntimeError(f"the engine's process ({pid}) could not be identified")
        (self.root / PID_NAME).write_text(f"{pid} {started or ''}".strip(), encoding="utf-8")

    def _abandon(self, pid: int) -> None:
        """Stops a process whose start failed, recorded or not.

        Raises:
            RuntimeError: It does not stop; a record it has stays.
        """
        self._drop_held()
        self._stop(pid)
        (self.root / PID_NAME).unlink(missing_ok=True)

    @staticmethod
    def _pid_alive(pid: int) -> bool:
        try:
            os.kill(pid, 0)
        except ProcessLookupError:
            return False
        except PermissionError:
            return True
        if sys.platform == MACOS:
            return not MacProcesses().ended(pid)
        try:  # a zombie of ours is not running, unless its other threads still are
            state = Path(f"/proc/{pid}/stat").read_text().rsplit(")", 1)[1].split()[0]
            return state != ZOMBIE or len(list(Path(f"/proc/{pid}/task").iterdir())) > 1
        except FileNotFoundError:
            return not Path("/proc/self").exists()
        except (OSError, IndexError):
            return True

    @staticmethod
    def _start_identity(pid: int) -> str | None:
        """The process's start time as the system reports it; a reused pid has another one.

        On an installed Mac node it is in one language and zone: a request over ssh has others than the
        terminal in which setup wrote it.
        """
        try:
            return Path(f"/proc/{pid}/stat").read_text().rsplit(")", 1)[1].split()[IDENTITY_FIELD]
        except (OSError, IndexError):
            pass
        fixed = {"LC_ALL": "C", "TZ": "UTC0"} if NativeModelServer.installed_mac() else {}
        return ProcessAdvisorEngine._ps_start(pid, fixed)

    @staticmethod
    def _ps_start(pid: int, setting: dict[str, str]) -> str | None:
        try:
            done = subprocess.run(
                ["ps", "-o", "lstart=", "-p", str(pid)],
                capture_output=True,
                text=True,
                timeout=PS_TIMEOUT_S,
                check=False,
                env={**os.environ, **setting},
            )
        except (OSError, subprocess.SubprocessError):
            return None
        return done.stdout.strip() or None

    def _is_recorded(self, pid: int, started: str) -> bool:
        """Whether the process `pid` is the one whose start the pid file gives as `started`.

        On an installed Mac node an older build wrote that time in the zone and language of its shell,
        and only the numbers are the same in every language. Two zones can give two processes one text,
        so a process that started after the file was written is never the recorded one.
        """
        now = self._identity(pid)
        if now is None or not NativeModelServer.installed_mac():
            return now == started
        try:
            began = calendar.timegm(time.strptime(now, PS_TIME))
            if began > (self.root / PID_NAME).stat().st_mtime + CLOCK_S:
                return False
        except ValueError:  # not from `ps`
            return now == started
        except OSError:
            return False
        local = self._ps_start(pid, {"LC_ALL": "C"}) or now
        numbers = set(NUMBERS.findall(local))
        return now == started or numbers <= set(NUMBERS.findall(started))

    def _stage_port(self) -> int:
        """The port of the stage link of the recorded setup."""
        return PairSettings.link_port(self.link_port, AdvisorState.read(self.root))

    def argv(self, model_dir: Path, half: int) -> list[str]:
        """The stage command of `half`, with the drafts and the weights that its setup recorded.

        Raises:
            RuntimeError: The link key files are missing, or the next stage has no address.
        """
        key, peers, behind = (self.root / name for name in (KEY_NAME, PEERS_NAME, NEXT_NAME))
        layout, last = self.layout, self.layout.stages - 1
        if not (key.is_file() and peers.is_file()):
            raise RuntimeError(f"the pair link files {KEY_NAME} and {PEERS_NAME} are missing")
        argv = [self.binary, "--ckpt", str(model_dir), "--stage", str(half)]
        argv += ["--layers", layout.layers[half]]
        if last > 1:  # two stages have one cut, and `--layers` says it
            argv += ["--stage-cuts", ",".join(map(str, layout.firsts[1:]))]
        if half > 0:
            argv += ["--listen", str(self._stage_port())]
        if half < last:
            address = self.peer_address()
            if not address:
                raise RuntimeError("the peer is not on the network")
            argv += [PEER, f"{address}:{self._stage_port()}"]
            argv += ["--up-wait", str(NEXT_WAIT_S)] if last > 1 else []
        state = AdvisorState.read(self.root)
        argv += [DRAFT, str(state.draft)] if state.draft else []
        argv += [WEIGHTS, state.weights] if state.weights else []
        argv += ["--link-key", str(key), "--link-peers", str(peers)]
        return [*argv, "--next-link-peers", str(behind)] if 0 < half < last else argv

    @staticmethod
    def _interpreter() -> list[str]:
        """The packed Python of an installed Mac node runs the front as it runs setup, with -I and -B."""
        return ["-I", "-B"] if NativeModelServer.installed_mac() and sys.flags.isolated else []

    def command(self, stage_argv: list[str], model_dir: Path, half: int) -> list[str]:
        """What is spawned: stage 0 runs the HTTP front over the stage command, any other itself."""
        if half != 0:
            return stage_argv
        return [
            sys.executable, *self._interpreter(), "-m", "dreamference.advisor.http_server",
            "--stage-argv", json.dumps(stage_argv),
            "--ckpt", str(model_dir),
            "--root", str(self.root),
            "--zoneinfo", str(self.memory.zoneinfo),
            "--port", str(self.port),
        ]  # fmt: skip

    def _saved(self) -> tuple[int, str] | None:
        """The pid file's `<pid> <start identity>`; None when it is missing, damaged or incomplete."""
        try:
            pid, _, started = (self.root / PID_NAME).read_text().strip().partition(" ")
            return (int(pid), started) if started else None
        except (OSError, ValueError):
            return None

    def _pid(self) -> int | None:
        """The saved pid, only while it is still the process this engine started.

        A pid that now names another process (the engine died and the number was reused), or a
        file without an identity, is stale: it is never signalled and never counts as healthy.
        """
        saved = self._saved()
        return saved[0] if saved and self._is_recorded(*saved) else None

    def _group(self, leader: int) -> list[int]:
        """The running processes in the group `leader` started: half 0's stage program is in it."""
        if sys.platform == MACOS:
            return list(MacProcesses().group(leader))
        found = []
        for stat in Path("/proc").glob("[0-9]*/stat"):
            try:
                group = int(stat.read_text().rsplit(")", 1)[1].split()[GROUP_FIELD])
            except (OSError, IndexError, ValueError):
                continue  # gone since the listing
            pid = int(stat.parent.name)
            if group == leader and pid != leader and self._pid_alive(pid):
                found.append(pid)
        return found

    def _left_behind(self, leader: int) -> bool:
        """Whether a stage program outlived its front: its command names this box's link key."""
        if sys.platform == MACOS:
            commands = MacProcesses().group(leader).values()
            return any(str(self.root / KEY_NAME) in command for command in commands)
        key = os.fsencode(self.root / KEY_NAME)
        return any(key in self._arguments(pid) for pid in self._group(leader))

    @staticmethod
    def _arguments(pid: int) -> list[bytes]:
        try:
            return Path(f"/proc/{pid}/cmdline").read_bytes().split(b"\0")
        except OSError:
            return []

    def load(self, model_dir: Path, half: int) -> None:
        """Starts this box's half and returns once it listens; a running engine is stopped first.

        Raises:
            RuntimeError: The command could not be built, or the process died or did not listen in
                time. Nothing it started is left running.
        """
        argv = self.argv(model_dir, half)
        self.unload()
        self.root.mkdir(parents=True, exist_ok=True, mode=0o700)
        log = self.root / LOG_NAME
        # Half 0 starts its stage for each question; its front does the same step there.
        held_back = self.memory.give_back(partial(self._note, log)) if half != 0 else ""
        logged = StageLog(log)
        pid, late = self._spawn(self.command(argv, model_dir, half), log), ""
        try:
            self._register(pid)
            self._release()
            late = self._wait_listening(pid, argv, half, logged)
            if late:
                raise RuntimeError(late)
        except BaseException as error:
            self._abandon(pid)
            # Read after the stop: a late process may give its reason up to its end.
            more = []
            if late:
                reason = logged.reason()
                more.append(reason[:1].upper() + reason[1:])
            more += [held_back] if held_back else []
            if DRAFT in argv and NO_MEMORY in str(error):
                more.append(WITHOUT)
            if more and isinstance(error, RuntimeError):
                raise RuntimeError(". ".join([str(error), *more])) from error
            raise

    def admit_drafts(self, model_dir: Path) -> None:
        """Has the stage program judge half 0's memory for drafts, after the same step as before a question.

        Raises:
            RuntimeError: It refuses, with its reason; nothing it started is left running.
        """
        log = self.root / LOG_NAME
        held_back = self.memory.give_back(partial(self._note, log))
        environment = dict(self.layout.environment)
        why = DraftAdmission(self.argv(model_dir, 0), model_dir, environment).refusal(log)
        if why:
            raise RuntimeError(f"{why}. {held_back}" if held_back else why)

    @staticmethod
    def _note(log: Path, line: str) -> None:
        with log.open("a", encoding="utf-8") as out:
            out.write(f"{line}\n")

    def _port(self, half: int) -> int:
        return self.port if half == 0 else self._stage_port()

    def _wait_listening(self, pid: int, argv: list[str], half: int, log: StageLog) -> str:
        """Waits for the process's own socket on its port; another process there does not count.

        A stage between two others listens only once the next one is there, and waits for it after its
        load. So the load has its limit, and the wait has its own from the end of the load on: setup
        waits longer than the program does, and hears from it which stage is not there.

        Returns:
            str: "" once it listens, or what a process that still runs at its limit was doing.

        Raises:
            RuntimeError: The process ended.
        """
        port, limit, began = self._port(half), self.start_wait_s, time.monotonic()
        between = 0 < half < self.layout.stages - 1
        doing = ": by its log it was still loading" if between else ""
        loading = between
        while self._alive(pid):
            with suppress(OSError):
                if self._serves(pid, port):
                    return ""
            if loading and LOADED.search(log.tail()):
                loading, limit, began = False, NEXT_WAIT_S + GIVE_UP_S, time.monotonic()
                doing = f" after its load: it listens only once stage {half + 1} is there"
            if time.monotonic() - began > limit:
                behind = self._behind(argv, half) if between else ""
                return (
                    f"the engine did not listen on port {port} within {limit:.0f} s"
                    f"{doing}{behind}; see {log.name}"
                )
            time.sleep(POLL_S)
        raise RuntimeError(f"the engine stopped at start: {log.reason()}; see {log.name}")

    def _behind(self, argv: list[str], half: int) -> str:
        """Says whether the stage behind `half` answers; by its number, as its address is private."""
        host, _, port = argv[argv.index(PEER) + 1].rpartition(":")
        hello = StageHello((host, int(port)), self.root / KEY_NAME, self.root / NEXT_NAME)
        answered = hello.answered(PROBE_TIMEOUT_S)
        return f", and stage {half + 1} {'answered' if answered else 'does not answer'}"

    def running(self) -> int | None:
        """The process group of a stage that setup started here and that still runs, or None."""
        saved = self._saved()
        if saved is None:
            return None
        leader, started = saved
        alive = self._is_recorded(leader, started) or (
            self._identity(leader) is None and self._left_behind(leader)
        )
        return leader if alive else None

    def unload(self) -> None:
        """Stops the engine and any answer it is computing, waits until both are gone, forgets it.

        Raises:
            RuntimeError: A process survived SIGKILL, so the model still holds memory.
        """
        self._drop_held()
        leader = self.running()
        if leader is not None:
            self._stop(leader)
        (self.root / PID_NAME).unlink(missing_ok=True)

    def _stop(self, leader: int) -> None:
        if not (
            self._ended(leader, signal.SIGTERM, STOP_WAIT_S)
            or self._ended(leader, KILL_SIGNAL, KILL_WAIT_S)
        ):
            raise RuntimeError(
                f"the engine (process {leader}) does not stop; it still holds memory"
            )

    def _ended(self, leader: int, number: int, wait: float) -> bool:
        """Signals each process of the engine once; whether all are gone within `wait` seconds."""
        signalled: set[int] = set()
        deadline = time.monotonic() + wait
        while time.monotonic() < deadline:
            # Listed anew each time: a front may start a stage program just before it ends.
            running = {*self._group(leader), *([leader] if self._alive(leader) else [])}
            if not running:
                return True
            for pid in running - signalled:
                with suppress(ProcessLookupError):
                    os.kill(pid, number)
            signalled |= running
            time.sleep(POLL_S)
        return False

    def identity(self) -> tuple[str, str]:
        """The SHA-256 of the stage program, which the engine compares too, and the layers' split."""
        return InstalledStage(self.root, self.binary).build(), self.layout.split

    def endpoint(self) -> tuple[str, str]:
        """Stage 0 serves HTTP on loopback (no CA); the others only listen for the link: no address."""
        if AdvisorState.read(self.root).half != 0:
            return "", ""
        return f"http://{HOST}:{self.port}", ""

    @classmethod
    def _serves(cls, pid: int, port: int) -> bool:
        """Whether process `pid` itself listens on local port `port` or holds a connection there."""
        if sys.platform == MACOS:
            return MacProcesses().serves(pid, port)
        return bool(PortClaim.states(pid, port) & SERVING)

    @classmethod
    def _holds(cls, pid: int, address: str, port: int) -> bool:
        """Whether process `pid` is proven to be all that keeps a front from `address` and `port`."""
        if sys.platform == MACOS:
            return MacProcesses().serves(pid, port)
        try:
            return PortClaim.held_only_by(PortClaim.sockets(pid), address, port)
        except OSError:
            return False

    def _ready(self) -> bool:
        """Whether half 0's front answers `/v1/models` with a ready model."""
        try:
            with urllib.request.urlopen(
                f"http://{HOST}:{self.port}{MODELS_PATH}", timeout=PROBE_TIMEOUT_S
            ) as response:
                return json.load(response)["data"][0]["state"] == STATE_READY
        except (OSError, ValueError, KeyError, IndexError, TypeError):
            return False

    def _serving(self) -> int | None:
        """The pid setup recorded, while that very process holds its half's port."""
        pid = self._pid()
        half = AdvisorState.read(self.root).half
        if (
            pid is None
            or half is None
            or half not in range(self.layout.stages)
            or not self._alive(pid)
        ):
            return None
        try:
            return pid if self._serves(pid, self._port(half)) else None
        except OSError:
            return None

    def record(self) -> StageRecord | None:
        """What this box's stage runs, for the others; None unless it serves and is whole."""
        return InstalledStage(self.root, self.binary).record() if self._serving() else None

    def stages(self) -> dict[int, StageRecord | None]:
        """What the stage of every machine runs, by stage; None for one that does not answer."""
        own = AdvisorState.read(self.root).half
        return {**self.others(), **({} if own is None else {own: self.record()})}

    def healthy(self) -> bool:
        """Whether the setup answers: this box's process serves its stage, whole, and so do the others.

        Stage 0's front asks the others and compares all stages (`PairReadiness`); the others ask
        stage 0 for that verdict.
        """
        pid, own = self._serving(), self.record()
        if pid is None or own is None:
            return False
        answers = self._ready() if own.half == 0 else self.peer_ready()
        return answers and self._pid() == pid and self._alive(pid)
