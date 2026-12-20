"""The Apple-silicon sidecars as one set: web search, image search, speech (SIDECARS M1, C3).

Each sidecar is a LaunchDaemon of the role account with a memory limit and a restart rule; this
module builds the three property lists from the registry's platform entry (the caps, C3), installs
and removes them through an injected launchd runner, and turns `launchctl print` into the
`ragon node status` lines. Every check fails closed: a bad cap, a path outside the bundle or a
daemon whose state cannot be read is reported, never assumed fine.
"""

import json
import os
import plistlib
import secrets
import shutil
import stat
import sys
import tempfile
import urllib.request
from collections.abc import Callable
from pathlib import Path
from typing import Final
from xml.parsers.expat import ExpatError

from dreamference.chat import image_search_service, searxng_macos, speech_native
from dreamference.chat.mac_cap_error import CapError
from dreamference.chat.mac_platform_caps import (
    DARWIN,
    DEFAULT_CAPS,
    GIB,
    IMAGES,
    MAX_CAP_BYTES,
    SEARXNG,
    SIDECAR_NAMES,
    SPEECH,
    PlatformCaps,
)
from dreamference.chat.searxng_macos import DaemonState, Layout, Runner, SearxngMacDaemon

__all__ = [
    "DARWIN",
    "DEFAULT_CAPS",
    "GIB",
    "IMAGES",
    "MAX_CAP_BYTES",
    "SEARXNG",
    "SIDECAR_NAMES",
    "SPEECH",
    "CapError",
    "MacSidecars",
    "PlatformCaps",
    "main",
]

IMAGES_LABEL: Final[str] = "ai.dreamference.ragon.images"
IMAGES_PORT: Final[int] = 9100
SECRET_NAME: Final[str] = "secret"
LOOPBACK_HOST: Final[str] = "127.0.0.1"
HTTP_OK: Final[int] = 200
HTTP_REDIRECT: Final[int] = 300
LAUNCH_DAEMONS: Final[Path] = Path("/Library/LaunchDaemons")
DATA_ROOT: Final[Path] = Path("/Library/Application Support/Ragon")
LOG_DIR: Final[Path] = Path("/Library/Logs/Ragon")
STATUS_COMMAND: Final[str] = "status"
UNINSTALL_COMMAND: Final[str] = "uninstall"
COMMANDS: Final[tuple[str, ...]] = ("install", UNINSTALL_COMMAND, STATUS_COMMAND)
ENTRY_OPTION: Final[str] = "--entry"
RUNNING_MARKER: Final[str] = "running"


def images_store(model_dir: str) -> Path:
    """The image-search daemon's own folder, a sibling of its model folder."""
    return Path(model_dir).parent / "images-data"


def _chown_role(path: Path) -> None:
    """Hands `path` to the role account (the installer runs as root; a test is not root)."""
    if os.geteuid() == 0:
        shutil.chown(path, user=speech_native.ROLE_ACCOUNT)


def _prepare_images(store: Path, client_secret: str | None, chown: Callable[[Path], None]) -> None:
    """Creates the daemon's store and its secret file, owned by the role account, before launchd."""
    if store.is_symlink():
        raise ValueError("the image search store must not be a link")
    store.mkdir(mode=0o700, parents=True, exist_ok=True)
    (store / "data").mkdir(mode=0o700, exist_ok=True)
    secret = store / SECRET_NAME
    if not secret.is_file():
        secret.touch(mode=0o600)
    if client_secret or not secret.read_text().strip():
        secret.write_text(client_secret or secrets.token_urlsafe(32))
    for path in (store, store / "data", secret):
        path.chmod(0o600 if path.is_file() else 0o700)
        chown(path)


def _answers(port: int) -> bool:
    """True when the loopback `port` answers its health route with a 2xx status."""
    url = f"http://127.0.0.1:{port}{image_search_service.HEALTH_PATH}"
    try:
        with urllib.request.urlopen(url, timeout=3) as reply:
            return HTTP_OK <= reply.status < HTTP_REDIRECT
    except OSError:  # an HTTPError (a 403 or 503 health) is an OSError too: not healthy
        return False


def _images_health(text: str, probe: Callable[[int], bool] | None) -> str:
    """`text`, or `degraded` when either port of the one Image-search daemon is silent."""
    check = probe or _answers
    dead = [p for p in (IMAGES_PORT, image_search_service.SERVICE_PORT) if not check(p)]
    return f"degraded (port {', '.join(map(str, dead))} not answering)" if dead else text


def _label(name: str) -> str:
    return {
        SEARXNG: searxng_macos.LABEL,
        IMAGES: IMAGES_LABEL,
        SPEECH: speech_native.LAUNCHD_LABEL,
    }[name]


def _title(name: str) -> str:
    return {SEARXNG: "Web search", IMAGES: "Image search", SPEECH: "Speech-to-text"}[name]


def images_plist(python: str, model_dir: str, log_dir: str, memory_limit_bytes: int) -> bytes:
    """The LaunchDaemon of the SigLIP embedder (loopback, role account, capped).

    Raises:
        ValueError: A path is not absolute or the limit is not positive.
    """
    for path in (python, model_dir, log_dir):
        if not path.startswith("/"):
            raise ValueError(f"launchd needs absolute paths, got {path!r}")
    if memory_limit_bytes <= 0:
        raise ValueError("the memory limit must be positive")
    return plistlib.dumps(
        {
            "Label": IMAGES_LABEL,
            "UserName": speech_native.ROLE_ACCOUNT,
            "ProgramArguments": [
                python,
                "-I",
                "-m",
                "dreamference.chat.siglip_onnx_server",
                "--model-dir",
                model_dir,
                "--image-search-port",
                str(image_search_service.SERVICE_PORT),
            ],
            "EnvironmentVariables": {
                image_search_service.SIGLIP_URL_ENV: f"http://127.0.0.1:{IMAGES_PORT}",
                image_search_service.SEARXNG_URL_ENV: f"http://127.0.0.1:{searxng_macos.PORT}",
                image_search_service.DATA_DIR_ENV: str(images_store(model_dir) / "data"),
                # The secret stays in a file the role account owns, out of the plist.
                image_search_service.SECRET_FILE_ENV: str(images_store(model_dir) / SECRET_NAME),
                image_search_service.BIND_HOST_ENV: LOOPBACK_HOST,
            },
            "RunAtLoad": True,
            "KeepAlive": True,
            "ThrottleInterval": searxng_macos.THROTTLE_SECONDS,
            "ProcessType": "Background",
            "HardResourceLimits": {"ResidentSetSize": memory_limit_bytes},
            "SoftResourceLimits": {"ResidentSetSize": memory_limit_bytes},
            "StandardOutPath": f"{log_dir}/images.log",
            "StandardErrorPath": f"{log_dir}/images.log",
        }
    )


LAUNCHCTL_NOT_FOUND: Final[int] = 113
MAX_CONFIG_BYTES: Final[int] = 65536


def _read_config(path: Path) -> bytes:
    """Read one bounded regular file without following its final symlink."""
    with os.fdopen(os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK), "rb") as stream:
        if not stat.S_ISREG(os.fstat(stream.fileno()).st_mode):
            raise ValueError("configuration must be a regular file")
        data = stream.read(MAX_CONFIG_BYTES + 1)
    if len(data) > MAX_CONFIG_BYTES:
        raise ValueError("configuration exceeds the size limit")
    return data


def _installed_limit(name: str) -> int | None:
    try:
        doc = plistlib.loads(_read_config(LAUNCH_DAEMONS / f"{_label(name)}.plist"))
        if doc["Label"] != _label(name):
            return None
        key = "Data" if name == SEARXNG else "ResidentSetSize"
        value = doc["HardResourceLimits"][key]
        return PlatformCaps.parse({"sidecar_memory_bytes": {name: value}}).limits[name]
    except (OSError, ValueError, KeyError, TypeError, plistlib.InvalidFileException, ExpatError):
        return None


def _write_plist(path: Path, content: bytes) -> None:
    with tempfile.NamedTemporaryFile(dir=path.parent, delete=False) as stream:
        temporary = Path(stream.name)
        try:
            stream.write(content)
            stream.flush()
            os.fchmod(stream.fileno(), 0o644)
            temporary.replace(path)
        finally:
            temporary.unlink(missing_ok=True)


def _prepare_search(data: Path) -> None:
    """Initialize the native daemon's settings before its first bootstrap."""
    if data.is_symlink():
        raise ValueError("the sidecar settings directory must not be a link")
    data.mkdir(parents=True, exist_ok=True)
    path = data / "settings.yml"
    try:
        _read_config(path)
    except FileNotFoundError:
        settings = searxng_macos.SearxngSettings.render(secrets.token_urlsafe(32))
        with tempfile.NamedTemporaryFile(dir=data) as staged:
            staged.write(settings.encode())
            staged.flush()
            os.fchmod(staged.fileno(), 0o644)
            try:
                os.link(staged.name, path)
            except FileExistsError:
                _read_config(path)


class MacSidecars:
    """Builds, installs and reports the three LaunchDaemons."""

    @classmethod
    def plists(
        cls,
        layout: Layout,
        caps: PlatformCaps,
        data_root: Path = DATA_ROOT,
        log_dir: Path = LOG_DIR,
    ) -> dict[str, bytes]:
        """Renders the three property lists, each with its registry cap.

        Raises:
            searxng_macos.LayoutError: The packed runtime is not the bundle's own.
        """
        python = str(layout.check())
        return {
            SEARXNG: SearxngMacDaemon.plist(
                layout, data_dir=data_root / "searxng", memory_limit_bytes=caps.limits[SEARXNG]
            ),
            IMAGES: images_plist(
                python, str(data_root / "images"), str(log_dir), caps.limits[IMAGES]
            ),
            SPEECH: speech_native.launchd_plist(
                python, str(data_root / "speech"), str(log_dir), caps.limits[SPEECH]
            ),
        }

    @classmethod
    def install(  # noqa: PLR0913 - the folders are injectable so the tests stay in a tmp path
        cls,
        layout: Layout,
        caps: PlatformCaps,
        run: Runner,
        launch_daemons: Path = LAUNCH_DAEMONS,
        data_root: Path = DATA_ROOT,
        log_dir: Path = LOG_DIR,
        names: tuple[str, ...] = SIDECAR_NAMES,
        client_secret: str | None = None,
        chown: Callable[[Path], None] = _chown_role,
    ) -> dict[str, bool]:
        """Writes and bootstraps the named daemons (needs root).

        All plists are rendered first, so a bad layout or cap installs nothing.

        Returns:
            dict[str, bool]: Per sidecar, whether `launchctl bootstrap` succeeded.
        """
        documents = cls.plists(layout, caps, data_root, log_dir)
        if SEARXNG in names:
            _prepare_search(data_root / "searxng")
        if IMAGES in names:
            _prepare_images(images_store(str(data_root / "images")), client_secret, chown)
        log_dir.mkdir(parents=True, exist_ok=True)
        launch_daemons.mkdir(parents=True, exist_ok=True)
        results: dict[str, bool] = {}
        for name in names:
            path = launch_daemons / f"{_label(name)}.plist"
            if not cls._unload(name, run):
                results[name] = False
                continue
            _write_plist(path, documents[name])
            results[name] = run(["launchctl", "bootstrap", "system", str(path)]).returncode == 0
        return results

    @classmethod
    def uninstall(
        cls,
        run: Runner,
        launch_daemons: Path = LAUNCH_DAEMONS,
        names: tuple[str, ...] = SIDECAR_NAMES,
    ) -> bool:
        """Remove a plist only after launchd confirms absence or unloads the daemon."""
        success = True
        for name in names:
            if not cls._unload(name, run):
                success = False
                continue
            (launch_daemons / f"{_label(name)}.plist").unlink(missing_ok=True)
        return success

    @classmethod
    def _unload(cls, name: str, run: Runner) -> bool:
        service = f"system/{_label(name)}"
        status = run(["launchctl", "print", service]).returncode
        return status == LAUNCHCTL_NOT_FOUND or (
            status == 0 and run(["launchctl", "bootout", service]).returncode == 0
        )

    @classmethod
    def state(cls, name: str, run: Runner) -> DaemonState:
        """Reads one daemon's state; an unreadable answer counts as not loaded (fail closed)."""
        result = run(["launchctl", "print", f"system/{_label(name)}"])
        if result.returncode != 0:
            return DaemonState(loaded=False)
        return DaemonState.parse(result.stdout)

    @classmethod
    def status_lines(
        cls,
        run: Runner,
        caps: PlatformCaps | None = None,
        only: str | None = None,
        probe: Callable[[int], bool] | None = None,
    ) -> list[str]:
        """The `ragon node status` lines, one per daemon plus the cap total.

        A daemon that is loaded but not running, or whose last exit was not 0, says so; a daemon
        that is not loaded reads `absent`.
        """
        limits: dict[str, int | None] = {
            name: caps.limits[name] if caps else _installed_limit(name) for name in SIDECAR_NAMES
        }
        lines = []
        for name in (only,) if only else SIDECAR_NAMES:
            state = cls.state(name, run)
            if not state.loaded:
                text = "absent"
            elif state.running:
                text = f"running (pid {state.pid})" if state.pid else "running"
                text = _images_health(text, probe) if name == IMAGES else text
            else:
                text = "stopped"
            if state.loaded and state.last_exit not in (None, 0):
                text += f", last exit {state.last_exit}"
            limit = limits[name]
            amount = "unknown" if limit is None else f"{limit // 1024**2} MiB"
            lines.append(f"{_title(name)} ({_label(name)}): {text}, memory limit {amount}")
        if not only:
            values = [v for v in limits.values() if v is not None]
            total = (
                f"{sum(values) // 1024**2} MiB" if len(values) == len(SIDECAR_NAMES) else "unknown"
            )
            lines.append(f"Sidecar memory budget: {total} of the node's memory")
        return lines


def _out(line: str) -> None:
    """Writes one line to standard output."""
    sys.stdout.write(line + "\n")


def _err(line: str) -> None:
    """Writes one line to standard error."""
    sys.stderr.write(line + "\n")


def _install(options: dict[str, str], caps: PlatformCaps, run: Runner) -> int:
    """The installer's `install` command; see `main` for the exit statuses."""
    bundle = options.get("--bundle", "")
    if not bundle.startswith("/"):
        _err("--bundle must be an absolute path")
        return 2
    try:
        from dreamference.chat.image_search_sidecar import ImageSearchSidecar

        results = MacSidecars.install(
            Layout(Path(bundle)),
            caps,
            run,
            LAUNCH_DAEMONS,
            DATA_ROOT,
            LOG_DIR,
            client_secret=ImageSearchSidecar.secret(),
        )
    except (searxng_macos.LayoutError, ValueError, OSError) as exc:
        _err(f"refused: {exc}")
        return 2
    for name, ok in results.items():
        _out(f"{_title(name)}: {'bootstrapped' if ok else 'FAILED to bootstrap'}")
    return 0 if all(results.values()) else 1


def main(argv: list[str], run: Runner = searxng_macos._run) -> int:
    """The installer's entry: `install --bundle DIR [--entry FILE]`, `uninstall`, `status`.

    Returns:
        int: 0 on success; 1 when a daemon did not bootstrap or a state is not running; 2 for bad
        arguments, a refused layout or a refused registry entry (nothing is installed then).
    """
    if not argv or argv[0] not in COMMANDS:
        _err("usage: mac_sidecars {install --bundle DIR [--entry FILE]|uninstall|status}")
        return 2
    options = dict(zip(argv[1::2], argv[2::2], strict=False))
    try:
        entry = (
            json.loads(_read_config(Path(options[ENTRY_OPTION])))
            if ENTRY_OPTION in options
            else None
        )
        caps = PlatformCaps.parse(entry)
    except (OSError, ValueError) as exc:
        _err(f"refused: {exc}")
        return 2
    if argv[0] == STATUS_COMMAND:
        lines = MacSidecars.status_lines(run)
        _out("\n".join(lines))
        return 0 if all(RUNNING_MARKER in line for line in lines[:-1]) else 1
    if argv[0] == UNINSTALL_COMMAND:
        return 0 if MacSidecars.uninstall(run, LAUNCH_DAEMONS) else 1
    return _install(options, caps, run)


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
