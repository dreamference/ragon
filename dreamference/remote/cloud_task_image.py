"""The task image: its definition, the check of it, and its build on the node (RS-1; no root)."""

import hashlib
import os
import re
import shutil
import subprocess
import tempfile
from pathlib import Path
from typing import Final

from dreamference.remote.cloud_task_rules import IMAGE, TASK_HOME
from dreamference.remote.cloud_task_worker import PODMAN, find_runtime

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
BUILD_TIMEOUT_S: Final[float] = 1800.0
HELPERS_DIR: Final[str] = "helpers"
HELPERS: Final[tuple[str, ...]] = ("codex-code-mode-host",)  # started from beside `ragon`
BINARY_LABEL: Final[str] = "ragon.binary"  # which `ragon` an image was built from


def binary_id(ragon: Path) -> str:
    """The SHA-256 of a `ragon`, as an image's label names it.

    Raises:
        OSError: When it cannot be read.
    """
    with ragon.open("rb") as handle:
        return hashlib.file_digest(handle, "sha256").hexdigest()


def build(ragon: Path, base: str | None = None) -> str | None:
    """Build the task image from the node's `ragon`, in the runtime that runs the tasks.

    Only the base and its packages are fetched, with the network of this command; a task's
    container never has it.

    Args:
        ragon: The binary a task runs; its helpers beside it go in too.
        base: The base image; None keeps the Containerfile's.

    Returns:
        str | None: What went wrong, or None when the image is there.
    """
    runtime, said = find_runtime()
    if runtime is None:
        return "No container runtime answers here. " + " ".join(said.values())
    try:
        with tempfile.TemporaryDirectory(prefix="ragon-image-") as context:
            source = ragon.resolve(strict=True)
            shutil.copy2(source, Path(context) / BUILD_BINARY)
            helpers = Path(context) / HELPERS_DIR
            helpers.mkdir()
            for helper in filter(Path.is_file, map(source.with_name, HELPERS)):
                shutil.copy2(helper, helpers / helper.name)
            command = build_command(context, base, runtime)
            extra = ["--network=host", "--label", f"{BINARY_LABEL}={binary_id(source)}"]
            done = subprocess.run(
                [*command[:2], *extra, *command[2:]],
                # This user's own settings: a proxy in them may be the way to the packages.
                env={**os.environ, "DOCKER_CONTEXT": "default"},
                stdin=subprocess.DEVNULL,
                capture_output=True,
                text=True,
                errors="replace",
                timeout=BUILD_TIMEOUT_S,
                check=False,
            )
    except FileNotFoundError as error:
        return f"Not found: {error.filename or runtime}."
    except (OSError, ValueError, subprocess.SubprocessError) as error:
        return f"The task image was not built: {error}"
    if done.returncode == 0:
        return None
    return "The task image was not built: " + " ".join(done.stderr.split())[-600:]


def build_command(context: str, base: str | None = None, runtime: str = PODMAN) -> list[str]:
    """The build command for the image; `context` holds the `ragon` binary to copy.

    Args:
        context: The build folder (the `ragon` binary beside it; never the node's home or a repo).
        base: The base image, by digest for a release build; None keeps the file's tag.
        runtime: podman or docker.

    Raises:
        ValueError: For a base that is not a plain image name, or an empty context.
    """
    if not context or context.startswith("-"):
        raise ValueError("Bad build folder.")
    command = [
        runtime, "build", "--no-cache", "--tag", IMAGE,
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
