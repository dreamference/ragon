"""The node's own sandbox for a cloud task on macOS and Windows (RS-1, RS-7).

Linux nodes use a container (`cloud_task_sandbox`). macOS runs the task under a Seatbelt profile
generated per task; Windows runs it under Ragon's unelevated Windows sandbox. Both are refused until
proven (the flags below), and both fail closed: a
platform without a sandbox, a missing tool or a path that cannot be passed safely is an error, never
a command run without its sandbox.
"""

import os
import re
import stat
from collections.abc import Callable
from pathlib import Path, PurePosixPath, PureWindowsPath
from typing import Final
from urllib.parse import urlsplit

from dreamference.remote.cloud_task_rules import CONTROL
from dreamference.remote.cloud_task_space import Space

SANDBOX_EXEC: Final[str] = "/usr/bin/sandbox-exec"
DEFAULT_PROFILE: Final[str] = ":workspace"
PROFILES: Final[frozenset[str]] = frozenset({DEFAULT_PROFILE})  # never a permissive built-in
SYSTEM_READ: Final[tuple[str, ...]] = (
    "/usr", "/bin", "/sbin", "/System", "/Library/Developer", "/private/etc",
    "/private/var/db/timezone", "/dev", "/opt/homebrew", "/Applications/Xcode.app",
)  # fmt: skip
LOOPBACK: Final[frozenset[str]] = frozenset({"localhost", "127.0.0.1", "::1"})
MAC_PATH: Final[str] = "/usr/bin:/bin:/usr/sbin:/sbin:/opt/homebrew/bin"
MACH_SERVICES: Final[tuple[str, ...]] = (
    "com.apple.system.opendirectoryd.libinfo", "com.apple.system.notification_center",
    "com.apple.logd", "com.apple.trustd",
    "com.apple.system.logger", "com.apple.bsd.dirhelper",
)  # fmt: skip
# No keychain service (`com.apple.SecurityServer`), and no `security` tool, which lists the user's
# keychains without that service: a task has no use for the user's keychain.
# Homebrew's own data (databases, caches, logs of the services it runs) stays unreadable; its
# programs and libraries stay readable.
UNREADABLE: Final[tuple[str, ...]] = ("/opt/homebrew/var",)
KEYCHAIN_TOOL: Final[str] = "/usr/bin/security"
MAX_PORT: Final[int] = 65535
DEL: Final[str] = "\x7f"
DARWIN: Final[str] = "darwin"
WIN32: Final[str] = "win32"
RAGON_NAME: Final[str] = "ragon"
# Flipped only in a commit that carries the recorded Windows network-denial proof (a box row); a
# caller's `verified=True` alone never enables the Windows sandbox.
WINDOWS_NETWORK_DENIAL_PROVEN: Final[bool] = False
# Flipped only in a commit that carries a passing macOS proof of the profile: what a task cannot
# read, write or reach, including its own two folders being moved between steps.
MACOS_SANDBOX_PROVEN: Final[bool] = False
WINDOWS_ENV: Final[tuple[str, ...]] = ("SystemRoot", "ComSpec", "PATHEXT")
# `/` itself (the names in it, nothing below) must be readable: from macOS 27 no program starts
# without it.
SEATBELT: Final[str] = (
    """(version 1)
(deny default)
(allow process-fork)
(allow process-exec (subpath (param "WORK")) (literal (param "TOOLS")) (subpath "/usr")
  (subpath "/bin") (subpath "/sbin") (subpath "/System") (subpath "/opt/homebrew")
  (subpath "/Library/Developer") (subpath "/Applications/Xcode.app"))
(allow signal (target self))
(allow sysctl-read)
(allow mach-lookup
"""
    + "".join(f'  (global-name "{name}")\n' for name in MACH_SERVICES)
    + """)
(allow file-read-metadata)
(allow file-read* (literal "/"))
(allow file-read*
"""
    + "".join(f'  (subpath "{path}")\n' for path in SYSTEM_READ)
    + """  (subpath (param "WORK")) (subpath (param "HOME")) (literal (param "TOOLS")))
(allow file-write* (subpath (param "WORK")) (subpath (param "HOME"))
  (literal "/dev/null") (literal "/dev/dtracehelper"))
(deny file-write-unlink file-write-create (literal (param "WORK")) (literal (param "HOME")))
"""
    + "".join(f'(deny file-read* (subpath "{path}"))\n' for path in UNREADABLE)
    + f'(deny process-exec (literal "{KEYCHAIN_TOOL}"))\n'
    + """(deny network*)
"""
)
NETWORK_RULE: Final[str] = '(allow network-outbound (remote ip "localhost:{port}"))\n'
# {port} is an int this module checked; the host is loopback only (Seatbelt takes no other host)


class SandboxUnavailableError(RuntimeError):
    """The task cannot be sandboxed here; the command must not run."""


def _clean(value: str) -> str:
    """The value, unchanged, when it is a plain absolute-looking string a sandbox can take."""
    if not value or any(ord(c) < CONTROL or c == DEL for c in value):
        raise SandboxUnavailableError("A path is not usable in a sandbox rule.")
    return value


def model_port(endpoint: str | None) -> int | None:
    """The TCP port of a model endpoint on this node's loopback; None for any other host.

    Seatbelt can name only `localhost` or every host, so an endpoint elsewhere (the primary on
    another machine) gets no network at all until a loopback forwarder is in front of it.
    """
    try:
        parts = urlsplit(endpoint or "")
        port, host = parts.port, (parts.hostname or "").lower()
    except ValueError:
        return None
    return port if port and 0 < port <= MAX_PORT and host in LOOPBACK else None


def seatbelt_argv(
    space: Space,
    command: list[str],
    *,
    port: int | None,
    tools: str,
    exists: Callable[[str], bool] = os.path.exists,
) -> list[str]:
    """`sandbox-exec` around `command`: the task's two folders writable, nothing else of the user's.

    The network is denied outright unless the model endpoint names a port; then only that port.
    Every path is passed as a Seatbelt parameter, never spliced into the profile text.
    """
    if not exists(SANDBOX_EXEC):
        raise SandboxUnavailableError("sandbox-exec is missing.")
    if port is not None and not (isinstance(port, int) and 0 < port <= MAX_PORT):
        raise SandboxUnavailableError("The model port is not usable.")
    work, home = _seatbelt_roots(space)
    profile = SEATBELT + (NETWORK_RULE.format(port=port) if port else "")
    params = {
        "WORK": _clean(str(work)),
        "HOME": _clean(str(home)),
        "TOOLS": os.path.realpath(_clean(tools)),
    }
    flags = [arg for name in sorted(params) for arg in ("-D", f"{name}={params[name]}")]
    return [SANDBOX_EXEC, *flags, "-p", profile, *command]


def _seatbelt_roots(space: Space) -> tuple[Path, Path]:
    """Use the original canonical paths only while both task directories still match."""
    roots = space.seatbelt_roots
    if roots is None:
        raise SandboxUnavailableError("The task's sandbox directories were not recorded.")
    try:
        for current, (canonical, expected) in zip((space.work, space.home), roots, strict=True):
            # The runner uses the original paths for cwd and HOME. Check those names as well as
            # the canonical paths the profile uses, without following a link at either leaf.
            if not all(
                stat.S_ISDIR(info.st_mode) and os.path.samestat(info, expected)
                for info in (current.lstat(), canonical.lstat())
            ):
                raise SandboxUnavailableError("A task sandbox directory changed.")
    except OSError as error:
        raise SandboxUnavailableError("A task sandbox directory is unavailable.") from error
    return roots[0][0], roots[1][0]


def check_host_tool(platform: str, ragon: str) -> None:
    """Require a local executable path before a task gets a writable work folder."""
    _clean(ragon)
    if platform == WIN32:
        path = PureWindowsPath(ragon)
        drive = path.drive.removeprefix("\\\\?\\")
        valid = path.is_absolute() and bool(re.fullmatch(r"[a-zA-Z]:", drive)) and bool(path.name)
    else:
        posix = PurePosixPath(ragon)
        valid = ragon == RAGON_NAME or (posix.is_absolute() and bool(posix.name))
    if not valid:
        raise SandboxUnavailableError("The configured task tool is not a local executable path.")


def check_mac_sandbox() -> None:
    """Refuse a macOS task while its sandbox has no passing proof."""
    if not MACOS_SANDBOX_PROVEN:
        raise SandboxUnavailableError("The macOS sandbox is not proven yet.")


def check_windows_sandbox(ragon: str, profile: str, verified: bool) -> None:
    """Check all Windows gates before the job is admitted and again at execution."""
    if not (verified and WINDOWS_NETWORK_DENIAL_PROVEN):
        raise SandboxUnavailableError("The Windows sandbox's network denial is not proven yet.")
    if profile not in PROFILES:
        raise SandboxUnavailableError("The permission profile is not usable.")
    check_host_tool(WIN32, ragon)


def windows_argv(
    space: Space, command: list[str], *, ragon: str, profile: str, verified: bool = False
) -> list[str]:
    """Ragon's unelevated Windows sandbox around `command`, rooted at the task's own work folder.

    Only the allow-listed profile is accepted. The caller must pass `verified=True`, which says the
    profile's network denial was proven on a Windows box (a later box row); until then the task is
    refused, because nothing here limits a Windows task to the model endpoint.
    """
    check_windows_sandbox(ragon, profile, verified)
    return [
        ragon, "-c", 'windows.sandbox="unelevated"', "sandbox", "-P", profile,
        "-C", _clean(str(space.work)), "--", *command,
    ]  # fmt: skip


def task_tool(platform: str, command: list[str], ragon: str) -> list[str]:
    """The command with a bare `ragon` replaced by the configured binary (Mac and Windows only).

    The task's PATH is fixed, so a `ragon` installed elsewhere would not be found by name. Only a
    first word that is exactly `ragon` is replaced, and only with an absolute path; a bare
    configured name stays as it is.
    """
    if platform not in (DARWIN, WIN32):
        return command
    if not command or command[0] != RAGON_NAME:
        return command
    check_host_tool(platform, ragon)
    return [ragon, *command[1:]]


def own_tmp(space: Space) -> dict[str, str]:
    """Temporary files go to the task's home, never to a folder the node's tasks share."""
    path = str(space.home)
    return {"TMPDIR": path, "TEMP": path, "TMP": path}


def fixed_path(platform: str, environ: dict[str, str]) -> str:
    """A fixed PATH for a task: the system folders, never the node's own search path."""
    if platform == DARWIN:
        return MAC_PATH
    root = _windows_variable(environ, "SystemRoot") or "C:\\Windows"
    return f"{root}\\System32;{root}"


def kept_windows(environ: dict[str, str]) -> dict[str, str]:
    """The few system variables a Windows process cannot start without."""
    kept = {}
    for name in WINDOWS_ENV:
        value = _windows_variable(environ, name)
        if value is not None:
            kept[name] = value
    return kept


def _windows_variable(environ: dict[str, str], name: str) -> str | None:
    """A variable by name, whatever its case: Windows reports `SystemRoot` as `SYSTEMROOT`."""
    for key, value in environ.items():
        if key.upper() == name.upper():
            return value
    return None


def tools_root(ragon: str) -> str:
    """What the Seatbelt task may read and run of the tools: the `ragon` binary itself, never its folder.

    A bare name falls back to the system folder `/usr`; the filesystem root is refused.
    """
    path = Path(ragon)
    if not path.is_absolute():
        return "/usr"
    if path == Path(path.anchor):
        raise SandboxUnavailableError("The tools path is not usable.")
    return str(path)


def own_sandbox_namespace(name: str) -> bool:
    """A Mac or a Windows node has no network namespace to make: the task's sandbox is its boundary.

    True only for the name a space is given (the task's id behind a fixed prefix), so an odd name
    still makes the space fail rather than pass unchecked.
    """
    return re.fullmatch(r"ragon-task-[A-Za-z0-9_-]{1,64}", name) is not None


def keep_namespace(name: str) -> None:
    """Nothing to remove: there is no namespace behind a macOS or Windows task."""
