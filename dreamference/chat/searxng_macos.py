"""SearXNG on an Apple-silicon node: the packed runtime as a LaunchDaemon (SIDECARS SC6, M1, M4).

The Linux node runs SearXNG in a container (`searxng_sidecar.py`). A Mac node runs the same pinned
SearXNG release inside the packed Python runtime that desk work ships (`ragon-rs/desk-env`, its
`python/bin/python3`), never the system's interpreter, as a LaunchDaemon of the role account.
This module only builds and checks; everything that touches launchd goes through an injected
runner, so the tests use fake bundle folders and a fake `launchctl`.
"""

import os
import plistlib
import stat
import subprocess
import tempfile
from collections.abc import Callable, Iterator
from contextlib import contextmanager
from pathlib import Path
from typing import Final

from dreamference.chat.searxng_macos_layout import Layout
from dreamference.chat.searxng_macos_layout_error import LayoutError
from dreamference.chat.searxng_macos_state import DaemonState
from dreamference.chat.searxng_settings import CURRENT, OWN, UNWRITTEN, WRITTEN, SearxngSettings

LABEL: Final[str] = "ai.dreamference.ragon-searxng"
ROLE_ACCOUNT: Final[str] = "_ragon"
PLIST_PATH: Final[Path] = Path("/Library/LaunchDaemons") / f"{LABEL}.plist"
DATA_DIR: Final[Path] = Path("/Library/Application Support/Ragon/searxng")
LOG_DIR: Final[Path] = Path("/Library/Logs/Ragon")
MAX_SETTINGS_BYTES: Final[int] = 1024 * 1024
PORT: Final[int] = 8888
# SearXNG answers the same JSON on the same loopback port as the container does (C1).
LOOPBACK: Final[str] = "127.0.0.1"
MEMORY_LIMIT_BYTES: Final[int] = 1024**3
# Seconds launchd waits between restarts, so a crash loop does not spin.
THROTTLE_SECONDS: Final[int] = 10

__all__ = ["LABEL", "DaemonState", "Layout", "LayoutError", "SearxngMacDaemon"]

Runner = Callable[[list[str]], "subprocess.CompletedProcess[str]"]


def _run(argv: list[str]) -> "subprocess.CompletedProcess[str]":
    return subprocess.run(argv, capture_output=True, text=True, check=False)


@contextmanager
def _lock_plist_directory(directory: Path) -> Iterator[None]:
    # The directory is stable across atomic plist replacements. Locking its
    # descriptor leaves no lock file behind on a refused installation.
    import fcntl

    fd = os.open(directory, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW)
    try:
        fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
        yield
    finally:
        os.close(fd)


def _copy_existing_settings(path: Path, staged: Path) -> None:
    try:
        fd = os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
    except FileNotFoundError:
        return
    with os.fdopen(fd, "rb") as stream:
        if not stat.S_ISREG(os.fstat(stream.fileno()).st_mode):
            raise OSError("settings must be a regular file")
        content = stream.read(MAX_SETTINGS_BYTES + 1)
    if len(content) > MAX_SETTINGS_BYTES:
        raise OSError("settings exceed the size limit")
    staged.write_bytes(content)


def _bootstrap(staged: Path, previous: Path, plist_path: Path, loaded: bool, run: Runner) -> bool:
    bootstrap = ["launchctl", "bootstrap", "system", str(plist_path)]
    try:
        staged.replace(plist_path)
        if run(bootstrap).returncode == 0:
            return True
    except OSError:
        pass
    if previous.exists():
        if not staged.exists():
            previous.replace(plist_path)
        if loaded:
            run(bootstrap).check_returncode()
    elif not staged.exists():
        plist_path.unlink()
    return False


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
        try:
            interpreter = Path(cls.interpreter_of(plist_bytes))
            # macOS /tmp and /var are symlinks into /private: compare resolved interpreters.
            return interpreter.is_absolute() and interpreter.resolve() == layout.check().resolve()
        except (
            LayoutError,
            OSError,
            ValueError,
            KeyError,
            IndexError,
            TypeError,
            plistlib.InvalidFileException,
        ):
            return False

    @classmethod
    def write_settings(cls, data_dir: Path) -> str:
        """Writes SearXNG's `settings.yml` into `data_dir` (same file the container uses)."""
        path = data_dir / "settings.yml"
        try:
            data_dir.mkdir(parents=True, exist_ok=True)
            with tempfile.TemporaryDirectory(dir=data_dir) as directory:
                staged = Path(directory) / path.name
                _copy_existing_settings(path, staged)
                result = SearxngSettings.ensure(directory)
                if result == WRITTEN:
                    staged.replace(path)
                return result
        except (OSError, UnicodeError):
            return UNWRITTEN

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
        plist_path.parent.mkdir(parents=True, exist_ok=True)
        try:
            with _lock_plist_directory(plist_path.parent):
                return cls._install_locked(content, plist_path, data_dir, run)
        except BlockingIOError:
            return False

    @classmethod
    def _install_locked(cls, content: bytes, plist_path: Path, data_dir: Path, run: Runner) -> bool:
        with tempfile.TemporaryDirectory(dir=plist_path.parent) as directory:
            staged = Path(directory) / "replacement"
            previous = Path(directory) / "previous"
            staged.write_bytes(content)
            staged.chmod(0o644)
            try:
                os.link(plist_path, previous, follow_symlinks=False)
            except FileNotFoundError:
                pass
            else:
                if not stat.S_ISREG(previous.lstat().st_mode):
                    return False
            if cls.write_settings(data_dir) not in {WRITTEN, CURRENT, OWN}:
                return False
            loaded = cls.state(run).loaded
            if loaded and (
                not previous.exists() or run(["launchctl", "bootout", f"system/{LABEL}"]).returncode
            ):
                return False
            return _bootstrap(staged, previous, plist_path, loaded, run)

    @classmethod
    def uninstall(cls, plist_path: Path = PLIST_PATH, run: Runner = _run) -> None:
        """Boots the daemon out and removes its plist."""
        with _lock_plist_directory(plist_path.parent):
            if cls.state(run).loaded:
                run(["launchctl", "bootout", f"system/{LABEL}"]).check_returncode()
            plist_path.unlink(missing_ok=True)

    @classmethod
    def state(cls, run: Runner = _run) -> "DaemonState":
        """Reads the daemon's state from `launchctl print` (what `ragon node status` shows)."""
        result = run(["launchctl", "print", f"system/{LABEL}"])
        if result.returncode != 0:
            return DaemonState(loaded=False)
        return DaemonState.parse(result.stdout)
