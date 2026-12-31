"""The forge's storage budget (specs/DREAMFERENCE_RAGON_FORGEJO.md §5.2).

On the forge of record the forge keeps to 10 GB in all: repositories and indexes (an alarm at
1 GB), job logs and artefacts (expiring after 7 days, by Forgejo), and one local backup set (its
copy lives on one other node, or in the chosen folder). When the node's free space drops below its
floor plus 10 GB (150 GB, or 175 GB while a SWE-bench night runs), the forge prunes artefacts
first, then logs, then local dumps, oldest first, and says so. Repositories and the newest backup
set are never pruned.
"""

import shutil
import subprocess
import time
from collections.abc import Iterator
from contextlib import ExitStack, contextmanager
from pathlib import Path
from typing import Final

from dreamference.config.file_lock import FileLock
from dreamference.forge.forge_settings import (
    BUDGET_GB,
    PRUNE_MARGIN_GB,
    REPOSITORY_ALARM_GB,
    ForgeSettings,
)

GB: Final[int] = 1000**3
# What may be pruned, in order, relative to the data folder (the container's /var/lib/gitea).
PRUNABLE: Final[tuple] = ("data/actions_artifacts", "data/actions_log", "log", "dumps")
# Keep the existing grace period before reclaiming files left in staging.
DUMP_STAGING: Final[str] = "dumps"
DUMP_ACTIVE_S: Final[int] = 3600
# Data folders set aside beside the live one, by a restore or a move. The forge never deletes them.
SET_ASIDE: Final[str] = "data.*"


class ForgeStorage:
    """Measures and prunes."""

    @classmethod
    def size(cls, path: Path) -> int:
        """Measure a file's or a folder's size.

        Args:
            path: A file or folder.

        Returns:
            int: Its size in bytes (0 when missing).
        """
        if path.is_file():
            return path.stat().st_size
        total = 0
        for item in path.rglob("*") if path.is_dir() else []:
            try:
                if item.is_file() and not item.is_symlink():
                    total += item.stat().st_size
            except OSError:
                continue
        return total

    @classmethod
    def usage(cls) -> dict[str, int]:
        """Measure what the forge uses on the disk, by kind.

        Returns:
            dict[str, int]: Bytes used by `repositories`, `logs_artefacts`, `dumps`, `other`
            (the database, indexes, the work clones) and `total`.
        """
        data = ForgeSettings.data_dir()
        share = ForgeSettings.share_dir()
        repositories = cls.size(data / "git")
        logs = sum(cls.size(data / part) for part in PRUNABLE[:3])
        dumps = cls.size(data / "dumps") + cls.size(share / "dumps")
        total = cls.size(share) - cls.size(share / "backups")
        return {
            "repositories": repositories,
            "logs_artefacts": logs,
            "dumps": dumps,
            "other": max(0, total - repositories - logs - dumps),
            "total": total,
        }

    @classmethod
    def set_aside(cls) -> str:
        """Name the set-aside data folders and their sizes, for the person to remove.

        Returns:
            str: One sentence with each folder and its size; empty when there is none.
        """
        folders = sorted(p for p in ForgeSettings.data_dir().parent.glob(SET_ASIDE) if p.is_dir())
        if not folders:
            return ""
        named = ", ".join(f"{folder} ({cls.size(folder) / GB:.2f} GB)" for folder in folders)
        return (
            f"Set-aside forge data, which the forge never deletes: {named}. Remove by hand what "
            "you no longer need, not while a restore is unfinished."
        )

    @classmethod
    def night_running(cls) -> bool:
        """Tell whether a SWE-bench night holds this node.

        Returns:
            bool: Whether a SWE-bench night holds this node (a `ragon-swe-*` unit is active).
        """
        try:
            result = subprocess.run(
                [
                    "systemctl",
                    "--user",
                    "list-units",
                    "--state=active",
                    "--no-legend",
                    "--plain",
                    "ragon-swe-*",
                ],
                capture_output=True,
                text=True,
                timeout=10,
                check=False,
            )
        except (OSError, subprocess.SubprocessError):
            return False
        return bool(result.stdout.strip())

    @classmethod
    def free_gb(cls) -> float:
        """Measure the free space where the forge's data lives.

        Returns:
            float: Free space where the forge's data lives, in GB.
        """
        path = ForgeSettings.share_dir()
        while not path.exists():
            path = path.parent
        return shutil.disk_usage(path).free / GB

    @staticmethod
    @contextmanager
    def dump_lock(*, wait: bool = True) -> Iterator[None]:
        """Serialize local dump staging and publication with deletion of dump candidates."""
        directory = ForgeSettings.secrets_dir()
        directory.mkdir(mode=0o700, parents=True, exist_ok=True)
        with (directory / "dump-prune.lock").open("a+b") as handle:
            FileLock.lock(handle, wait=wait)
            yield

    @classmethod
    @contextmanager
    def _prune_candidates(cls) -> Iterator[list[Path]]:
        with ExitStack() as guard:
            try:
                guard.enter_context(cls.dump_lock(wait=False))
            except OSError:
                yield cls.candidates(include_dumps=False)
            else:
                yield cls.candidates()

    @classmethod
    def candidates(cls, *, include_dumps: bool = True) -> list[Path]:
        """List what may be pruned, in pruning order.

        Args:
            include_dumps: Include local staging files and backup sets.

        Returns:
            list[Path]: Prunable files and whole backup sets, in pruning order: by kind (artefacts,
            logs, dumps), then oldest first.
        """
        found: list[Path] = []
        recent = time.time() - DUMP_ACTIVE_S
        for part in PRUNABLE if include_dumps else PRUNABLE[:-1]:
            folder = ForgeSettings.data_dir() / part
            files = (
                [item for item in folder.rglob("*") if item.is_file()] if folder.is_dir() else []
            )
            if part == DUMP_STAGING:
                files = [item for item in files if cls.modified(item) < recent]
            found += sorted(files, key=cls.modified)
        dumps = ForgeSettings.share_dir() / "dumps"
        if include_dumps and dumps.is_dir():
            found += sorted(cls._old_dumps(dumps), key=cls.modified)
        return found

    @classmethod
    def _old_dumps(cls, dumps: Path) -> list[Path]:
        """List what the newest whole backup set makes superfluous, and files of no set.

        Args:
            dumps: The folder of this node's own sets.

        Returns:
            list[Path]: Loose files, and complete sets older than the newest complete one.
        """
        from dreamference.forge.forge_backup import SET_NAME, ForgeBackup

        sets = [item for item in dumps.iterdir() if item.is_dir() and SET_NAME.fullmatch(item.name)]
        complete = [item for item in sets if ForgeBackup.is_complete(item)]
        newest = max((item.name for item in complete), default="")
        loose = [
            item
            for item in dumps.rglob("*")
            if item.is_file() and not any(folder in item.parents for folder in sets)
        ]
        return [*loose, *(item for item in complete if item.name < newest)]

    @classmethod
    def modified(cls, item: Path) -> float:
        """When a file was last written, for the pruning order.

        Args:
            item: A prunable file.

        Returns:
            float: Its modification time; 0 when it is gone already (Forgejo rotates its own).
        """
        try:
            return item.stat().st_mtime
        except OSError:
            return 0.0

    @classmethod
    def prune(cls, free_gb: float | None = None, night: bool | None = None) -> list[str]:
        """Prune until the node is back above its floor plus the margin, or nothing is left.

        Args:
            free_gb: The free space now (measured when None).
            night: Whether a night runs (asked when None).

        Returns:
            list[str]: What was done, one line each; empty when nothing was needed.
        """
        free = cls.free_gb() if free_gb is None else free_gb
        floor = ForgeSettings.disk_floor_gb(cls.night_running() if night is None else night)
        wanted = floor + PRUNE_MARGIN_GB
        if free >= wanted:
            return []
        lines = [
            f"⚠️  {free:.1f} GB free, below the floor of {floor:.0f} GB plus {PRUNE_MARGIN_GB:.0f} GB: pruning."
        ]
        with cls._prune_candidates() as candidates:
            removed = cls._reclaim(candidates, wanted - free)
        free += removed / GB
        lines.append(f"🧹 Removed {removed / GB:.2f} GB of artefacts, logs and local dumps.")
        if free < wanted:
            kept = cls.set_aside()
            lines.append(
                "❌ Still below the floor. The newest backup is kept. Free space on this node."
                f"{' ' + kept if kept else ''}"
            )
        return lines

    @classmethod
    def _reclaim(cls, candidates: list[Path], needed_gb: float) -> int:
        removed = 0
        for item in candidates:
            if removed / GB >= needed_gb:
                break
            try:
                size = cls.size(item)
                if item.is_dir():
                    shutil.rmtree(item)
                else:
                    item.unlink()
            except OSError:
                continue
            removed += size
        return removed

    @classmethod
    def warnings(cls, usage: dict[str, int]) -> list[str]:
        """Check the usage against the storage budget and the repository alarm.

        Args:
            usage: `usage()`'s figures.

        Returns:
            list[str]: The budget's warnings.
        """
        found = []
        if usage["repositories"] > REPOSITORY_ALARM_GB * GB:
            found.append(
                f"repositories use {usage['repositories'] / GB:.1f} GB, above the {REPOSITORY_ALARM_GB:.0f} GB alarm"
            )
        if usage["total"] > BUDGET_GB * GB:
            found.append(
                f"the forge uses {usage['total'] / GB:.1f} GB, above its {BUDGET_GB:.0f} GB budget"
            )
        return found
