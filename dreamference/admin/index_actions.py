"""The node side of Admin mode's Indexes page (spec §7.15, RQ-48.1).

Handles `index.status`, `index.pause`, `index.resume`, `index.budget` and the folderless `index`.

Only places the node already knows are read: the code-index cache, the local file index's
collections under `$CODEX_HOME/docs/` and the workspaces a user's own index run recorded. Nothing
scans an arbitrary directory, and nothing defaults to the working directory.
"""

from __future__ import annotations

import json
import os
import shutil
import subprocess
from collections.abc import Mapping
from pathlib import Path
from typing import Any, Final

from dreamference.config.config_file_storage_manager import ConfigFileStorageManager

MIN_MEMORY_MB: Final[int] = 256
MAX_MEMORY_MB: Final[int] = 65536
DEFAULT_MEMORY_MB: Final[int] = 8192
BUDGET_KEY: Final[str] = "code_index_memory_ceiling_mb"
STATE_FILE: Final[str] = "admin-indexes.json"
CODE_CACHE: Final[str] = "ragon-code"

TEXT: Final[dict[str, str]] = {
    "paused": "Indexing is paused on this node.",
    "night": "A Night Shift run is in progress; indexing waits for it.",
    "nothing": "Nothing is indexed on this node yet.",
    "bad_memory": "The memory budget must be a whole number from 256 to 65536 MB.",
    "budget": "Memory budget set to {memory} MB.",
    "pause": "Indexing paused.",
    "resume": "Indexing resumed.",
    "reindexed": "Re-indexed {count} indexed source(s).",
}


class IndexActions:
    """Result functions of the index actions; each takes the request's inputs."""

    # ---- where things live -----------------------------------------------------------------

    @staticmethod
    def home() -> Path:
        """The user's home directory."""
        return Path.home()

    @classmethod
    def config_path(cls) -> Path:
        """The user's config file, where the budget lives."""
        return cls.home() / ".config" / "dreamference" / "config.toml"

    @classmethod
    def state_path(cls) -> Path:
        """The node's indexing state file (never inside a repository)."""
        return cls.home() / ".local" / "state" / "dreamference" / STATE_FILE

    @classmethod
    def codex_home(cls) -> Path:
        """`$CODEX_HOME`, or `~/.ragon`."""
        return Path(os.environ.get("CODEX_HOME") or cls.home() / ".ragon")

    @classmethod
    def read_state(cls) -> dict[str, Any]:
        """The state file as a dict; a missing or damaged one reads as empty."""
        try:
            data = json.loads(cls.state_path().read_text(encoding="utf-8"))
        except (OSError, ValueError):
            return {}
        return data if isinstance(data, dict) else {}

    @classmethod
    def write_state(cls, state: Mapping[str, Any]) -> None:
        """Writes the state file atomically."""
        path = cls.state_path()
        path.parent.mkdir(parents=True, exist_ok=True)
        tmp = path.with_suffix(".tmp")
        tmp.write_text(json.dumps(state), encoding="utf-8")
        tmp.replace(path)

    @classmethod
    def paused(cls) -> bool:
        """Whether indexing is paused on this node."""
        return cls.read_state().get("paused") is True

    @classmethod
    def memory_mb(cls) -> int:
        """The memory ceiling from the user's config; the default when unset or out of range."""
        try:
            value = ConfigFileStorageManager.load_config_dict(cls.config_path()).get(BUDGET_KEY)
        except Exception:  # noqa: BLE001 - an unreadable file reads as the default
            return DEFAULT_MEMORY_MB
        if (
            isinstance(value, int)
            and not isinstance(value, bool)
            and MIN_MEMORY_MB <= value <= MAX_MEMORY_MB
        ):
            return value
        return DEFAULT_MEMORY_MB

    # ---- the indexed targets ---------------------------------------------------------------

    @classmethod
    def tree_size(cls, path: Path) -> int:
        """Bytes of the regular files under `path` (links are not followed)."""
        if path.is_symlink():
            return 0
        if path.is_file():
            return path.stat().st_size
        total = 0
        for root, _dirs, files in os.walk(path, followlinks=False):
            total += sum(cls._file_size(Path(root, name)) for name in files)
        return total

    @staticmethod
    def _file_size(item: Path) -> int:
        try:
            return 0 if item.is_symlink() else item.stat().st_size
        except OSError:
            return 0

    @classmethod
    def workspaces(cls) -> list[Path]:
        """Workspaces the user's own index runs recorded, that still exist."""
        recorded = cls.read_state().get("workspaces", [])
        found = [
            Path(item) for item in recorded if isinstance(item, str) and Path(item).is_absolute()
        ]
        return [path for path in found if path.is_dir() and not path.is_symlink()]

    @classmethod
    def docs_collections(cls) -> list[Path]:
        """The local file index's collection files under `$CODEX_HOME/docs/`."""
        base = cls.codex_home() / "docs"
        if not base.is_dir():
            return []
        return sorted(item for item in base.iterdir() if item.is_file() and not item.is_symlink())

    @classmethod
    def sources(cls) -> list[tuple[str, Path]]:
        """The named index stores of this node: `(label, path)`."""
        found: list[tuple[str, Path]] = []
        cache = cls.home() / ".cache" / "dreamference" / CODE_CACHE
        if cache.is_dir():
            found.append(("Code index", cache))
        found += [(f"Documents: {item.stem}", item) for item in cls.docs_collections()]
        found += [
            (f"Workspace: {path.name}", path / ".dreamference")
            for path in cls.workspaces()
            if (path / ".dreamference").is_dir()
        ]
        return found

    # ---- the handlers ----------------------------------------------------------------------

    @classmethod
    def status(cls, _inputs: Mapping[str, Any]) -> dict[str, Any]:
        """`index.status`: sizes of the node's stores, the budget and the paused flag."""
        indexes = [{"name": name, "sizeBytes": cls.tree_size(path)} for name, path in cls.sources()]
        return {
            "summary": "",
            "fields": {"indexes": indexes, "memoryMb": cls.memory_mb(), "paused": cls.paused()},
        }

    @classmethod
    def _set_paused(cls, value: bool) -> dict[str, Any]:
        state = cls.read_state()
        state["paused"] = value
        cls.write_state(state)
        return {"summary": TEXT["pause" if value else "resume"], "fields": {"paused": value}}

    @classmethod
    def pause(cls, _inputs: Mapping[str, Any]) -> dict[str, Any]:
        """`index.pause`."""
        return cls._set_paused(True)

    @classmethod
    def resume(cls, _inputs: Mapping[str, Any]) -> dict[str, Any]:
        """`index.resume`."""
        return cls._set_paused(False)

    @classmethod
    def budget(cls, inputs: Mapping[str, Any]) -> dict[str, Any]:
        """`index.budget`: saves the memory ceiling to the user's config."""
        memory = inputs.get("memory")
        if (
            isinstance(memory, bool)
            or not isinstance(memory, int)
            or not MIN_MEMORY_MB <= memory <= MAX_MEMORY_MB
        ):
            return {"ok": False, "summary": TEXT["bad_memory"], "fields": {}}
        ConfigFileStorageManager.save_config_dict(cls.config_path(), {BUDGET_KEY: memory})
        return {"summary": TEXT["budget"].format(memory=memory), "fields": {"memoryMb": memory}}

    @classmethod
    def night_active(cls) -> bool:
        """Whether a Night Shift run holds its lock."""
        from dreamference.night_shift.night_shift_queue import NightShiftQueue

        return bool(NightShiftQueue.runner_active())

    @classmethod
    def reindex_one(cls, path: Path, force: bool) -> None:
        """Re-indexes one user-owned workspace (the seam the tests replace)."""
        from dreamference.context_engine import ContextEngine

        ContextEngine(workspace_root=str(path)).index_workspace(force_reindex=force)

    @classmethod
    def reindex_docs(cls) -> int:
        """Rebuilds each local file index collection through `ragon-docs reindex`; returns the count."""
        binary = shutil.which("ragon-docs")
        if binary is None:
            return 0
        done = 0
        for item in cls.docs_collections():
            result = subprocess.run(
                [binary, "reindex", item.stem], check=False, capture_output=True, timeout=3600
            )
            done += result.returncode == 0
        return done

    @classmethod
    def index(cls, inputs: Mapping[str, Any]) -> dict[str, Any]:
        """`index`: re-indexes. Without `dir` only the node's recorded targets; never the cwd."""
        if cls.paused():
            return {"ok": False, "summary": TEXT["paused"], "fields": {}}
        if cls.night_active():
            return {"ok": False, "summary": TEXT["night"], "fields": {}}
        force = inputs.get("force") is True
        directory = inputs.get("dir")
        targets = [
            path for path in cls.workspaces() if not directory or str(path) == str(directory)
        ]
        count = cls.reindex_docs() if not directory else 0
        if not targets and not count:
            return {"ok": False, "summary": TEXT["nothing"], "fields": {}}
        for path in targets:
            cls.reindex_one(path, force)
        return {"summary": TEXT["reindexed"].format(count=len(targets) + count), "fields": {}}

    @classmethod
    def handlers(cls) -> dict[str, Any]:
        """The action id to result function table the runner adds to its own."""
        return {
            "index.status": cls.status,
            "index.pause": cls.pause,
            "index.resume": cls.resume,
            "index.budget": cls.budget,
            "index": cls.index,
        }
