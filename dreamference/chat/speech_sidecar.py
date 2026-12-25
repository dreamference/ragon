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
from typing import ClassVar, Final

from dreamference.chat.sidecar_network import SIDECAR_NETWORK, SidecarNetwork
from dreamference.config.container_log_options import ContainerLogOptions
from dreamference.config.container_restart import ContainerRestart

STT_CONTAINER_NAME: Final[str] = "dreamference-stt"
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
    def weights_in_volume(cls) -> bool:
        """Whether the cache volume already holds the speech model's weights.

        Returns:
            bool: True when a snapshot of the model with its weights file is in the volume.
        """
        folder = "models--" + STT_MODEL.replace("/", "--")
        try:
            result = subprocess.run(
                [
                    "docker", "run", "--rm", "--entrypoint", "sh",
                    "-v", f"{STT_CACHE_VOLUME}:/cache:ro", STT_IMAGE,
                    "-c", f"ls /cache/hub/{folder}/snapshots/*/model.bin",
                ],
                capture_output=True,
                text=True,
                timeout=120,
                check=False,
            )  # fmt: skip
        except (OSError, subprocess.SubprocessError):
            return False
        return result.returncode == 0

    @classmethod
    def run_command(cls, weights_cached: bool = False) -> list[str]:
        """Builds the `docker run` command.

        Args:
            weights_cached (bool): The model is in the cache volume: the container is told not
                to ask the model hub about it (`HF_HUB_OFFLINE`), which it does otherwise at load,
                with the weights there too.

        Returns:
            List[str]: The argv: on the sidecar network, published on loopback only.
        """
        # Imported here: the web tools load this module without the model server's.
        from dreamference.vllm_server.vllm_server_manager import TELEMETRY_OPT_OUT_ARGS

        return [
            "docker", "run", "-d", *ContainerLogOptions.args("speech"), "--name", STT_CONTAINER_NAME,
            *ContainerRestart.args(), "--network", SIDECAR_NETWORK,
            "-p", f"127.0.0.1:{STT_HOST_PORT}:8000",
            "-v", f"{STT_CACHE_VOLUME}:/home/ubuntu/.cache/huggingface",
            *TELEMETRY_OPT_OUT_ARGS,
            *(["-e", "HF_HUB_OFFLINE=1"] if weights_cached else []),
            STT_IMAGE,
        ]  # fmt: skip

    @classmethod
    def start(cls, wait_for_model: bool = True) -> bool:
        """Makes the server run on the sidecar network and fetches its model.

        A stopped container on the sidecar network is started; one on another network (the
        default bridge) is replaced.

        Args:
            wait_for_model (bool): Wait until the server listens and has its model (~500 MB
                once); otherwise both happen in the container's background (`server start`,
                which must not wait for them, so a failure there is not seen here).

        Returns:
            bool: True if the server has its model once this returns; without `wait_for_model`,
            if the container runs and its background fetch was started.
        """
        cls.problem = ""
        if not SidecarNetwork.ensure():
            cls.problem = f"Could not create the Docker network {SIDECAR_NETWORK}."
            return False
        mode = SidecarNetwork.network_mode(STT_CONTAINER_NAME)
        if mode and mode != SIDECAR_NETWORK:
            subprocess.run(
                ["docker", "rm", "-f", STT_CONTAINER_NAME],
                capture_output=True,
                timeout=60,
                check=False,
            )
        state = cls.state()
        if not state:
            cached = cls.weights_in_volume()
            if not cached:
                from dreamference.config.airgapped_resolver import AirgappedResolver

                refusal = AirgappedResolver.refuse_fetch(
                    f"the speech model {STT_MODEL}, which is missing,",
                    "copy it into the Docker volume "
                    f"{STT_CACHE_VOLUME} from a machine that has internet, or lift the air gap "
                    "with `ragon airgapped default off`.",
                )
                if refusal:
                    cls.problem = refusal
                    return False
            result = subprocess.run(
                cls.run_command(cached), capture_output=True, text=True, timeout=600, check=False
            )
            if result.returncode != 0:
                cls.problem = (
                    f"Could not start the speech-to-text server: {result.stderr.strip()[:200]}"
                )
                return False
        elif state != RUNNING:
            started = subprocess.run(
                ["docker", "start", STT_CONTAINER_NAME],
                capture_output=True,
                text=True,
                timeout=60,
                check=False,
            )
            if started.returncode != 0:
                cls.problem = (
                    f"Could not start {STT_CONTAINER_NAME}: {started.stderr.strip()[:200]}"
                )
                return False
        return cls._fetch_model() if wait_for_model else cls._fetch_model_in_background()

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

        The server asks the model hub even about a model it has, so a node without the internet
        is not asked to fetch one that is on its disk.

        Returns:
            bool: True if the server has the model; otherwise `problem` says why not.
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
            return False
        if listed.returncode != 0:
            cls.problem = (
                f"The server did not answer within {STT_LISTEN_LIMIT_S} s: {cls._reason(listed)}"
            )
            return False
        if cls._lists_the_model(listed.stdout):
            return True
        try:
            fetched = subprocess.run(
                cls._curl("-X", "POST", f"{STT_MODELS_URL}/{STT_MODEL}"),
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
    def fetch_script(cls, model: str) -> str:
        """The shell script that, inside the server's container, fetches a model it does not list.

        Args:
            model (str): The model's id.

        Returns:
            str: The script: it waits for the server and asks for the model at most once.
        """
        wait = " ".join(cls._until_it_listens())
        return (
            f"models=$(curl -sSf {wait} {STT_MODELS_URL}) || exit 1; "
            f"case $models in *'\"{model}\"'*) exit 0;; esac; "
            f"exec curl -sSf --max-time {STT_FETCH_LIMIT_S} -X POST {STT_MODELS_URL}/{model}"
        )

    @classmethod
    def _fetch_model_in_background(cls) -> bool:
        """Leaves `_fetch_model`'s steps in the container, to run there by themselves.

        Only the question which models are there is repeated. A model that is listed is not
        fetched; another is asked for once, within `STT_FETCH_LIMIT_S`.

        Returns:
            bool: True once Docker started it; its own outcome is not known here.
        """
        script = cls.fetch_script(STT_MODEL)
        started = subprocess.run(
            ["docker", "exec", "-d", STT_CONTAINER_NAME, "sh", "-c", script],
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
        """Starts the server on a node when it is absent.

        As `server start` does for the Google service (decided). Never raises, and the model
        downloads in the background: the model server must start anyway.

        Returns:
            Optional[bool]: None when this machine is not a node or the container exists already
            (running or not); otherwise whether it started (see `problem` when it did not).
        """
        from dreamference.node.node_identity import NodeIdentity

        try:
            if not NodeIdentity.read() or cls.state():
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
