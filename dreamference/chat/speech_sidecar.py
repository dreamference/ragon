"""The speech-to-text sidecar without the web chat: `ragon-admin voice start|stop|status`.

Specified in specs/DREAMFERENCE_RAGON_ASK.md §7. `dreamference-stt` runs speaches (Whisper,
`faster-whisper-small`) on the CPU: ctranslate2's CUDA support does not cover SM121, and
dictation-length audio takes a few seconds on GB10's cores without touching the model server's GPU.
It answers `/v1/audio/transcriptions` on `127.0.0.1:8100`, where `ragon web`'s
`/api/transcribe` and the desktop app's main process send the microphone's audio; the text goes
into the composer, never straight to the model.

It is created on the sidecar network (DOCKER §6), and one found on any other network is replaced; its
named volume keeps the downloaded model either way. Transcription is local, so voice works at
`/airgapped on`.

Nothing here prints: a failure is kept in `SpeechSidecar.problem` for the CLI to say.
"""

import json
import subprocess
import sys
from collections.abc import Sequence
from typing import ClassVar, Final

from dreamference.chat.sidecar_network import SIDECAR_NETWORK, SidecarNetwork
from dreamference.chat.speech_model_fetch import SpeechModelFetch
from dreamference.config.container_log_options import ContainerLogOptions
from dreamference.config.container_restart import ContainerRestart
from dreamference.config.port_claim import PortClaim

STT_CONTAINER_NAME: Final[str] = "dreamference-stt"
RUN: Final[str] = "run"  # the docker command that makes a container
STT_IMAGE: Final[str] = "ghcr.io/speaches-ai/speaches:latest-cpu"
STT_HOST_PORT: Final[int] = 8100
MACOS_PLATFORM: Final[str] = "darwin"
STT_MODEL: Final[str] = "Systran/faster-whisper-small"
# The model downloads into this volume once (~500 MB), not on every boot.
STT_CACHE_VOLUME: Final[str] = f"{STT_CONTAINER_NAME}-cache"
RUNNING: Final[str] = "running"
# The server's models, asked from inside its container.
STT_MODELS_URL: Final[str] = "http://127.0.0.1:8000/v1/models"
# `docker run` returns seconds before the server listens; a busy node takes longer.
STT_LISTEN_LIMIT_S: Final[int] = 120
STT_FETCH_LIMIT_S: Final[int] = 900
# The container's entry point. At every boot it looks whether the volume holds the whole model:
# then the server runs with HF_HUB_OFFLINE, else it would ask the model hub about files it has;
# with anything missing it runs online and can fetch that. The arguments are the image's own
# command. Without arguments it only answers: exit code 0 for a whole model, 1 for any other.
STT_BOOT_SCRIPT: Final[str] = f"""\
import json, os, pathlib, sys

def whole():
    home = os.environ.get("HF_HOME") or os.path.expanduser("~/.cache/huggingface")
    hub = pathlib.Path(os.environ.get("HF_HUB_CACHE") or os.path.join(home, "hub"))
    repo = hub / "models--{STT_MODEL.replace("/", "--")}"
    blobs = repo / "blobs"
    if any(not (blobs / p.name.split(".")[0]).exists() for p in blobs.glob("*.incomplete")):
        return False
    files = repo / "snapshots" / (repo / "refs" / "main").read_text().strip()
    for name in ("config.json", "tokenizer.json"):
        json.loads((files / name).read_text())
    # The server does not list a model without its card.
    sizes = [(files / name).stat().st_size for name in ("model.bin", "README.md")]
    return all(sizes) and any((files / f"vocabulary.{{end}}").is_file() for end in ("txt", "json"))

try:
    found = whole()
except Exception:
    found = False
if not sys.argv[1:]:
    sys.exit(0 if found else 1)
if found:
    os.environ["HF_HUB_OFFLINE"] = "1"
os.execvp(sys.argv[1], sys.argv[1:])
"""


class SpeechSidecar:
    """Starts, stops and reports the speech-to-text sidecar."""

    # Why the last start failed, for the CLI to print; empty after a success.
    problem: ClassVar[str] = ""

    @classmethod
    def state(cls) -> str:
        """The container's Docker state.

        Returns:
            str: `running`, `exited`, another Docker state, or "" when there is no container.
        """
        result = subprocess.run(
            ["docker", "inspect", STT_CONTAINER_NAME, "--format", "{{.State.Status}}"],
            capture_output=True,
            text=True,
            timeout=30,
            check=False,
        )
        return result.stdout.strip() if result.returncode == 0 else ""

    @classmethod
    def image_command(cls) -> list[str]:
        """What the image runs by itself, which the boot script then runs in its place.

        Returns:
            list[str]: The image's entry point and command; empty when the image is not here.
        """
        config = cls._docker_json("image", "inspect", STT_IMAGE, "--format", "{{json .Config}}")
        if not isinstance(config, dict):
            return []
        return [*(config.get("Entrypoint") or []), *(config.get("Cmd") or [])]

    @staticmethod
    def _docker_json(*arguments: str) -> object:
        """The JSON a docker command prints, or None when it fails or prints anything else."""
        try:
            result = subprocess.run(
                ["docker", *arguments], capture_output=True, text=True, timeout=30, check=False
            )
            return json.loads(result.stdout) if result.returncode == 0 else None
        except (OSError, ValueError, subprocess.SubprocessError):
            return None

    @classmethod
    def weights_in_volume(cls) -> bool:
        """Whether the cache volume already holds the whole speech model.

        Returns:
            bool: What the container's own boot script says of the volume. Nothing is made or
            fetched to find out: a volume that is not there is not created.
        """
        look = ["docker", "volume", "inspect", STT_CACHE_VOLUME]
        run = [
            "docker", "run", "--rm", *ContainerLogOptions.args("speech-check"),
            "--pull=never", "--network", "none",
            "-v", f"{STT_CACHE_VOLUME}:/home/ubuntu/.cache/huggingface:ro",
            "--entrypoint", "python", STT_IMAGE, "-c", STT_BOOT_SCRIPT,
        ]  # fmt: skip
        try:
            return all(
                subprocess.run(
                    argv, capture_output=True, text=True, timeout=120, check=False
                ).returncode
                == 0
                for argv in (look, run)
            )
        except (OSError, subprocess.SubprocessError):
            return False

    @classmethod
    def run_command(cls, image_command: Sequence[str] = ()) -> list[str]:
        """Builds the `docker run` command.

        Args:
            image_command (Sequence[str]): The image's own command (`image_command`), to be run
                behind the boot script, which decides at every start whether the server may ask
                the model hub. Without it the image runs as it is.

        Returns:
            List[str]: The argv: on the sidecar network, published on loopback only.
        """
        from dreamference.config.airgapped_resolver import AirgappedResolver

        # Imported here: the web tools load this module without the model server's.
        from dreamference.vllm_server.vllm_server_manager import TELEMETRY_OPT_OUT_ARGS

        boot = ["-c", STT_BOOT_SCRIPT, *image_command] if image_command else []
        return [
            "docker", "run", "-d", *ContainerLogOptions.args("speech"), "--name", STT_CONTAINER_NAME,
            *ContainerRestart.args(), "--network", SIDECAR_NETWORK,
            "-p", f"127.0.0.1:{STT_HOST_PORT}:8000",
            "-v", f"{STT_CACHE_VOLUME}:/home/ubuntu/.cache/huggingface",
            *TELEMETRY_OPT_OUT_ARGS,
            *(["--pull=never"] if AirgappedResolver.node_is_airgapped() else []),
            *(["--entrypoint", "python"] if boot else []),
            STT_IMAGE, *boot,
        ]  # fmt: skip

    @classmethod
    def start(cls, wait_for_model: bool = True) -> bool:
        """Makes the server run on the sidecar network and fetches its model.

        A stopped container on the sidecar network is started; one on another network (the
        default bridge), or one that does not run this version's boot script, is replaced.
        Behind the air gap nothing is fetched: with the image or the model missing, `problem`
        names it and no container is touched.

        Args:
            wait_for_model (bool): Wait until the server listens and has its model (~500 MB
                once); otherwise both happen in the container's background (`server start`,
                which must not wait for them, so a failure there is not seen here).

        Returns:
            bool: True if the server has its model once this returns; without `wait_for_model`,
            if the container runs and its background fetch was started.
        """
        from dreamference.advisor.serve_only import AdvisorServeOnly

        cls.problem = AdvisorServeOnly.refusal()
        if cls.problem:
            return False
        command = cls.image_command()
        state = cls.state()
        mode = SidecarNetwork.network_mode(STT_CONTAINER_NAME)
        replace = bool(mode and mode != SIDECAR_NETWORK) or cls._command_changed(state, command)
        cls.problem = cls._refusal(replace or not state, command)
        if cls.problem:
            return False
        if not SidecarNetwork.ensure():
            cls.problem = f"Could not create the Docker network {SIDECAR_NETWORK}."
            return False
        if replace:
            subprocess.run(
                ["docker", "rm", "-f", STT_CONTAINER_NAME],
                capture_output=True,
                timeout=60,
                check=False,
            )
        up = cls._create(command) if replace or not state else cls._wake(state, command)
        if not up:
            return False
        return cls._fetch_model() if wait_for_model else cls._fetch_model_in_background()

    @classmethod
    def _command_changed(cls, state: str, command: list[str]) -> bool:
        """Whether a container is there that does not run this version's boot script.

        Without the image's own command (its name is gone) there is nothing to replace it with.
        """
        if not state or not command:
            return False
        ran = cls._docker_json("inspect", STT_CONTAINER_NAME, "--format", "{{json .Config.Cmd}}")
        return not isinstance(ran, list) or ran[:2] != ["-c", STT_BOOT_SCRIPT]

    @classmethod
    def _refusal(cls, create: bool, command: list[str]) -> str:
        """Why the air gap forbids this start; empty when nothing is missing, or without it.

        Args:
            create (bool): The start would make a container, which needs the image.
            command (list[str]): The image's own command; empty when the image is not here.

        Returns:
            str: The sentence that names what is missing and how to bring it.
        """
        from dreamference.config.airgapped_resolver import AirgappedResolver

        if not AirgappedResolver.node_is_airgapped():
            return ""
        if create and not command:
            return (
                AirgappedResolver.refuse_fetch(
                    f"the Docker image '{STT_IMAGE}'",
                    "load it from a file made elsewhere (`docker load -i`), or lift the air gap "
                    "with `ragon airgapped default off`.",
                )
                or ""
            )
        return cls._model_refusal() if command and not cls.weights_in_volume() else ""

    @classmethod
    def _model_refusal(cls) -> str:
        """The sentence for a missing speech model behind the air gap; empty without it."""
        from dreamference.config.airgapped_resolver import AirgappedResolver

        return (
            AirgappedResolver.refuse_fetch(
                f"the speech model {STT_MODEL}",
                f"copy it into the Docker volume {STT_CACHE_VOLUME} from a machine that has "
                "internet, or lift the air gap with `ragon airgapped default off`.",
            )
            or ""
        )

    @classmethod
    def _create(cls, command: list[str]) -> bool:
        """Runs a new container, after pulling the image when it is not here.

        Args:
            command (list[str]): The image's own command; empty when the image is not here.

        Returns:
            bool: True once the container runs; otherwise `problem` says why not.
        """
        started = "Could not start the speech-to-text server"
        if not command:
            if not cls._docker(started, 600, "pull", STT_IMAGE):
                return False
            command = cls.image_command()
        return cls._docker(started, 600, *cls.run_command(command)[1:])

    @classmethod
    def _wake(cls, state: str, command: list[str]) -> bool:
        """Starts the container that is there.

        One that booted before its model was whole runs online until its next start: behind the
        air gap that start is now.

        Args:
            state (str): The container's state.
            command (list[str]): The image's own command; empty when the image is not here.

        Returns:
            bool: True once the container runs; otherwise `problem` says why not.
        """
        from dreamference.config.airgapped_resolver import AirgappedResolver

        failed = f"Could not start {STT_CONTAINER_NAME}"
        if state != RUNNING:
            return cls._docker(failed, 60, "start", STT_CONTAINER_NAME)
        if not command or not AirgappedResolver.node_is_airgapped() or cls._booted_offline():
            return True
        return cls._docker(failed, 60, "restart", STT_CONTAINER_NAME)

    @staticmethod
    def _booted_offline() -> bool:
        """Whether the running server was told not to ask the model hub."""
        look = "grep -qz '^HF_HUB_OFFLINE=1$' /proc/1/environ"
        result = subprocess.run(
            ["docker", "exec", STT_CONTAINER_NAME, "sh", "-c", look],
            capture_output=True,
            timeout=30,
            check=False,
        )
        return result.returncode == 0

    @classmethod
    def _docker(cls, failed: str, limit: int, *arguments: str) -> bool:
        """Runs one docker command; when it fails, `problem` is `failed` and docker's reason."""
        result = subprocess.run(
            ["docker", *arguments], capture_output=True, text=True, timeout=limit, check=False
        )
        if arguments[0] == RUN:
            result = PortClaim.published(result, STT_CONTAINER_NAME, STT_HOST_PORT)
        if result.returncode != 0:
            cls.problem = f"{failed}: {result.stderr.strip()[:200]}"
        return result.returncode == 0

    @classmethod
    def _curl(cls, *arguments: str) -> list[str]:
        """The `docker exec` argv of one request from inside the container.

        Args:
            *arguments (str): curl's arguments after the common ones.

        Returns:
            List[str]: The argv; an HTTP error is a failure (`-f`).
        """
        return ["docker", "exec", STT_CONTAINER_NAME, "curl", "-sSf", *arguments]

    @classmethod
    def _until_it_listens(cls) -> list[str]:
        """The curl arguments that repeat a request each second until the server answers it.

        Returns:
            List[str]: The arguments; no attempt starts after `STT_LISTEN_LIMIT_S`.
        """
        limit = str(STT_LISTEN_LIMIT_S)
        return [
            *("--retry", limit, "--retry-delay", "1", "--retry-max-time", limit),
            *("--retry-all-errors", "--max-time", "10"),
        ]

    @classmethod
    def _fetch_model(cls) -> bool:
        """Waits until the server listens, then fetches its model unless it is there.

        Behind the air gap a model that is not there is a refusal, and nothing is asked for.

        Returns:
            bool: True if the server has the model; otherwise `problem` says why not.
        """
        listing = cls._listing()
        if listing is None:
            return False
        if cls._lists_the_model(listing):
            return True
        cls.problem = cls._model_refusal()
        if cls.problem:
            return False
        try:
            fetched = subprocess.run(
                ["docker", "exec", STT_CONTAINER_NAME, *cls._fetch_command()],
                capture_output=True,
                text=True,
                timeout=STT_FETCH_LIMIT_S,
                check=False,
            )
        except subprocess.TimeoutExpired:
            cls.problem = f"Its model {STT_MODEL} was not there after {STT_FETCH_LIMIT_S} s."
            return False
        if fetched.returncode != 0:
            cls.problem = f"Its model {STT_MODEL} could not be fetched: {cls._reason(fetched)}"
            return False
        return True

    @classmethod
    def _listing(cls) -> str | None:
        """What the server says it has, once it listens.

        Returns:
            str | None: Its list of models; None if it did not answer, and `problem` says why.
        """
        # Inside the container: the published port accepts connections before the server listens.
        try:
            listed = subprocess.run(
                cls._curl(*cls._until_it_listens(), STT_MODELS_URL),
                capture_output=True,
                text=True,
                timeout=STT_LISTEN_LIMIT_S + 30,
                check=False,
            )
        except subprocess.TimeoutExpired:
            cls.problem = f"The server did not answer within {STT_LISTEN_LIMIT_S} s."
            return None
        if listed.returncode != 0:
            cls.problem = (
                f"The server did not answer within {STT_LISTEN_LIMIT_S} s: {cls._reason(listed)}"
            )
            return None
        return listed.stdout

    @classmethod
    def _fetch_command(cls) -> list[str]:
        """What fetches the speech model, inside the container."""
        return SpeechModelFetch.command(STT_MODEL, STT_FETCH_LIMIT_S)

    @classmethod
    def _fetch_model_in_background(cls) -> bool:
        """Starts the fetch in the container, to run there by itself.

        A model that is whole is not fetched; another is asked for once, within
        `STT_FETCH_LIMIT_S`.

        Returns:
            bool: True once Docker started it; its own outcome is not known here. Behind the air
            gap `start` has seen the model in the volume, and nothing is asked for.
        """
        from dreamference.config.airgapped_resolver import AirgappedResolver

        if AirgappedResolver.node_is_airgapped():
            return True
        started = subprocess.run(
            ["docker", "exec", "-d", STT_CONTAINER_NAME, *cls._fetch_command()],
            capture_output=True,
            text=True,
            timeout=60,
            check=False,
        )
        if started.returncode != 0:
            cls.problem = f"Its model {STT_MODEL} could not be fetched: {cls._reason(started)}"
            return False
        return True

    @staticmethod
    def _reason(result: subprocess.CompletedProcess) -> str:
        """The last line a failed command printed, or its exit code when it printed nothing."""
        lines = (result.stderr or "").strip().splitlines()
        return lines[-1][:200] if lines else f"exit code {result.returncode}"

    @staticmethod
    def _lists_the_model(listing: str) -> bool:
        """Whether the server's model listing (OpenAI's format) names the speech model."""
        try:
            return any(model["id"] == STT_MODEL for model in json.loads(listing)["data"])
        except (ValueError, KeyError, TypeError):
            return False

    @classmethod
    def ensure_on_node(cls) -> bool | None:
        """Starts the server on a node when it is absent, and gets a running one its model.

        As `server start` does for the Google service (decided). Never raises, and the model
        downloads in the background: the model server must start anyway. A server whose first
        fetch failed has no model, and nothing else would ever fetch it.

        Returns:
            Optional[bool]: None when this machine is not a node or the container exists already
            (running or not); otherwise whether it started. False also when a running container
            could not be asked for its model. `problem` says why.
        """
        from dreamference.node.node_identity import NodeIdentity

        try:
            if not NodeIdentity.read():
                return None
            state = cls.state()
            if state == RUNNING and not cls._fetch_model_in_background():
                return False
            if state:
                return None
            return cls.start(wait_for_model=False)
        except (OSError, subprocess.SubprocessError) as exc:
            cls.problem = f"Speech-to-text was not started: {exc}"
            return False

    @classmethod
    def stop(cls) -> bool:
        """Removes the container; the volume keeps the model.

        Returns:
            bool: True if no container is left.
        """
        subprocess.run(
            ["docker", "rm", "-f", STT_CONTAINER_NAME], capture_output=True, timeout=60, check=False
        )
        return not cls.state()

    @classmethod
    def status_lines(cls) -> list[str]:
        """The speech server's status lines.

        Returns:
            List[str]: The container's state and network, and where the audio goes.
        """
        if sys.platform == MACOS_PLATFORM:
            from dreamference.chat.mac_sidecars import SPEECH, MacSidecars
            from dreamference.chat.searxng_macos import _run

            return MacSidecars.status_lines(_run, only=SPEECH)
        state = cls.state()
        network = SidecarNetwork.network_mode(STT_CONTAINER_NAME) if state else ""
        lines = [
            f"Speech-to-text ({STT_CONTAINER_NAME}): {state or 'absent'}"
            + (f" on {network}" if network else "")
        ]
        lines.append(
            f"Model: {STT_MODEL}, on the CPU, at http://127.0.0.1:{STT_HOST_PORT}/v1/audio/transcriptions"
        )
        if not state:
            lines.append(
                "The microphone in the app and in `ragon web` needs it: run `ragon-admin voice start`."
            )
        return lines
