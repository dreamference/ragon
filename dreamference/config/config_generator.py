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

from dreamference.config.config_file_storage_manager import ConfigFileStorageManager
from dreamference.config.config_path_resolver import ConfigPathResolver
from dreamference.config.dreamference_config import DEFAULT_AGENT_RUNNER, NETWORK_KEYS

# The key of the access token; a new file that holds it is readable by its owner only.
TOKEN_KEY: Final[str] = "hf_token"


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
        ValueError: An existing file cannot be read.
    """
    target = Path(target_path)
    here = dict(given or {})
    user = {key: here.pop(key) for key in NETWORK_KEYS & here.keys()} if repository_file else {}
    plans = [(target, here)]
    if user:
        plans.append((ConfigPathResolver.user_path(), user))
    existing = [_read(path) for path, _ in plans]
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


def _write(path: Path, settings: dict[str, Any], found: dict[str, Any] | None) -> None:
    """Puts `settings` into the file, saying what happened to one that was there."""
    if found is None:
        new = not path.exists()
        ConfigFileStorageManager.save_config_dict(
            path, {"agent_runner": DEFAULT_AGENT_RUNNER, **settings}
        )
        if new and TOKEN_KEY in settings:
            path.chmod(0o600)
        return
    changed = sorted(key for key, value in settings.items() if found.get(key) != value)
    if not changed:
        sys.stdout.write(f"📝 {path} exists and was kept as it is.\n")
        return
    copy = _copy_beside(path)
    ConfigFileStorageManager.save_config_dict(path, settings)
    keys = ", ".join(changed)
    sys.stdout.write(f"📝 Changed {keys} in {path}; the file as it was is in {copy}\n")


def _copy_beside(path: Path) -> Path:
    """Copies the file to the first free `<name>.bak`, `<name>.bak.1`, …, with the same rights.

    An earlier copy is never written over.
    """
    content = path.read_bytes()
    mode = path.stat().st_mode & 0o777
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
