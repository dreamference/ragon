"""Creates the host folders a `docker run` bind-mounts, as the user, before Docker sees them.

Docker creates a missing bind-mount source itself, as root. On a new account `~/.cache` has no
`dreamference/` yet, so the first container that mounts it (ragon-serve's `--plan-only` run, at
the start of `server start`) left a root-owned folder behind, and the next `mkdir` under it
failed with PermissionError: every new node user's first start failed (0.9.10). Every Docker
start path that mounts a folder under the home passes its argv through `HostMountSources.ensure`
first; a folder already left root-owned stops the start with the one `sudo chown` that fixes it,
and nothing is chowned silently.
"""

from __future__ import annotations

import os
from collections.abc import Sequence
from pathlib import Path
from typing import Final

VOLUME_FLAGS: Final[frozenset[str]] = frozenset({"-v", "--volume"})
MOUNT_FLAG: Final[str] = "--mount"
MOUNT_SOURCE_KEYS: Final[frozenset[str]] = frozenset({"source", "src"})
BIND_TYPE: Final[str] = "bind"
KEY_VALUE_SEPARATOR: Final[str] = "="
VOLUME_SEPARATOR: Final[str] = ":"
WIN_DRIVE_PREFIX_LEN: Final[int] = 3


def _is_windows_drive_path(value: str) -> bool:
    r"""Whether `value` begins with a Windows drive-letter root (`C:\` or `C:/`)."""
    return (
        len(value) >= WIN_DRIVE_PREFIX_LEN
        and value[0].isalpha()
        and value[1] == VOLUME_SEPARATOR
        and value[2] in ("\\", "/")
    )


def _split_volume_source(value: str) -> str:
    """Extracts the host source from a `-v` / `--volume` argument, preserving Windows drive prefixes."""
    if _is_windows_drive_path(value):
        sep = value.find(VOLUME_SEPARATOR, 2)
        return value[:sep] if sep != -1 else value
    return value.split(VOLUME_SEPARATOR, 1)[0]


def _is_host_source(source: str) -> bool:
    """Whether `source` is an absolute host path rather than a named volume or relative path."""
    return source.startswith(("/", "\\\\")) or _is_windows_drive_path(source)


class HostMountSources:
    """Makes every bind-mount source under the home exist and belong to the user."""

    @staticmethod
    def cache_root() -> Path:
        """Returns the folder the model server, the gate and the downloader share.

        Returns:
            Path: `~/.cache/dreamference`, under the current home.
        """
        return Path.home() / ".cache" / "dreamference"

    @classmethod
    def prepare(cls) -> None:
        """Creates the folders every `server start` mounts or writes into, before any Docker call.

        Raises:
            PermissionError: A folder on the way is not the user's (see `ensure_dir`).
        """
        cls.ensure_dir(cls.cache_root(), writable=True)
        cls.ensure_dir(cls.cache_root() / "vllm", writable=True)

    @staticmethod
    def sources(argv: Sequence[str]) -> list[Path]:
        """Lists the host paths a `docker run` argv bind-mounts.

        Args:
            argv: The command, `docker run ...`; named volumes and relative sources are left out.

        Returns:
            list[Path]: The absolute sources of `-v`, `--volume` and `--mount type=bind`, in order.
        """
        found: list[str] = []
        for index, arg in enumerate(argv):
            value: str | None = None
            if arg in VOLUME_FLAGS or arg == MOUNT_FLAG:
                value = argv[index + 1] if index + 1 < len(argv) else None
                flag = arg
            elif arg.startswith("--volume="):
                value, flag = arg.split("=", 1)[1], "--volume"
            elif arg.startswith("--mount="):
                value, flag = arg.split("=", 1)[1], MOUNT_FLAG
            if value is None:
                continue
            if flag == MOUNT_FLAG:
                fields = dict(part.partition(KEY_VALUE_SEPARATOR)[::2] for part in value.split(","))
                if fields.get("type", "volume") != BIND_TYPE:
                    continue
                source = next((fields[key] for key in MOUNT_SOURCE_KEYS if key in fields), "")
            else:
                source = _split_volume_source(value)
            if _is_host_source(source):
                found.append(source)
        return [Path(source) for source in found]

    @classmethod
    def ensure(cls, argv: Sequence[str]) -> list[str]:
        """Creates, as the user, every bind-mount source under the home that `argv` names.

        A source outside the home is left to Docker. A source that is a file is not created;
        only the folders above it are checked.

        Args:
            argv: The `docker run` command about to be run.

        Returns:
            list[str]: `argv` unchanged, so a caller can wrap the command it builds.

        Raises:
            PermissionError: A folder on the way is not the user's (see `ensure_dir`).
        """
        home = Path.home()
        for source in cls.sources(argv):
            if source == home or not source.is_relative_to(home):
                continue
            if source.is_file():
                cls.ensure_dir(source.parent)
            else:
                cls.ensure_dir(source)
        return list(argv)

    @classmethod
    def ensure_dir(cls, path: Path, writable: bool = False) -> None:
        """Creates `path` and the folders above it below the home, each as the user.

        An existing folder is left as it is (a container may own a folder it made, and a
        read-only mount needs no write), unless a folder below it has to be created or
        `writable` asks for `path` itself. A folder that is not the user's is never chowned
        here: the error names it and the exact command.

        Args:
            path: The folder to create.
            writable: Also require that the user can write into `path` when it exists.

        Raises:
            PermissionError: A folder has to be created under one the user cannot write, or
                `writable` is set and `path` is not the user's; the message holds the
                `sudo chown -R` line.
        """
        home = Path.home()
        if not path.is_relative_to(home):
            path.mkdir(parents=True, exist_ok=True)
            return
        chain = [p for p in (path, *path.parents) if p != home and p.is_relative_to(home)]
        for folder in reversed(chain):
            if folder.is_dir():
                continue
            try:
                folder.mkdir()
            except FileExistsError:
                continue
            except PermissionError as error:
                raise PermissionError(cls.not_yours_message(folder.parent)) from error
        if writable and not os.access(path, os.W_OK | os.X_OK):
            raise PermissionError(cls.not_yours_message(path))

    @staticmethod
    def not_yours_message(folder: Path) -> str:
        """Says which folder is not the user's and the one command that gives it back.

        Args:
            folder: The folder the user cannot write.

        Returns:
            str: The message, ending with the `sudo chown -R` line to run.
        """
        # pwd and grp exist only on POSIX; the package must import on Windows too.
        try:
            import grp
            import pwd
        except ImportError:
            user = os.environ.get("USERNAME") or os.environ.get("USER") or "your user"
            return (
                f"❌ {folder} belongs to another user, so Ragon cannot create the folders the model "
                f"server mounts. Grant write access to {user} on {folder}, then start again."
            )

        try:
            owner = pwd.getpwuid(folder.stat().st_uid).pw_name
        except (KeyError, OSError):
            owner = "another user"
        user = pwd.getpwuid(os.getuid()).pw_name
        group = grp.getgrgid(os.getgid()).gr_name
        return (
            f"❌ {folder} belongs to {owner}, so Ragon cannot create the folders the model server "
            "mounts. Docker makes a missing mount folder as root; Ragon 0.9.10 let it do that on "
            "a new account. Give the folder back to your user, then start again:\n"
            f"    sudo chown -R {user}:{group} {folder}"
        )
