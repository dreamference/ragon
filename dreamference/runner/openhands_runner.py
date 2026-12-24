"""OpenHands Autonomous Software Engineer Session Runner for Dreamference.

This module provides the OpenHandsRunner class which verifies Docker availability, pulls
the OpenHands image, mounts workspace directory into container sandbox, configures local vLLM endpoint,
and launches the OpenHands web UI.
"""

import subprocess
import sys
from pathlib import Path
from typing import Final

from dreamference.config import DreamferenceConfig
from dreamference.config.container_log_options import ContainerLogOptions
from dreamference.runner.openhands_installer import OPENHANDS_IMAGE, OpenHandsInstaller
from dreamference.runner.vllm_readiness_waiter import VLLMReadinessWaiter
from dreamference.vllm_server import VLLMServerManager
from dreamference.vllm_server.vllm_server_manager import TELEMETRY_OPT_OUT_ARGS

# Where the OpenHands web UI is published on the host: 3001.
OPENHANDS_HOST_PORT: Final[int] = 3001

# `docker run -v source:target` splits on this, so a workspace path holding it cannot be mounted.
DOCKER_VOLUME_SEPARATOR: Final[str] = ":"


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
        container_name = "dreamference-openhands"

        # Remove stale container if present
        subprocess.run(
            ["docker", "rm", "-f", container_name],
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )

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
            # OpenHands reports to PostHog; its web page and start script read their own names.
            *TELEMETRY_OPT_OUT_ARGS,
            "-e",
            "VITE_DO_NOT_TRACK=1",
            "-e",
            "AGENT_CANVAS_DISABLE_TELEMETRY=1",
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
