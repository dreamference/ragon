"""The image search sidecar without the web chat: `ragon-admin images start|stop|status`.

Specified in specs/DREAMFERENCE_RAGON_ASK.md §6 and specs/DREAMFERENCE_IMAGE_SEARCH.md. The
service (`image_search_service.py`, container `dreamference-image-search`) searches SearXNG's image
category, ranks the candidates with the served model's vision and keeps the winners in a store on
this machine (`~/.config/dreamference/image-search/data/images`), from which `ragon web` and the
desktop app serve them at `/images/<id>.jpg`. The agent reaches it through the `image_search` MCP
tool (`ragon-admin images mcp`, `image_search_mcp.py`).

It is created here, on the sidecar network (DOCKER §6), and a container found on any other network
is replaced.
The SigLIP pre-filter (`dreamference-siglip`) is best-effort: without it the service ranks its
first candidates directly (IMAGE_SEARCH §2), and it has no arm64 image upstream.

Nothing here prints: a failure is kept in `ImageSearchSidecar.problem` for the CLI to say.
"""

import json
import os
import pathlib
import secrets as secrets_module
import shutil
import subprocess
import sys
import time
import urllib.request
from typing import ClassVar, Final

from dreamference.chat.docker_bridge import DockerBridge
from dreamference.chat.searxng_sidecar import SEARXNG_CONTAINER_NAME
from dreamference.chat.sidecar_network import SIDECAR_NETWORK, SidecarNetwork
from dreamference.config.container_log_options import ContainerLogOptions
from dreamference.config.container_restart import ContainerRestart
from dreamference.config.host_mount_sources import HostMountSources
from dreamference.config.port_claim import PortClaim
from dreamference.node.service_key import ServiceKey

IMAGE_SEARCH_CONTAINER_NAME: Final[str] = "dreamference-image-search"
IMAGE_SEARCH_HOST_PORT: Final[int] = 8768
MACOS_PLATFORM: Final[str] = "darwin"
GATE_CA_PATH: Final[str] = "/gate-ca.pem"
# Python 3.14.7 slim, the multi-architecture index, pinned by digest: the Google service holds
# the user's OAuth tokens. Bump it for a Python security release.
IMAGE_SEARCH_SERVICE_IMAGE: Final[str] = (
    "python:3-slim@sha256:ce40764625a4ff50df3548277632e7f96c4e77fe75fa848aae9885476e7df5a4"
)
# One folder holds everything: the staged service, its secret and its store (`data/`), mounted as
# the container's `/config` and owned by the user, so `ragon web` can read the images it wrote.
IMAGE_SEARCH_DATA_DIR: Final[str] = str(
    pathlib.Path("~/.config/dreamference/image-search").expanduser()
)
IMAGE_SEARCH_SECRET_FILE: Final[str] = str(pathlib.Path(IMAGE_SEARCH_DATA_DIR) / "secret")
IMAGE_STORE_DIR: Final[str] = str(pathlib.Path(IMAGE_SEARCH_DATA_DIR) / "data" / "images")
STAGED_SERVICE: Final[str] = "service.py"
STAGED_UNREAD_BODY: Final[str] = "unread_body.py"
# The `ragon-admin` the launcher declares as the tool's server (`ragon-rs/src/images.rs` ADMIN_LINK).
SESSION_ADMIN_LINK: Final[str] = str(pathlib.Path("~/.local/bin/ragon-admin").expanduser())

# SearXNG as the sidecar network names it; it publishes only on loopback, so the network is the way.
SEARXNG_CONTAINER_URL: Final[str] = f"http://{SEARXNG_CONTAINER_NAME}:8080"

SIGLIP_CONTAINER_NAME: Final[str] = "dreamference-siglip"
SIGLIP_IMAGE: Final[str] = "michaelf34/infinity:latest-cpu"
SIGLIP_MODEL_ID: Final[str] = "google/siglip-base-patch16-224"
SIGLIP_PORT: Final[int] = 9100
SIGLIP_CONTAINER_URL: Final[str] = f"http://{SIGLIP_CONTAINER_NAME}:{SIGLIP_PORT}"
# The SigLIP container's entry point. It decides at every start, Docker's restarts included:
# with every file of the model in the volume and whole, the Hugging Face libraries are told to ask
# nobody; otherwise the server starts as before and downloads what is missing.
SIGLIP_BOOT_SCRIPT: Final[str] = """
import json, os, pathlib, sys

def whole():
    model = "models--" + sys.argv[sys.argv.index("--model-id") + 1].replace("/", "--")
    repository = pathlib.Path(os.environ.get("HF_HOME", "/app/.cache/huggingface"), "hub", model)
    snapshot = repository / "snapshots" / (repository / "refs" / "main").read_text().strip()
    for name in ("config.json", "preprocessor_config.json", "tokenizer_config.json",
                 "special_tokens_map.json", "tokenizer.json"):
        json.loads((snapshot / name).read_bytes())
    if not (snapshot / "spiece.model").stat().st_size:
        return False
    with open(snapshot / "model.safetensors", "rb") as weights:
        length = int.from_bytes(weights.read(8), "little")
        header = json.loads(weights.read(length))
        end = max(t["data_offsets"][1] for n, t in header.items() if n != "__metadata__")
        return os.fstat(weights.fileno()).st_size == 8 + length + end

try:
    if whole():
        os.environ["HF_HUB_OFFLINE"] = "1"
except Exception:
    pass
os.execvp("infinity_emb", ["infinity_emb", *sys.argv[1:]])
"""

RUNNING: Final[str] = "running"
# The states in which a container is up, or Docker is bringing it up again.
UP_STATES: Final[frozenset[str]] = frozenset({RUNNING, "restarting"})
# Docker's answer about a container that does not exist, in lower case.
NO_SUCH: Final[str] = "no such"
HEALTH_WAIT_SECONDS: Final[int] = 30

# Pillow is the service's one third-party need; the stock image lacks it and the container runs as
# the user, so it is installed into /tmp at boot (kept across a plain restart). Offline the install
# fails and the service runs without the stages that decode images.
# It is installed only as one of these two wheels (CPython 3.14, the image's, on arm64 and x86-64),
# so what PyPI publishes next never runs beside the service's secret: bump both with the image.
PILLOW_REQUIREMENT: Final[str] = (
    "pillow==13.0.0"
    " --hash=sha256:5933fcea5a5ba64c686f55c886a115cbfd92f2900460784a1e79909fdbafd7b6"
    " --hash=sha256:e91c2b1cbeae768c98752e67e717e283d68dae45717b41f2d91eaee648e37b7d"
)
BOOT_SCRIPT: Final[str] = (
    "export PIP_TARGET=/tmp/pylib PYTHONPATH=/tmp/pylib;"
    "python3 -c 'import PIL' 2>/dev/null"
    f" || (printf '%s\\n' '{PILLOW_REQUIREMENT}' > /tmp/pillow.txt"
    " && pip install -q --no-cache-dir --require-hashes --only-binary=:all: -r /tmp/pillow.txt)"
    " || true;"
    f"python3 /config/{STAGED_SERVICE}"
)


class ImageSearchSidecar:
    """Starts, stops and reports the image search sidecar, independently of any web UI."""

    # Why the last start failed, for the CLI to print; empty after a success.
    problem: ClassVar[str] = ""

    @classmethod
    def state(cls, container: str = IMAGE_SEARCH_CONTAINER_NAME) -> str:
        """Reports a container's state.

        Args:
            container (str): The container's name.

        Returns:
            str: `running`, `exited`, another Docker state, or "" when there is no container.
        """
        result = subprocess.run(
            ["docker", "inspect", container, "--format", "{{.State.Status}}"],
            capture_output=True,
            text=True,
            timeout=30,
            check=False,
        )
        return result.stdout.strip() if result.returncode == 0 else ""

    @classmethod
    def secret(cls) -> str | None:
        """Returns the shared secret `/search` requires, creating it once (mode 0600).

        The MCP server reads the same file, so its existence is also what tells the launcher that
        image search was set up on this machine.

        Returns:
            str|None: The secret, or None if it could not be stored (see `problem`).
        """
        path = pathlib.Path(IMAGE_SEARCH_SECRET_FILE)
        try:
            value = path.read_text().strip() if path.exists() else ""
            if value:
                return value
            pathlib.Path(IMAGE_SEARCH_DATA_DIR).mkdir(mode=0o700, exist_ok=True, parents=True)
            return cls._store_once(path, secrets_module.token_urlsafe(32))
        except OSError as exc:
            cls.problem = f"Could not store the image search secret: {exc}"
            return None

    @classmethod
    def _store_once(cls, path: pathlib.Path, value: str) -> str:
        """Stores a secret unless another start stored one first.

        It is written whole and private under a name of its own, then linked into place. A link
        never replaces a file, so of two first starts at once the later keeps the earlier's.

        Args:
            path (pathlib.Path): Where the secret lives.
            value (str): The secret to store when none is there yet.

        Returns:
            str: The secret now stored.

        Raises:
            OSError: The secret could not be written.
        """
        temporary = path.with_name(f"{path.name}.{secrets_module.token_hex(8)}.tmp")
        temporary.touch(mode=0o600, exist_ok=False)
        try:
            temporary.write_text(value)
            try:
                path.hardlink_to(temporary)
            except FileExistsError:
                existing = path.read_text().strip()
                if existing:
                    return existing
                temporary.replace(path)
        finally:
            temporary.unlink(missing_ok=True)
        return value

    @classmethod
    def stage(cls) -> bool:
        """Copies the service into the mounted folder and creates the store.

        Returns:
            bool: True when the service file and the store are in place.
        """
        from dreamference.chat import image_search_service
        from dreamference.chat.embedding import unread_body

        try:
            pathlib.Path(IMAGE_STORE_DIR).mkdir(exist_ok=True, parents=True)
            for source, name in (
                (unread_body.__file__, STAGED_UNREAD_BODY),
                (image_search_service.__file__, STAGED_SERVICE),
            ):
                shutil.copyfile(source, pathlib.Path(IMAGE_SEARCH_DATA_DIR) / name)
        except OSError as exc:
            cls.problem = f"Could not stage the image search service: {exc}"
            return False
        return True

    @classmethod
    def served_model(cls, vllm_host: str, fallback: str) -> str:
        """Names the model the server is serving, as the vision ranker must ask for it.

        Args:
            vllm_host (str): The model server's base URL on the host.
            fallback (str): What to name when the server does not answer.

        Returns:
            str: The first id in `/v1/models`, or `fallback`.
        """
        try:
            with urllib.request.urlopen(
                f"{vllm_host.rstrip('/')}/v1/models", timeout=5
            ) as response:
                return str(json.load(response)["data"][0]["id"])
        except (OSError, ValueError, KeyError, IndexError, TypeError):
            return fallback

    @classmethod
    def run_command(cls, vision_url: str, vision_model: str, siglip: bool) -> list[str]:
        """Builds the `docker run` command for the service.

        The shared secret `/search` requires is named, not given: `docker run` reads it from its own
        environment (`start`), so it never appears in an argv other local users can read in `/proc`.

        Args:
            vision_url (str): The model server as the container reaches it, with `/v1`.
            vision_model (str): The served model's id, for the vision re-rank.
            siglip (bool): Whether the SigLIP pre-filter runs; without it the service skips it.

        Returns:
            List[str]: The argv: as the invoking user, on the sidecar network, on loopback only.
        """
        return [
            "docker", "run", "-d", *ContainerLogOptions.args("image-search"), "--name", IMAGE_SEARCH_CONTAINER_NAME,
            *ContainerRestart.args(), "--network", SIDECAR_NETWORK,
            *(["--user", f"{os.getuid()}:{os.getgid()}"] if hasattr(os, "getuid") and hasattr(os, "getgid") else []),
            "-v", f"{IMAGE_SEARCH_DATA_DIR}:/config",
            "-p", f"127.0.0.1:{IMAGE_SEARCH_HOST_PORT}:8768",
            "-e", "RAGON_IMAGE_SECRET",
            "-e", f"RAGON_SEARXNG_URL={SEARXNG_CONTAINER_URL}",
            "-e", f"RAGON_SIGLIP_URL={SIGLIP_CONTAINER_URL if siglip else ''}",
            "-e", f"RAGON_VISION_URL={vision_url}",
            "-e", f"RAGON_VISION_MODEL={vision_model}",
            "-e", "RAGON_VISION_KEY",
            *cls.gate_ca_args(),
            "-e", "RAGON_DATA_DIR=/config/data",
            IMAGE_SEARCH_SERVICE_IMAGE, "sh", "-c", BOOT_SCRIPT,
        ]  # fmt: skip

    @classmethod
    def gate_ca_args(cls) -> list[str]:
        """The CA mount and variable that let the ranker trust the node's https gate (AUTH §6)."""
        ca = pathlib.Path("~/.local/share/dreamference/tls/ca.pem").expanduser()
        if not ca.is_file():
            return []
        return ["-v", f"{ca}:{GATE_CA_PATH}:ro", "-e", f"RAGON_VISION_CA={GATE_CA_PATH}"]

    @classmethod
    def siglip_command(cls, image: str = SIGLIP_IMAGE) -> list[str]:
        """Builds the `docker run` command for the SigLIP embeddings server.

        Args:
            image (str): The image to run: a name, or the id of one this machine has.

        Returns:
            List[str]: The argv, on the sidecar network, its weights in a named volume.
        """
        # Imported here: the web tools load this module without the model server's.
        from dreamference.vllm_server.vllm_server_manager import TELEMETRY_OPT_OUT_ARGS

        return [
            "docker", "run", "-d", *ContainerLogOptions.args("image-search"), "--name", SIGLIP_CONTAINER_NAME,
            *ContainerRestart.args(), "--network", SIDECAR_NETWORK,
            "-v", f"{SIGLIP_CONTAINER_NAME}-cache:/app/.cache",
            "-p", f"127.0.0.1:{SIGLIP_PORT}:{SIGLIP_PORT}",
            *TELEMETRY_OPT_OUT_ARGS,
            "--entrypoint", "python",
            image, "-c", SIGLIP_BOOT_SCRIPT, "v2", "--engine", "torch",
            "--model-id", SIGLIP_MODEL_ID,
            "--port", str(SIGLIP_PORT),
        ]  # fmt: skip

    @classmethod
    def _off_network(cls, container: str) -> bool:
        """Tells whether a container exists on a network other than the sidecar network.

        Args:
            container (str): The container's name.

        Returns:
            bool: True if it exists and must be recreated (another network, the default bridge).
        """
        mode = SidecarNetwork.network_mode(container)
        return bool(mode) and mode != SIDECAR_NETWORK

    @classmethod
    def _siglip_reports_usage(cls) -> bool:
        """Tells whether the existing SigLIP container lacks the usage-statistics opt-out.

        Returns:
            bool: True if it was created without it, by an older version, and must be recreated.
        """
        from dreamference.vllm_server.vllm_server_manager import CONTAINER_TELEMETRY_OPT_OUT

        result = subprocess.run(
            [
                "docker", "inspect", SIGLIP_CONTAINER_NAME,
                "--format", "{{range .Config.Env}}{{println .}}{{end}}",
            ],
            capture_output=True,
            text=True,
            timeout=30,
            check=False,
        )  # fmt: skip
        wanted = {f"{name}={value}" for name, value in CONTAINER_TELEMETRY_OPT_OUT.items()}
        return not wanted <= set(result.stdout.splitlines())

    @classmethod
    def renew_siglip(cls) -> bool | None:
        """Replaces a SigLIP container an older version made, which reports its usage (#2279).

        `server start` and the installer call it. It is removed first, so that Docker never starts
        it again, and made anew from the image it ran: nothing is downloaded, and a machine without
        the container gets none. A stopped one is made anew without being started.

        Returns:
            bool|None: None when there is nothing to replace, True when it was replaced, False when
            it could not be (see `problem`).
        """
        try:
            found = subprocess.run(
                [
                    "docker", "inspect", SIGLIP_CONTAINER_NAME,
                    "--format", "{{.State.Status}}",
                ],
                capture_output=True,
                text=True,
                timeout=30,
                check=False,
            )  # fmt: skip
        except FileNotFoundError:
            return None  # No Docker, no container.
        if found.returncode != 0:
            said = found.stderr.strip()
            if not said or NO_SUCH in said.lower():
                return None
            cls.problem = f"Could not look for {SIGLIP_CONTAINER_NAME}: {said[:200]}"
            return False
        if not cls._siglip_reports_usage():
            return None
        return cls._replace_siglip(up=found.stdout.strip() in UP_STATES)

    @classmethod
    def _replace_siglip(cls, up: bool) -> bool:
        """Removes the SigLIP container and makes it anew from the image it ran.

        Args:
            up (bool): Whether the new one is started too.

        Returns:
            bool: True if the new one exists; otherwise `problem` says why not.
        """
        image = subprocess.run(
            ["docker", "inspect", SIGLIP_CONTAINER_NAME, "--format", "{{.Image}}"],
            capture_output=True,
            text=True,
            timeout=30,
            check=False,
        ).stdout.strip()
        removed = subprocess.run(
            ["docker", "rm", "-f", SIGLIP_CONTAINER_NAME],
            capture_output=True,
            text=True,
            timeout=60,
            check=False,
        )
        if removed.returncode != 0:
            cls.problem = (
                f"{SIGLIP_CONTAINER_NAME} sends usage statistics to its maker and could not be "
                f"removed: {removed.stderr.strip()[:200]}."
            )
            return False
        command = cls.siglip_command(image or SIGLIP_IMAGE)
        if not up:
            command[1] = "create"
            command.remove("-d")
        command[2:2] = ["--pull", "never"]
        made = None
        if SidecarNetwork.ensure():
            made = subprocess.run(
                HostMountSources.ensure(command),
                capture_output=True,
                text=True,
                timeout=60,
                check=False,
            )
            made = PortClaim.published(made, SIGLIP_PORT)
        if made is None or made.returncode != 0:
            why = made.stderr.strip()[:200] if made else f"no Docker network {SIDECAR_NETWORK}"
            cls.problem = (
                f"{SIGLIP_CONTAINER_NAME} sent usage statistics to its maker and was removed; "
                f"it could not be made anew: {why}."
            )
            return False
        return True

    @classmethod
    def _siglip_command_changed(cls) -> bool:
        """Tells whether the existing SigLIP container runs something else than this version does.

        Returns:
            bool: True if an older version created it, without the boot script that keeps a
            cached start off Hugging Face, and it must be recreated.
        """
        result = subprocess.run(
            ["docker", "inspect", SIGLIP_CONTAINER_NAME, "--format", "{{json .Config.Cmd}}"],
            capture_output=True,
            text=True,
            timeout=30,
            check=False,
        )
        command = cls.siglip_command()
        wanted = command[command.index(SIGLIP_IMAGE) + 1 :]
        try:
            return json.loads(result.stdout) != wanted
        except ValueError:
            return True

    @classmethod
    def start_siglip(cls) -> bool:
        """Runs the SigLIP server, best-effort: a stopped one is started.

        One on another network, without the usage-statistics opt-out, or with another command
        than this version's is replaced.

        Returns:
            bool: True if it is running once this returns.
        """
        state = cls.state(SIGLIP_CONTAINER_NAME)
        if state and cls._siglip_reports_usage():
            if cls._replace_siglip(up=True):
                return True
            state = cls.state(SIGLIP_CONTAINER_NAME)
            if state:
                return False
            cls.problem = ""  # It is gone; the run below may fetch the image.
        if state and (cls._off_network(SIGLIP_CONTAINER_NAME) or cls._siglip_command_changed()):
            subprocess.run(
                ["docker", "rm", "-f", SIGLIP_CONTAINER_NAME],
                capture_output=True,
                timeout=60,
                check=False,
            )
            state = cls.state(SIGLIP_CONTAINER_NAME)
        if state == RUNNING:
            return True
        if state:
            started = subprocess.run(
                ["docker", "start", SIGLIP_CONTAINER_NAME],
                capture_output=True,
                text=True,
                timeout=60,
                check=False,
            )
            return started.returncode == 0
        result = subprocess.run(
            HostMountSources.ensure(cls.siglip_command()),
            capture_output=True,
            text=True,
            timeout=300,
            check=False,
        )
        result = PortClaim.published(result, SIGLIP_PORT)
        if result.returncode != 0:
            cls.problem = f"Could not start the SigLIP pre-filter: {result.stderr.strip()[:200]}"
        return result.returncode == 0

    @classmethod
    def healthy(cls, wait_seconds: int = HEALTH_WAIT_SECONDS) -> bool:
        """Waits for the service's health route on loopback.

        Args:
            wait_seconds (int): How long to wait.

        Returns:
            bool: True once `/health` answers.
        """
        for attempt in range(max(1, wait_seconds)):
            try:
                with urllib.request.urlopen(
                    f"http://127.0.0.1:{IMAGE_SEARCH_HOST_PORT}/health", timeout=2
                ):
                    return True
            except OSError:
                if attempt + 1 < wait_seconds:
                    time.sleep(1)
        return False

    @classmethod
    def vision_model(cls, vllm_host: str, model: str) -> str:
        """The id the vision re-rank asks the model server for.

        Args:
            vllm_host (str): The model server's base URL on the host.
            model (str): The configured model's registry key.

        Returns:
            str: The served id from `/v1/models`; while the server is not answering (at `server
            start`, before the load), the id it will serve: the checkpoint's repository, which
            both engines report (`--served-model-name`).
        """
        try:
            from dreamference.hardware import resolve_model_hf_repo

            fallback = resolve_model_hf_repo(model) or model
        except (ImportError, KeyError, ValueError):
            fallback = model
        return cls.served_model(vllm_host, fallback)

    @classmethod
    def start(cls, vllm_host: str, model: str, siglip: bool = True, wait: bool = True) -> bool:
        """Makes the service run on the sidecar network.

        Recreated so the staged file and the served model take effect.

        Args:
            vllm_host (str): The model server's base URL on the host.
            model (str): The configured model, named when the server does not answer.
            siglip (bool): Whether to try the SigLIP pre-filter.
            wait (bool): Whether to wait for the health route; `server start` does not, since
                the first boot installs Pillow and the model load must not wait for it.

        Returns:
            bool: True if the container started (and, when waiting, answers its health route).
        """
        from dreamference.advisor.serve_only import AdvisorServeOnly

        cls.problem = AdvisorServeOnly.refusal()
        if cls.problem:
            return False
        secret = cls.secret()
        if not secret or not cls.stage():
            return False
        if not SidecarNetwork.ensure():
            cls.problem = f"Could not create the Docker network {SIDECAR_NETWORK}."
            return False
        with_siglip = siglip and cls.start_siglip()
        subprocess.run(
            ["docker", "rm", "-f", IMAGE_SEARCH_CONTAINER_NAME],
            capture_output=True,
            timeout=60,
            check=False,
        )
        command = cls.run_command(
            DockerBridge.container_vllm_url(vllm_host),
            cls.vision_model(vllm_host, model),
            with_siglip,
        )
        result = subprocess.run(
            HostMountSources.ensure(command),
            capture_output=True,
            text=True,
            timeout=300,
            check=False,
            env={
                **os.environ,
                "RAGON_IMAGE_SECRET": secret,
                "RAGON_VISION_KEY": ServiceKey.read() or "",
            },
        )
        result = PortClaim.published(result, IMAGE_SEARCH_HOST_PORT)
        if result.returncode != 0:
            cls.problem = f"Could not start the image search service: {result.stderr.strip()[:200]}"
            return False
        if wait and not cls.healthy():
            cls.problem = "The image search service did not answer its health check."
            return False
        return True

    @classmethod
    def ensure_on_node(cls, vllm_host: str, model: str) -> bool | None:
        """Starts the service on a node when it is absent, and replaces an old SigLIP container.

        As `server start` does for the Google service (decided). Never raises and never waits for
        its health: the model server must start anyway. A SigLIP container is never added here: that is
        left to `ragon-admin images start`, since its image is large and has no arm64 build upstream.
        One an older version made is replaced, on a node or not (`renew_siglip`).

        Args:
            vllm_host (str): The model server's base URL on the host.
            model (str): The configured model's registry key.

        Returns:
            bool|None: None when this machine is not a node or the container exists already
            (running or not); otherwise whether it started. False too when an old SigLIP container
            could not be replaced (`problem` says what failed).
        """
        from dreamference.node.node_identity import NodeIdentity

        try:
            renewed = cls.renew_siglip()
            left = cls.problem
            started = None
            if NodeIdentity.read() and not cls.state():
                started = cls.start(vllm_host, model, siglip=False, wait=False)
            if renewed is False:
                cls.problem = left if started is not False else f"{left} {cls.problem}"
                return False
            return started
        except (OSError, subprocess.SubprocessError) as exc:
            cls.problem = f"Image search was not started: {exc}"
            return False

    @classmethod
    def stop(cls) -> bool:
        """Removes the service and SigLIP containers. The store, the secret and the weights stay.

        Returns:
            bool: True if neither container is left.
        """
        for container in (IMAGE_SEARCH_CONTAINER_NAME, SIGLIP_CONTAINER_NAME):
            subprocess.run(
                ["docker", "rm", "-f", container], capture_output=True, timeout=60, check=False
            )
        return not cls.state() and not cls.state(SIGLIP_CONTAINER_NAME)

    @classmethod
    def status_lines(cls) -> list[str]:
        """Describes the service for `ragon-admin images status`.

        Returns:
            List[str]: One line per fact: each container, its network, the store and the setup.
        """
        if sys.platform == MACOS_PLATFORM:
            from dreamference.chat.mac_sidecars import IMAGES, MacSidecars
            from dreamference.chat.searxng_macos import _run

            return MacSidecars.status_lines(_run, only=IMAGES)
        lines = []
        for label, container in (
            ("Image search", IMAGE_SEARCH_CONTAINER_NAME),
            ("SigLIP pre-filter", SIGLIP_CONTAINER_NAME),
        ):
            state = cls.state(container)
            network = SidecarNetwork.network_mode(container) if state else ""
            where = f" on {network}" if network else ""
            lines.append(f"{label} ({container}): {state or 'absent'}{where}")
        try:
            count = sum(
                1 for path in pathlib.Path(IMAGE_STORE_DIR).iterdir() if path.name.endswith(".jpg")
            )
        except OSError:
            count = 0
        lines.append(f"Store: {IMAGE_STORE_DIR} ({count} images)")
        lines.append(cls.tool_line())
        return lines

    @classmethod
    def tool_line(cls) -> str:
        """Says whether sessions get the `image_search` tool.

        Where it is set up, the `ragon-admin` sessions start is asked for its tools
        (`ImageSearchMcp.probe`, no connection made): the launcher declares it whenever the link
        exists, and a link to an installation without `images mcp` drops the tool from every session
        without a word.

        Returns:
            str: One line for `ragon-admin images status`.
        """
        if not pathlib.Path(IMAGE_SEARCH_SECRET_FILE).is_file():
            return "Tool: not set up (run `ragon-admin images start`)"
        if not pathlib.Path(SESSION_ADMIN_LINK).is_file():
            return f"Tool: not offered: {SESSION_ADMIN_LINK} is missing (run `ragon-admin codex build`)"
        from dreamference.chat.image_search_mcp import ImageSearchMcp

        problem = ImageSearchMcp.probe(SESSION_ADMIN_LINK)
        if problem:
            return (
                f"Tool: offered but broken: {problem}; {SESSION_ADMIN_LINK} points at "
                f"{os.path.realpath(SESSION_ADMIN_LINK)} (run `ragon-admin codex build` from this installation)"
            )
        return "Tool: image_search is offered to ragon sessions on this machine"
