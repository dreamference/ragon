"""Rules a cloud task shares on the node: the id and URL checks and the limits (spec 7.5, RS-1)."""

import re
from typing import Any, Final

PARENT: Final[str] = ".."
CONTROL: Final[int] = 32
WINDOWS: Final[str] = "win32"
ID_RE: Final[re.Pattern[str]] = re.compile(r"^[A-Za-z0-9_-]{1,64}\Z")
BRANCH_RE: Final[re.Pattern[str]] = re.compile(r"^[A-Za-z0-9][A-Za-z0-9._/-]{0,199}\Z")
SCP_RE: Final[re.Pattern[str]] = re.compile(r"^[A-Za-z0-9._-]+@[A-Za-z0-9.-]+:[A-Za-z0-9._/~-]+\Z")
URL_RE: Final[re.Pattern[str]] = re.compile(
    r"^(https|ssh|git)://[A-Za-z0-9._@:\[\]-]+(/[A-Za-z0-9._~%/+-]*)?\Z"
)
KEPT_ENV: Final[tuple[str, ...]] = ("PATH", "LANG", "LC_ALL", "TZ")
IMAGE: Final[str] = "localhost/ragon-task-base"
TASK_HOME: Final[str] = "/task"  # the task's home inside the container
TASK_LABEL: Final[str] = "ragon.task"  # the container's label with the id of its task
# What a task's `ragon` signs in with: no credential. The relay puts the task's own token in its place.
PLACEHOLDER: Final[str] = "ragon-task-placeholder"
STEP_TIMEOUT_S: Final[float] = 1800.0
SETUP_LIMIT: Final[int] = 16 * 1024
PROMPT_LIMIT: Final[int] = 64 * 1024
DIFF_LIMIT: Final[int] = 8 * 1024 * 1024
TURN_LIMIT: Final[int] = 256 * 1024
GIT_SAFE: Final[tuple[str, ...]] = (
    "git",
    "-c",
    "core.fsmonitor=false",
    "-c",
    "core.hooksPath=/dev/null",
    "-c",
    "protocol.allow=never",
    "-c",
    "protocol.https.allow=always",
    "-c",
    "protocol.ssh.allow=always",
    "-c",
    "protocol.git.allow=always",
)


def bounded_text(value: str, limit: int) -> bool:
    """Whether text is valid UTF-8 within a byte budget."""
    if len(value) > limit:
        return False
    try:
        return len(value.encode()) <= limit
    except UnicodeEncodeError:
        return False


def repo_url_ok(url: Any) -> bool:  # noqa: ANN401
    """The same rule as the primary's: a remote https, ssh or git URL, never a path or helper."""
    if not isinstance(url, str) or not 1 <= len(url) <= 512:  # noqa: PLR2004
        return False
    if (
        url.startswith("-")
        or PARENT in url.split("/")
        or any(c.isspace() or ord(c) < CONTROL for c in url)
    ):
        return False
    return bool(URL_RE.fullmatch(url) or SCP_RE.fullmatch(url))
