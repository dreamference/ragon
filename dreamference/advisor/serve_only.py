"""An advisor machine serves its half of the advisor model only (tracker #2862).

The half takes nearly all of the machine's memory, so the normal model server and the services that a node
runs beside it are off there: search, image search, speech-to-text, mail, the node API's embedding and
speech services, and the code forge. A cluster has them on its other nodes. What ran is written into the
advisor's record before it is stopped, and the same services start again when the setup ends. Containers
are stopped and never removed, and the forge's data stays in its folder. The gate in front of the model
server and the accounts service stay: they are small, and a primary signs its clients in there.
"""

import contextlib
import subprocess
import sys
import time
from collections.abc import Callable, Iterator
from pathlib import Path
from typing import Final

from dreamference.advisor.native_model_server import NATIVE_SERVER, NativeModelServer
from dreamference.advisor.state import AdvisorState

FORGE: Final[str] = "forge"
FORGE_LABEL: Final[str] = "the code forge"
MODEL_SERVER: Final[str] = "dreamference-vllm-"  # its port follows
MODEL_SERVER_LABEL: Final[str] = "the model server"
DIFFUSION: Final[str] = "dreamference-diffusion-"
DIFFUSION_LABEL: Final[str] = "the diffusion service"
RUNNING: Final[str] = "running"
HEALTH_TIMEOUT_S: Final[float] = 10.0
NO_CONTAINER: Final[str] = "no such"
DOCKER_TIMEOUT_S: Final[int] = 60
ERRORS: Final = (OSError, subprocess.SubprocessError)
ONLY: Final[str] = "This is an advisor machine: it serves the advisor model only."
BACK: Final[str] = "`ragon-admin advisor remove` starts them again."
NO_SERVER: Final[str] = (
    "This machine holds a half of the advisor model, which needs its memory, so no other model server "
    "starts here. Run `ragon-admin advisor remove` first."
)
UNREADABLE: Final[str] = (
    "The record of the advisor on this machine cannot be read, so nobody can tell whether a half of the "
    "model has its memory. Run `ragon-admin advisor remove` first."
)
ADMISSION_WAIT_S: Final[float] = 60.0
ADMISSION_TRY_S: Final[float] = 1.0
NO_FORGE: Final[str] = "an advisor machine never runs the code forge and holds no copy of it"
RECORD_HERE: Final[str] = (
    "This machine holds the forge of record, and an advisor machine never runs the code forge. "
    "`ragon-admin forge off` stops it and keeps its data here. To have it on another node, run "
    "`ragon-admin forge backup` before that, turn this machine off, and run `ragon-admin forge promote` "
    "on the node that holds the backup."
)
RECORD_OFF: Final[str] = (
    "This machine holds the forge of record. It is off now and its data is kept, because an advisor machine "
    "never runs the code forge. To get it back, run `ragon-admin advisor remove`. To have it on "
    "another node, turn this machine off and run `ragon-admin forge promote` on the node that holds the "
    "nightly backup."
)
WINDOWS: Final[str] = "win32"
MACOS: Final[str] = "darwin"


class AdvisorServeOnly:
    """Turns the other services of an advisor machine off, and on again when it is none any more."""

    def __init__(self, root: Path | None = None, say: Callable[[str], object] = print) -> None:
        """Binds the advisor directory and the output line."""
        self.root = root or self.home()
        self.say = say

    @staticmethod
    def home() -> Path:
        """This user's advisor directory."""
        from dreamference.advisor.link_authorization import STATE_REL

        return Path.home() / STATE_REL

    @classmethod
    def on(cls, root: Path | None = None) -> bool:
        """Whether this machine has a half of the advisor model, from the start of its setup on.

        A record that cannot be read counts as one: it may name a half.
        """
        root = root or cls.home()
        return AdvisorState.read(root).half is not None or AdvisorState.damaged(root)

    def refuse_a_server(self) -> None:
        """Stops what runs beside a half of the advisor model, and refuses to load a second model.

        Beside a record that cannot be read nothing is stopped: it could not be written down.

        Raises:
            SystemExit: This machine holds a half, or nobody can tell.
        """
        if AdvisorState.damaged(self.root):
            raise SystemExit(self._refused(UNREADABLE))
        if sys.platform == WINDOWS:
            from dreamference.advisor.windows_service_manager import WindowsServiceManager

            try:
                registered = WindowsServiceManager().exists()
            except OSError as error:
                raise SystemExit(
                    self._refused(f"Could not check the Advisor service: {error}")
                ) from error
            if registered or self.on(self.root):
                raise SystemExit(self._refused(NO_SERVER))
            return
        from dreamference.advisor.link_authorization import BUSY
        from dreamference.advisor.stage_stop_error import StageStopError

        if not self.on(self.root):
            return
        try:
            refused = self.turn_off()
        except StageStopError as error:
            if str(error) != BUSY:
                raise
            # Setup owns the lock and is responsible for stopping services.
            raise SystemExit(self._refused(NO_SERVER)) from error
        if refused:
            raise SystemExit(self._refused(NO_SERVER))

    def _refused(self, why: str) -> int:
        self.say(f"❌ {why}")
        return 1

    @classmethod
    @contextlib.contextmanager
    def admission(cls) -> Iterator[None]:
        """Keeps every advisor setup out while a model server's container is created.

        A setup holds the same lock from before it writes its half down until the half has loaded. So
        one of the two always sees the other: the setup the container, or the start the half. A busy
        lock is waited for, because `advisor remove` holds it while it asks for this very start.

        Raises:
            SystemExit: This machine holds a half, or the lock was not free in ADMISSION_WAIT_S.
        """
        here, end = cls(), time.monotonic() + ADMISSION_WAIT_S
        here.refuse_a_server()
        with contextlib.ExitStack() as held:
            while not here._locked(held, last=time.monotonic() > end):
                here.refuse_a_server()  # at once, and not after the minutes that a half loads
            here.refuse_a_server()
            yield

    def _locked(self, held: contextlib.ExitStack, *, last: bool) -> bool:
        """Tries once for the lock of the setup; the `last` try ends the start when it is busy."""
        from dreamference.advisor.link_authorization import BUSY, LinkAuthorization

        try:
            held.enter_context(LinkAuthorization.lock(self.root, wait_s=ADMISSION_TRY_S))
        except OSError as error:
            if last or str(error) != BUSY:
                raise SystemExit(self._refused(str(error))) from error
            return False
        return True

    @classmethod
    def refusal(cls) -> str:
        """Why a service is not started here; empty on every other machine."""
        return f"{ONLY} {BACK}" if cls.on() else ""

    @staticmethod
    def _is_node() -> bool:
        """Only a node runs these services; both halves are paired nodes."""
        from dreamference.node.node_identity import NodeIdentity

        return bool(NodeIdentity.read())

    @staticmethod
    def _services() -> dict[str, str]:
        """Each container's name and what a person calls it, in the order they are named."""
        from dreamference.chat.api_sidecar import SIDECARS
        from dreamference.chat.google_service import GOOGLE_CONTAINER_NAME
        from dreamference.chat.image_search_sidecar import (
            IMAGE_SEARCH_CONTAINER_NAME,
            SIGLIP_CONTAINER_NAME,
        )
        from dreamference.chat.searxng_sidecar import SEARXNG_CONTAINER_NAME
        from dreamference.chat.speech_sidecar import STT_CONTAINER_NAME

        return {
            SEARXNG_CONTAINER_NAME: "search",
            IMAGE_SEARCH_CONTAINER_NAME: "image search",
            SIGLIP_CONTAINER_NAME: "image search",
            STT_CONTAINER_NAME: "speech-to-text",
            GOOGLE_CONTAINER_NAME: "mail",
            **{sidecar.container: f"the {sidecar.label} service" for sidecar in SIDECARS},
        }

    @staticmethod
    def _docker(*arguments: str) -> str:
        """Runs one docker command.

        Raises:
            OSError: Docker refused, with its reason.
        """
        done = subprocess.run(
            ["docker", *arguments],
            capture_output=True,
            text=True,
            timeout=DOCKER_TIMEOUT_S,
            check=False,
        )
        if done.returncode != 0:
            raise OSError(done.stderr.strip()[-200:] or f"docker ended with {done.returncode}")
        return done.stdout.strip()

    @classmethod
    def _state(cls, container: str) -> str:
        """The container's state; empty when there is none.

        Raises:
            OSError: Docker did not answer.
        """
        try:
            return cls._docker("inspect", container, "--format", "{{.State.Status}}")
        except OSError as error:
            if NO_CONTAINER in str(error).lower():
                return ""
            raise

    @classmethod
    def _model_servers(cls) -> list[str]:
        """The model servers that run or restart here, on any port, and the diffusion service.

        Raises:
            OSError: Docker did not answer.
        """
        asked: list[str] = []
        for prefix in (MODEL_SERVER, DIFFUSION):
            asked += ["--filter", f"name=^{prefix}[0-9]+$"]
        return cls._docker("ps", *asked, "--format", "{{.Names}}").split()

    def refuse_beside_a_server(self) -> None:
        """Refuses to load the advisor model while another model holds the machine's memory.

        Raises:
            RuntimeError: A model server still runs, or nobody can tell.
        """
        if NativeModelServer.here() and NativeModelServer.running():
            raise RuntimeError(
                "The native model server still runs; stop it with `ragon server stop`."
            )
        if sys.platform == WINDOWS:
            return
        try:
            left = self._model_servers()
        except ERRORS as error:
            # Without the client nobody can tell what runs. Only on a Mac no model server is a container.
            if isinstance(error, FileNotFoundError) and sys.platform == MACOS:
                return
            raise RuntimeError(
                f"docker did not say whether a model server runs ({error})"
            ) from error
        if left:
            label, port = self._labels(left)[0], left[0].rpartition("-")[2]
            how = (
                f"`ragon-admin server stop --port {port}`"
                if left[0].startswith(MODEL_SERVER)
                else f"`docker stop {left[0]}`"
            )
            raise RuntimeError(f"{label} still runs and holds the memory; stop it with {how}")

    @staticmethod
    def _forge_runs() -> bool:
        """Whether the forge's unit runs, or starts with the machine. One never set up asks nothing."""
        from dreamference.forge.forge_container import ForgeContainer
        from dreamference.forge.forge_service import ForgeService
        from dreamference.forge.forge_settings import UNIT, ForgeSettings

        if ForgeSettings.role() is None:
            return False
        asked = ("is-enabled", "is-active")
        return ForgeContainer.running() or any(
            ForgeService.systemctl(verb, UNIT).returncode == 0 for verb in asked
        )

    @classmethod
    def holds_record(cls) -> bool:
        """Whether this node's forge is the forge of record and switched on."""
        from dreamference.forge.forge_settings import ROLE_RECORD, ForgeSettings

        return cls._is_node() and ForgeSettings.role() == ROLE_RECORD and ForgeSettings.enabled()

    def running(self) -> list[str]:
        """The services that run here: container names, and `forge`. Without docker there are none."""
        if not self._is_node():
            return []
        found: list[str] = []
        with contextlib.suppress(*ERRORS):
            found += self._model_servers()
        for container in self._services():
            with contextlib.suppress(*ERRORS):
                if self._state(container) == RUNNING:
                    found.append(container)
        with contextlib.suppress(*ERRORS):
            if self._forge_runs():
                found.append(FORGE)
        return found

    def _labels(self, names: list[str]) -> list[str]:
        known = {**self._services(), FORGE: FORGE_LABEL, NATIVE_SERVER: MODEL_SERVER_LABEL}
        for name in names:
            if name.startswith(MODEL_SERVER):
                known[name] = MODEL_SERVER_LABEL
            elif name.startswith(DIFFUSION):
                known[name] = DIFFUSION_LABEL
        return list(dict.fromkeys(known.get(name, name) for name in names))

    def turn_off(self, state: AdvisorState | None = None) -> bool:
        """Stops what runs beside the advisor model and says so in one line.

        A native half stops its model supervisor before loading the stage.

        Args:
            state: The record of a setup that holds the lock and writes it again later.

        Returns:
            bool: False when the half went away meanwhile. Nothing was stopped then: what runs may be
                what the removal of the half has just started again.
        """
        from dreamference.advisor.link_authorization import LinkAuthorization

        if NativeModelServer.here() and state is not None:
            self._stop_native(state)
        if sys.platform == WINDOWS:
            return True
        running = self.running()
        if FORGE in running and self.holds_record():
            self.say(f"⚠️  {RECORD_OFF}")
        failed: list[str] = []
        if running:
            with LinkAuthorization.lock(self.root, wait_s=0 if state is None else None):
                if state is None and not self.on(self.root):
                    return False
                noted = state or AdvisorState.read(self.root)
                noted.services_off = list(dict.fromkeys([*noted.services_off, *running]))
                noted.write(
                    self.root
                )  # before the first stop, so that a stop cut off is undone too
                failed = self._stop_all(running, noted)
                noted.write(self.root)
            self._advertise()
        servers = [name for name in running if name.startswith(MODEL_SERVER) and name not in failed]
        if servers:
            self._advertise_stopped()
        off = dict.fromkeys([*self._labels(servers), *self._off(failed)])
        self.say(f"💡 {ONLY} Off here: {', '.join(off)}. {BACK}")
        return True

    def _stop_native(self, state: AdvisorState) -> None:
        """Journal the stop under the setup lock, before the supervisor can act on it."""
        NativeModelServer.hold(self.root)
        if NativeModelServer.running():
            if NATIVE_SERVER not in state.services_off:
                state.services_off.append(NATIVE_SERVER)
            if sys.platform == MACOS and NATIVE_SERVER not in state.stopping:
                state.stopping.append(NATIVE_SERVER)
            state.write(self.root)
            if sys.platform == MACOS:
                self.say("Stopping the model server before loading the Advisor model.")
            NativeModelServer.stop()
        if NATIVE_SERVER in state.stopping:
            NativeModelServer.wait_stopped()
            state.stopping.remove(NATIVE_SERVER)
            state.write(self.root)

    def _off(self, running: list[str]) -> list[str]:
        """What is off here by rule, less what runs all the same. The node API's services are optional."""
        from dreamference.chat.api_sidecar import SIDECARS

        optional = {sidecar.container for sidecar in SIDECARS}
        names = [name for name in [*self._services(), FORGE] if name not in optional]
        if sys.platform == MACOS:
            with contextlib.suppress(*ERRORS):
                if not NativeModelServer.running():
                    names.insert(0, NATIVE_SERVER)
        still = self._labels(running)
        return [label for label in self._labels(names) if label not in still]

    def _stop_all(self, names: list[str], noted: AdvisorState) -> list[str]:
        """Stops each service and returns those that did not stop.

        The guard of the model servers goes at the end, once none of them runs.
        """
        try:
            return [name for name in names if not self._stopped(name, noted)]
        finally:  # also when a stop is cut off
            if any(name.startswith(MODEL_SERVER) for name in names):
                self._guard_what_runs()

    def _stopped(self, name: str, noted: AdvisorState) -> bool:
        """Stops one service; says why when it does not stop."""
        try:
            self._stop(name, noted)
        except ERRORS as error:
            self.say(f"⚠️  Could not stop {self._labels([name])[0]}: {error}")
            return False
        return True

    def _stop(self, name: str, noted: AdvisorState) -> None:
        """Stops one service. A container is on record as stopping until docker says how that ended.

        Docker goes on with a stop whose command timed out or was cut off. Whoever starts the service
        again has to know, or takes a container that is about to end for one that runs.
        """
        if name == FORGE:
            from dreamference.forge.forge_service import ForgeService

            ForgeService.stop_units()
            return
        noted.stopping = list(dict.fromkeys([*noted.stopping, name]))
        noted.write(self.root)
        self._end(name, noted)

    def _end(self, name: str, noted: AdvisorState) -> None:
        """Stops one container and takes it off the list of those still stopping.

        Raises:
            OSError: Docker refused, so nothing goes on, or it did not answer; then it stays listed.
            subprocess.SubprocessError: The stop goes on, and the container stays listed.
        """
        try:
            self._docker("stop", name)
        except OSError:
            self._state(name)  # raises when docker does not answer, which is no refusal
            noted.stopping.remove(name)
            raise
        noted.stopping.remove(name)

    def _settle_native(self, state: AdvisorState, names: list[str]) -> None:
        """Keep the hold until the completed native stop is recorded on disk."""
        if NATIVE_SERVER in state.stopping:
            if NATIVE_SERVER not in names:
                return
            try:
                NativeModelServer.wait_stopped()
            except ERRORS as error:
                self.say(f"⚠️  Could not confirm the native model server stopped: {error}")
                return
            state.stopping.remove(NATIVE_SERVER)
            state.write(self.root)
        NativeModelServer.release(self.root)

    def _settle(self, state: AdvisorState, names: list[str]) -> list[str]:
        """Wait for unconfirmed stops before restarting a service."""
        self._settle_native(state, names)
        for name in [each for each in names if each in state.stopping and each != NATIVE_SERVER]:
            try:
                self._end(name, state)
            except ERRORS as error:
                if name in state.stopping:
                    self.say(f"⚠️  Docker has not stopped {self._labels([name])[0]} yet: {error}")
        stuck = [name for name in names if name in state.stopping]
        if any(name.startswith(MODEL_SERVER) for name in stuck):
            self._guard_what_runs()
        return stuck

    @staticmethod
    def _guard_what_runs() -> None:
        from dreamference.vllm_server.psi_guard_unit import PsiGuardUnit

        PsiGuardUnit.guard_what_runs()

    def note_forge(self) -> None:
        """Keeps the forge of an advisor machine off, and notes that it starts when the setup ends."""
        from dreamference.advisor.link_authorization import LinkAuthorization

        with LinkAuthorization.lock(self.root):
            if not self.on(self.root):
                return  # the half went away meanwhile, and its removal started the forge again
            state = AdvisorState.read(self.root)
            if not AdvisorState.damaged(self.root):
                state.services_off = list(dict.fromkeys([*state.services_off, FORGE]))
                state.write(self.root)
            if self._forge_runs():  # no unit file, nothing to disable
                self._stop(FORGE, state)

    def turn_on_again(self, *, server: bool = True, skip: str = "") -> None:
        """Starts what `turn_off` stopped, once this machine is no advisor machine any more.

        Never raises. What does not start stays on record, and the next `server start` tries again.
        A container stays on record until it answers. On a Mac the supervisor confirms its own
        start before the model endpoint is ready.

        Args:
            server: False when the caller is `server start`, which starts the model server of its own
                port itself and leaves those of other ports on record.
            skip: A container that this start was asked to leave off. A stop of it that was cut off is
                completed, and it stays on record too.
        """
        from dreamference.advisor.link_authorization import LinkAuthorization

        initial = AdvisorState.read(self.root)
        if self.on(self.root) or not (
            initial.services_off or NativeModelServer.has_hold(self.root)
        ):
            return
        started: list[str] = []
        waiting: list[str] = []
        try:
            with LinkAuthorization.lock(self.root):
                state = AdvisorState.read(self.root)
                if self.on(self.root):
                    return
                if not state.services_off:
                    NativeModelServer.release(self.root)
                    return
                if not server:
                    waiting += [
                        n
                        for n in state.services_off
                        if n.startswith(MODEL_SERVER) or n == NATIVE_SERVER
                    ]
                names = [name for name in state.services_off if name not in waiting]
                stuck = self._settle(state, names)  # `skip` too: its stop may have been cut off
                waiting += [name for name in names if name == skip and name not in stuck]
                names = [name for name in names if name not in (*stuck, skip)]
                left = [*stuck, *self._start_all(names, started, waiting)]
                state.services_off = [*left, *waiting]
                state.write(self.root)
            if not NativeModelServer.windows():
                self._advertise()
        except (RuntimeError, *ERRORS) as error:
            self.say(f"⚠️  The services that were off were not all started again: {error}")
            return
        if started:
            self.say(f"💡 Started again: {', '.join(self._labels(started))}.")
        if NATIVE_SERVER in left:
            self.say("Run `ragon-admin advisor remove` to retry the native model server.")
        elif any(not name.startswith(MODEL_SERVER) for name in left):
            self.say("The next `ragon-admin server start` tries the rest again.")
        self._say_servers(left)

    def server_answers(self, port: int) -> None:
        """Takes the model server of `port` off the record, for the `server start` that saw it answer.

        It is asked again once no setup can run: one may have stopped it since.
        """
        self._drop_server(port, lambda: not self.on(self.root) and self._answers(port))

    def forget_server(self, port: int) -> None:
        """Takes the model server of `port` off the record, because a person removed it."""
        self._drop_server(port, lambda: True)

    @staticmethod
    def _answers(port: int) -> bool:
        from dreamference.vllm_server.vllm_server_manager import VLLMServerManager

        manager = VLLMServerManager(host=f"http://localhost:{port}")
        return bool(manager.check_health(HEALTH_TIMEOUT_S))

    def _drop_server(self, port: int, allowed: Callable[[], bool]) -> None:
        """Takes one model server off the record if that is `allowed`, asked under the lock.

        Never raises. The servers of other ports stay on record, and their commands are named.
        """
        from dreamference.advisor.link_authorization import LinkAuthorization

        name = f"{MODEL_SERVER}{port}"
        if name not in AdvisorState.read(self.root).services_off:
            return
        with contextlib.suppress(RuntimeError, *ERRORS):
            with LinkAuthorization.lock(self.root):
                state = AdvisorState.read(self.root)
                if not allowed():
                    return
                state.services_off = [each for each in state.services_off if each != name]
                state.stopping = [each for each in state.stopping if each != name]
                state.write(self.root)
            self._say_servers(state.services_off)

    def _say_servers(self, names: list[str]) -> None:
        """Names the command that starts each model server among `names`."""
        for name in names:
            if name.startswith(MODEL_SERVER):
                port = name.removeprefix(MODEL_SERVER)
                self.say(
                    f"The model server on port {port} is not back yet. To start it, run "
                    f"`ragon-admin server start --port {port}`."
                )

    def desktop_again(self) -> None:
        """Puts the boot target back that setup changed; says how when the host refuses."""
        from dreamference.advisor.link_authorization import LinkAuthorization
        from dreamference.advisor.systemd_host import SystemdHost

        with LinkAuthorization.lock(self.root):
            state = AdvisorState.read(self.root)
            if not state.previous_target:
                return
            try:
                SystemdHost().set_default_target(state.previous_target)
            except ERRORS as error:
                command = f"sudo systemctl set-default {state.previous_target}"
                self.say(f"⚠️  The desktop stays off ({error}). To get it back, run `{command}`.")
                return
            state.previous_target = None
            state.write(self.root)
        self.say("The desktop will load again at the next boot.")

    def _start_all(self, names: list[str], started: list[str], waiting: list[str]) -> list[str]:
        """Starts each service and returns those that did not start.

        What runs now is added to `started`. A model server only begins to start, which is said here,
        and is added to `waiting`.
        """
        left = []
        for name in names:
            server = name.startswith(MODEL_SERVER)
            try:
                begun = self._server_begins(name) if server else self._start(name)
            except ERRORS as error:
                left.append(name)
                self.say(f"⚠️  Could not start {self._labels([name])[0]}: {error}")
                continue
            if begun:
                (waiting if server else started).append(name)
        return left

    def _start(self, name: str) -> bool:
        """Starts one service; True adds it to the shared list of completed starts.

        Raises:
            OSError: It did not start.
        """
        if name == NATIVE_SERVER:
            if NativeModelServer.start():
                return True
            self.say("The model server is starting. Its supervisor is running.")
            return False
        if name == FORGE:
            from dreamference.forge.forge_service import ForgeService
            from dreamference.forge.forge_settings import ForgeSettings

            if not ForgeSettings.enabled():
                return False  # `forge off` meanwhile: a person's choice
            with contextlib.redirect_stdout(sys.stderr):
                ForgeService.start_units()
            return ForgeService.primary_refusal() is None  # an old copy stays off
        if not self._state(name):
            return False
        from dreamference.chat.searxng_sidecar import SEARXNG_CONTAINER_NAME, SearxngSidecar

        if name != SEARXNG_CONTAINER_NAME:
            self._docker("start", name)
        elif not SearxngSidecar.start():  # it follows an address that changed meanwhile
            raise OSError("`ragon-admin searxng start` says why")
        return True

    def _server_begins(self, name: str) -> bool:
        """Runs `server start` beside this command: a load takes minutes and has its own checks.

        One that still runs only gets its guard back, which a setup that was killed may have stopped.
        One whose container is gone is started too: `server start` removes the old container before it
        creates the new one, and may have failed in between.

        Returns:
            bool: False when it answers, so that it needs no start and no place on the record.

        Raises:
            OSError: The command did not start.
        """
        from dreamference.node.emergency import RESTART_LOG, start_server

        port = name.removeprefix(MODEL_SERVER)
        if self._state(name) == RUNNING:
            self._guard_what_runs()
            if self._answers(int(port)):
                return False
            self.say(f"💡 The model server on port {port} runs and does not answer yet.")
            return True
        start_server(int(port))
        self.say(f"💡 The model server is starting again; its output goes to {RESTART_LOG}.")
        return True

    @staticmethod
    def _advertise_stopped() -> None:
        """Tells other machines that no model is served here."""
        from dreamference.node.node_advertiser import NodeAdvertiser

        with contextlib.redirect_stdout(sys.stderr), contextlib.suppress(*ERRORS):
            NodeAdvertiser.on_server_stopped()

    @staticmethod
    def _advertise() -> None:
        """Corrects the search port that an advertised node offers to other machines."""
        from dreamference.node.node_advertiser import NodeAdvertiser

        with contextlib.redirect_stdout(sys.stderr), contextlib.suppress(*ERRORS):
            NodeAdvertiser.on_searxng_started()

    def waiting(self) -> str:
        """What a setup that is over stopped and has not been seen to run again; empty for nothing."""
        return ", ".join(self._labels(AdvisorState.read(self.root).services_off))

    def status(self) -> tuple[str, str]:
        """What is off here and what runs all the same, for the status commands."""
        if sys.platform == WINDOWS:
            return "", ""
        running = self.running()
        return ", ".join(self._off(running)), ", ".join(self._labels(running))
