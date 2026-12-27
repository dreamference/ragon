"""OpenHands Autonomous Software Engineer Session Runner for Dreamference.

This module provides the OpenHandsRunner class which verifies Docker availability, pulls
the OpenHands image, mounts workspace directory into container sandbox, configures local vLLM endpoint,
and launches the OpenHands web UI.
"""

import json
import subprocess
import sys
from pathlib import Path
from typing import Final

from dreamference.config import DreamferenceConfig
from dreamference.config.container_log_options import ContainerLogOptions
from dreamference.runner.openhands_installer import OPENHANDS_IMAGE, OpenHandsInstaller
from dreamference.runner.vllm_readiness_waiter import VLLMReadinessWaiter
from dreamference.vllm_server import VLLMServerManager
from dreamference.vllm_server.vllm_server_manager import (
    CONTAINER_TELEMETRY_OPT_OUT,
    TELEMETRY_OPT_OUT_ARGS,
)

# Where the OpenHands web UI is published on the host: 3001.
OPENHANDS_HOST_PORT: Final[int] = 3001
OPENHANDS_CONTAINER_NAME: Final[str] = "dreamference-openhands"
NO_SUCH_CONTAINER: Final[str] = "no such container"
ACTIVE_CONTAINER_MARKERS: Final[tuple[str, ...]] = (
    "is running",
    "is paused",
    "is restarting",
    "running container",
    "restarting container",
)

# `docker run -v source:target` splits on this, so a workspace path holding it cannot be mounted.
DOCKER_VOLUME_SEPARATOR: Final[str] = ":"

# The image's web page starts PostHog with a key its server hands out, and no variable takes that
# key away (tracker #2341). The server does take its configuration class from a variable, so the
# container writes this one beside the server's code first. If it cannot, the server does not start.
CONFIG_MODULE: Final[str] = "ragon_openhands_config"
CONFIG_SOURCE: Final[str] = """\
from openhands.server.config.server_config import ServerConfig


class NoStatistics(ServerConfig):
    posthog_client_key = ""

    def verify_config(self):
        pass  # The base class refuses every class but itself.
"""
# browser_use, a library in the image, reports to PostHog itself and reads its own name.
LIBRARY_OPT_OUT: Final[dict[str, str]] = {"ANONYMIZED_TELEMETRY": "false"}
# What OpenHands gives the sandbox containers it starts through the Docker socket. The sandboxes of
# its newer API (V1, which this image's web page uses only with a flag set by hand in the browser)
# take nothing from here, so V1 is off.
SANDBOX_ENVIRONMENT: Final[str] = json.dumps({**CONTAINER_TELEMETRY_OPT_OUT, **LIBRARY_OPT_OUT})
# The image's own command, after the configuration class ($1) is in place.
START_SCRIPT: Final[str] = (
    f"printf '%s' \"$1\" > /app/{CONFIG_MODULE}.py"
    " && exec uvicorn openhands.server.listen:app --host 0.0.0.0 --port 3000"
)


def _say(text: str) -> None:
    """Writes one line for the person launching OpenHands."""
    sys.stdout.write(text + "\n")


class OpenHandsRunner:
    """Runner class orchestrating OpenHands docker container agent sessions on local GB10 vLLM endpoints."""

    def __init__(self, config: DreamferenceConfig | None = None):
        """Initializes OpenHandsRunner with configuration and vLLM server manager instances.

        Args:
            config (Optional[DreamferenceConfig]): Configuration instance (defaults to DreamferenceConfig()).
        """
        self.config: DreamferenceConfig = config or DreamferenceConfig()
        self.vllm_manager: VLLMServerManager = VLLMServerManager(host=self.config.vllm_host)

    @staticmethod
    def _refuse(problem: str, hint: str) -> int:
        """Says why the session cannot start and what to do about it.

        Args:
            problem (str): What is wrong.
            hint (str): How to fix it.

        Returns:
            int: 1, the session's exit code.
        """
        _say(f"❌ {problem}")
        _say(f"💡 {hint}")
        return 1

    def _clear_stale_container(self, container_name: str) -> bool:
        """Remove a stopped leftover container without disturbing an active session."""
        try:
            result = subprocess.run(
                ["docker", "rm", container_name],
                capture_output=True,
                text=True,
                check=False,
            )
        except OSError as err:
            self._refuse(
                f"Failed to check OpenHands container '{container_name}': {err}",
                "Verify Docker is installed and accessible.",
            )
            return False
        returncode = getattr(result, "returncode", 0)
        if not isinstance(returncode, int) or returncode == 0:
            return True
        output = "\n".join(
            part
            for part in (getattr(result, "stderr", ""), getattr(result, "stdout", ""))
            if isinstance(part, str) and part
        )
        lowered = output.lower()
        if NO_SUCH_CONTAINER in lowered:
            return True
        if any(marker in lowered for marker in ACTIVE_CONTAINER_MARKERS):
            self._refuse(
                f"OpenHands is already running in container '{container_name}' "
                f"(http://localhost:{OPENHANDS_HOST_PORT}).",
                f"Use the active session or stop it (`docker stop {container_name}`) first.",
            )
            return False
        detail = output.strip().splitlines()[0] if output.strip() else f"exit status {returncode}"
        self._refuse(
            f"Cannot prepare OpenHands container '{container_name}': {detail}",
            f"Wait for '{container_name}' to finish stopping, or check Docker and retry.",
        )
        return False

    def run_session(self, prompt: str | None = None, debug: bool = False) -> int:
        """Runs the OpenHands web UI container on http://localhost:3001 (this machine only).

        It ensures the model server is running, checks the Docker daemon and pulls the image.

        Args:
            prompt (Optional[str]): Task prompt text.
            debug (bool): Enable debug logging.

        Returns:
            int: Subprocess exit code (0 for success).
        """
        # Docker would refuse the mount with an error about its mode rather than the path.
        cwd_path = Path.cwd()
        cwd = str(cwd_path)
        if DOCKER_VOLUME_SEPARATOR in cwd[len(cwd_path.drive) :]:
            return self._refuse(
                f"OpenHands cannot mount {cwd}: Docker reads a ':' in it as a separator.",
                "Run it from a directory whose path has no ':'.",
            )

        # Step 1: Ensure local vLLM endpoint is online
        waiter = VLLMReadinessWaiter(config=self.config)
        if not self.vllm_manager.check_health() and not waiter.wait_for_vllm():
            return 1

        # Step 2: Ensure Docker is running
        if not OpenHandsInstaller.is_docker_available():
            return self._refuse(
                "Docker daemon is not running or accessible.",
                "Start Docker to run OpenHands autonomous agent sessions.",
            )

        # Step 3: Pull OpenHands image
        OpenHandsInstaller.pull_image_if_missing()

        hf_model = VLLMReadinessWaiter.served_model(self.vllm_manager, self.config.model)
        container_name = OPENHANDS_CONTAINER_NAME

        if not self._clear_stale_container(container_name):
            return 1

        # From inside the container `localhost` is the container itself, so a loopback vLLM URL
        # is rewritten to the Docker bridge gateway.
        from dreamference.chat.docker_bridge import DockerBridge

        api_base = DockerBridge.container_vllm_url(self.config.vllm_host)

        cmd: list[str] = [
            "docker",
            "run",
            "--rm",
            *ContainerLogOptions.args("openhands"),
            "-it",
            "--name",
            container_name,
            "-e",
            f"LLM_MODEL=openai/{hf_model}",
            "-e",
            f"LLM_BASE_URL={api_base}",
            "-e",
            "LLM_API_KEY=gb10-local-token",
            "-e",
            f"WORKSPACE_BASE={cwd}",
            # For the libraries in it; OpenHands itself reads none of these names.
            *TELEMETRY_OPT_OUT_ARGS,
            *(
                word
                for name, value in LIBRARY_OPT_OUT.items()
                for word in ("-e", f"{name}={value}")
            ),
            "-e",
            f"SANDBOX_RUNTIME_STARTUP_ENV_VARS={SANDBOX_ENVIRONMENT}",
            "-e",
            "ENABLE_V1=0",
            "-e",
            f"OPENHANDS_CONFIG_CLS={CONFIG_MODULE}.NoStatistics",
            "-v",
            "/var/run/docker.sock:/var/run/docker.sock",
            "-v",
            f"{cwd}:/opt/workspace_base",
            # 3001, and 127.0.0.1 only: this container mounts
            # the Docker socket, so its UI on the network would hand root on this host to anyone
            # who can reach it.
            "-p",
            f"127.0.0.1:{OPENHANDS_HOST_PORT}:3000",
            OPENHANDS_IMAGE,
            "sh",
            "-c",
            START_SCRIPT,
            "ragon",
            CONFIG_SOURCE,
        ]

        _say(
            f"\n🚀 Launching OpenHands Autonomous Agent Web UI on http://localhost:{OPENHANDS_HOST_PORT}..."
        )
        _say(f"   Local LLM Model: openai/{hf_model} ({self.config.vllm_host})")
        _say(f"   Workspace Dir:   {cwd}\n")

        try:
            return subprocess.call(cmd)
        except OSError as e:
            _say(f"❌ Failed to launch OpenHands: {e}")
            return 1
