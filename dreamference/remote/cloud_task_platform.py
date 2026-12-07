"""The node's own sandbox for a cloud task on macOS and Windows (RS-1, RS-7).

Linux nodes use a container (`cloud_task_sandbox`). macOS runs the task under a Seatbelt profile
generated per task; Windows runs it under Ragon's unelevated Windows sandbox. Both fail closed: a
platform without a sandbox, a missing tool or a path that cannot be passed safely is an error, never
a command run without its sandbox.
"""

import os
import re
from collections.abc import Callable
from pathlib import Path
from typing import Final
from urllib.parse import urlsplit

from dreamference.remote.cloud_task_rules import CONTROL
from dreamference.remote.cloud_task_space import Space

SANDBOX_EXEC: Final[str] = "/usr/bin/sandbox-exec"
DEFAULT_PROFILE: Final[str] = ":workspace"
PROFILE_RE: Final[re.Pattern[str]] = re.compile(r"^:?[A-Za-z0-9._-]{1,64}$")
SYSTEM_READ: Final[tuple[str, ...]] = (
    "/usr", "/bin", "/sbin", "/System", "/Library", "/private/etc", "/private/var/db",
    "/dev", "/opt/homebrew", "/Applications/Xcode.app", "/Library/Developer",
)  # fmt: skip
DNS_SOCKET: Final[str] = "/private/var/run/mDNSResponder"
MAX_PORT: Final[int] = 65535
DEL: Final[str] = "\x7f"
DARWIN: Final[str] = "darwin"
WINDOWS_ENV: Final[tuple[str, ...]] = ("SystemRoot", "ComSpec", "PATHEXT")
SEATBELT: Final[str] = """(version 1)
(deny default)
(allow process-fork)
(allow process-exec)
(allow signal (target self))
(allow sysctl-read)
(allow mach-lookup)
(allow file-read-metadata)
(allow file-read* (subpath "/usr") (subpath "/bin") (subpath "/sbin") (subpath "/System")
  (subpath "/Library") (subpath "/private/etc") (subpath "/private/var/db") (subpath "/dev")
  (subpath "/opt/homebrew") (subpath "/Applications/Xcode.app")
  (subpath (param "WORK")) (subpath (param "HOME")) (subpath (param "TOOLS")))
(allow file-write* (subpath (param "WORK")) (subpath (param "HOME"))
  (literal "/dev/null") (literal "/dev/dtracehelper"))
(deny network*)
"""
NETWORK_RULE: Final[str] = (
    '(allow network-outbound (remote tcp "*:{port}") (literal "' + DNS_SOCKET + '"))\n'
)  # {port} is an int this module checked, never text from a job


class SandboxUnavailableError(RuntimeError):
    """The task cannot be sandboxed here; the command must not run."""


def _clean(value: str) -> str:
    """The value, unchanged, when it is a plain absolute-looking string a sandbox can take."""
    if not value or any(ord(c) < CONTROL or c == DEL for c in value):
        raise SandboxUnavailableError("A path is not usable in a sandbox rule.")
    return value


def model_port(endpoint: str | None) -> int | None:
    """The one TCP port the model endpoint (the primary) is on; None when it has none."""
    try:
        port = urlsplit(endpoint or "").port
    except ValueError:
        return None
    return port if port and 0 < port <= MAX_PORT else None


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
    profile = SEATBELT + (NETWORK_RULE.format(port=port) if port else "")
    params = {
        "WORK": os.path.realpath(_clean(str(space.work))),  # Seatbelt matches the real path
        "HOME": os.path.realpath(_clean(str(space.home))),
        "TOOLS": os.path.realpath(_clean(tools)),
    }
    flags = [arg for name in sorted(params) for arg in ("-D", f"{name}={params[name]}")]
    return [SANDBOX_EXEC, *flags, "-p", profile, *command]


def windows_argv(space: Space, command: list[str], *, ragon: str, profile: str) -> list[str]:
    """Ragon's unelevated Windows sandbox around `command`, rooted at the task's own work folder."""
    if not PROFILE_RE.fullmatch(profile or ""):
        raise SandboxUnavailableError("The permission profile is not usable.")
    return [
        _clean(ragon), "-c", 'windows.sandbox="unelevated"', "sandbox", "-P", profile,
        "-C", _clean(str(space.work)), "--", *command,
    ]  # fmt: skip


def own_tmp(space: Space) -> dict[str, str]:
    """Temporary files go to the task's home, never to a folder the node's tasks share."""
    path = str(space.home)
    return {"TMPDIR": path, "TEMP": path, "TMP": path}


def kept_windows(environ: dict[str, str]) -> dict[str, str]:
    """The few system variables a Windows process cannot start without."""
    return {name: environ[name] for name in WINDOWS_ENV if name in environ}


def tools_root(ragon: str) -> str:
    """The folder the `ragon` binary sits in (readable by the Seatbelt task); '/usr' when bare."""
    return str(Path(ragon).parent) if Path(ragon).is_absolute() else "/usr"


def own_sandbox_namespace(name: str) -> bool:
    """A Mac or a Windows node has no network namespace to make: the task's sandbox is its boundary.

    True only for the name a space is given (the task's id behind a fixed prefix), so an odd name
    still makes the space fail rather than pass unchecked.
    """
    return re.fullmatch(r"ragon-task-[A-Za-z0-9_-]{1,64}", name) is not None


def keep_namespace(name: str) -> None:
    """Nothing to remove: there is no namespace behind a macOS or Windows task."""
