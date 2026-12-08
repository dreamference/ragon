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
import sys
from dataclasses import dataclass
from pathlib import Path
from typing import Any, Final

from dreamference.chat import searxng_macos, speech_native
from dreamference.chat.searxng_macos import DaemonState, Layout, Runner, SearxngMacDaemon

IMAGES_LABEL: Final[str] = "ai.dreamference.ragon.images"
IMAGES_PORT: Final[int] = 9100
SEARXNG: Final[str] = "searxng"
IMAGES: Final[str] = "images"
SPEECH: Final[str] = "speech"
SIDECAR_NAMES: Final[tuple[str, ...]] = (SEARXNG, IMAGES, SPEECH)
GIB: Final[int] = 1024**3
DEFAULT_CAPS: Final[dict[str, int]] = {
    SEARXNG: searxng_macos.MEMORY_LIMIT_BYTES,
    IMAGES: 2 * GIB,
    SPEECH: speech_native.DEFAULT_MEMORY_LIMIT_BYTES,
}
# A registry entry above this is refused: a cap that large is no cap on a 16 GB node.
MAX_CAP_BYTES: Final[int] = 16 * GIB
LAUNCH_DAEMONS: Final[Path] = Path("/Library/LaunchDaemons")
DATA_ROOT: Final[Path] = Path("/Library/Application Support/Ragon")
LOG_DIR: Final[Path] = Path("/Library/Logs/Ragon")
DARWIN: Final[str] = "darwin"


class CapError(ValueError):
    """The registry's platform entry carries a cap that cannot be trusted."""


def _label(name: str) -> str:
    return {
        SEARXNG: searxng_macos.LABEL,
        IMAGES: IMAGES_LABEL,
        SPEECH: speech_native.LAUNCHD_LABEL,
    }[name]


def _title(name: str) -> str:
    return {SEARXNG: "Web search", IMAGES: "Image search", SPEECH: "Speech-to-text"}[name]


@dataclass(frozen=True)
class PlatformCaps:
    """The memory caps of one platform entry of the model registry (C3)."""

    limits: dict[str, int]

    @classmethod
    def parse(cls, entry: Any) -> "PlatformCaps":
        """Reads `{"platform": "darwin", "sidecar_memory_bytes": {name: bytes}}`.

        Args:
            entry (Any): The decoded registry entry; `None` or an entry without caps gives the
                built-in defaults (the registry may be older than this node).

        Returns:
            PlatformCaps: A cap for each of the three sidecars.

        Raises:
            CapError: The entry is for another platform, is not an object, names an unknown
                sidecar, or a cap is not an integer in (0, 16 GiB] (booleans included).
        """
        limits = dict(DEFAULT_CAPS)
        if entry is None:
            return cls(limits)
        if not isinstance(entry, dict):
            raise CapError("the platform entry is not an object")
        if entry.get("platform", DARWIN) != DARWIN:
            raise CapError(f"the platform entry is for {entry.get('platform')!r}, not {DARWIN}")
        caps = entry.get("sidecar_memory_bytes")
        if caps is None:
            return cls(limits)
        if not isinstance(caps, dict):
            raise CapError("sidecar_memory_bytes is not an object")
        for name, value in caps.items():
            if name not in SIDECAR_NAMES:
                raise CapError(f"unknown sidecar {name!r}")
            if (
                isinstance(value, bool)
                or not isinstance(value, int)
                or not 0 < value <= MAX_CAP_BYTES
            ):
                raise CapError(f"the cap of {name} must be an integer in (0, {MAX_CAP_BYTES}]")
            limits[name] = value
        return cls(limits)

    @property
    def total(self) -> int:
        """The sum the engine's budget gives up at `server start` (C3)."""
        return sum(self.limits.values())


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
            ],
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
    def install(
        cls,
        layout: Layout,
        caps: PlatformCaps,
        run: Runner,
        launch_daemons: Path = LAUNCH_DAEMONS,
        data_root: Path = DATA_ROOT,
        log_dir: Path = LOG_DIR,
        names: tuple[str, ...] = SIDECAR_NAMES,
    ) -> dict[str, bool]:
        """Writes and bootstraps the named daemons (needs root). All plists are rendered first,
        so a bad layout or cap installs nothing.

        Returns:
            dict[str, bool]: Per sidecar, whether `launchctl bootstrap` succeeded.
        """
        documents = cls.plists(layout, caps, data_root, log_dir)
        launch_daemons.mkdir(parents=True, exist_ok=True)
        results: dict[str, bool] = {}
        for name in names:
            path = launch_daemons / f"{_label(name)}.plist"
            temporary = path.with_name(path.name + ".new")
            temporary.write_bytes(documents[name])
            os.chmod(temporary, 0o644)  # noqa: PTH101 - launchd refuses a group-writable plist
            temporary.replace(path)
            if cls._loaded(name, run):
                run(["launchctl", "bootout", f"system/{_label(name)}"])
            results[name] = run(["launchctl", "bootstrap", "system", str(path)]).returncode == 0
        return results

    @classmethod
    def uninstall(
        cls,
        run: Runner,
        launch_daemons: Path = LAUNCH_DAEMONS,
        names: tuple[str, ...] = SIDECAR_NAMES,
    ) -> None:
        """Boots the named daemons out and removes their plists."""
        for name in names:
            if cls._loaded(name, run):
                run(["launchctl", "bootout", f"system/{_label(name)}"])
            (launch_daemons / f"{_label(name)}.plist").unlink(missing_ok=True)

    @classmethod
    def _loaded(cls, name: str, run: Runner) -> bool:
        return cls.state(name, run).loaded

    @classmethod
    def state(cls, name: str, run: Runner) -> DaemonState:
        """Reads one daemon's state; an unreadable answer counts as not loaded (fail closed)."""
        result = run(["launchctl", "print", f"system/{_label(name)}"])
        if result.returncode != 0:
            return DaemonState(loaded=False)
        return DaemonState.parse(result.stdout)

    @classmethod
    def status_lines(
        cls, run: Runner, caps: PlatformCaps | None = None, only: str | None = None
    ) -> list[str]:
        """The `ragon node status` lines, one per daemon plus the cap total.

        A daemon that is loaded but not running, or whose last exit was not 0, says so; a daemon
        that is not loaded reads `absent`.
        """
        caps = caps or PlatformCaps.parse(None)
        lines = []
        for name in (only,) if only else SIDECAR_NAMES:
            state = cls.state(name, run)
            if not state.loaded:
                text = "absent"
            elif state.running:
                text = f"running (pid {state.pid})" if state.pid else "running"
            else:
                text = "stopped"
            if state.loaded and state.last_exit not in (None, 0):
                text += f", last exit {state.last_exit}"
            lines.append(
                f"{_title(name)} ({_label(name)}): {text}, memory limit {caps.limits[name] // 1024**2} MiB"
            )
        if not only:
            lines.append(f"Sidecar memory budget: {caps.total // 1024**2} MiB of the node's memory")
        return lines


def main(argv: list[str], run: Runner = searxng_macos._run) -> int:
    """The installer's entry: `install --bundle DIR [--entry FILE]`, `uninstall`, `status`.

    Returns:
        int: 0 on success; 1 when a daemon did not bootstrap or a state is not running; 2 for bad
        arguments, a refused layout or a refused registry entry (nothing is installed then).
    """
    if not argv or argv[0] not in ("install", "uninstall", "status"):
        print(
            "usage: mac_sidecars {install --bundle DIR [--entry FILE]|uninstall|status}",
            file=sys.stderr,
        )
        return 2
    options = dict(zip(argv[1::2], argv[2::2], strict=False))
    try:
        entry = (
            json.loads(Path(options["--entry"]).read_text("utf-8"))
            if "--entry" in options
            else None
        )
        caps = PlatformCaps.parse(entry)
    except (OSError, ValueError) as exc:
        print(f"refused: {exc}", file=sys.stderr)
        return 2
    if argv[0] == "status":
        lines = MacSidecars.status_lines(run, caps)
        print("\n".join(lines))
        return 0 if all("running" in line for line in lines[:-1]) else 1
    if argv[0] == "uninstall":
        MacSidecars.uninstall(run)
        return 0
    bundle = options.get("--bundle", "")
    if not bundle.startswith("/"):
        print("--bundle must be an absolute path", file=sys.stderr)
        return 2
    try:
        results = MacSidecars.install(Layout(Path(bundle)), caps, run)
    except (searxng_macos.LayoutError, ValueError, OSError) as exc:
        print(f"refused: {exc}", file=sys.stderr)
        return 2
    for name, ok in results.items():
        print(f"{_title(name)}: {'bootstrapped' if ok else 'FAILED to bootstrap'}")
    return 0 if all(results.values()) else 1


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
