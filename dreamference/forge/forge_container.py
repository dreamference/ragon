"""The forge's container and its HTTP API (specs/DREAMFERENCE_RAGON_FORGEJO.md §0.4, §2.1).

One container per node, `ragon-forge`, on a user-defined bridge of its own (so the
containers of a SWE-bench night or any other sidecar cannot reach it), capped at 1 GiB with a
low CPU share, published on loopback and the advertised LAN addresses only. A mirror's container
also knows the forge of record as `forge-record`, an `--add-host` entry resolved by node id when
it starts: containers cannot resolve `.local` names, and an address is never stored.
"""

import http.client
import json
import os
import subprocess
import time
import urllib.error
import urllib.request
from http import HTTPStatus
from pathlib import Path
from typing import Any, Final

from dreamference.config.airgapped_resolver import AirgappedResolver
from dreamference.config.container_log_options import ContainerLogOptions
from dreamference.config.host_mount_sources import HostMountSources
from dreamference.forge.forge_app_ini import RECORD_ALIAS, WORK_DIR
from dreamference.forge.forge_bind import ForgeBind
from dreamference.forge.forge_settings import (
    CONTAINER,
    CONTAINER_HTTP_PORT,
    CONTAINER_SSH_PORT,
    CPU_SHARES,
    FORGE_IMAGE,
    HTTP_PORT,
    MEMORY_CAP_GIB,
    NETWORK,
    SSH_PORT,
    ForgeSettings,
)
from dreamference.forge.forge_state_error import ForgeStateError

API_TIMEOUT_S: Final[float] = 30.0
LABEL: Final[str] = "dreamference.forge=1"
# Share the mount lookup with the pre-install fleet probe. Legacy containers already have this bind.
DATA_MOUNT_FORMAT: Final[str] = (
    '{{range .Mounts}}{{if and (eq .Type "bind") (eq .Destination "' + WORK_DIR + '")}}'
    "{{.Source}}{{end}}{{end}}"
)
INSPECT_FORMAT: Final[str] = "{{.Id}}\n{{.State.Running}}\n" + DATA_MOUNT_FORMAT
# What Docker writes for the container's running state.
RUNNING_TRUE: Final[str] = "true"
RUNNING_FALSE: Final[str] = "false"
# What `docker inspect` says (lower case) of a container that is not there.
NO_CONTAINER: Final[tuple[str, str]] = ("no such container", "no such object")
# The character that starts a URL's query.
QUERY_START: Final[str] = "?"
# What an IPv4 address has and an IPv6 one has not.
IPV4_MARK: Final[str] = "."


class ForgeContainer:
    """Builds the `docker run` command, runs `forgejo` inside it, and calls its API."""

    # Seams for the throwaway instance of tests/test_forge_private.py.
    name: str = CONTAINER
    network: str = NETWORK
    image: str = FORGE_IMAGE
    http_port: int = HTTP_PORT
    ssh_port: int = SSH_PORT

    @classmethod
    def docker(
        cls, argv: list[str], timeout: int = 120, input_text: str | None = None
    ) -> subprocess.CompletedProcess:
        """Run one docker command.

        Args:
            argv: The arguments after `docker`.
            timeout: Seconds to allow.
            input_text: Standard input, if any.

        Returns:
            subprocess.CompletedProcess: Its result; exit 127 with the reason when it could not run.
        """
        try:
            return subprocess.run(
                HostMountSources.ensure(["docker", *argv])
                if argv[:1] == ["run"]
                else ["docker", *argv],
                capture_output=True,
                text=True,
                timeout=timeout,
                input=input_text,
                check=False,
            )
        except (OSError, subprocess.SubprocessError) as error:
            return subprocess.CompletedProcess(["docker", *argv], 127, "", str(error))

    @classmethod
    def run_arguments(
        cls,
        data_dir: Path,
        addresses: list[str],
        record_address: str | None = None,
        extra_mounts: list[tuple[str, str]] | None = None,
        extra_hosts: list[tuple[str, str]] | None = None,
        environment: dict[str, str] | None = None,
    ) -> list[str]:
        """Build the `docker run` command line of the forge's container.

        Args:
            data_dir: The forge's data folder, mounted as `/var/lib/gitea`.
            addresses: The advertised LAN addresses (`ForgeBind.lan_addresses`).
            record_address: The forge of record's address, for a mirror; None on the record.
            extra_mounts: Read-only (host, container) mounts, such as the anonymity patterns.
            extra_hosts: (name, address) pairs the container resolves, such as the primary's
                `.local` name for the Ragon sign-in source.
            environment: Variables set in the container.

        Returns:
            list[str]: `docker run` and its arguments, in the foreground with `--rm`: the user
            unit owns the container's life.
        """
        argv = [
            "docker",
            "run",
            "--rm",
            *ContainerLogOptions.args("forge"),
            "--name",
            cls.name,
            "--label",
            LABEL,
            "--network",
            cls.network,
            "--memory",
            f"{int(MEMORY_CAP_GIB * 1024)}m",
            "--memory-swap",
            f"{int(MEMORY_CAP_GIB * 1024)}m",
            "--cpu-shares",
            str(CPU_SHARES),
            # The rootless image's user is 1000; running as the node's own user keeps the
            # data folder theirs on a machine where that is another id.
            *(
                ["--user", f"{os.getuid()}:{os.getgid()}"]
                if hasattr(os, "getuid") and hasattr(os, "getgid")
                else []
            ),
            "--pids-limit",
            "1024",
            "-v",
            f"{data_dir}:{WORK_DIR}",
        ]
        for host_path, container_path in extra_mounts or []:
            argv += ["-v", f"{host_path}:{container_path}:ro"]
        if record_address:
            argv += ["--add-host", f"{RECORD_ALIAS}:{record_address}"]
        for name, address in extra_hosts or []:
            argv += ["--add-host", f"{name}:{address}"]
        for variable, value in (environment or {}).items():
            argv += ["-e", f"{variable}={value}"]
        argv += ForgeBind.publish_arguments(addresses, cls.http_port, CONTAINER_HTTP_PORT)
        argv += ForgeBind.publish_arguments(addresses, cls.ssh_port, CONTAINER_SSH_PORT)
        return [*argv, cls.image]

    @classmethod
    def ensure_network(cls) -> bool:
        """Make sure the forge's own bridge exists, creating it when missing.

        Returns:
            bool: Whether the forge's own bridge exists (created when missing).
        """
        if cls.docker(["network", "inspect", cls.network], timeout=30).returncode == 0:
            return True
        return (
            cls.docker(["network", "create", "--label", LABEL, cls.network], timeout=60).returncode
            == 0
        )

    @classmethod
    def gateway(cls) -> str | None:
        """Return the machine's IPv4 address on the forge's own bridge.

        Returns:
            str | None: The gateway, or None when docker does not say.
        """
        result = cls.docker(
            [
                "network",
                "inspect",
                cls.network,
                "--format",
                "{{range .IPAM.Config}}{{println .Gateway}}{{end}}",
            ],
            timeout=30,
        )
        if result.returncode != 0:
            return None
        return next((word for word in (result.stdout or "").split() if IPV4_MARK in word), None)

    @classmethod
    def fetch_refusal(cls) -> str | None:
        """Why the forge's image cannot be brought here, when the air gap forbids the pull.

        Returns:
            str | None: The sentence that names the image and how to bring it; None when the image
            is here or the node may pull it.
        """
        if cls.docker(["image", "inspect", cls.image], timeout=30).returncode == 0:
            return None
        return AirgappedResolver.refuse_fetch(
            "the forge's image",
            "load it from a file made elsewhere (`docker load -i`), or lift the air gap with "
            "`ragon airgapped default off`.",
        )

    @classmethod
    def ensure_image(cls) -> bool:
        """Make sure the pinned image is present, pulling it when missing.

        Returns:
            bool: Whether the pinned image is present (pulled when missing).
        """
        if cls.docker(["image", "inspect", cls.image], timeout=30).returncode == 0:
            return True
        refusal = cls.fetch_refusal()
        if refusal:
            print(f"⚠️  {refusal}")
            return False
        print(f"⬇️  Pulling the forge's image ({cls.image.split('@')[0]}, pinned by digest)…")
        return cls.docker(["pull", cls.image], timeout=1800).returncode == 0

    @staticmethod
    def _missing(result: subprocess.CompletedProcess) -> bool:
        """Distinguish a missing container from a missing daemon or socket."""
        return result.returncode == 1 and any(
            answer in (result.stderr or "").lower() for answer in NO_CONTAINER
        )

    @classmethod
    def _inspect(cls) -> tuple[str, bool, bool] | None:
        """Read the immutable ID, running state and ownership of the named container."""
        result = cls.docker(
            ["inspect", "--type", "container", "-f", INSPECT_FORMAT, cls.name], timeout=30
        )
        if cls._missing(result):
            return None
        if result.returncode != 0:
            raise ForgeStateError(f"Docker could not inspect the forge container {cls.name}.")
        container_id, _, state_and_mount = result.stdout.partition("\n")
        running, _, source = state_and_mount.removesuffix("\n").partition("\n")
        if not container_id or running not in (RUNNING_TRUE, RUNNING_FALSE):
            raise ForgeStateError(f"Docker did not report the state of forge container {cls.name}.")
        data_dir = ForgeSettings.data_dir()
        owned = bool(source) and (Path(source) == data_dir or source == os.path.realpath(data_dir))
        return container_id, running == RUNNING_TRUE, owned

    @classmethod
    def foreign_refusal(cls) -> str:
        """Say why a second account cannot start this forge, if another owns its name."""
        try:
            container = cls._inspect()
        except ForgeStateError:
            # The service also checks and reports Docker errors in its own session.
            return ""
        if container is not None and not container[2]:
            return f"Forge container {cls.name} is in use outside this account."
        return ""

    @classmethod
    def prepare_start(cls) -> None:
        """Refuse an occupied name, or remove this account's stopped container by ID."""
        container = cls._inspect()
        if container is None:
            return
        container_id, running, owned = container
        if not owned:
            raise ForgeStateError(f"Forge container {cls.name} is in use outside this account.")
        if running:
            raise ForgeStateError(f"Forge container {cls.name} is already running.")
        # No force: even our container may have started again since the inspection.
        result = cls.docker(["rm", container_id], timeout=30)
        if result.returncode != 0 and not cls._missing(result):
            raise ForgeStateError(
                f"Docker could not remove this account's stopped forge container {cls.name}."
            )

    @classmethod
    def stop(cls) -> None:
        """Stop the inspected container only if this account owns its data mount."""
        container = cls._inspect()
        if container is None:
            return
        container_id, running, owned = container
        if running and owned:
            result = cls.docker(["stop", "-t", "30", container_id], timeout=45)
            if result.returncode != 0 and not cls._missing(result):
                raise ForgeStateError(
                    f"Docker could not stop this account's forge container {cls.name}."
                )

    @classmethod
    def running(cls) -> bool:
        """Tell whether this account's forge container is running."""
        try:
            container = cls._inspect()
        except ForgeStateError:
            return False
        return container is not None and container[1] and container[2]

    @classmethod
    def host_running(cls) -> bool:
        """Count a running forge regardless of its account for host memory pressure."""
        try:
            container = cls._inspect()
        except ForgeStateError:
            return False
        return container is not None and container[1]

    @classmethod
    def stopped(cls) -> bool:
        """Tell whether this account's forge is known to be stopped."""
        try:
            container = cls._inspect()
        except ForgeStateError:
            return False
        return container is None or not (container[1] and container[2])

    @classmethod
    def forgejo(cls, arguments: list[str], timeout: int = 300) -> subprocess.CompletedProcess:
        """Run Forgejo inside this account's running container, as its own user."""
        try:
            container = cls._inspect()
        except ForgeStateError as error:
            return subprocess.CompletedProcess(arguments, 1, "", str(error))
        if container is None or not (container[1] and container[2]):
            return subprocess.CompletedProcess(
                arguments, 1, "", "This account's forge is not running."
            )
        return cls.docker(["exec", container[0], "forgejo", *arguments], timeout=timeout)

    @classmethod
    def base_url(cls) -> str:
        """Return the API's root on loopback.

        Returns:
            str: The API's root on loopback.
        """
        return f"http://127.0.0.1:{cls.http_port}"

    @classmethod
    def api(
        cls,
        method: str,
        path: str,
        token: str | None,
        body: object = None,
        timeout: float = API_TIMEOUT_S,
    ) -> tuple[int, Any]:
        """Call the forge's API on loopback.

        Args:
            method: The HTTP method.
            path: The path after `/api/v1`.
            token: An access token, or None.
            body: A JSON body, if any.
            timeout: Seconds to allow.

        Returns:
            tuple[int, Any]: The status (0 when nothing answered) and the decoded JSON body (or
            the raw text, or None).
        """
        data = json.dumps(body).encode() if body is not None else None
        request = urllib.request.Request(f"{cls.base_url()}/api/v1{path}", data=data, method=method)
        request.add_header("Accept", "application/json")
        if data is not None:
            request.add_header("Content-Type", "application/json")
        if token:
            request.add_header("Authorization", f"token {token}")
        opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
        try:
            with opener.open(request, timeout=timeout) as response:
                status, raw = response.status, response.read()
        except urllib.error.HTTPError as error:
            status, raw = error.code, error.read()
        # A reply cut off or malformed (`http.client.IncompleteRead`, `BadStatusLine`) is no answer.
        except (OSError, ValueError, http.client.HTTPException):
            return 0, None
        text = raw.decode("utf-8", "replace")
        try:
            return status, json.loads(text) if text else None
        except ValueError:
            return status, text

    @classmethod
    def wait_until_answering(cls, seconds: float = 120.0) -> bool:
        """Wait until the forge's application answers.

        Args:
            seconds: How long to wait.

        Returns:
            bool: Whether the application answered in time.
        """
        deadline = time.monotonic() + seconds
        while time.monotonic() < deadline:
            # With sign-in required for everything, an anonymous `/version` is refused: any
            # answer from the application is an answer.
            if cls.running():
                status, _ = cls.api("GET", "/version", None, timeout=5)
                if HTTPStatus.OK <= status < HTTPStatus.INTERNAL_SERVER_ERROR:
                    return True
            time.sleep(2)
        return False

    @classmethod
    def paginate(cls, path: str, token: str | None, limit: int = 50) -> list[dict[str, Any]]:
        """Read every page of an API listing.

        Args:
            path: A listing's path after `/api/v1` (without paging parameters).
            token: An access token.
            limit: The page size.

        Returns:
            list[dict[str, Any]]: Every item of every page.

        Raises:
            RuntimeError: A page could not be read: a caller deciding what may leave the forge
                fails closed on it.
        """
        items: list[dict[str, Any]] = []
        page = 1
        separator = "&" if QUERY_START in path else QUERY_START
        while True:
            status, body = cls.api("GET", f"{path}{separator}limit={limit}&page={page}", token)
            if status != HTTPStatus.OK or not isinstance(body, list):
                raise RuntimeError(f"the forge did not list {path} (HTTP {status})")
            items += body
            if len(body) < limit:
                return items
            page += 1
