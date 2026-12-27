"""The Google service without the web UI: `ragon-admin google start|stop|status`.

Specified in specs/DREAMFERENCE_RAGON_APPS.md §5.1.

The service (`gmail_search_service.py`, container `dreamference-gmail`) holds the Google tokens and
answers `/status`, the connect pages and the read-only Gmail, Drive and Calendar endpoints on
`127.0.0.1:8767`. Until Ragon's apps it was created only by `ragon-admin chat configure`, so a
node without the web UI had none and `/apps` could not connect anything. It is now created here
too, on the sidecar network (never Docker's default bridge, DOCKER §6), and started by default on a
node by `server start` when it is absent. The shared secret is this
module's (`GoogleService.secret`).

Nothing here prints: a failure is kept in `GoogleService.problem` for the CLI to say.
"""

import os
import pathlib
import shutil
import subprocess
import tempfile
from typing import ClassVar, Final

from dreamference.chat.sidecar_network import SIDECAR_NETWORK, SidecarNetwork
from dreamference.config.config_file_storage_manager import ConfigFileStorageManager
from dreamference.config.container_log_options import ContainerLogOptions
from dreamference.config.container_restart import ContainerRestart
from dreamference.config.host_mount_sources import HostMountSources
from dreamference.config.port_claim import PortClaim

GOOGLE_CONTAINER_NAME: Final[str] = "dreamference-gmail"
# Python 3.14.7 slim, the multi-architecture index, pinned by digest: the Google service holds
# the user's OAuth tokens. Bump it for a Python security release.
GOOGLE_SERVICE_IMAGE: Final[str] = (
    "python:3-slim@sha256:ce40764625a4ff50df3548277632e7f96c4e77fe75fa848aae9885476e7df5a4"
)
GOOGLE_HOST_PORT: Final[int] = 8767
RUNNING: Final[str] = "running"

# The header every request but `/status` and the connect pages carries the shared secret in; kept
# in step with the service module (`gmail_search_service.AUTH_HEADER`), which enforces it.
GMAIL_AUTH_HEADER: Final[str] = "X-Ragon-Gmail-Token"
# The shared secret's file, inside the credentials folder; created once, mode 0600.
SECRET_FILE_NAME: Final[str] = "service-secret"
# The variable the container hands the secret to the service in (`gmail_search_service.serve`).
SECRET_ENV: Final[str] = "RAGON_GMAIL_SECRET"

# The files staged into the mounted credentials folder; the service imports the other two
# from beside itself.
STAGED_SERVICE: Final[str] = "service.py"
STAGED_READER: Final[str] = "google_workspace_reader.py"
STAGED_UPLOAD: Final[str] = "google_drive_upload.py"
STAGED_UNREAD_BODY: Final[str] = "unread_body.py"


class GoogleService:
    """Starts, stops and reports the Google service container, independently of the web UI."""

    # Why the last start failed, for the CLI to print; empty after a success.
    problem: ClassVar[str] = ""
    # Whether the last `stage` changed a staged file, so a running service must restart to use it.
    restaged: ClassVar[bool] = False

    @classmethod
    def state(cls) -> str:
        """Reports the container's state.

        Returns:
            str: `running`, `exited`, another Docker state, or "" when there is no container.
        """
        result = subprocess.run(
            ["docker", "inspect", GOOGLE_CONTAINER_NAME, "--format", "{{.State.Status}}"],
            capture_output=True,
            text=True,
            timeout=30,
            check=False,
        )
        return result.stdout.strip() if result.returncode == 0 else ""

    @classmethod
    def secret(cls) -> str | None:
        """Returns the shared secret the service and its clients authenticate with, creating it once.

        Returns:
            str | None: The secret, or None if it could not be stored (see `problem`).
        """
        import secrets as secrets_module

        from dreamference.chat.gmail_credentials import CREDENTIALS_DIR

        path = pathlib.Path(CREDENTIALS_DIR, SECRET_FILE_NAME)
        try:
            value = path.read_text().strip() if path.exists() else ""
            if value:
                return value
            pathlib.Path(CREDENTIALS_DIR).mkdir(mode=0o700, exist_ok=True, parents=True)
            return cls._store_once(path, secrets_module.token_urlsafe(32))
        except OSError as exc:
            cls.problem = f"Could not store the Google service's shared secret: {exc}"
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
        import secrets as secrets_module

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

    @staticmethod
    def _stage_desk_work(folder: pathlib.Path, name: str, enabled_value: bytes) -> None:
        """Project the user configuration into the mount without exposing the configuration."""
        from dreamference.runner.codex_installer import CodexInstaller

        try:
            config_path = pathlib.Path(CodexInstaller.home_dir()) / "config.toml"
            config = ConfigFileStorageManager.parse_config_file(config_path)
            features = config.get("features")
            enabled = isinstance(features, dict) and features.get("desk_work") is True
        except (OSError, ValueError):
            enabled = False
        flag = folder / name
        if not enabled:
            flag.unlink(missing_ok=True)
            return
        temporary: pathlib.Path | None = None
        try:
            with tempfile.NamedTemporaryFile(dir=folder, delete=False) as handle:
                temporary = pathlib.Path(handle.name)
                handle.write(enabled_value)
            temporary.replace(flag)
        finally:
            if temporary is not None:
                temporary.unlink(missing_ok=True)

    @classmethod
    def stage(cls, directory: str) -> bool:
        """Copies the service, its reader, its upload, its drain and the desk switch into the mounted folder.

        Args:
            directory (str): The credentials folder mounted as the container's `/config`.

        Returns:
            bool: True when the staged inputs are in place.
        """
        from dreamference.chat import (
            gmail_search_service,
            google_drive_upload,
            google_workspace_reader,
        )
        from dreamference.chat.embedding import unread_body

        folder = pathlib.Path(directory)
        cls.restaged = False
        try:
            folder.mkdir(mode=0o700, exist_ok=True, parents=True)
            cls._stage_desk_work(
                folder, gmail_search_service.DESK_WORK_FLAG, gmail_search_service.DESK_WORK_ON
            )
            for source, name in (
                (gmail_search_service.__file__, STAGED_SERVICE),
                (google_workspace_reader.__file__, STAGED_READER),
                (google_drive_upload.__file__, STAGED_UPLOAD),
                (unread_body.__file__, STAGED_UNREAD_BODY),
            ):
                target = folder / name
                if not target.is_file() or target.read_bytes() != pathlib.Path(source).read_bytes():
                    shutil.copyfile(source, target)
                    cls.restaged = True
        except OSError as exc:
            cls.problem = f"Could not stage the Google service: {exc}"
            return False
        return True

    @classmethod
    def carries_secret(cls, secret: str) -> bool:
        """Tells whether the existing container was created with today's shared secret.

        A container whose environment holds another secret, or none, answers every client
        `unauthorised`, so it is replaced.

        Args:
            secret (str): The shared secret clients send.

        Returns:
            bool: True when the container's environment hands the service this secret.
        """
        result = subprocess.run(
            [
                "docker",
                "inspect",
                GOOGLE_CONTAINER_NAME,
                "--format",
                "{{range .Config.Env}}{{println .}}{{end}}",
            ],
            capture_output=True,
            text=True,
            timeout=30,
            check=False,
        )
        return f"{SECRET_ENV}={secret}" in result.stdout.splitlines()

    @classmethod
    def run_command(cls, directory: str) -> list[str]:
        """Builds the `docker run` command.

        The shared secret is named, not given: `docker run` reads it from its own environment
        (`_create`), so it never appears in an argv other local users can read in `/proc`.

        Args:
            directory (str): The credentials folder, mounted read-write: the service stores the
                token itself when a connection completes in the browser.

        Returns:
            list[str]: The argv: as the invoking user (files it writes stay the user's), on the
                sidecar network, published on loopback only.
        """
        # `os.getuid`/`os.getgid` do not exist on Windows, where Docker Desktop already runs
        # the container as the invoking user; keep the pair only where they are available.
        user = (
            [
                "--user",
                f"{os.getuid()}:{os.getgid()}",
            ]
            if hasattr(os, "getuid") and hasattr(os, "getgid")
            else []
        )
        return [
            "docker", "run", "-d", *ContainerLogOptions.args("google"), "--name", GOOGLE_CONTAINER_NAME,
            *ContainerRestart.args(), "--network", SIDECAR_NETWORK,
            *user,
            "-v", f"{directory}:/config",
            "-p", f"127.0.0.1:{GOOGLE_HOST_PORT}:8000",
            "-e", SECRET_ENV,
            GOOGLE_SERVICE_IMAGE, "python3", f"/config/{STAGED_SERVICE}",
        ]  # fmt: skip

    @classmethod
    def _create(cls, directory: str) -> bool:
        """Creates the container on the sidecar network.

        Args:
            directory (str): The credentials folder to mount.

        Returns:
            bool: True if `docker run` succeeded.
        """
        secret = cls.secret()
        if not secret:
            cls.problem = cls.problem or "Could not store the service's shared secret."
            return False
        if not SidecarNetwork.ensure():
            cls.problem = f"Could not create the Docker network {SIDECAR_NETWORK}."
            return False
        result = subprocess.run(
            HostMountSources.ensure(cls.run_command(directory)),
            capture_output=True,
            text=True,
            timeout=600,
            check=False,
            env={**os.environ, SECRET_ENV: secret},
        )
        result = PortClaim.published(result, GOOGLE_HOST_PORT)
        if result.returncode != 0:
            cls.problem = f"Could not start the Google service: {result.stderr.strip()[:200]}"
        return result.returncode == 0

    @classmethod
    def start(cls) -> bool:
        """Makes the service run.

        One that exists (the retired web chat's included) is restaged and started, not replaced, and
        restarted when running if a staged file changed, so it serves the installed code. One made
        without today's shared secret is replaced; the tokens stay
        in the mounted folder. Otherwise one is created on the sidecar network.

        Returns:
            bool: True if the container is running once this returns.
        """
        from dreamference.advisor.serve_only import AdvisorServeOnly
        from dreamference.chat.gmail_credentials import CREDENTIALS_DIR

        cls.problem = AdvisorServeOnly.refusal()
        if cls.problem or not cls.stage(CREDENTIALS_DIR):
            return False
        state = cls.state()
        if state:
            secret = cls.secret()
            if not secret:
                return False
            if not cls.carries_secret(secret):
                if not cls.stop():
                    cls.problem = (
                        f"Could not replace {GOOGLE_CONTAINER_NAME}, made with another secret."
                    )
                    return False
                state = ""
        if not state:
            return cls._create(CREDENTIALS_DIR)
        if state == RUNNING and not cls.restaged:
            return True
        started = subprocess.run(
            ["docker", "restart" if state == RUNNING else "start", GOOGLE_CONTAINER_NAME],
            capture_output=True,
            text=True,
            timeout=60,
            check=False,
        )
        if started.returncode != 0:
            cls.problem = f"Could not start {GOOGLE_CONTAINER_NAME}: {started.stderr.strip()[:200]}"
        return started.returncode == 0

    @classmethod
    def ensure_on_node(cls) -> bool | None:
        """Starts the service on a node when it is absent, as `server start` does.

        On by default on a node (decided). Never raises: the model server must start
        anyway.

        Returns:
            bool | None: None when this machine is not a node or the container exists already;
                otherwise whether it started (see `problem` when it did not).
        """
        from dreamference.node.node_identity import NodeIdentity

        try:
            if not NodeIdentity.read() or cls.state():
                return None
            return cls.start()
        except (OSError, subprocess.SubprocessError) as exc:
            cls.problem = f"The Google service was not started: {exc}"
            return False

    @classmethod
    def stop(cls) -> bool:
        """Removes the container. The tokens stay in the credentials folder.

        Returns:
            bool: True if no container is left.
        """
        subprocess.run(
            ["docker", "rm", "-f", GOOGLE_CONTAINER_NAME],
            capture_output=True,
            text=True,
            timeout=60,
            check=False,
        )
        return not cls.state()
