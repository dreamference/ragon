"""OpenHands Autonomous Software Engineer Session Runner for Dreamference.

This module provides the OpenHandsRunner class which verifies Docker availability, pulls
the OpenHands image, mounts workspace directory into container sandbox, configures local vLLM endpoint,
and launches the OpenHands web UI.
"""

import json
import subprocess
import sys
import time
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

# One name for every workspace: they share the port, so one session runs at a time.
CONTAINER_NAME: Final[str] = "dreamference-openhands"
# States a container holds no session in; every state not named here counts as a live session.
STOPPED_STATES: Final[tuple[str, ...]] = ("exited", "dead")
# Another launch passes through `created`, and a closing session through `removing`, in a moment. One
# that stays `created` was left by a launch that failed.
PASSING_STATES: Final[tuple[str, ...]] = ("created", "removing")
PASSING_STATE_WAIT: Final[float] = 10.0
PASSING_STATE_POLL: Final[float] = 0.5
# What `docker run` exits with when Docker itself refused, a taken name included.
DOCKER_RUN_REFUSED: Final[int] = 125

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

    @staticmethod
    def _occupant() -> tuple[str, str]:
        """Looks up the container that holds the session's name.

        Returns:
            tuple[str, str]: Its id and state, both empty when there is none or Docker did not say.
        """
        looked = subprocess.run(
            [
                "docker",
                "container",
                "inspect",
                "--format",
                "{{.Id}} {{.State.Status}}",
                CONTAINER_NAME,
            ],
            capture_output=True,
            text=True,
        )
        if looked.returncode != 0:
            return "", ""
        container_id, _, state = looked.stdout.strip().partition(" ")
        return container_id, state

    @classmethod
    def _make_way(cls) -> bool:
        """Removes a stopped container that holds the session's name, and never a live one.

        The removal is unforced and by id: if the container started after the look, or another
        launch took the name, Docker leaves the live one alone.

        Returns:
            bool: False if a live session holds the name.
        """
        deadline = time.monotonic() + PASSING_STATE_WAIT
        container_id, state = cls._occupant()
        while state in PASSING_STATES and time.monotonic() < deadline:
            time.sleep(PASSING_STATE_POLL)
            container_id, state = cls._occupant()
        if not container_id:
            return True
        if state not in STOPPED_STATES + PASSING_STATES:
            return False
        subprocess.run(
            ["docker", "rm", container_id],
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
        return True

    @classmethod
    def _refuse_second_session(cls) -> int:
        """Says that a live session holds the name, and leaves it running."""
        return cls._refuse(
            f"OpenHands is already running ({CONTAINER_NAME}); that session was left as it is.",
            f"Use it on http://localhost:{OPENHANDS_HOST_PORT}, or end it with `docker stop"
            f" {CONTAINER_NAME}`: files kept only inside its container are deleted then.",
        )

    @classmethod
    def _launch(cls, cmd: list[str], banner: str) -> int:
        """Runs the session's container unless a live session holds its name.

        Args:
            cmd (list[str]): The `docker run` command.
            banner (str): What to say once the name is free.

        Returns:
            int: The container's exit code, or 1 if it was not started.
        """
        try:
            if not cls._make_way():
                return cls._refuse_second_session()
            _say(banner)
            exit_code = subprocess.call(cmd)
            # Another launch may have taken the name since the look above.
            if exit_code == DOCKER_RUN_REFUSED and not cls._make_way():
                return cls._refuse_second_session()
            return exit_code
        except OSError as e:
            _say(f"❌ Failed to launch OpenHands: {e}")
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
            CONTAINER_NAME,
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

        return self._launch(
            cmd,
            f"\n🚀 Launching OpenHands Autonomous Agent Web UI on http://localhost:{OPENHANDS_HOST_PORT}...\n"
            f"   Local LLM Model: openai/{hf_model} ({self.config.vllm_host})\n"
            f"   Workspace Dir:   {cwd}\n",
        )
