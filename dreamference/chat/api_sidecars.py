"""The node's embedding and text-to-speech services, started with the node.

Specified in specs/DREAMFERENCE_RAGON_CLAUDE_API.md §10.5 (CL-60). While `[features] claude_api` is
on, `server start` runs two containers on the CPU, both from the speech-to-text image:

- `dreamference-embeddings` (`127.0.0.1:8201`) runs the folder `embedding` with the model of the
  document index, which `ragon-admin docs setup` puts on a node. It fetches nothing.
- `dreamference-tts` (`127.0.0.1:8202`) runs the image's own server with Kokoro-82M, fetched once
  into a named volume.

Each has a hard memory cap without swap, and the model server's pre-load check sets both caps aside
(`allowances`). On an air-gapped node the embedding service starts from the image that is there, and
text to speech, which fetches its model, is not created. A port that the owner names in
`[api_services]` is the owner's own service: then Ragon's is not started, and one left from before
is removed, as with the switch off.

Nothing here prints: `ensure_on_node` returns what failed, for the caller to say.
"""

import os
import pathlib
import subprocess
import sys
from typing import Final

from dreamference.chat import embedding
from dreamference.chat.api_sidecar import EMBEDDINGS, SIDECARS, SPEECH, ApiSidecar
from dreamference.chat.sidecar_network import SIDECAR_NETWORK, SidecarNetwork
from dreamference.chat.speech_sidecar import RUNNING, STT_IMAGE, SpeechSidecar
from dreamference.config.container_log_options import ContainerLogOptions
from dreamference.config.container_restart import ContainerRestart
from dreamference.node.node_settings import LINUX, NodeSettings
from dreamference.runner import docs_index_setup

TTS_CACHE_VOLUME: Final[str] = f"{SPEECH.container}-cache"
CONTAINER_PORT: Final[int] = 8000
CPUS: Final[int] = embedding.THREADS
IMAGE_GROUP: Final[int] = 1000
PYTHON: Final[str] = "/home/ubuntu/speaches/.venv/bin/python"
MODEL_FILES: Final[tuple[str, ...]] = ("model.onnx", "tokenizer.json")
MIB_IN_GB: Final[float] = 2**20 / 1e9


class ApiSidecars:
    """Starts and removes the two services and says what memory they may take."""

    @classmethod
    def _docker(cls, *arguments: str, timeout: int = 60) -> subprocess.CompletedProcess[str]:
        """Runs one docker command and returns what came of it."""
        return subprocess.run(
            ["docker", *arguments], capture_output=True, text=True, timeout=timeout, check=False
        )

    @classmethod
    def state(cls, sidecar: ApiSidecar) -> str:
        """The container's Docker state, "" when there is none."""
        found = cls._docker("inspect", sidecar.container, "--format", "{{.State.Status}}")
        return found.stdout.strip() if found.returncode == 0 else ""

    @classmethod
    def wanted(cls, sidecar: ApiSidecar) -> bool:
        """Whether this node runs the service: the switch is on and the owner names no own port."""
        return (
            sys.platform == LINUX
            and NodeSettings.claude_api()
            and not NodeSettings.names_api_service(sidecar.name)
        )

    @classmethod
    def run_command(cls, sidecar: ApiSidecar) -> list[str]:
        """The arguments of `docker run`: on loopback, on the CPU, under a hard cap without swap."""
        # Imported here: the model server's own module asks this one for its allowances.
        from dreamference.vllm_server.vllm_server_manager import TELEMETRY_OPT_OUT_ARGS

        cap = f"{sidecar.cap_mib}m"
        common = [
            "run", "-d", *ContainerLogOptions.args(sidecar.name), "--name", sidecar.container,
            *ContainerRestart.args(), "--network", SIDECAR_NETWORK,
            "--memory", cap, "--memory-swap", cap, "--cpus", str(CPUS),
            "-p", f"127.0.0.1:{sidecar.port}:{CONTAINER_PORT}",
            *TELEMETRY_OPT_OUT_ARGS,
        ]  # fmt: skip
        if sidecar is SPEECH:
            volume = f"{TTS_CACHE_VOLUME}:/home/ubuntu/.cache/huggingface"
            return [*common, "-v", volume, "-e", "ENABLE_UI=false", STT_IMAGE]
        # The mounted files may be readable for their owner only, the image's own for its group.
        user = ["--user", f"{os.getuid()}:{IMAGE_GROUP}"] if hasattr(os, "getuid") else []
        return [
            *common, *user,
            "-v", f"{docs_index_setup.DOCS_MODEL_DIR}:/model:ro",
            "-v", f"{pathlib.Path(embedding.__file__).resolve().parent}:/service/embedding:ro",
            "-w", "/service", STT_IMAGE, PYTHON, "-m", "embedding", "/model",
        ]  # fmt: skip

    @classmethod
    def start(cls, sidecar: ApiSidecar, pull: bool = True) -> str:
        """Creates the container anew, so this version's service and cap take effect.

        Args:
            sidecar (ApiSidecar): The service.
            pull (bool): Whether Docker may download an image that is not there.

        Returns:
            str: Why it did not start, "" when it did. Text to speech fetches its model in the
            container's background, so a failure there is not seen here.
        """
        if sidecar is EMBEDDINGS:
            folder = pathlib.Path(docs_index_setup.DOCS_MODEL_DIR)
            if not all((folder / name).is_file() for name in MODEL_FILES):
                cls.remove(sidecar)
                return "its model is not on this node. Fetch it with `ragon-admin docs setup`"
        if not SidecarNetwork.ensure():
            return f"the Docker network {SIDECAR_NETWORK} could not be created"
        cls.remove(sidecar)
        command = cls.run_command(sidecar)
        if not pull:
            command[1:1] = ["--pull", "never"]
        ran = cls._docker(*command, timeout=600)
        if ran.returncode != 0:
            # Docker leaves a container behind whose port was taken.
            cls.remove(sidecar)
            return ran.stderr.strip()[-200:] or f"docker ended with {ran.returncode}"
        if sidecar is SPEECH:
            script = SpeechSidecar.fetch_script(sidecar.model)
            asked = cls._docker("exec", "-d", sidecar.container, "sh", "-c", script)
            if asked.returncode != 0:
                return f"its model could not be fetched: {asked.stderr.strip()[-200:]}"
        return ""

    @classmethod
    def remove(cls, sidecar: ApiSidecar) -> None:
        """Removes the container if there is one; a volume keeps its model."""
        if cls.state(sidecar):
            cls._docker("rm", "-f", sidecar.container)

    @classmethod
    def ensure_on_node(cls, airgapped: bool = False) -> list[str]:
        """Starts the services this node runs and removes those it no longer does.

        Never raises: the model server must start anyway.

        Args:
            airgapped (bool): Whether the node is air-gapped, so nothing may be downloaded.

        Returns:
            list[str]: One sentence per service that did not start.
        """
        from dreamference.node.node_identity import NodeIdentity

        if sys.platform != LINUX or not NodeIdentity.read():
            return []
        problems = []
        for sidecar in SIDECARS:
            try:
                problem = cls.ensure(sidecar, airgapped)
            except (OSError, subprocess.SubprocessError) as error:
                # Without docker there is nothing to remove either.
                problem = str(error) if cls.wanted(sidecar) else ""
            if problem:
                problems.append(f"The {sidecar.label} service was not started: {problem}.")
        return problems

    @classmethod
    def remove_on_node(cls) -> list[str]:
        """Removes this node's service containers, once no model server is to use them.

        Never raises: the model server is stopped either way.

        Returns:
            list[str]: One sentence per service that was not removed.
        """
        from dreamference.node.node_identity import NodeIdentity

        if sys.platform != LINUX or not NodeIdentity.read():
            return []
        problems = []
        for sidecar in SIDECARS:
            try:
                if not cls.state(sidecar):
                    continue
                removed = cls._docker("rm", "-f", sidecar.container)
                problem = removed.stderr.strip()[-200:] if removed.returncode != 0 else ""
            except (OSError, subprocess.SubprocessError) as error:
                problem = str(error)
            if problem:
                problems.append(
                    f"The {sidecar.label} service was not removed: {problem}. "
                    f"Remove it with `docker rm -f {sidecar.container}`."
                )
        return problems

    @classmethod
    def ensure(cls, sidecar: ApiSidecar, airgapped: bool = False) -> str:
        """Starts one service, or removes it where it is not wanted; why it did not start, or ""."""
        if not cls.wanted(sidecar):
            cls.remove(sidecar)
            return ""
        if airgapped and sidecar is SPEECH:
            # Its model comes from the internet. One that runs has it, and is left as it is.
            if cls.state(sidecar) == RUNNING:
                return ""
            return "it fetches its model from the internet, and this node is air-gapped"
        return cls.start(sidecar, pull=not airgapped)

    @classmethod
    def allowances(cls) -> list[tuple[str, float]]:
        """The memory to set aside before the model loads: (name, GB) of each running service."""
        found = []
        for sidecar in SIDECARS:
            try:
                if cls.wanted(sidecar) and cls.state(sidecar) == RUNNING:
                    name = f"the {sidecar.label} service, {sidecar.container}"
                    found.append((name, sidecar.cap_mib * MIB_IN_GB))
            except (OSError, subprocess.SubprocessError):
                continue
        return found
