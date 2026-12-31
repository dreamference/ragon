"""Configuration File Serialization & Storage Manager.

This module provides the ConfigFileStorageManager class handling loading and saving
Dreamference configuration dictionaries to TOML, YAML or JSON files.
"""

import contextlib
import functools
import importlib
import json
import os
import sys
from collections.abc import Iterable, Iterator
from pathlib import Path
from types import ModuleType
from typing import Any, Final

from dreamference import toml_reader
from dreamference.config.config_path_resolver import ConfigPathResolver
from dreamference.config.file_lock import FileLock

# A config file with this suffix is read and written as TOML.
TOML_SUFFIX: Final[str] = ".toml"

# The key of the access token; a file that holds it is readable by its owner only.
TOKEN_KEY: Final[str] = "hf_token"

# Beside the user's own settings file: held by whoever changes that file.
USER_LOCK_FILE: Final[str] = ".config.lock"

# A file that is its owner's alone.
PRIVATE_MODE: Final[int] = 0o600


@functools.cache
def optional_module(name: str) -> ModuleType | None:
    """`yaml` or `toml` when installed, else None (the file is then read and written as JSON).

    Imported at the first file of that kind, not at the top: every `ragon-admin` command imports
    this module, and most never read a YAML file (tests/test_cli_startup.py).
    """
    try:
        return importlib.import_module(name)
    except ImportError:
        return None


def _say(text: str) -> None:
    """Writes one line about the config file for the person running Ragon, shown at once."""
    sys.stdout.write(text + "\n")
    sys.stdout.flush()


class ConfigFileStorageManager:
    """Storage manager handling YAML/JSON/TOML parsing, serialization, and disk writing."""

    @classmethod
    def load_config_dict(cls, path: Path) -> dict[str, Any]:
        """Loads configuration key-value dictionary from YAML, JSON, or TOML file.

        Args:
            path (Path): File path to load.

        Returns:
            Dict[str, Any]: Configuration dictionary loaded from file (or empty dict on error/missing).
        """
        if not path.exists():
            return {}
        try:
            return cls.parse_config_file(path)
        except Exception as e:  # noqa: BLE001 - a broken config file falls back to the defaults
            _say(f"⚠️ Error reading Ragon config file ({path}): {e}")
            return {}

    @staticmethod
    def _load_toml(text: str) -> dict[str, Any]:
        """Reads TOML text: TOML 1.1, and the older `toml` package only for text that is not.

        `toml_reader` reads every valid TOML file, as the Rust readers do; the older `toml` package refuses
        some (a mixed-type array anywhere) and misreads others (an escaped quoted key, a string that
        starts with escaped quotes), so it is only the fallback.
        """
        try:
            return toml_reader.loads(text)
        except toml_reader.TOMLDecodeError:
            if (toml := optional_module("toml")) is None:
                raise
            return toml.loads(text)

    @classmethod
    def parse_config_file(cls, path: Path) -> dict[str, Any]:
        """Parses a configuration file, raising when it cannot.

        TOML goes through `toml_reader` (TOML 1.1, what the Rust launcher's parser and the other Python
        readers of the file accept), and a leading byte order mark is skipped: the `toml` package
        (TOML 0.5) refused both a mark and a mixed array, and the whole file then read as empty.

        Args:
            path (Path): File path to parse.

        Returns:
            Dict[str, Any]: The file's contents.
        """
        # `utf-8-sig`: an editor that saves a byte order mark (Notepad does) would otherwise make
        # TOML read the first key as "\ufeffkey", so that setting, often the air-gap level, was
        # silently ignored, and make JSON refuse the whole file.
        return cls.parse_config_text(path.read_text(encoding="utf-8-sig"), path)

    @classmethod
    def parse_config_text(cls, text: str, path: Path) -> dict[str, Any]:
        """Parses the text of a configuration file, raising when it cannot.

        Args:
            text (str): The file's text, without a byte order mark.
            path (Path): The file, whose suffix names the format.

        Returns:
            Dict[str, Any]: The text's settings.
        """
        if path.suffix == TOML_SUFFIX:
            loaded = cls._load_toml(text)
        elif path.suffix in (".yaml", ".yml") and (yaml := optional_module("yaml")):
            loaded = yaml.safe_load(text) or {}
        else:
            loaded = json.loads(text) or {}
        if not isinstance(loaded, dict):
            # A file that is only a list or a word has no settings; every caller reads a mapping.
            raise ValueError("not a table of settings; ignoring it")
        return loaded

    @staticmethod
    def _owner_to_keep(path: Path, there: os.stat_result) -> tuple[int, int] | None:
        """The owner and group that root gives back to another account's token file, else None.

        Replaced, the file would be this account's, and closed to the one it belongs to.

        Raises:
            ValueError: The file belongs to another account and this one is not root.
        """
        if not hasattr(os, "geteuid") or there.st_uid == os.geteuid():
            return None
        if os.geteuid() != 0:
            raise ValueError(
                f"{path} holds the access token and belongs to another account, so nothing was "
                "changed. Run this as its owner."
            )
        return there.st_uid, there.st_gid

    @classmethod
    @contextlib.contextmanager
    def writing(cls, path: Path) -> Iterator[None]:
        """Keeps every other save of the user's own settings file waiting while the block runs.

        For a change that reads the file first, or that may have to put it back. Any other file
        (a repository's) has no lock, so none is left beside it.

        Args:
            path: The file that is changed.
        """
        user = ConfigPathResolver.user_path()
        if path.resolve() != user.resolve():
            yield
            return
        user.parent.mkdir(parents=True, exist_ok=True)
        with FileLock.holding(user.with_name(USER_LOCK_FILE)):
            yield

    @classmethod
    def save_config_dict(cls, path: Path, data: dict[str, Any], owned: Iterable[str] = ()) -> Path:
        """Saves configuration key-value dictionary to YAML, JSON, or TOML file on disk.

        A file that is to hold the access token is its owner's alone from before the token is in it.
        What is written decides that, with what the file holds now, not an earlier look at the file.

        Args:
            path (Path): Target file path.
            data (Dict[str, Any]): Dictionary of configuration options to serialize.
            owned (Iterable[str]): Keys the caller writes whenever they matter, so one missing
                from `data` is removed; every other key already in the file is kept.

        Returns:
            Path: Path object pointing to written file.

        Raises:
            ValueError: The file cannot be read, or it is to hold the token and belongs to another
                account.
        """
        with cls.writing(path):
            return cls._save(path, data, owned)

    @classmethod
    def _save(cls, path: Path, data: dict[str, Any], owned: Iterable[str]) -> Path:
        """`save_config_dict`, with the file's lock held."""
        path.parent.mkdir(parents=True, exist_ok=True)
        # Tables in the file (`[night]`) and the keys only the Rust launcher reads
        # (`ragon_context_window`, …) belong to other readers, not to the flat keys being
        # saved: until recently `main-model set` and `init` silently removed Night Shift's
        # settings by rewriting the file from the flat keys alone, and until recently the
        # launcher's keys and any array of tables.
        if path.is_file():
            # A file that does not parse would read as {} and lose everything below.
            try:
                existing = cls.parse_config_file(path)
            except Exception as e:
                raise ValueError(f"{path} could not be read, so it was not overwritten: {e}") from e
            owned = set(owned)
            kept = {
                key: value
                for key, value in existing.items()
                if key not in data and key not in owned
            }
            data = {**data, **kept}
        # Written beside the file and renamed over it, as the Rust launcher's write_atomically
        # does: a reader never sees a truncated file, and a failed write leaves the old one. A
        # link (a dotfiles folder) is followed, so it stays a link, and the file keeps its mode.
        target = path.resolve()
        staging = target.with_name(f".{target.name}.{os.getpid()}.tmp")
        there = target.stat() if target.is_file() else None
        mode = there.st_mode & 0o7777 if there else None
        private = TOKEN_KEY in data
        owner = cls._owner_to_keep(path, there) if private and there else None
        flags = os.O_WRONLY | os.O_CREAT | os.O_TRUNC
        if private:
            mode = PRIVATE_MODE
            # A leftover of the same name would keep its own rights, so it is not reused.
            staging.unlink(missing_ok=True)
            flags |= os.O_EXCL
        try:
            with open(  # noqa: PTH123 (a descriptor, not a path)
                os.open(staging, flags, PRIVATE_MODE if private else 0o666),
                "w",
                encoding="utf-8",
            ) as f:
                if owner:
                    os.fchown(f.fileno(), *owner)
                if mode is not None and hasattr(os, "fchmod"):
                    os.fchmod(f.fileno(), mode)
                if path.suffix == TOML_SUFFIX and (toml := optional_module("toml")):
                    toml.dump(data, f)
                elif path.suffix in (".yaml", ".yml") and (yaml := optional_module("yaml")):
                    yaml.dump(data, f, default_flow_style=False)
                else:
                    json.dump(data, f, indent=2)
            if mode is not None and not hasattr(os, "fchmod"):
                staging.chmod(mode)
            staging.replace(target)
        except BaseException:
            staging.unlink(missing_ok=True)
            raise
        return path
