"""The host's side of the model gate (specs/DREAMFERENCE_RAGON_SWE_BENCH.md §18).

`ragon-admin server start` puts the engine on loopback at an internal port and starts the gate, a
container of its own in the engine's image, on the public port: every client, local, in a
container or on the LAN, reaches the model through it. This class starts and stops that
container, writes the two files it reads (a SWE-bench run's record, and a pause), and asks a
running gate what it is doing. The proxy itself is `model_gate_service.py`.
"""

import contextlib
import http.client
import json
import os
import secrets
import shutil
import socket
import sqlite3
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.parse
import urllib.request
from collections.abc import Iterator
from pathlib import Path
from typing import Any, Final

from dreamference import toml_reader
from dreamference.config.container_log_options import ContainerLogOptions
from dreamference.config.container_restart import ContainerRestart
from dreamference.config.file_lock import FileLock
from dreamference.config.host_mount_sources import HostMountSources
from dreamference.config.port_claim import PortClaim
from dreamference.config.ports import ENGINE_PORT_OFFSET, NODE_LINK_PORT_OFFSET
from dreamference.vllm_server.adapter_lists import AdapterLists
from dreamference.vllm_server.adapter_serving import AdapterServing
from dreamference.vllm_server.model_gate_door import FORGE_FILE, FORGE_GATEWAY, ModelGateDoor
from dreamference.vllm_server.model_gate_exec_registry import FEATURE_FILE
from dreamference.vllm_server.model_gate_nodes import PACKAGE_DIR
from dreamference.vllm_server.model_gate_pdf import LIBRARY_NAME
from dreamference.vllm_server.model_gate_service import (
    APP_SERVER_SOCKET_ENV,
    CERTIFICATE_CHECK_WAIT_S,
    CERTIFICATE_EXPIRED,
    NODE_FILE,
    PAUSE_FILE,
    PROBE_PATH,
    RUN_FILE,
    STATE_CLOSED,
    ModelGateService,
)
from dreamference.vllm_server.model_gate_settings import GATE_DIR_REL, GateSettings
from dreamference.vllm_server.model_gate_tls import STAGED_DIR as TLS_STAGED_DIR
from dreamference.vllm_server.model_gate_tls import ModelGateTls
from dreamference.vllm_server.model_gate_turns import (
    CREDENTIAL_FILE,
    CREDENTIAL_HEADER,
    CREDENTIAL_LINE,
    CREDENTIAL_VARIABLE,
)

# Where the gate's state lives on the host; mounted read-only into its container.
GATE_DIR: Final[Path] = Path("~/.local/state/dreamference/model-gate").expanduser()
# Held while a gate is replaced, beside that folder: the containers see nothing of it.
CHANGE_LOCK: Final[str] = "model-gate.lock"
CONTAINER_STATE_DIR: Final[str] = "/ragon-gate"
CONTAINER_CLUSTER_DIR: Final[str] = "/ragon-cluster-tls"
# The desktop installers the primary's operator staged: named by this variable for `server start`,
# and read by the service from its own copy of it, which names the mount.
DESKTOP_DISTRIBUTION_ENV: Final[str] = "RAGON_DESKTOP_DISTRIBUTION"
CONTAINER_DESKTOP_DIR: Final[str] = "/ragon-desktop"
MOUNT_SEPARATOR: Final[str] = ":"
SERVICE_SOURCE: Final[Path] = Path(__file__).with_name("model_gate_service.py")
SERVICE_COPY: Final[str] = "model_gate_service.py"
# The adapter rules the service imports, copied beside it.
ADAPTERS_SOURCE: Final[Path] = Path(__file__).with_name("model_gate_adapters.py")
# The loop guard's rules (`ragon`'s length cap and sampling arm), copied beside it too.
GUARD_SOURCE: Final[Path] = Path(__file__).with_name("model_gate_guard.py")
# The node's certificate and the port that serves TLS beside plain HTTP (AUTH §6), copied too.
TLS_SOURCE: Final[Path] = Path(__file__).with_name("model_gate_tls.py")
LISTENER_SOURCE: Final[Path] = Path(__file__).with_name("model_gate_listener.py")
# The primary's door in front of the gate (FRONTDOOR R9), copied beside it too.
DOOR_SOURCE: Final[Path] = Path(__file__).with_name("model_gate_door.py")
# What a gate says and does about a port that another program holds, copied too.
PORT_SOURCES: Final[tuple[Path, ...]] = (
    Path(__file__).parents[1] / "config" / "port_claim.py",
    Path(__file__).parents[1] / "config" / "port_taken_error.py",
)
# The credential check (§10 of the auth spec), copied beside it too.
AUTH_SOURCE: Final[Path] = Path(__file__).with_name("model_gate_auth.py")
AUTH_FILE: Final[str] = "auth.json"
RAW_USAGE_SOURCES: Final[tuple[Path, ...]] = tuple(
    Path(__file__).with_name(name) for name in ("model_gate_raw_usage.py", "model_gate_unframed.py")
)
# What it answers for an upstream Codex (model list, limit headers, stubs, CORS), copied beside it too.
COMPAT_SOURCE: Final[Path] = Path(__file__).with_name("model_gate_compat.py")
# Placement and secondaries for remote sessions (§7.2 of the remote-sessions spec), copied too.
PLACEMENT_SOURCE: Final[Path] = Path(__file__).with_name("model_gate_placement.py")
# Remote control through the primary (§7.4): the S23 rules, the relay registry, its WSS hub,
# the router's WebSocket link and the wiring, each stdlib only.
CONTROL_SOURCES: Final[tuple[Path, ...]] = tuple(
    Path(__file__).with_name(name)
    for name in (
        "model_gate_control_access.py",
        "model_gate_relay.py",
        "model_gate_relay_link.py",
        "model_gate_router.py",
        "model_gate_control.py",
    )
)
PAUSE_SOURCE: Final[Path] = Path(__file__).with_name("model_gate_pause.py")
# The managed settings of an account's remote sessions, copied too.
MANAGED_SOURCE: Final[Path] = Path(__file__).with_name("model_gate_managed.py")
# Which account began each turn of the shared app-server, copied too.
TURNS_SOURCES: Final[tuple[Path, ...]] = tuple(
    Path(__file__).with_name(name) for name in ("model_gate_turns.py", "model_gate_heard.py")
)
# Exec-server registration and rendezvous (V23), copied too.
EXEC_REGISTRY_SOURCES: Final[tuple[Path, ...]] = tuple(
    Path(__file__).with_name(f"model_gate_exec_{part}.py")
    for part in ("harness", "entry", "registry")
)
# Cloud tasks as node jobs (§7.5 of the remote-sessions spec), copied too.
CLOUD_SOURCE: Final[Path] = Path(__file__).with_name("model_gate_cloud.py")
# The node's report to its primary (FRONTDOOR R66), with the link's TLS and the load it reports.
REPORT_SOURCES: Final[tuple[Path, ...]] = (
    Path(__file__).with_name("model_gate_report.py"),
    Path(__file__).with_name("model_gate_nodes.py"),
    Path(__file__).parents[1] / "node" / "cluster_tls.py",
    Path(__file__).parents[1] / "node" / "group_endpoint" / "load.py",
)
# The FrontDoor (`model_gate_nodes.py`). It keeps its package names in the container, below a folder
# that is no import path until there are nodes. The packages' own `__init__.py` need the whole of
# Ragon, so empty ones take their place.
FRONT_DOOR_SOURCES: Final[tuple[Path, ...]] = (
    Path(__file__).parents[1] / "node" / "cluster_tls.py",
    *sorted((Path(__file__).parents[1] / "node" / "group_endpoint").glob("*.py")),
)
# What this start serves, for the report (`model_gate_report.SERVED_FILE`).
SERVED_FILE: Final[str] = "served.json"
# Which version the gate runs, for the same readers. A file of its own: a model start writes the
# other one whole, maybe at the same moment.
GATE_VERSION_FILE: Final[str] = "gate-version.json"

# The gate's spans and their way to the writer (`[features] telemetry`), copied too.
TELEMETRY_SOURCES: Final[tuple[Path, ...]] = (
    Path(__file__).with_name("model_gate_trace.py"),
    Path(__file__).parents[1] / "config" / "telemetry_producer.py",
)
CONTAINER_TELEMETRY_DIR: Final[str] = "/ragon-telemetry"
# Claude's Messages API (`[features] claude_api`), the PDF reader it starts and the OpenAI routes'
# gaps (`[features] openai_api_gaps`), copied too.
CLAUDE_SOURCES: Final[tuple[Path, ...]] = tuple(
    Path(__file__).with_name(name)
    for name in (
        "model_gate_api_error.py",
        "model_gate_api_services.py",
        "model_gate_claude.py",
        "model_gate_claude_access.py",
        "model_gate_claude_betas.py",
        "model_gate_claude_images.py",
        "model_gate_claude_keys.py",
        "model_gate_claude_route.py",
        "model_gate_claude_stream.py",
        "model_gate_claude_thinking.py",
        "model_gate_claude_tools.py",
        "model_gate_claude_web.py",
        "model_gate_pdf.py",
        "model_gate_key_meter.py",
        "model_gate_key_usage.py",
        "model_gate_metered_answer.py",
        "model_gate_openai.py",
    )
)
GATE_SOURCES: Final[tuple[Path, ...]] = (
    SERVICE_SOURCE,
    ADAPTERS_SOURCE,
    Path(__file__).with_name("model_gate_metrics.py"),
    GUARD_SOURCE,
    TLS_SOURCE,
    LISTENER_SOURCE,
    DOOR_SOURCE,
    *PORT_SOURCES,
    AUTH_SOURCE,
    *RAW_USAGE_SOURCES,
    Path(__file__).with_name("model_gate_usage_policy.py"),
    Path(__file__).parents[1] / "accounts" / "usage_periods.py",
    COMPAT_SOURCE,
    PLACEMENT_SOURCE,
    *CONTROL_SOURCES,
    PAUSE_SOURCE,
    MANAGED_SOURCE,
    *TURNS_SOURCES,
    CLOUD_SOURCE,
    *EXEC_REGISTRY_SOURCES,
    *CLAUDE_SOURCES,
    *REPORT_SOURCES,
    *TELEMETRY_SOURCES,
)

# PDFium as `ragon-admin docs setup` installs it, under each system's name for it.
PDFIUM_NAMES: Final[tuple[str, ...]] = ("libpdfium.so", "libpdfium.dylib", "pdfium.dll")

ENGINE_BIND_ADDRESS: Final[str] = "127.0.0.1"
PUBLIC_BIND_ADDRESS: Final[str] = "0.0.0.0"

# The setting (`node-advertise.json`) that closes the model port to the network. Only
# `ClusterDoorSetup.close_model_port` writes it.
LOCAL_ONLY_SETTING: Final[str] = "model_port_local"

# The engine has no adapters: the gate reads no list of them.
BASE_ONLY_FLAG: Final[str] = "--base-only"
ADAPTER_LIST_FLAG: Final[str] = "--adapter-list"
GATE_MEMORY: Final[str] = "256m"
# What a container's own user sees of the files its processes hold open.
OPEN_FILES: Final[str] = "ls -l /proc/[0-9]*/fd 2>/dev/null"
GATE_CPUS: Final[str] = "2"
DEFAULT_PAUSE_S: Final[int] = 3600
# How long a started gate has to answer its probe before the engine serves the port itself.
START_WAIT_S: Final[float] = CERTIFICATE_CHECK_WAIT_S + 10.0


HTTP_NOT_FOUND: Final[int] = 404
DOCKER_RUNNING: Final[str] = "true"
# The highest TCP port.
MAX_PORT: Final[int] = 65535
# What a current gate's probe answer names in `gate`.
GATE_NAME: Final[str] = "ragon"
# `state()`'s record when a pause is in force.
STATE_PAUSED: Final[str] = "paused"
# `os.name` on the systems that have user units (and a harmless pid probe).
POSIX_OS: Final[str] = "posix"
# `ragon web`'s user unit and the record its running server keeps under `$CODEX_HOME/web`
# (ragon-rs/web/src/cli.rs UNIT_NAME, server_file).
WEB_UNIT: Final[str] = "ragon-web.service"
WEB_SERVER_FILE: Final[tuple[str, str]] = ("web", "server.json")
# The node's shared `ragon app-server` (spec §7.1 A3, A4, A7): a user unit the gate's start writes
# and starts, so it runs as the gate's user. `ragon web` and the desktop reuse its socket, the one
# `ragon-rs/web/src/app_server.rs` `default_socket` names under a user manager.
APP_SERVER_UNIT: Final[str] = "ragon-app-server.service"
APP_SERVER_SOCKET: Final[tuple[str, str]] = ("ragon", "app-server.sock")
# Carries the gate's connections to that socket (`gate_app_server_relay.py`).
RELAY_UNIT: Final[str] = "ragon-gate-app-server.service"
RELAY_SOCKET: Final[str] = "app-server.sock"
# The settings the shared server runs with: the same list as `SHARED_SETTINGS` in app_server.rs
# (a test compares them). The shared realtime RPCs have a separate, node-owned setting below.
APP_SERVER_SETTINGS: Final[tuple[str, ...]] = (
    "features.code_mode_host=true",
    "feedback.enabled=false",
    "features.realtime_conversation=false",
)
# Its model requests name it to the gate by a credential, which Codex reads from the environment.
APP_SERVER_CREDENTIAL: Final[str] = (
    f"model_providers.ragon.env_http_headers.{CREDENTIAL_HEADER}={CREDENTIAL_VARIABLE}"
)
# Owner-only, as Codex requires of its socket folders.
PRIVATE_DIR_MODE: Final[int] = 0o700
# Writable sub-folder of the gate root for state the gate writes while running.
RUNTIME_DIR: Final[str] = "runtime"
# Characters that make systemd read an `ExecStart=` word only when it is quoted.
UNIT_QUOTED: Final[str] = "\"'\\"


class ModelGate:
    """Lifecycle and state of the gate in front of the model server."""

    # Seam the tests replace.
    sleep = staticmethod(time.sleep)

    @classmethod
    def engine_port(cls, port: int) -> int:
        """The loopback port the engine listens on behind the gate.

        Args:
            port: The model server's public port.

        Returns:
            int: The engine's internal port, on loopback.
        """
        return (
            port + ENGINE_PORT_OFFSET
            if port + ENGINE_PORT_OFFSET <= MAX_PORT
            else port - ENGINE_PORT_OFFSET
        )

    @classmethod
    def link_port(cls, port: int) -> int:
        """The port on which a paired node answers its primary, over mutual TLS only.

        Args:
            port: The model server's public port on that node.

        Returns:
            int: The link's port.
        """
        return (
            port + NODE_LINK_PORT_OFFSET
            if port + NODE_LINK_PORT_OFFSET <= MAX_PORT
            else port - NODE_LINK_PORT_OFFSET
        )

    @classmethod
    def require_ports(cls, port: int, gate: bool = True) -> None:
        """Ends a start one of whose ports another program holds, before it changes anything.

        A port that the gate or the engine being replaced holds is free for the new one.

        Args:
            port: The public port of the launch.
            gate: Whether the gate takes it, and the engine the one behind it.

        Raises:
            SystemExit: A port is taken; it is named on the terminal.
        """
        from dreamference.node.cluster_tls import ClusterTls

        engine, own = f"dreamference-vllm-{port}", cls.container_name(port)
        wanted: list[tuple[str, int, tuple[str, ...]]] = [
            (cls.public_address(), port, (own, engine))
        ]
        if gate:
            if cls.local_only() and sys.platform.startswith("linux"):
                wanted += [(at, port, (own, engine)) for at in ModelGateDoor.docker_gateways()]
            wanted.append((ENGINE_BIND_ADDRESS, cls.engine_port(port), (engine,)))
            if ClusterTls.has_node_files():
                wanted.append((PUBLIC_BIND_ADDRESS, cls.link_port(port), (own,)))
        for address, number, holders in wanted:
            if PortClaim.taken(address, number) and not cls.holds(holders, address, number):
                print(  # noqa: T201 - console output of server start
                    f"❌ The model server was not started: {PortClaim.advice(number)}"
                )
                raise SystemExit(1)

    @classmethod
    def holds(cls, containers: tuple[str, ...], address: str, port: int) -> bool:
        """Whether these containers are proven to be all that listens there, on this machine's network."""
        own: set[str] = set()
        for container in containers:
            found = subprocess.run(
                ["docker", "inspect", "-f", "{{.State.Pid}}", container],
                capture_output=True,
                text=True,
            )
            pid = found.stdout.strip()
            if found.returncode != 0 or not pid.isdecimal() or not int(pid):
                continue
            with contextlib.suppress(OSError):  # another account's process, as the engine's is
                own |= PortClaim.sockets(int(pid))
            # Asked inside as well: there the container's own user may see them.
            seen = subprocess.run(
                ["docker", "exec", container, "sh", "-c", OPEN_FILES],
                capture_output=True,
                text=True,
            )
            own |= PortClaim.inodes(seen.stdout or "")
        return PortClaim.held_only_by(own, address, port)

    @classmethod
    def container_name(cls, port: int) -> str:
        """The name of the gate's container.

        Args:
            port: The model server's public port.

        Returns:
            str: The gate's container.
        """
        return f"dreamference-gate-{port}"

    @classmethod
    def run_command(cls, port: int, docker_image: str, adapters: bool | None = None) -> list[str]:
        """The gate's `docker run`.

        Host network (it serves the public port as the engine did), restarted with the engine's
        policy, small, as the user, its state read-only.

        Args:
            port: The public port.
            docker_image: The engine's image (it has a Python; nothing is pulled for the gate).
            adapters: Whether the engine was given adapters; None is a gate from before the lists
                had ports, which goes by the old list.

        Returns:
            List[str]: The command.
        """
        from dreamference.node.cluster_tls import ClusterTls

        return [
            "docker",
            "run",
            "-d",
            *ContainerLogOptions.args("model-gate"),
            "--name",
            cls.container_name(port),
            "--network",
            "host",
            *ContainerRestart.args(),
            f"--memory={GATE_MEMORY}",
            f"--memory-swap={GATE_MEMORY}",
            f"--cpus={GATE_CPUS}",
            *(
                ["--user", f"{os.getuid()}:{os.getgid()}"]
                if hasattr(os, "getuid") and hasattr(os, "getgid")
                else []
            ),
            "--label",
            "ragon.model-gate=1",
            "-e",
            "PYTHONDONTWRITEBYTECODE=1",
            "-v",
            f"{GATE_DIR}:{CONTAINER_STATE_DIR}:ro",
            # The folder, not its files: a pairing and a renewal replace them while the gate runs.
            "-v",
            f"{ClusterTls.directory()}:{CONTAINER_CLUSTER_DIR}:ro",
            *AdapterServing.gate_mounts(adapters),
            *cls.runtime_mounts(),
            *cls.app_server_variable(),
            *cls.cloud_mounts(),
            *cls.desktop_mounts(),
            *cls.telemetry_mounts(),
            "--entrypoint",
            "python3",
            docker_image,
            f"{CONTAINER_STATE_DIR}/{SERVICE_COPY}",
            "--listen",
            f"{cls.public_address()}:{port}",
            "--upstream",
            f"{ENGINE_BIND_ADDRESS}:{cls.engine_port(port)}",
            "--state",
            CONTAINER_STATE_DIR,
            *(["--local-only"] if cls.local_only() else []),
            *([BASE_ONLY_FLAG] if adapters is False else []),
            *([ADAPTER_LIST_FLAG, AdapterLists.name_for(port)] if adapters else []),
            "--link",
            f"{PUBLIC_BIND_ADDRESS}:{cls.link_port(port)}",
            "--cluster-tls",
            CONTAINER_CLUSTER_DIR,
        ]

    @classmethod
    def local_only(cls) -> bool:
        """Whether the model port is closed to the network, because clients use the door (R14)."""
        from dreamference.node.node_settings import NodeSettings

        return NodeSettings.read_value(LOCAL_ONLY_SETTING) is True

    @classmethod
    def public_address(cls) -> str:
        """The address the model port listens on: every interface, or loopback once it is closed."""
        return ENGINE_BIND_ADDRESS if cls.local_only() else PUBLIC_BIND_ADDRESS

    @classmethod
    def runtime_mounts(cls) -> list[str]:
        """Writable sub-mount for the files the gate keeps while it runs (`paused.json`, last nodes).

        The gate root stays `:ro`, so these files would otherwise fail to write and be lost.

        Returns:
            list[str]: Volume flags, or empty when the folder cannot be made private.
        """
        host_dir = GATE_DIR / RUNTIME_DIR
        try:
            host_dir.mkdir(parents=True, mode=PRIVATE_DIR_MODE, exist_ok=True)
            if host_dir.is_symlink() or not host_dir.is_dir():
                return []
            host_dir.chmod(PRIVATE_DIR_MODE)
        except OSError:
            return []
        return ["-v", f"{host_dir}:{CONTAINER_STATE_DIR}/{RUNTIME_DIR}:rw"]

    @classmethod
    def app_server_variable(cls) -> list[str]:
        """Tells the container where the relay to the shared app-server listens.

        The app-server's own folders are not mounted: after a reboot Docker would make them as
        root. The relay's socket is in the gate's writable folder, which is on disk.

        Returns:
            list[str]: The environment flag, or empty without a launcher or without that folder.
        """
        if cls.app_server_launcher() is None or not cls.runtime_mounts():
            return []
        inside = f"{CONTAINER_STATE_DIR}/{RUNTIME_DIR}/{RELAY_SOCKET}"
        return ["-e", f"{APP_SERVER_SOCKET_ENV}={inside}"]

    @classmethod
    def cloud_mounts(cls) -> list[str]:
        """Writable sub-mounts for cloud task state and spool when `cloud.json` is enabled.

        The gate root itself stays `:ro` so the container cannot modify its own service files.

        Returns:
            list[str]: Volume flags when cloud tasks are on, otherwise empty.
        """
        from dreamference.vllm_server.model_gate_cloud import SPOOL_DIR, STORE_DIR, CloudTasks

        if not CloudTasks(str(GATE_DIR)).enabled():
            return []
        mounts: list[str] = []
        for sub in (STORE_DIR, SPOOL_DIR):
            host_dir = GATE_DIR / sub
            try:
                host_dir.mkdir(parents=True, mode=PRIVATE_DIR_MODE, exist_ok=True)
                if host_dir.is_symlink() or not host_dir.is_dir():
                    return []
                host_dir.chmod(PRIVATE_DIR_MODE)
            except OSError:
                return []
            mounts.extend(["-v", f"{host_dir}:{CONTAINER_STATE_DIR}/{sub}:rw"])
        return mounts

    @classmethod
    def desktop_mounts(cls) -> list[str]:
        """The staged desktop installers, read-only, and the variable that names them to the service.

        Both or neither: a variable without its mount would name a folder the container lacks.

        Returns:
            list[str]: Volume and environment flags, or empty when no usable folder is named.
        """
        value = os.environ.get(DESKTOP_DISTRIBUTION_ENV, "")
        if not value:
            return []
        source = Path(value)
        # Docker splits `-v` at colons, and makes a missing source an empty folder of root's.
        if not source.is_absolute() or MOUNT_SEPARATOR in value or not source.is_dir():
            print(  # noqa: T201 - console output of server start
                f"⚠️  {DESKTOP_DISTRIBUTION_ENV} must name an existing folder by its absolute path,"
                " without a colon; this node will not serve the desktop installers"
            )
            return []
        return [
            "-v",
            f"{source}:{CONTAINER_DESKTOP_DIR}:ro",
            "-e",
            f"{DESKTOP_DISTRIBUTION_ENV}={CONTAINER_DESKTOP_DIR}",
        ]

    @classmethod
    def telemetry_mounts(cls) -> list[str]:
        """What the gate's container gets while `[features] telemetry` is on: the folder and its name.

        Returns:
            list[str]: Volume and environment flags, or empty while telemetry is off.
        """
        volumes = cls.telemetry_volumes()
        return volumes and [*volumes, "-e", f"RAGON_TELEMETRY_DIR={CONTAINER_TELEMETRY_DIR}"]

    @classmethod
    def telemetry_volumes(cls) -> list[str]:
        """The telemetry writer's directory, read-only, while `[features] telemetry` is on.

        A container needs the socket in it, which a restarted writer makes anew, so a mount of the
        socket alone would go stale. An empty folder covers the stored traces.

        Returns:
            list[str]: Volume flags, or empty while telemetry is off or the folder cannot be made.
        """
        from dreamference.config.setup_logging import telemetry_dir, telemetry_enabled

        if not telemetry_enabled():
            return []
        host_dir = telemetry_dir()
        try:
            for folder in (host_dir, host_dir / "traces"):
                folder.mkdir(parents=True, mode=PRIVATE_DIR_MODE, exist_ok=True)
                if folder.is_symlink() or not folder.is_dir():
                    return []
        except OSError:
            return []
        mounted = f"{CONTAINER_TELEMETRY_DIR}/traces"
        return [
            *("-v", f"{host_dir}:{CONTAINER_TELEMETRY_DIR}:ro"),
            *("--tmpfs", f"{mounted}:ro,size=4k"),
        ]

    @classmethod
    @contextlib.contextmanager
    def changing(cls, wait_s: float | None = None) -> Iterator[None]:
        """Keeps the replacement of a gate and the end of the units all gates share apart.

        A gate that is being replaced runs for docker no more, or not yet, and still needs those
        units: whoever ends them counts the gates under this lock. A thread that holds it must not
        ask for the lock of an advisor setup, which is always taken first.

        Args:
            wait_s: How long to wait for it; None waits until it is free.

        Raises:
            BlockingIOError: It was still held after `wait_s`.
            OSError: The lock file cannot be made.
        """
        path = (Path.home() / GATE_DIR_REL).with_name(CHANGE_LOCK)
        path.parent.mkdir(parents=True, exist_ok=True)
        with FileLock.holding(path, wait_s=wait_s):
            yield

    @classmethod
    def start(cls, port: int, docker_image: str, adapters: bool | None = None) -> bool:
        """Replaces the gate's container.

        The service is copied beside its state first, so the container never mounts a path inside an
        installation a later upgrade removes.

        Args:
            port: The public port.
            docker_image: The engine's image.
            adapters: Whether the engine was given adapters. A gate of one that was not reads no
                adapter list, whatever an earlier start left there; None is a gate from before
                the lists had ports, which goes by the old list.

        Returns:
            bool: Whether the container started.

        Raises:
            SystemExit: The node's `config.toml` cannot be read; the gate that runs stays.
        """
        with cls.changing():
            ok, detail = cls.replace(port, docker_image, adapters)
            if ok:
                cls.start_accounts()
                cls.start_web()
        if ok:
            cls.start_app_server(port)
            cls.follow_nodes()
        else:
            print(f"⚠️  {detail}")  # noqa: T201 - console output of server start
        return ok

    @classmethod
    def replace(
        cls, port: int, docker_image: str, adapters: bool | None = None
    ) -> tuple[bool, str]:
        """Replace only the gate container and wait for its probe to answer; `adapters` as `start`."""
        with cls.changing():
            return cls._replace_container(port, docker_image, adapters)

    @classmethod
    def _replace_container(
        cls, port: int, docker_image: str, adapters: bool | None
    ) -> tuple[bool, str]:
        """Does what `replace` says, under the lock that it holds."""
        try:
            AdapterServing.gate_mounts(adapters)
        except OSError as error:
            return False, f"The model gate did not start: {error}"
        GATE_DIR.mkdir(parents=True, exist_ok=True)
        cls.write_auth_settings()  # First: it ends the start before anything else is changed.
        GateSettings(GATE_DIR).set_aside_legacy()
        for source in GATE_SOURCES:
            shutil.copyfile(source, GATE_DIR / source.name)
        cls.copy_front_door()
        cls.copy_pdf_library()
        cls.stage_tls()
        cls.write_node_info()
        cls.write_remote_session_features()
        cls.prepare_usage_budgets()
        with tempfile.TemporaryDirectory(dir=GATE_DIR) as staging:
            version = Path(staging) / GATE_VERSION_FILE
            cls.write_gate_version(version)  # Check the write while the old gate still serves.
            if cls.remove(port):
                cls.forget_gate_version()
            if cls.app_server_launcher() is not None:
                cls.prepare_app_server_dirs()
            result = subprocess.run(
                HostMountSources.ensure(cls.run_command(port, docker_image, adapters)),
                stdout=subprocess.DEVNULL,
                stderr=subprocess.PIPE,
                text=True,
            )
            if result is None or result.returncode != 0:
                detail = (getattr(result, "stderr", "") or "").strip()[:300]
                return False, f"The model gate did not start{': ' + detail if detail else ''}"
            try:
                version.replace(GATE_DIR / GATE_VERSION_FILE)
            except OSError:
                with contextlib.suppress(OSError):
                    cls.remove(port)
                raise
        # A container that started is not a gate that answers (the port may be held, the copy
        # unreadable): one that crash-looped would leave the engine, on loopback, unreachable.
        deadline = time.monotonic() + START_WAIT_S
        while time.monotonic() < deadline:
            if cls.probe(f"http://127.0.0.1:{port}", timeout=1.0) is not None:
                return True, f"Replaced {cls.container_name(port)}."
            cls.sleep(0.25)
        logs = subprocess.run(
            ["docker", "logs", "--tail", "5", cls.container_name(port)],
            capture_output=True,
            text=True,
        )
        detail = " ".join(
            ((getattr(logs, "stdout", "") or "") + (getattr(logs, "stderr", "") or "")).split()
        )[-300:]
        if cls.remove(port):
            cls.forget_gate_version()
        return (
            False,
            f"The model gate started but did not answer on port {port}{': ' + detail if detail else ''}",
        )

    @classmethod
    def start_accounts(cls) -> bool:
        """Keeps the accounts service running behind a gate whose info says `accounts` (§9).

        Returns:
            bool: True when it runs; False with accounts off or when systemd refused.
        """
        from dreamference.accounts.accounts_service import AccountsService
        from dreamference.node.node_settings import NodeSettings

        return NodeSettings.accounts_enabled() and AccountsService.ensure_running()

    @classmethod
    def start_web(cls) -> bool:
        """Keeps the gate's web search and fetch running while it answers the Messages API.

        Returns:
            bool: True when it runs; False with `[features] claude_api` off or systemd refusing.
        """
        from dreamference.node.gate_web_service import GateWebService
        from dreamference.node.node_settings import NodeSettings

        if NodeSettings.claude_api():
            return GateWebService.ensure_running()
        GateWebService.stop()  # One left from when the switch was on.
        return False

    @classmethod
    def stop_web(cls) -> bool:
        """Stops the gate's web search and fetch with the gate.

        Returns:
            bool: True when nothing was left running.
        """
        from dreamference.node.gate_web_service import GateWebService

        return GateWebService.stop()

    @classmethod
    def stop_accounts(cls) -> bool:
        """Stops the accounts service with the gate (`server stop`, `remove`, a failed launch).

        Returns:
            bool: True when nothing was left running.
        """
        from dreamference.accounts.accounts_service import AccountsService

        return AccountsService.stop()

    # -- the shared app-server ------------------------------------------------------------------

    @classmethod
    def app_server_runtime_dir(cls) -> Path:
        """The folder of the shared app-server's socket.

        Returns:
            Path: `$XDG_RUNTIME_DIR/ragon`, `/run/user/<uid>/ragon` when the variable is unset.
        """
        uid = os.getuid() if hasattr(os, "getuid") else 0
        runtime = os.environ.get("XDG_RUNTIME_DIR") or f"/run/user/{uid}"
        return Path(runtime) / APP_SERVER_SOCKET[0]

    @classmethod
    def app_server_socket(cls) -> Path:
        """The shared app-server's socket, where `ragon web` and the desktop look for it.

        Returns:
            Path: `<runtime dir>/app-server.sock`.
        """
        return cls.app_server_runtime_dir() / APP_SERVER_SOCKET[1]

    @classmethod
    def app_server_daemon_dir(cls) -> Path:
        """Where Codex keeps the socket the rendezvous path links to, a seam for the tests.

        Returns:
            Path: `/tmp/codex-daemon-<euid>`.
        """
        euid = os.geteuid() if hasattr(os, "geteuid") else 0
        return Path(f"/tmp/codex-daemon-{euid}")

    @classmethod
    def prepare_app_server_dirs(cls) -> bool:
        """Creates the app-server's socket folders owner-only, as Codex requires of them.

        Returns:
            bool: True when both folders exist, are this user's and are 0700.
        """
        for folder in (cls.app_server_runtime_dir(), cls.app_server_daemon_dir()):
            try:
                folder.mkdir(mode=PRIVATE_DIR_MODE, exist_ok=True)
                if hasattr(os, "geteuid") and folder.stat().st_uid != os.geteuid():
                    return False
                folder.chmod(PRIVATE_DIR_MODE)
            except OSError:
                return False
        return True

    @classmethod
    def app_server_launcher(cls) -> str | None:
        """The `ragon` that runs the shared app-server, when this machine can run one.

        Returns:
            Optional[str]: The installed launcher on a POSIX system, else None.
        """
        from dreamference.runner.codex_installer import CodexInstaller

        return CodexInstaller.get_codex_executable() if os.name == POSIX_OS else None

    @classmethod
    def app_server_command(cls, ragon: str) -> list[str]:
        """The shared server's command line: `app_server.rs` `server_args` on this socket.

        Args:
            ragon: The `ragon` launcher.

        Returns:
            List[str]: The command.
        """
        named = (*APP_SERVER_SETTINGS, APP_SERVER_CREDENTIAL)
        settings = [part for setting in named for part in ("-c", setting)]
        return [
            ragon,
            *settings,
            "app-server",
            "--listen",
            f"unix://{cls.app_server_socket()}",
        ]

    @staticmethod
    def shared_realtime_port() -> int:
        """Return the primary's loopback realtime provider port, or zero when disabled.

        The switch is the one staged for the gate (`write_remote_session_features`), so voice and
        the rest of the shared remote sessions are on or off together. The port comes from the
        node's user config: a project's configuration never participates in choosing the
        destination for a shared app-server. A value that is not a port keeps realtime off and is
        named on the console of the start.
        """
        from dreamference.config import ConfigFileStorageManager, ConfigPathResolver
        from dreamference.node.node_settings import ROLE_PRIMARY, NodeSettings

        if NodeSettings.role() != ROLE_PRIMARY:
            return 0
        staged: object = None
        with contextlib.suppress(OSError, ValueError):
            staged = json.loads((GATE_DIR / FEATURE_FILE).read_text(encoding="utf-8"))
        if not isinstance(staged, dict) or staged.get("remote_sessions") is not True:
            return 0
        config = ConfigFileStorageManager.load_config_dict(ConfigPathResolver.user_path())
        realtime = config.get("remote_sessions")
        port = realtime.get("realtime_port") if isinstance(realtime, dict) else None
        if isinstance(port, int) and not isinstance(port, bool) and 0 < port <= MAX_PORT:
            return port
        if port is not None:
            print(  # noqa: T201 - console output of server start
                f"⚠️  Voice in shared remote sessions stays off: [remote_sessions] realtime_port = "
                f"{str(port)[:40]!r} in {ConfigPathResolver.user_path()} is not a port number "
                f"(1 to {MAX_PORT}, without quotes)."
            )
        return 0

    @classmethod
    def unit_word(cls, word: str) -> str:
        """One word of an `ExecStart=` line, its specifiers and variables escaped.

        Args:
            word: The argument.

        Returns:
            str: The word as systemd reads it back, quoted when it holds a space or a quote.
        """
        word = word.replace("%", "%%").replace("$", "$$")
        if any(c.isspace() or c in UNIT_QUOTED for c in word):
            return '"' + word.replace("\\", "\\\\").replace('"', '\\"') + '"'
        return word

    @classmethod
    def keep_app_server_credential(cls) -> None:
        """Makes the app-server's own credential, once: it and the gate read the same private file.

        The gate charges a model request with it to the account that began the turn. Without it the
        app-server works as before, and all its turns count as one user's.
        """
        path = GATE_DIR / CREDENTIAL_FILE
        try:
            if path.is_file() and CREDENTIAL_LINE.fullmatch(path.read_text(encoding="ascii")):
                return
        except (OSError, ValueError):
            pass  # made anew
        try:
            path.parent.mkdir(parents=True, exist_ok=True)
            line = f"{CREDENTIAL_VARIABLE}={secrets.token_hex(32)}\n"
            ModelGateTls.write_private(path, line.encode("ascii"))
        except OSError as error:
            print(  # noqa: T201 - console output of server start
                f"⚠️  The turns of remote accounts count as one user's: {path} could not be "
                f"written ({error.strerror})."
            )

    @classmethod
    def app_server_unit_text(cls, ragon: str, port: int) -> str:
        """The shared app-server's user unit.

        A user unit, so it runs as the user who started the gate (A4). It restarts on failure
        without a limit: when a `ragon web` that started first holds the socket, the unit takes
        over once that child is gone.

        Args:
            ragon: The `ragon` launcher.
            port: The model server's public port, the gate.

        Returns:
            str: The unit file.
        """
        from dreamference.config.unit_log_directives import UnitLogDirectives

        command = " ".join(cls.unit_word(part) for part in cls.app_server_command(ragon))
        return (
            "[Unit]\n"
            "Description=Ragon shared app-server (ragon web and the desktop)\n"
            "StartLimitIntervalSec=0\n\n"
            "[Service]\n" + UnitLogDirectives.block("app-server") + "Environment="
            f"DREAMFERENCE_VLLM_HOST=http://localhost:{port}\n"
            f"Environment=RAGON_SHARED_REALTIME_PORT={cls.shared_realtime_port()}\n"
            f"EnvironmentFile=-{str(GATE_DIR / CREDENTIAL_FILE).replace('%', '%%')}\n"
            f"ExecStart={command}\n"
            "Restart=on-failure\n"
            "RestartSec=30\n\n"
            "[Install]\n"
            "WantedBy=default.target\n"
        )

    @classmethod
    def start_app_server(cls, port: int) -> bool:
        """Keeps the node's shared app-server running, one per node and user (A3).

        Started, not restarted, when its unit is unchanged: a restart would end every session
        `ragon web` and the desktop hold on it. `server stop` leaves it running for the same
        reason; it waits for the model server like any `ragon`.

        Args:
            port: The model server's public port.

        Returns:
            bool: True when systemd accepted the start.
        """
        ragon = cls.app_server_launcher()
        if ragon is None:
            return False
        if shutil.which("systemctl") is None:
            print(  # noqa: T201 - console output of server start
                "⚠️  No systemd here: `ragon web` starts its own app-server."
            )
            return False
        if not cls.prepare_app_server_dirs():
            print(  # noqa: T201 - console output of server start
                f"⚠️  {cls.app_server_runtime_dir()} is not private to this user: "
                "`ragon web` starts its own app-server."
            )
            return False
        cls.keep_app_server_credential()
        started = cls.keep_unit(APP_SERVER_UNIT, cls.app_server_unit_text(ragon, port))
        if not started:
            print(  # noqa: T201 - console output of server start
                f"⚠️  The shared app-server did not start: systemctl --user status {APP_SERVER_UNIT}"
            )
        if not cls.keep_unit(RELAY_UNIT, cls.relay_unit_text()):
            print(  # noqa: T201 - console output of server start
                "⚠️  `ragon --remote` from another computer will not reach this node's sessions: "
                f"systemctl --user status {RELAY_UNIT}"
            )
        return started

    @classmethod
    def relay_unit_text(cls) -> str:
        """The user unit of the relay between the gate's container and the shared app-server.

        Returns:
            str: The unit file.
        """
        from dreamference.config.unit_log_directives import UnitLogDirectives

        module = "dreamference.node.gate_app_server_relay"
        # An older installed release may leave this unit behind without its Python module.
        condition = " ".join(
            cls.unit_word(part)
            for part in (
                sys.executable,
                "-c",
                f"import importlib.util; raise SystemExit(importlib.util.find_spec({module!r}) is None)",
            )
        )
        command = " ".join(
            cls.unit_word(part)
            for part in (
                sys.executable,
                "-m",
                module,
                str(GATE_DIR / RUNTIME_DIR / RELAY_SOCKET),
                str(cls.app_server_socket()),
            )
        )
        return (
            "[Unit]\n"
            "Description=Ragon relay from the model gate to the shared app-server\n"
            "StartLimitIntervalSec=0\n\n"
            "[Service]\n" + UnitLogDirectives.block("gate") + f"ExecCondition={condition}\n"
            f"ExecStart={command}\n"
            "Restart=on-failure\n"
            "RestartSec=10\n\n"
            "[Install]\n"
            "WantedBy=default.target\n"
        )

    @classmethod
    def keep_unit(cls, name: str, text: str) -> bool:
        """Writes a user unit, enables it and starts it; it is restarted only when it changed.

        Args:
            name: The unit.
            text: Its file.

        Returns:
            bool: True when systemd accepted the start.
        """
        folder = Path("~/.config/systemd/user").expanduser()
        folder.mkdir(parents=True, exist_ok=True)
        unit = folder / name
        changed = not unit.is_file() or unit.read_text() != text
        if changed:
            unit.write_text(text)
            cls.systemctl("daemon-reload")
        verb = "restart" if changed else "start"
        return cls.systemctl("enable", name) == 0 and cls.systemctl(verb, name) == 0

    @classmethod
    def stage_tls(cls) -> bool:
        """Stage the node identity, retaining a loadable TLS context if renewal fails."""
        try:
            staged = ModelGateTls.stage(ModelGateTls.ensure(), GATE_DIR)
        except (ImportError, OSError, ValueError) as exc:
            staged = False
            with contextlib.suppress(ImportError, OSError, ValueError):
                staged = ModelGateTls.server_context(GATE_DIR / TLS_STAGED_DIR) is not None
            if not staged:
                with contextlib.suppress(ImportError, OSError, ValueError):
                    staged = ModelGateTls.stage(ModelGateTls.directory(), GATE_DIR)
            outcome = (
                "keeping the staged HTTPS certificate" if staged else "the gate serves plain HTTP"
            )
            print(  # noqa: T201 - console output of server start
                f"⚠️  The node's TLS certificate could not be renewed ({exc}); {outcome}."
            )
        if staged:
            cls.restart_plain_web()
        return staged

    @classmethod
    def web_server_file(cls) -> Path:
        """Where a running `ragon web` records its pid and addresses.

        Returns:
            Path: `$CODEX_HOME/web/server.json`, `~/.ragon` when the variable is unset.
        """
        return Path(os.environ.get("CODEX_HOME") or Path.home() / ".ragon").joinpath(
            *WEB_SERVER_FILE
        )

    @classmethod
    def systemctl(cls, *args: str) -> int:
        """Runs `systemctl --user` with `args`, a seam for the tests.

        Args:
            *args: The verb and the unit.

        Returns:
            int: The exit code; -1 when systemctl could not be run.
        """
        try:
            return subprocess.run(
                ["systemctl", "--user", *args], capture_output=True, timeout=60, check=False
            ).returncode
        except (OSError, subprocess.TimeoutExpired):
            return -1

    @classmethod
    def restart_plain_web(cls) -> bool:
        """Restarts `ragon web`'s unit when it runs on plain HTTP although the certificate exists.

        `ragon web` reads the node's certificate once, when it starts. One started before the first
        `server start` made the certificate (`node enable` in the installer, an upgrade that
        restarted the unit first) would otherwise stay on plain HTTP, and every client expecting
        HTTPS on port 3100 would fail. Nothing happens when web is not running, already lists
        HTTPS addresses, or does not run under its systemd user unit.

        Returns:
            bool: True when the unit was restarted.
        """
        if os.name != POSIX_OS:
            return False  # no user unit to restart, and a pid probe is not harmless there
        try:
            record = json.loads(cls.web_server_file().read_text())
            pid = int(record["pid"])
        except (OSError, ValueError, KeyError, TypeError):
            return False
        if record.get("https_urls") or not cls.pid_alive(pid):
            return False
        if cls.systemctl("is-active", "--quiet", WEB_UNIT) != 0:
            return False
        if cls.systemctl("try-restart", WEB_UNIT) != 0:
            print(  # noqa: T201 - console output of server start
                f"⚠️  ragon web serves plain HTTP; `systemctl --user restart {WEB_UNIT}` turns on HTTPS."
            )
            return False
        print("🔒 ragon web restarted to serve HTTPS with the node's certificate.")  # noqa: T201 - console output of server start
        return True

    @staticmethod
    def pid_alive(pid: int) -> bool:
        """Says whether a process with this id exists (POSIX only: signal 0 probes, it does not kill).

        Args:
            pid (int): The process id.

        Returns:
            bool: True when the process exists, also under another user id.
        """
        try:
            os.kill(pid, 0)
        except ProcessLookupError:
            return False
        except PermissionError:
            return True
        return True

    @classmethod
    def node_info(cls) -> dict[str, Any]:
        """Who this node is, for the gate's `/ragon/v1/info` (specs/DREAMFERENCE_AUTH.md §5.1).

        The node is its own primary when it keeps the account store and pins no other node;
        otherwise the primary is not known here yet.

        Returns:
            dict[str, Any]: `node_id`, `name`, `primary_id`, `primary_name`, `issuer`,
            `cluster` (a primary's cluster name, which a node that joins it keeps) and
            `follows` (the id of the primary a node of a cluster is paired with, else None), and
            `secondary` (a primary is pinned), which the gate's credential check reads,
            `follows_name` (that primary's name, on a node that accepts only it), and
            `claude_api` and `openai_api_gaps` (two switches) and `api_services` (where the node's
            own services listen); `/ragon/v1/info` serves none of the last five.
            On a node that is not paired `unpaired` is the text the gate refuses requests with.
        """
        from dreamference import __version__
        from dreamference.accounts.accounts_service import AccountsService
        from dreamference.accounts.accounts_store import AccountsStore
        from dreamference.node.cluster_name import ClusterName
        from dreamference.node.node_identity import NodeIdentity
        from dreamference.node.node_primary_only import NodePrimaryOnly
        from dreamference.node.node_settings import UNPAIRED, NodeSettings
        from dreamference.node.unpaired_node import UnpairedNode

        # On a machine without a role too, whose person keeps what a secondary has at its primary.
        only = NodePrimaryOnly.primary()
        unpaired = UnpairedNode.line()
        node_id = NodeIdentity.read()
        name = socket.gethostname().split(".", 1)[0]
        # A pinned secondary is never its own primary, whatever store an earlier start left.
        primary = (
            unpaired is None
            and NodeSettings.pinned_primary() is None
            and AccountsStore.default_path().exists()
        )
        return {
            "node_id": node_id,
            "name": name,
            "version": __version__,
            "primary_id": node_id if primary else None,
            "primary_name": name if primary else None,
            "issuer": AccountsService.issuer(name) if primary else None,
            "cluster": ClusterName.label() if primary else None,
            "accounts": NodeSettings.accounts_enabled(),
            "follows": NodeSettings.pinned_primary(),
            "secondary": NodeSettings.pinned_primary() is not None,
            **({UNPAIRED: unpaired} if unpaired else {}),
            # What a refused client reads; a browse of the network, so only where it is needed.
            **(
                {"only_primary": only, "follows_name": NodeSettings.primary_name()}
                if only is not None
                else {}
            ),
            **(
                {"claude_api": True, "api_services": NodeSettings.api_services()}
                if NodeSettings.claude_api()
                else {}
            ),
            **({"openai_api_gaps": True} if NodeSettings.openai_api_gaps() else {}),
        }

    @staticmethod
    def follow_nodes() -> None:
        """Has the nodes of a primary looked at, also when they were paired before this release."""
        from dreamference.node.node_pool_check import NodePoolCheck

        NodePoolCheck.follow_nodes()

    @classmethod
    def write_node_info(cls) -> None:
        """Writes `node_info()` beside the gate's state, where the gate reads it per request."""
        target = GATE_DIR / NODE_FILE
        info = cls.node_info()
        old_id = (ModelGateService.read_json(target) or {}).get("node_id")
        cls._replace(target, json.dumps(info) + "\n")
        if isinstance(old_id, str) and info["node_id"] and old_id != info["node_id"]:
            sys.stderr.write(
                "Repaired the model gate's node identity from this machine's node-id.\n"
            )

    @classmethod
    def write_served(cls, model: str, revision: str | None) -> None:
        """Writes what this start serves, which the node reports to its primary.

        Args:
            model: The model's repository, or its folder.
            revision: The pinned revision; None when the recipe pins none.
        """
        from dreamference import __version__
        from dreamference.hardware.seat_caps import SeatCaps

        GATE_DIR.mkdir(parents=True, exist_ok=True)
        build = f"{model}@{revision}" if revision else model
        # The gate runs without this package, so it gets this machine's cap here.
        served = {"version": __version__, "build": build, "seats": SeatCaps.here()}
        cls._write(GATE_DIR / SERVED_FILE, served)

    @classmethod
    def write_gate_version(cls, target: Path | None = None) -> None:
        """Writes the version of this gate beside what the last model start wrote.

        A gate that is replaced alone (`update.restart`) is newer than that start, and the node
        reports the version that runs. Pass a staging target until Docker starts the new gate.
        """
        from dreamference import __version__

        path = target if target is not None else GATE_DIR / GATE_VERSION_FILE
        cls._write(path, {"version": __version__})

    @staticmethod
    def forget_gate_version() -> None:
        """Takes the version back when no gate runs."""
        with contextlib.suppress(OSError):
            (GATE_DIR / GATE_VERSION_FILE).unlink()

    @classmethod
    def prepare_usage_budgets(cls) -> None:
        """Stage primary usage settings. A damaged policy must never prevent serving."""
        from dreamference.accounts.accounts_error import AccountsError
        from dreamference.accounts.accounts_store import AccountsStore
        from dreamference.accounts.groups import GROUPS_FILE
        from dreamference.accounts.usage_budgets import BudgetFile
        from dreamference.node.node_settings import ROLE_SECONDARY, NodeSettings

        if NodeSettings.role() == ROLE_SECONDARY:
            return
        try:
            path = AccountsStore.default_path()
            people = AccountsStore.read_live_people(path) if path.exists() else {}
            BudgetFile(GATE_DIR).prepare(path.with_name(GROUPS_FILE), people)
        except (ValueError, OSError, KeyError, sqlite3.Error, AccountsError) as error:
            print(f"Usage budgets unavailable: {error}")  # noqa: T201 - server start reports damaged state

    @classmethod
    def write_remote_session_features(cls) -> None:
        """Stage only the primary's switch, without exposing its launcher config to the gate."""
        home = Path(os.environ.get("CODEX_HOME") or Path.home() / ".ragon")
        enabled = False
        with contextlib.suppress(OSError, ValueError):
            data = toml_reader.loads((home / "config.toml").read_text(encoding="utf-8"))
            features = data.get("features")
            enabled = isinstance(features, dict) and features.get("remote_sessions") is True
        cls._write(GATE_DIR / FEATURE_FILE, {"remote_sessions": enabled})

    @staticmethod
    def copy_front_door() -> None:
        """Copies the modules that forward requests to nodes, each at its place in its package."""
        package = Path(__file__).parents[1]
        target = GATE_DIR / PACKAGE_DIR / package.name
        for source in FRONT_DOOR_SOURCES:
            copy = target / source.relative_to(package)
            copy.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(source, copy)
        for folder in (target, target / "node"):
            (folder / "__init__.py").write_text("", encoding="utf-8")

    @classmethod
    def copy_pdf_library(cls) -> None:
        """Copies the local file index's PDFium beside the gate, which reads a client's PDF with it.

        Without the index (`ragon-admin docs setup`) an earlier copy goes: PDFs are not read then.
        """
        from dreamference.node.node_settings import NodeSettings
        from dreamference.runner.docs_index_setup import DOCS_LIB_DIR

        target = GATE_DIR / LIBRARY_NAME
        found = [path for name in PDFIUM_NAMES if (path := Path(DOCS_LIB_DIR) / name).is_file()]
        # The old file is unlinked, not written over: a running reader may have it mapped.
        target.unlink(missing_ok=True)
        if found and NodeSettings.claude_api():
            shutil.copyfile(found[0], target)

    @classmethod
    def write_auth_settings(cls) -> None:
        """Writes `auth.json`, the gate's copy of `[node] auth_enforce` (read on every request)."""
        from dreamference.node.node_settings import NodeSettings

        cls._write(GATE_DIR / AUTH_FILE, {"enforce": NodeSettings.auth_enforce()})

    @classmethod
    def write_forge(cls, gateway: str) -> None:
        """Tells the closed gate where the forge asks the sign-in, so that HTTPS answers there.

        Args:
            gateway: The machine's address on the forge's bridge; empty while the port is open.

        Raises:
            OSError: When the gate's folder cannot be written.
        """
        target = GATE_DIR / FORGE_FILE
        if gateway or target.exists():
            cls._write(target, {FORGE_GATEWAY: gateway})

    @classmethod
    def stop(cls, port: int) -> None:
        """Stops the gate's container, if any."""
        subprocess.run(
            ["docker", "stop", cls.container_name(port)],
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )

    @classmethod
    def remove(cls, port: int) -> bool:
        """Remove the gate container and report whether Docker confirmed removal."""
        result = subprocess.run(
            ["docker", "rm", "-f", cls.container_name(port)],
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
        return result is not None and result.returncode == 0

    # -- what the gate is doing ----------------------------------------------------------------

    @classmethod
    def probe(cls, host: str, timeout: float = 2.0) -> dict[str, Any] | None:
        """Asks a model server's gate what it is doing.

        Args:
            host: The model server's base URL.
            timeout: Seconds to wait.

        Returns:
            Optional[Dict[str, Any]]: `ModelGateService.state()`'s answer; None when there is no
            gate in front of that server (an engine answers the path 404) or it does not answer.
        """
        try:
            with urllib.request.urlopen(
                f"{host.rstrip('/')}{PROBE_PATH}", timeout=timeout
            ) as response:
                record = json.load(response)
        except (OSError, ValueError, urllib.error.URLError, http.client.HTTPException):
            # HTTPException: whatever holds the port does not speak HTTP, or its answer broke off.
            return None
        return record if isinstance(record, dict) and record.get("gate") == GATE_NAME else None

    @classmethod
    def is_stale(cls, host: str, timeout: float = 2.0) -> bool:
        """Whether a gate from an older install, not the current one, holds the model port.

        Call it after `probe` returned None. A gate answers the probe path in one of two ways when
        it is not the current one: with a record that does not name this gate, or with 404 (it does
        not know the path) while its container runs and the model port still answers `/v1/models`.

        Args:
            host: The model server's base URL.
            timeout: Seconds to wait.

        Returns:
            bool: True for a stale gate; False for no answer, an engine without a gate, or an
            answer that is not a gate's.
        """
        base = host.rstrip("/")
        try:
            with urllib.request.urlopen(f"{base}{PROBE_PATH}", timeout=timeout) as response:
                record = json.load(response)
        except urllib.error.HTTPError as error:
            if error.code != HTTP_NOT_FOUND:
                return False
        except (OSError, ValueError, urllib.error.URLError, http.client.HTTPException):
            return False
        else:
            # Our own name would have made `probe` answer; a foreign `gate` field is a stale gate.
            return isinstance(record, dict) and isinstance(record.get("gate"), str)
        try:
            with urllib.request.urlopen(f"{base}/v1/models", timeout=timeout):
                pass
            port = urllib.parse.urlparse(base).port
            running = subprocess.run(
                ["docker", "inspect", "-f", "{{.State.Running}}", cls.container_name(port or 8000)],
                capture_output=True,
                text=True,
                timeout=timeout * 2,
            )
        except (OSError, ValueError, urllib.error.URLError, http.client.HTTPException):
            return False
        except subprocess.SubprocessError:
            return False
        return running.returncode == 0 and running.stdout.strip() == DOCKER_RUNNING

    @classmethod
    def state(cls, now: float | None = None) -> dict[str, Any]:
        """The gate's state at a moment.

        Returns:
            Dict[str, Any]: What a gate would do now with this machine's files.
        """
        return ModelGateService.state(str(GATE_DIR), now)

    # -- the run's record ----------------------------------------------------------------------

    @classmethod
    def write_run(cls, record: dict[str, Any]) -> None:
        """Replaces the run's record (whole, so the gate never reads half of one).

        Args:
            record: `run`, `id`, `label`, `networks`, `done`, `total`, `eta_s`, `heartbeat`, `pid`.
        """
        cls._write(GATE_DIR / RUN_FILE, record)

    @classmethod
    def run_record(cls) -> dict[str, Any] | None:
        """The record of the run in progress.

        Returns:
            Optional[Dict[str, Any]]: The run's record as written, stale or not.
        """
        return ModelGateService.read_json(str(GATE_DIR / RUN_FILE))

    @classmethod
    def clear_run(cls, hold_id: str) -> None:
        """Opens the gate: removes the run's record if it is still this hold's.

        Args:
            hold_id: The id the hold wrote.
        """
        record = cls.run_record()
        if record is not None and record.get("id") != hold_id:
            return
        with contextlib.suppress(OSError):
            (GATE_DIR / RUN_FILE).unlink()

    # -- pause ---------------------------------------------------------------------------------

    @classmethod
    def pause_record(cls) -> dict[str, Any] | None:
        """The record of the pause in force.

        Returns:
            Optional[Dict[str, Any]]: `since` and `until` (epoch seconds) of the last pause.
        """
        return ModelGateService.read_json(str(GATE_DIR / PAUSE_FILE))

    @classmethod
    def paused_until(cls, now: float | None = None) -> float | None:
        """When the pause in force ends.

        Returns:
            Optional[float]: When the pause in force ends; None when none is.
        """
        now = time.time() if now is None else now
        record = cls.pause_record() or {}
        until = record.get("until")
        return float(until) if isinstance(until, (int, float)) and until > now else None

    @classmethod
    def pause(cls, seconds: float, now: float | None = None) -> dict[str, Any]:
        """Lets every request through for a while.

        A pause given while one is in force extends it and keeps its start, so a run records one
        interval.

        Args:
            seconds: How long, from now.
            now: The time; defaults to the clock.

        Returns:
            Dict[str, Any]: The pause written (`since`, `until`).
        """
        now = time.time() if now is None else now
        current = cls.pause_record() or {}
        since = current.get("since") if cls.paused_until(now) is not None else None
        record = {
            "since": since if isinstance(since, (int, float)) else now,
            "until": now + seconds,
        }
        cls._write(GATE_DIR / PAUSE_FILE, record)
        return record

    @classmethod
    def resume(cls, now: float | None = None) -> bool:
        """Ends the pause in force (its end is kept as now, so a run records the real interval).

        Returns:
            bool: Whether a pause was in force.
        """
        now = time.time() if now is None else now
        if cls.paused_until(now) is None:
            return False
        record = dict(cls.pause_record() or {})
        record["until"] = now
        cls._write(GATE_DIR / PAUSE_FILE, record)
        return True

    # -- telling the user ----------------------------------------------------------------------

    @classmethod
    def describe(cls, host: str) -> list[str]:
        """Lines for `night status`, `night pause` and `swe-bench status`.

        Args:
            host: This machine's model server.

        Returns:
            List[str]: What the gate is doing, and whether one is in front of the server.
        """
        live = cls.probe(host)
        state = live if live is not None else cls.state()
        lines = []
        if state.get("state") == STATE_CLOSED:
            lines.append(f"Model gate: closed: {state.get('message')}")
        elif state.get("state") == STATE_PAUSED:
            lines.append(
                f"Model gate: paused until {time.strftime('%H:%M', time.localtime(state['paused_until']))}; "
                f"run {state.get('run')} waits while others use the model "
                "(`ragon-admin night resume` ends the pause)"
            )
        else:
            until = state.get("paused_until")
            lines.append(
                "Model gate: open (no benchmark run holds it)"
                + (
                    f"; a pause is in force until {time.strftime('%H:%M', time.localtime(until))}"
                    if until
                    else ""
                )
            )
            if state.get("stale"):
                lines.append(
                    f"   Run {state['stale']} left a record whose heartbeat stopped; it is ignored."
                )
        if state.get("certificate_expired") is True:
            lines.append(f"{CERTIFICATE_EXPIRED} Run `ragon-admin certificates renew`.")
        if live is None and cls.is_stale(host):
            lines.append(
                f"   A gate from an older install is running at {host}; "
                "`ragon-admin server start` replaces it."
            )
        elif live is None:
            lines.append(
                f"   No gate answers at {host}: the model server was started without one "
                "(it comes with the next `ragon-admin server start`), so a benchmark run waits "
                "for other requests instead of refusing them."
            )
        return lines

    @classmethod
    def _write(cls, path: Path, record: dict[str, Any]) -> None:
        path.parent.mkdir(parents=True, exist_ok=True)
        cls._replace(path, json.dumps(record, indent=2) + "\n", 0o644)

    @staticmethod
    def _replace(path: Path, text: str, mode: int | None = None) -> None:
        """Replaces a file whole, through a staging file of this call's own."""
        staging = path.with_name(f".{path.name}.{secrets.token_hex(8)}.tmp")
        staging.touch(exist_ok=False)  # Refused: what has that name is another writer's.
        try:
            staging.write_text(text)
            if mode is not None:
                staging.chmod(mode)
            staging.replace(path)
        except BaseException:
            staging.unlink(missing_ok=True)
            raise
