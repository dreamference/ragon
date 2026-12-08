"""SearXNG on an Apple-silicon node: the packed runtime as a LaunchDaemon (SIDECARS SC6, M1, M4).

The Linux node runs SearXNG in a container (`searxng_sidecar.py`). A Mac node runs the same pinned
SearXNG release inside the packed Python runtime that desk work ships (`ragon-rs/desk-env`, its
`python/bin/python3`), never the system's interpreter, as a LaunchDaemon of the role account.
This module only builds and checks; everything that touches launchd goes through an injected
runner, so the tests use fake bundle folders and a fake `launchctl`.
"""

import os
import plistlib
import re
import subprocess
from collections.abc import Callable
from dataclasses import dataclass
from pathlib import Path
from typing import Final

from dreamference.chat.searxng_settings import SearxngSettings

LABEL: Final[str] = "ai.dreamference.ragon-searxng"
ROLE_ACCOUNT: Final[str] = "_ragon"
PLIST_PATH: Final[Path] = Path("/Library/LaunchDaemons") / f"{LABEL}.plist"
DATA_DIR: Final[Path] = Path("/Library/Application Support/Ragon/searxng")
LOG_DIR: Final[Path] = Path("/Library/Logs/Ragon")
PORT: Final[int] = 8888
# SearXNG answers the same JSON on the same loopback port as the container does (C1).
LOOPBACK: Final[str] = "127.0.0.1"
MEMORY_LIMIT_BYTES: Final[int] = 1024**3
# Seconds launchd waits between restarts, so a crash loop does not spin.
THROTTLE_SECONDS: Final[int] = 10
# Where the packed runtime keeps its interpreter, relative to the bundle root (desk-env README).
PYTHON_RELATIVE: Final[str] = "python/bin/python3"
SEARX_PACKAGE: Final[str] = "searx"
RUNNING: Final[str] = "running"

Runner = Callable[[list[str]], "subprocess.CompletedProcess[str]"]


class LayoutError(Exception):
    """The packed runtime is missing, is not the bundle's own, or has no SearXNG."""


def _run(argv: list[str]) -> "subprocess.CompletedProcess[str]":
    return subprocess.run(argv, capture_output=True, text=True, check=False)


@dataclass(frozen=True)
class Layout:
    """A packed bundle root and where SearXNG sits in it."""

    root: Path

    @property
    def python(self) -> Path:
        """The packed interpreter's path inside the bundle."""
        return self.root / PYTHON_RELATIVE

    def site_packages(self) -> list[Path]:
        """Lists the runtime's `lib/python3.X/site-packages` folders."""
        return sorted((self.root / "python" / "lib").glob("python3.*/site-packages"))

    def check(self) -> Path:
        """Checks the interpreter is the bundle's own and SearXNG is installed in it (M4).

        Returns:
            Path: The interpreter's path inside the bundle.

        Raises:
            LayoutError: The interpreter is absent, resolves outside the bundle (a link to the
                system's Python), or `searx` is in none of the runtime's site-packages.
        """
        root = self.root.resolve()
        if not self.python.is_file():
            raise LayoutError(f"no packed interpreter at {self.python}")
        real = self.python.resolve()
        if not real.is_relative_to(root):
            raise LayoutError(f"{self.python} resolves outside the bundle: {real}")
        if not any((site / SEARX_PACKAGE / "webapp.py").is_file() for site in self.site_packages()):
            raise LayoutError("SearXNG is not installed in the packed runtime")
        return self.python


class SearxngMacDaemon:
    """Builds, installs and reads the SearXNG LaunchDaemon."""

    @classmethod
    def plist(
        cls,
        layout: Layout,
        bind: str = LOOPBACK,
        port: int = PORT,
        data_dir: Path = DATA_DIR,
        memory_limit_bytes: int = MEMORY_LIMIT_BYTES,
    ) -> bytes:
        """Renders the daemon's property list.

        Args:
            layout (Layout): The packed bundle; checked first.
            bind (str): The address SearXNG listens on, loopback unless the node is advertised.
            port (int): The port.
            data_dir (Path): Holds `settings.yml`.
            memory_limit_bytes (int): The data-size limit (the registry's platform entry, C3).

        Returns:
            bytes: The XML plist. It runs `python3 -I -m searx.webapp` of the bundle as the role
            account, restarts it after a crash (throttled) and sets a data-size limit, because
            launchd has no cgroup memory cap; the Mac supervisor's watchdog (MAC_NODE 4.2) stops it
            earlier when the node is short of memory (SG7).
        """
        if memory_limit_bytes <= 0:
            raise ValueError("the memory limit must be positive")
        python = layout.check()
        document = {
            "Label": LABEL,
            "UserName": ROLE_ACCOUNT,
            "ProgramArguments": [str(python), "-I", "-m", "searx.webapp"],
            "EnvironmentVariables": {
                "SEARXNG_SETTINGS_PATH": str(data_dir / "settings.yml"),
                "SEARXNG_BIND_ADDRESS": bind,
                "SEARXNG_PORT": str(port),
                "PATH": "/usr/bin:/bin",
            },
            "WorkingDirectory": str(data_dir),
            "RunAtLoad": True,
            "KeepAlive": True,
            "ThrottleInterval": THROTTLE_SECONDS,
            "ProcessType": "Background",
            "SoftResourceLimits": {"Data": memory_limit_bytes},
            "HardResourceLimits": {"Data": memory_limit_bytes},
            "StandardOutPath": str(LOG_DIR / "searxng.log"),
            "StandardErrorPath": str(LOG_DIR / "searxng.log"),
        }
        return plistlib.dumps(document)

    @classmethod
    def interpreter_of(cls, plist_bytes: bytes) -> str:
        """Reads the interpreter path out of a plist (what the M4 test and `status` check)."""
        return str(plistlib.loads(plist_bytes)["ProgramArguments"][0])

    @classmethod
    def uses_packed_runtime(cls, plist_bytes: bytes, layout: Layout) -> bool:
        """Tells whether the plist's interpreter is the bundle's own packed Python."""
        return Path(cls.interpreter_of(plist_bytes)) == layout.python and layout.python.exists()

    @classmethod
    def write_settings(cls, data_dir: Path) -> str:
        """Writes SearXNG's `settings.yml` into `data_dir` (same file the container uses)."""
        return SearxngSettings.ensure(str(data_dir))

    @classmethod
    def install(
        cls,
        layout: Layout,
        plist_path: Path = PLIST_PATH,
        data_dir: Path = DATA_DIR,
        run: Runner = _run,
        bind: str = LOOPBACK,
        memory_limit_bytes: int = MEMORY_LIMIT_BYTES,
    ) -> bool:
        """Writes the settings and the plist and bootstraps the daemon (needs root).

        Returns:
            bool: True when `launchctl bootstrap` succeeded. A daemon already loaded is booted
            out first, so a second install replaces it instead of failing.
        """
        content = cls.plist(
            layout, bind=bind, data_dir=data_dir, memory_limit_bytes=memory_limit_bytes
        )
        cls.write_settings(data_dir)
        plist_path.parent.mkdir(parents=True, exist_ok=True)
        temporary = plist_path.with_name(plist_path.name + ".new")
        temporary.write_bytes(content)
        os.chmod(temporary, 0o644)  # noqa: PTH101 - launchd refuses a group-writable plist
        temporary.replace(plist_path)
        if cls.state(run).loaded:
            run(["launchctl", "bootout", f"system/{LABEL}"])
        return run(["launchctl", "bootstrap", "system", str(plist_path)]).returncode == 0

    @classmethod
    def uninstall(cls, plist_path: Path = PLIST_PATH, run: Runner = _run) -> None:
        """Boots the daemon out and removes its plist."""
        if cls.state(run).loaded:
            run(["launchctl", "bootout", f"system/{LABEL}"])
        plist_path.unlink(missing_ok=True)

    @classmethod
    def state(cls, run: Runner = _run) -> "DaemonState":
        """Reads the daemon's state from `launchctl print` (what `ragon node status` shows)."""
        result = run(["launchctl", "print", f"system/{LABEL}"])
        if result.returncode != 0:
            return DaemonState(loaded=False)
        return DaemonState.parse(result.stdout)


@dataclass(frozen=True)
class DaemonState:
    """What `launchctl print system/<label>` says."""

    loaded: bool
    running: bool = False
    pid: int | None = None
    last_exit: int | None = None

    @classmethod
    def parse(cls, text: str) -> "DaemonState":
        """Reads `state`, `pid` and `last exit code` out of `launchctl print` output."""
        state = re.search(r"^\s*state = (\S+)", text, re.M)
        pid = re.search(r"^\s*pid = (\d+)", text, re.M)
        exit_code = re.search(r"^\s*last exit code = (-?\d+)", text, re.M)
        return cls(
            loaded=True,
            running=bool(state and state.group(1) == RUNNING),
            pid=int(pid.group(1)) if pid else None,
            last_exit=int(exit_code.group(1)) if exit_code else None,
        )
