"""The task image's definition and the command that builds it (RS-1; no root, nothing is run here)."""

import re
from pathlib import Path
from typing import Final

from dreamference.remote.cloud_task_rules import IMAGE, TASK_HOME

CONTAINERFILE: Final[Path] = (
    Path(__file__).with_name("task_image") / "ragon-task-base.Containerfile"
)
USER_ID: Final[str] = "10001"
BIN_PATH: Final[str] = "/usr/local/bin/ragon"
BUILD_BINARY: Final[str] = "ragon"
DIGEST_RE: Final[re.Pattern[str]] = re.compile(r"^[A-Za-z0-9._/:-]+@sha256:[0-9a-f]{64}$")
TAG_RE: Final[re.Pattern[str]] = re.compile(r"^[A-Za-z0-9._/:@-]+$")
COLON: Final[str] = ":"
AT: Final[str] = "@"
SECRET_WORDS: Final[tuple[str, ...]] = ("TOKEN", "SECRET", "PASSWORD", "KEY", "CREDENTIAL")


def build_command(context: str, base: str | None = None) -> list[str]:
    """The `podman build` command for the image; `context` holds the `ragon` binary to copy.

    Args:
        context: The build folder (the `ragon` binary beside it; never the node's home or a repo).
        base: The base image, by digest for a release build; None keeps the file's tag.

    Raises:
        ValueError: For a base that is not a plain image name, or an empty context.
    """
    if not context or context.startswith("-"):
        raise ValueError("Bad build folder.")
    command = [
        "podman", "build", "--pull=missing", "--no-cache", "--tag", IMAGE,
        "--file", str(CONTAINERFILE),
    ]  # fmt: skip
    if base is not None:
        if not TAG_RE.match(base) or base.startswith("-"):
            raise ValueError("Bad base image.")
        command += ["--build-arg", f"BASE={base}"]
    return [*command, "--", context]


def check(text: str, release: bool = False) -> list[str]:
    """What is wrong with a Containerfile (empty when it is sound).

    Rules: the last user is not root; no `latest` tag; a release build's base is a digest; no
    remote `ADD`; no secret-looking `ENV` or `ARG`; the home is the task's home; the one binary the
    task runs is copied from the build folder.
    """
    lines = [
        line.strip()
        for line in text.replace("\\\n", " ").splitlines()
        if line.strip() and not line.strip().startswith("#")
    ]
    problems = []
    users = [line.split(None, 1)[1] for line in lines if line.upper().startswith("USER ")]
    if not users or users[-1].split(":")[0] in ("root", "0"):
        problems.append("The image does not end as an unprivileged user.")
    base = next(
        (line.split(None, 1)[1] for line in lines if line.upper().startswith("ARG BASE=")), ""
    )
    base = base.removeprefix("BASE=")
    if base.endswith(":latest") or (COLON not in base.rsplit("/", 1)[-1] and AT not in base):
        problems.append("The base image has no fixed tag.")
    if release and not DIGEST_RE.match(base):
        problems.append("A release build needs the base by digest.")
    if any(line.upper().startswith("ADD ") for line in lines):
        problems.append("ADD is not allowed (it can fetch).")
    for line in lines:
        head = line.split(None, 1)[0].upper()
        if head in ("ENV", "ARG") and any(word in line.upper() for word in SECRET_WORDS):
            problems.append(f"A secret-looking {head}.")
    if f"HOME={TASK_HOME}" not in text:
        problems.append("HOME is not the task home.")
    if f"COPY {BUILD_BINARY} {BIN_PATH}" not in text:
        problems.append("The ragon binary is not copied from the build folder.")
    return problems
