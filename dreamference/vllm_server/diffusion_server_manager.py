"""Diffusion sidecar lifecycle for Dreamference.

This module provides DiffusionServerManager, which runs the configured diffusion model beside
the main vLLM server. It lives in `vllm_server/` rather than a package of its own because this
package is, in practice, the model-serving-lifecycle subsystem — one more manager and one
serving script did not earn an eighth top-level package.

A diffusion checkpoint cannot be served by vLLM (its remote code generates by block denoising,
not autoregression), so the sidecar is a plain `docker run` of an image that carries torch and
transformers, with `diffusion_openai_service.py` bind-mounted in as the entrypoint. That image is
the one a vLLM or SGLang recipe of the main model runs in; ragon-serve's has neither library, so
beside the default model it is the one of its SGLang recipe. Where there is none, the start is
refused. Where it is not on the machine yet, the main model does not wait for it: the image is
downloaded once that model serves, and the sidecar starts when the model server is next restarted.

No PSI watchdog and no host-safety gate: the container runs under a fixed memory cap small
enough that its worst case sits below any pressure threshold, which is the hardening a 0.6B
model needs. `ragon-admin server start` starts the sidecar *before* the vLLM launch on purpose —
vLLM's pre-flight reads current free memory, so a sidecar already resident is accounted for,
where the reverse order lets a marginal KV check pass and then lose the sidecar's memory
mid-load.
"""

import os
import re
import subprocess
import sys
import time
from pathlib import Path
from typing import Final

from dreamference.config.airgap_refusal_error import AirgapRefusalError
from dreamference.config.airgapped_resolver import AirgappedResolver
from dreamference.config.container_log_options import ContainerLogOptions
from dreamference.config.container_restart import ContainerRestart
from dreamference.config.port_claim import PortClaim
from dreamference.hardware.gpu_platform import PLATFORM_GB10, current_platform
from dreamference.vllm_server.vllm_server_manager import (
    DEFAULT_VLLM_IMAGE,
    TELEMETRY_OPT_OUT_ARGS,
    VLLMServerManager,
)

DEFAULT_DIFFUSION_PORT: Final[int] = 8001
DEFAULT_DIFFUSION_HOST: Final[str] = "http://localhost:8001"

# Worst case for the models this serves is ~3 GB (weights + activations + CUDA context); the cap
# turns a runaway load into a contained OOM kill instead of host memory pressure.
CONTAINER_MEMORY_CAP_GB: Final[int] = 8

# Same first-to-die bias the vLLM container gets.
CONTAINER_OOM_SCORE_ADJ: Final[int] = 800

# Where the serving script lands inside the container.
CONTAINER_SERVICE_PATH: Final[str] = "/opt/dreamference/diffusion_openai_service.py"

# What /health answers once the model is loaded, and the status it reports when the load failed.
HTTP_OK: Final[int] = 200
# How long a start waits for the service to have its port, and how often it looks.
START_WAIT_S: Final[float] = 20.0
START_POLL_S: Final[float] = 0.2
# What `docker inspect` says of a container that runs and never ended: its state and its restarts.
STILL_RUNS: Final[list[str]] = ["running", "0"]
# How `docker inspect` says that the container is gone, in any version's wording.
GONE: Final[re.Pattern[str]] = re.compile("no such (object|container)", re.IGNORECASE)
STATUS_ERROR: Final[str] = "error"


def _say(text: str) -> None:
    """Writes one line about the diffusion sidecar for the person running Ragon."""
    sys.stdout.write(text + "\n")
    sys.stdout.flush()


class DiffusionServerManager:
    """Manages the Docker container serving the diffusion model.

    Mirrors VLLMServerManager's start/stop/remove/check_health surface at sidecar scale: no
    launch-arg recipe layering, no watchdog, no pre-flight gates — a fixed memory cap does the
    containment a 0.6B load needs.
    """

    def __init__(self, host: str = DEFAULT_DIFFUSION_HOST):
        """Initializes DiffusionServerManager with target host endpoint URL.

        Args:
            host (str): Target HTTP endpoint URL (default 'http://localhost:8001').
        """
        self.host: str = host.rstrip("/")
        # The image `start_server` did not find here, for `fetch_missing_image`.
        self.missing_image: str | None = None
        # Whether the container runs but had not opened its port when `start_server` stopped waiting.
        self.still_starts: bool = False

    def check_health(self, timeout: float = 2.0) -> bool:
        """Reports whether the sidecar is up with its model loaded.

        Args:
            timeout (float): Request timeout in seconds.

        Returns:
            bool: True when /health answers 200 (the service returns 503 while loading).
        """
        # Not at the top: `ragon-admin` imports this for every command (tests/test_cli_startup.py).
        import requests

        try:
            return requests.get(f"{self.host}/health", timeout=timeout).status_code == HTTP_OK
        except requests.RequestException:
            return False

    def get_load_state(self, timeout: float = 2.0) -> str | None:
        """Returns the sidecar's own description of its load state, if reachable.

        Args:
            timeout (float): Request timeout in seconds.

        Returns:
            Optional[str]: 'ok', 'loading', the load error text, or None when unreachable.
        """
        import requests

        try:
            payload = requests.get(f"{self.host}/health", timeout=timeout).json()
        except (requests.RequestException, ValueError):
            return None
        if payload.get("status") == STATUS_ERROR:
            return payload.get("error") or STATUS_ERROR
        return payload.get("status")

    @classmethod
    def resolve_docker_image(cls, diffusion_model: str, main_model: str) -> str:
        """Picks the image the sidecar runs in.

        The diffusion entry's own `launch_overrides['docker_image']` wins if set — the same
        per-model pin every vLLM recipe gets. Otherwise it is the image of the main model's first
        recipe, the default one before the others, whose engine runs on torch. ragon-serve does
        not, and in its image the sidecar would answer 503 for good. DEFAULT_VLLM_IMAGE is only
        for a main model without a pin, which runs in it itself: anywhere else it would mean a
        surprise multi-gigabyte docker build to serve a 0.6B model.

        Args:
            diffusion_model (str): Diffusion model alias or HF repo ID.
            main_model (str): Main model alias or HF repo ID.

        Returns:
            str: Docker image reference.

        Raises:
            ValueError: When no image with torch is pinned: every recipe of the main model
                is ragon-serve's, or the machine is not a GB10 (the pinned images are NVIDIA's).
        """
        from dreamference.hardware import get_model_launch_overrides
        from dreamference.hardware.model_matrix_registry import ENGINE_RAGON, ModelMatrixRegistry

        own = get_model_launch_overrides(diffusion_model).get("docker_image")
        if own:
            return own
        if current_platform() == PLATFORM_GB10:
            # An unknown model has no engines listed; None is its (empty) default recipe.
            engines: list[str | None] = [*ModelMatrixRegistry.engines(main_model)] or [None]
            for engine in engines:
                if engine != ENGINE_RAGON:
                    recipe = get_model_launch_overrides(main_model, engine)
                    return recipe.get("docker_image", DEFAULT_VLLM_IMAGE)
        raise ValueError(
            f"it needs an image with PyTorch, and Ragon has none for {main_model} on this machine."
        )

    @classmethod
    def service_script_path(cls) -> Path:
        """Returns the host path of the serving script to bind-mount.

        Returns:
            Path: Absolute path of diffusion_openai_service.py in the installed package.
        """
        return Path(__file__).parent / "diffusion_openai_service.py"

    def build_launch_command(
        self,
        model: str,
        main_model: str,
        port: int = DEFAULT_DIFFUSION_PORT,
        hf_token: str | None = None,
    ) -> list:
        """Constructs the `docker run` command for the diffusion sidecar.

        Args:
            model (str): Diffusion model alias or HF repo ID.
            main_model (str): Main model alias, used only to resolve the image.
            port (int): Host port the service binds (the container runs with host networking).
            hf_token (Optional[str]): HuggingFace token for gated checkpoints.

        Returns:
            list: Full docker run argv.
        """
        from dreamference.hardware import resolve_model_hf_repo
        from dreamference.hardware.model_downloader import ModelDownloader

        hf_repo = resolve_model_hf_repo(model)
        docker_image = self.resolve_docker_image(model, main_model)

        cmd = [
            "docker",
            "run",
            "-d",
            *ContainerLogOptions.args("diffusion"),
            "--pull=never",
            "--network",
            "host",
            *ContainerRestart.args(),
            "--name",
            f"dreamference-diffusion-{port}",
            "--gpus",
            "all",
            f"--memory={CONTAINER_MEMORY_CAP_GB}g",
            f"--memory-swap={CONTAINER_MEMORY_CAP_GB}g",
            f"--oom-score-adj={CONTAINER_OOM_SCORE_ADJ}",
            *ModelDownloader.container_volume_args(),
            "-v",
            f"{self.service_script_path()}:{CONTAINER_SERVICE_PATH}:ro",
            "-v",
            f"{self.service_script_path().parents[1] / 'numeric_http_server.py'}:"
            "/opt/dreamference/dreamference/numeric_http_server.py:ro",
            "-e",
            f"DREAMFERENCE_DIFFUSION_MODEL_ID={hf_repo}",
            "-e",
            f"DREAMFERENCE_DIFFUSION_PORT={port}",
            *TELEMETRY_OPT_OUT_ARGS,
            *ModelDownloader.offline_env_args(hf_repo),
        ]
        if hf_token:
            # By name only: Docker copies the value from the environment start_server gives the
            # `docker run`, so the token never appears in the command or in `ps`.
            cmd.extend(["-e", "HF_TOKEN"])
        cmd.extend(["--entrypoint", "python3", docker_image, CONTAINER_SERVICE_PATH])
        return cmd

    @classmethod
    def image_is_here(cls, image: str) -> bool:
        """Tells whether Docker has the image, so that a start downloads nothing.

        Args:
            image (str): Docker image reference.

        Returns:
            bool: True when it is on this machine.
        """
        present = subprocess.run(
            ["docker", "image", "inspect", image],
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
        return present.returncode == 0

    @classmethod
    def image_size(cls, image: str) -> str:
        """Says how large an image is, in brackets after a space, or nothing where it is unknown.

        Args:
            image (str): Docker image reference.

        Returns:
            str: The text to put behind the image's name.
        """
        from dreamference.hardware.model_matrix_registry import IMAGE_SIZES

        return f" ({IMAGE_SIZES[image]})" if image in IMAGE_SIZES else ""

    def fetch_missing_image(self) -> None:
        """Downloads the image `start_server` did not find, with Docker's progress shown.

        For after the main model answers: it must not wait for this. The sidecar is not started
        here. It has to be resident before the main model's pre-flight reads free memory; beside a
        loaded model it would take memory that check has already given away.
        """
        image = self.missing_image
        if image is None:
            return
        _say(
            f"🌫️  Downloading the diffusion sidecar's image{self.image_size(image)}. The main model "
            "is already serving; Ctrl-C stops only this download."
        )
        try:
            here = VLLMServerManager().ensure_docker_image(image)
        except KeyboardInterrupt:
            here = False
            _say("")
        except AirgapRefusalError as refusal:  # switched on since the start
            here = False
            _say(f"⚠️  {refusal}")
        if here:
            # Stopped first: a second start is refused while the loaded model holds the memory.
            _say(
                "🌫️  The diffusion sidecar's image is here. The sidecar starts when you restart the "
                "model server: `ragon-admin server stop && ragon-admin server start`."
            )
        else:
            _say(
                "⚠️  The diffusion sidecar's image is not here; the main model keeps serving. The "
                "next restart of the model server tries again, `--no-diffusion` leaves it out."
            )

    def require_everything_here(self, model: str, main_model: str) -> None:
        """On an air-gapped node, stops a start that would fetch the image or the weights.

        Args:
            model (str): Diffusion model alias or HF repo ID.
            main_model (str): Main model alias, used to resolve the image.

        Raises:
            AirgapRefusalError: Naming what is missing and how to bring it.
        """
        if not AirgappedResolver.node_is_airgapped():
            return
        from dreamference.hardware import resolve_model_hf_repo
        from dreamference.hardware.model_downloader import ModelDownloader

        image = self.resolve_docker_image(model, main_model)
        if not self.image_is_here(image):
            AirgappedResolver.require_fetch(
                f"the Docker image '{image}'",
                "load it from a file made elsewhere (`docker load -i`), or lift the air gap "
                "with `ragon airgapped default off`.",
            )
        repo = resolve_model_hf_repo(model)
        if not ModelDownloader.is_model_complete(repo):
            AirgappedResolver.require_fetch(
                f"the weights of '{model}' ({repo})",
                "copy them into the Hugging Face cache (HF_HOME) from a machine that has "
                "internet, or lift the air gap with `ragon airgapped default off`.",
            )

    def start_server(
        self,
        model: str,
        main_model: str,
        port: int = DEFAULT_DIFFUSION_PORT,
        hf_token: str | None = None,
        main_image: str | None = None,
    ) -> bool:
        """Starts the diffusion sidecar container, replacing any previous one on the port.

        The model loads in the background inside the container; callers that need the endpoint
        live should poll :meth:`check_health`.

        Args:
            model (str): Diffusion model alias or HF repo ID.
            main_model (str): Main model alias, used to resolve the image.
            port (int): Host port for the service.
            hf_token (Optional[str]): HuggingFace token for gated checkpoints.
            main_image (Optional[str]): The image the main model is about to run in. When the
                sidecar shares it, a missing one is fetched here: the main model needs it anyway.

        Returns:
            bool: True when the service has its port; False when it did not start or ended at once,
            when there is no image with torch to run it in, or when that image is not on this
            machine (`missing_image` then names it): nothing is left running. False as well when it
            has not opened its port in time (`still_starts`): it goes on. Each is said in one line.

        Raises:
            AirgapRefusalError: When the node is air-gapped and the image or the weights are missing;
                a sidecar that is already there stays, unless its image has no torch.
        """
        try:
            image = self.resolve_docker_image(model, main_model)
        except ValueError as error:
            # A container from an older Ragon can never load its model, and restarts at boot.
            self.remove_leftover(port)
            _say(f"⚠️  Diffusion sidecar not started: {error}")
            return False
        try:
            self.require_everything_here(model, main_model)
        except AirgapRefusalError:
            if self.leftover_has_no_torch(port):
                self.remove_leftover(port)
            raise
        container_name = f"dreamference-diffusion-{port}"
        from dreamference.advisor.serve_only import AdvisorServeOnly
        from dreamference.vllm_server.diffusion_openai_service import BIND_ADDRESS

        with AdvisorServeOnly.admission():  # a setup may have stopped it, to start it again later
            subprocess.run(
                ["docker", "rm", "-f", container_name],
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
            )
        if PortClaim.taken(BIND_ADDRESS, port):  # the old one is gone, so another program's
            _say(f"⚠️  Diffusion sidecar not started: {PortClaim.advice(port)}")
            return False
        if not self.image_is_here(image) and not (
            image == main_image and VLLMServerManager().ensure_docker_image(image)
        ):
            self.missing_image = image
            _say(
                f"🌫️  Diffusion sidecar not started: its image {image} is not here"
                f"{self.image_size(image)}. The main model starts now, and Docker downloads the "
                "image after that. `--no-diffusion` leaves the sidecar out."
            )
            return False
        cmd = self.build_launch_command(model, main_model, port=port, hf_token=hf_token)
        env = {**os.environ, "HF_TOKEN": hf_token} if hf_token else None
        with AdvisorServeOnly.admission():  # never beside a half of the advisor model
            result = subprocess.run(cmd, capture_output=True, text=True, env=env)
        if result.returncode != 0:
            _say(f"⚠️  Diffusion sidecar failed to start: {result.stderr.strip()}")
            return False
        serves, ended = self._has_its_port(result.stdout.strip())
        if ended:
            why = PortClaim.advice(port) if PortClaim.taken(BIND_ADDRESS, port) else ended
            PortClaim.remove_made(result)  # Docker would start it again for ever
            _say(f"⚠️  Diffusion sidecar not started: {why}")
            return False
        self.still_starts = not serves
        _say(
            f"🌫️  Diffusion sidecar '{container_name}' started ({model}) at {self.host}"
            if serves
            else f"⚠️  Diffusion sidecar '{container_name}' has not opened port {port} after "
            f"{START_WAIT_S:.0f} seconds. It is still starting; `docker logs {container_name}` "
            "shows how far it is."
        )
        return serves

    @staticmethod
    def _has_its_port(container: str) -> tuple[bool, str]:
        """Waits until the service says that it has its port, for `START_WAIT_S` at most.

        Returns:
            tuple[bool, str]: Whether it said so and runs, and the last line of one that ended.
            Neither for one that still starts.
        """
        from dreamference.vllm_server.diffusion_openai_service import SERVING

        look = ["docker", "inspect", "-f", "{{.State.Status}} {{.RestartCount}}", container]
        deadline = time.monotonic() + START_WAIT_S
        while True:
            logs = subprocess.run(["docker", "logs", container], capture_output=True, text=True)
            lines = f"{logs.stdout}\n{logs.stderr}".strip().splitlines()
            # Asked after the logs: it may end while Docker reads them.
            found = subprocess.run(look, capture_output=True, text=True)
            # A daemon that does not answer says nothing about the container: ask again.
            if found.returncode != 0 and not GONE.search(found.stderr):
                if time.monotonic() > deadline:
                    return False, ""
                time.sleep(START_POLL_S)
                continue
            state = found.stdout.split()
            if state != STILL_RUNS:
                return False, lines[-1] if lines else "its program ended"
            if any(f"] {SERVING} " in line for line in lines):
                return True, ""
            if time.monotonic() > deadline:
                return False, ""
            time.sleep(START_POLL_S)

    def stop_server(self, port: int = DEFAULT_DIFFUSION_PORT) -> bool:
        """Stops the diffusion sidecar container.

        Args:
            port (int): Port the sidecar was started on.

        Returns:
            bool: False when docker refused to stop the container (it still runs).
        """
        container_name = f"dreamference-diffusion-{port}"
        _say(f"🛑 Stopping diffusion container: {container_name}")
        result = subprocess.run(
            ["docker", "stop", container_name],
            stdout=subprocess.DEVNULL,
            stderr=subprocess.PIPE,
            text=True,
        )
        reason = (result.stderr or "").strip()
        # No container is the ordinary case on a node whose sidecar never started.
        if result.returncode and not GONE.search(reason):
            _say(
                f"❌ Container {container_name} is still running: {reason or 'docker stop failed'}"
            )
            return False
        _say(f"✅ Container {container_name} stopped.")
        return True

    @classmethod
    def leftover_has_no_torch(cls, port: int = DEFAULT_DIFFUSION_PORT) -> bool:
        """Tells whether the sidecar container on the port was made in a ragon-serve image.

        An older Ragon put it there. Without torch it answers 503 for good, and it comes back at
        every boot. The images are compared by repository, since each release pins another digest.

        Args:
            port (int): Port the sidecar was started on.

        Returns:
            bool: True for such a container; False for any other, or when there is none.
        """
        from dreamference.hardware.model_matrix_registry import QWEN38_RAGON_IMAGES

        container = f"dreamference-diffusion-{port}"
        found = subprocess.run(
            ["docker", "container", "inspect", "--format", "{{.Config.Image}}", container],
            capture_output=True,
            text=True,
        )
        repository = found.stdout.strip().partition("@")[0]
        return repository in {image.partition("@")[0] for image in QWEN38_RAGON_IMAGES.values()}

    @classmethod
    def remove_leftover(cls, port: int = DEFAULT_DIFFUSION_PORT) -> None:
        """Removes a sidecar container left from before diffusion was switched off, without a word.

        The container runs with `--restart unless-stopped`, so one started by an older Ragon
        would come back at every boot and hold memory for a model nothing uses. A missing
        container is the normal case and is not an error.

        Args:
            port (int): Port the sidecar was started on.
        """
        subprocess.run(
            ["docker", "rm", "-f", f"dreamference-diffusion-{port}"],
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )

    def remove_server(self, port: int = DEFAULT_DIFFUSION_PORT) -> bool:
        """Removes the diffusion sidecar container.

        Args:
            port (int): Port the sidecar was started on.

        Returns:
            bool: False when Docker refused to remove the container.
        """
        container_name = f"dreamference-diffusion-{port}"
        _say(f"🗑️ Removing diffusion container: {container_name}")
        result = subprocess.run(
            ["docker", "rm", "-f", container_name],
            stdout=subprocess.DEVNULL,
            stderr=subprocess.PIPE,
            text=True,
        )
        reason = (result.stderr or "").strip()
        if result.returncode and not GONE.search(reason):
            _say(f"❌ Container {container_name} was not removed: {reason or 'docker rm failed'}")
            return False
        return True
