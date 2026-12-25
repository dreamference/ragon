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
from collections.abc import Callable
from pathlib import Path
from typing import Final

from dreamference.advisor.state import AdvisorState

FORGE: Final[str] = "forge"
FORGE_LABEL: Final[str] = "the code forge"
MODEL_SERVER: Final[str] = "dreamference-vllm-"  # its port follows
MODEL_SERVER_LABEL: Final[str] = "the model server"
DIFFUSION: Final[str] = "dreamference-diffusion-"
DIFFUSION_LABEL: Final[str] = "the diffusion service"
RUNNING: Final[str] = "running"
NO_CONTAINER: Final[str] = "no such"
DOCKER_TIMEOUT_S: Final[int] = 60
ERRORS: Final = (OSError, subprocess.SubprocessError)
ONLY: Final[str] = "This is an advisor machine: it serves the advisor model only."
BACK: Final[str] = "`ragon-admin advisor remove` starts them again."
NO_SERVER: Final[str] = (
    "This machine holds a half of the advisor model, which needs its memory, so no other model server "
    "starts here. Run `ragon-admin advisor remove` first."
)
NO_FORGE: Final[str] = "an advisor machine never runs the code forge and holds no copy of it"
RECORD_HERE: Final[str] = (
    "This machine holds the forge of record, and an advisor machine never runs the code forge. Move it "
    "to another node first: `ragon-admin forge move <node>`. Without another node, "
    "`ragon-admin forge off` stops it and keeps its data here."
)
RECORD_OFF: Final[str] = (
    "This machine holds the forge of record. It is off now and its data is kept, because an advisor machine "
    "never runs the code forge. To get it back, run `ragon-admin advisor remove`; move it with "
    "`ragon-admin forge move <node>` before the next setup."
)
WINDOWS: Final[str] = "win32"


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
        """Whether this machine has a half of the advisor model, from the start of its setup on."""
        return AdvisorState.read(root or cls.home()).half is not None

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
        if sys.platform == WINDOWS:
            return
        try:
            left = self._model_servers()
        except FileNotFoundError:
            return  # no docker, so no server in it
        except ERRORS as error:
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
        known = {**self._services(), FORGE: FORGE_LABEL}
        for name in names:
            if name.startswith(MODEL_SERVER):
                known[name] = MODEL_SERVER_LABEL
            elif name.startswith(DIFFUSION):
                known[name] = DIFFUSION_LABEL
        return list(dict.fromkeys(known.get(name, name) for name in names))

    def turn_off(self, state: AdvisorState | None = None) -> None:
        """Stops what runs beside the advisor model and says so in one line.

        A Windows half says nothing: its services are Windows programs, which are not stopped here.

        Args:
            state: The record of a setup that holds the lock and writes it again later.
        """
        from dreamference.advisor.link_authorization import LinkAuthorization

        if sys.platform == WINDOWS:
            return
        running = self.running()
        if FORGE in running and self.holds_record():
            self.say(f"⚠️  {RECORD_OFF}")
        failed: list[str] = []
        if running:
            with LinkAuthorization.lock(self.root):
                noted = state or AdvisorState.read(self.root)
                noted.services_off = list(dict.fromkeys([*noted.services_off, *running]))
                noted.write(
                    self.root
                )  # before the first stop, so that a stop cut off is undone too
                failed = [name for name in running if not self._stopped(name)]
            self._advertise()
        servers = [name for name in running if name.startswith(MODEL_SERVER) and name not in failed]
        if servers:
            self._advertise_stopped()
        off = [*self._labels(servers), *self._off(failed)]
        self.say(f"💡 {ONLY} Off here: {', '.join(off)}. {BACK}")

    def _off(self, running: list[str]) -> list[str]:
        """What is off here by rule, less what runs all the same. The node API's services are optional."""
        from dreamference.chat.api_sidecar import SIDECARS

        optional = {sidecar.container for sidecar in SIDECARS}
        names = [name for name in [*self._services(), FORGE] if name not in optional]
        still = self._labels(running)
        return [label for label in self._labels(names) if label not in still]

    def _stopped(self, name: str) -> bool:
        """Stops one service; says why when it does not stop."""
        try:
            self._stop(name)
        except ERRORS as error:
            self.say(f"⚠️  Could not stop {self._labels([name])[0]}: {error}")
            return False
        return True

    def _stop(self, name: str) -> None:
        if name != FORGE:
            self._docker("stop", name)
            if name.startswith(MODEL_SERVER):
                from dreamference.vllm_server.psi_guard_unit import PsiGuardUnit

                PsiGuardUnit.stop()  # last: a server that does not stop keeps its guard
            return
        from dreamference.forge.forge_service import ForgeService

        ForgeService.stop_units()

    def note_forge(self) -> None:
        """Keeps the forge of an advisor machine off, and notes that it starts when the setup ends."""
        from dreamference.advisor.link_authorization import LinkAuthorization

        with LinkAuthorization.lock(self.root):
            state = AdvisorState.read(self.root)
            state.services_off = list(dict.fromkeys([*state.services_off, FORGE]))
            state.write(self.root)
            self._stop(FORGE)

    def turn_on_again(self, *, server: bool = True) -> None:
        """Starts what `turn_off` stopped, once this machine is no advisor machine any more.

        Never raises. What does not start stays on record, and the next `server start` tries again.

        Args:
            server: False when the caller is `server start`, which starts the model server itself.
        """
        from dreamference.advisor.link_authorization import LinkAuthorization

        if self.on(self.root) or not AdvisorState.read(self.root).services_off:
            return
        started: list[str] = []
        try:
            with LinkAuthorization.lock(self.root):
                state = AdvisorState.read(self.root)
                names = [n for n in state.services_off if server or not n.startswith(MODEL_SERVER)]
                state.services_off = left = self._start_all(names, started)
                state.write(self.root)
            self._advertise()
        except (RuntimeError, *ERRORS) as error:
            self.say(f"⚠️  The services that were off were not all started again: {error}")
            return
        if started:
            self.say(f"💡 Started again: {', '.join(self._labels(started))}.")
        if left:
            self.say("The next `ragon-admin server start` tries the rest again.")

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

    def _start_all(self, names: list[str], started: list[str]) -> list[str]:
        """Starts each service, adds it to `started`, and returns those that did not start."""
        left = []
        for name in names:
            try:
                if self._start(name):
                    started.append(name)
            except ERRORS as error:
                left.append(name)
                self.say(f"⚠️  Could not start {self._labels([name])[0]}: {error}")
        return left

    def _start(self, name: str) -> bool:
        """Starts one service; False when a person removed or switched it off meanwhile.

        The model server only begins to start, which is said here, so it gives False too.

        Raises:
            OSError: It did not start.
        """
        if name == FORGE:
            from dreamference.forge.forge_service import ForgeService
            from dreamference.forge.forge_settings import ForgeSettings

            if not ForgeSettings.enabled():
                return False  # `forge off` meanwhile: a person's choice
            with contextlib.redirect_stdout(sys.stderr):
                ForgeService.start_units()
            return True
        state = self._state(name)
        if not state:
            return False
        if name.startswith(MODEL_SERVER):
            if state != RUNNING:
                self._start_server(int(name.removeprefix(MODEL_SERVER)))
            return False
        from dreamference.chat.searxng_sidecar import SEARXNG_CONTAINER_NAME, SearxngSidecar

        if name != SEARXNG_CONTAINER_NAME:
            self._docker("start", name)
        elif not SearxngSidecar.start():  # it follows an address that changed meanwhile
            raise OSError("`ragon-admin searxng start` says why")
        return True

    def _start_server(self, port: int) -> None:
        """Runs `server start` beside this command: a load takes minutes and has its own checks.

        Raises:
            OSError: The command did not start.
        """
        from dreamference.node.emergency import RESTART_LOG, start_server

        start_server(port)
        self.say(f"💡 The model server is starting again; its output goes to {RESTART_LOG}.")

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

    def status(self) -> tuple[str, str]:
        """What is off here and what runs all the same, for the status commands."""
        if sys.platform == WINDOWS:
            return "", ""
        running = self.running()
        return ", ".join(self._off(running)), ", ".join(self._labels(running))
