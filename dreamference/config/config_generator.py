"""Default Configuration Generator.

Writes the config file for `ragon-admin init`. A file that already exists is never lost: its
settings are kept, only the options given to `init` are changed, and it is copied beside itself
before it is rewritten.
"""

import itertools
import os
import sys
from pathlib import Path
from typing import Any, Final

from dreamference.config.config_file_storage_manager import (
    PRIVATE_MODE,
    TOKEN_KEY,
    ConfigFileStorageManager,
)
from dreamference.config.config_path_resolver import ConfigPathResolver
from dreamference.config.dreamference_config import DEFAULT_AGENT_RUNNER, NETWORK_KEYS

# The rights of everybody but the owner.
OTHERS_RIGHTS: Final[int] = 0o077


def generate_default_init_config(
    target_path: Path, given: dict[str, Any] | None = None, repository_file: bool = False
) -> Path:
    """Generates or updates the sparse dreamference.toml file for the 'init' command.

    Every file is read before any is written, so one that cannot be read stops `init` with
    nothing changed.

    Args:
        target_path (Path): The file path where the config should be written.
        given (dict[str, Any] | None): The settings named on the command line, by file key.
        repository_file (bool): Whether the target is the working folder's own file, which may
            not choose a network address: those settings then go to the user's own file.

    Returns:
        Path: The path to the written (or kept) configuration file.

    Raises:
        ValueError: An existing file cannot be read, or it holds the token and belongs to
            another account.
    """
    target = Path(target_path)
    here = dict(given or {})
    user = {key: here.pop(key) for key in NETWORK_KEYS & here.keys()} if repository_file else {}
    plans = [(target, here)]
    if user:
        plans.append((ConfigPathResolver.user_path(), user))
    existing = [_read(path) for path, _ in plans]
    for (path, settings), found in zip(plans, existing, strict=True):
        _refuse_another_owner(path, settings, found)
    for (path, settings), found in zip(plans, existing, strict=True):
        _write(path, settings, found)
    return target_path


def _read(path: Path) -> dict[str, Any] | None:
    """The settings of an existing file, or None when there is no file.

    Raises:
        ValueError: The file cannot be read.
    """
    if not path.exists():
        return None
    try:
        return ConfigFileStorageManager.parse_config_file(path)
    except Exception as error:
        raise ValueError(f"{path} could not be read, so it was not changed: {error}") from error


def _holds_token(settings: dict[str, Any], found: dict[str, Any] | None) -> bool:
    """Whether the file holds the token now or will after `settings`."""
    return TOKEN_KEY in settings or TOKEN_KEY in (found or {})


def _refuse_another_owner(
    path: Path, settings: dict[str, Any], found: dict[str, Any] | None
) -> None:
    """Refuses a token file of another account: rewriting it would hand it to this one.

    Raises:
        ValueError: The file holds or is to hold the token, would be rewritten or narrowed,
            and belongs to another account.
    """
    if found is None or not _holds_token(settings, found) or not hasattr(os, "geteuid"):
        return
    status = path.stat()
    unchanged = all(found.get(key) == value for key, value in settings.items())
    if status.st_uid != os.geteuid() and not (unchanged and not status.st_mode & OTHERS_RIGHTS):
        raise ValueError(
            f"{path} holds the access token and belongs to another account, so nothing was "
            "changed. Run this as its owner."
        )


def _write(path: Path, settings: dict[str, Any], found: dict[str, Any] | None) -> None:
    """Puts `settings` into the file, saying what happened to one that was there."""
    if found is None:
        ConfigFileStorageManager.save_config_dict(
            path, {"agent_runner": DEFAULT_AGENT_RUNNER, **settings}
        )
        return
    changed = sorted(key for key, value in settings.items() if found.get(key) != value)
    if not changed:
        if (
            _holds_token(settings, found)
            and hasattr(os, "geteuid")
            and path.stat().st_mode & OTHERS_RIGHTS
        ):
            path.chmod(PRIVATE_MODE)
            sys.stdout.write(f"📝 {path} holds the access token and is now its owner's alone.\n")
        sys.stdout.write(f"📝 {path} exists and was kept as it is.\n")
        return
    copy = _copy_beside(path)
    ConfigFileStorageManager.save_config_dict(path, settings)
    keys = ", ".join(changed)
    sys.stdout.write(f"📝 Changed {keys} in {path}; the file as it was is in {copy}\n")


def _copy_beside(path: Path) -> Path:
    """Copies the file to the first free `<name>.bak`, `<name>.bak.1`, ….

    The copy has the file's rights, or is its owner's alone when what is copied holds the token. An
    earlier copy is never written over.
    """
    content = path.read_bytes()
    try:
        text = content.decode("utf-8-sig")
        private = TOKEN_KEY in ConfigFileStorageManager.parse_config_text(text, path)
    except Exception:  # noqa: BLE001 - whatever cannot be read may hold it
        private = True
    mode = PRIVATE_MODE if private else path.stat().st_mode & 0o777
    for number in itertools.count():
        copy = path.with_name(f"{path.name}.bak.{number}" if number else f"{path.name}.bak")
        if _create(copy, content, mode):
            return copy
    raise AssertionError("unreachable")


def _create(copy: Path, content: bytes, mode: int) -> bool:
    """Writes a file that must not exist yet, with `mode`; False when the name is taken."""
    flags = os.O_WRONLY | os.O_CREAT | os.O_EXCL | getattr(os, "O_BINARY", 0)
    try:
        descriptor = os.open(copy, flags, mode)
    except FileExistsError:
        return False
    try:
        with os.fdopen(descriptor, "wb") as handle:
            if hasattr(os, "fchmod"):
                os.fchmod(handle.fileno(), mode)
            handle.write(content)
    except BaseException:
        copy.unlink(missing_ok=True)
        raise
    return True
