"""The node's jobs root and the isolated spaces made in it (RS-1)."""

import contextlib
import os
import stat
import sys
from collections.abc import Callable
from pathlib import Path
from typing import Final

from dreamference.remote.cloud_task_rules import ID_RE, WINDOWS
from dreamference.remote.cloud_task_space import Space
from dreamference.remote.cloud_task_worker import TaskWorker
from dreamference.remove_tree import remove_tree

CONTAINER: Final[str] = "ragon-task-"  # and the task's id


class Isolation:
    """The node's jobs root and the spaces made in it."""

    def __init__(
        self,
        root: str,
        make_namespace: Callable[[str], bool],
        drop_namespace: Callable[[str], bool | None],
    ) -> None:
        """Set up.

        Args:
            root: The node's jobs folder (made 0700 when absent; a symlink or a foreign owner is refused).
            make_namespace: Opens the task's isolation by name (on Linux its container's relay); False when it
                could not.
            drop_namespace: Ends it, with the container of that name; False when it may still run.
        """
        self.root = Path(root)
        self.make_namespace = make_namespace
        self.drop_namespace = drop_namespace
        self.live: dict[str, tuple[Space, os.stat_result]] = {}
        self.ended: set[str] = set()

    def prepare_root(self) -> bool:
        """Make the root when missing and check it is a real folder this user owns, not shared."""
        with contextlib.suppress(FileExistsError):
            self.root.mkdir(parents=True, mode=0o700)
        try:
            info = self.root.lstat()
        except OSError:
            return False
        owned = getattr(info, "st_uid", 0) == (os.getuid() if hasattr(os, "getuid") else 0)
        private = sys.platform == WINDOWS or not info.st_mode & (stat.S_IRWXG | stat.S_IRWXO)
        return stat.S_ISDIR(info.st_mode) and owned and private

    def create(self, task_id: str) -> Space | None:
        """A fresh space for the task; None for a bad id, an id in use, or isolation that failed."""
        if not isinstance(task_id, str) or not ID_RE.fullmatch(task_id) or task_id in self.live:
            return None
        if not self.prepare_root():
            return None
        folder = self.root / task_id
        try:
            folder.mkdir(mode=0o700)  # never exist_ok: a task id is used once
            identity = folder.lstat()
        except OSError:
            return None
        try:
            work, home = folder / "work", folder / "home"
            work.mkdir(mode=0o700)
            home.mkdir(mode=0o700)
            canonical = Path(os.path.realpath(folder, strict=True))
            seatbelt_roots = (
                (canonical / "work", work.lstat()),
                (canonical / "home", home.lstat()),
            )
        except OSError:
            self.remove_owned_folder(folder, identity)
            return None
        space = Space(task_id, folder, work, home, CONTAINER + task_id, seatbelt_roots)
        if not self.make_namespace(space.netns):
            self.remove_owned_folder(folder, identity)
            return None
        self.live[task_id] = space, identity
        return space

    @staticmethod
    def _clear_readonly(
        func: Callable[[str], object],
        target: str,
        exc: BaseException,
    ) -> None:
        if (
            sys.platform == WINDOWS
            and isinstance(exc, PermissionError)
            and not Path(target).is_symlink()
        ):
            Path(target).chmod(stat.S_IWRITE)
            func(target)
            return
        raise exc

    @classmethod
    def remove_owned_folder(cls, folder: Path, identity: os.stat_result) -> None:
        """Remove a task directory only while its filesystem identity still matches."""
        with contextlib.suppress(FileNotFoundError):
            if os.path.samestat(folder.lstat(), identity):
                cls._open_folders(folder)
                remove_tree(folder, cls._clear_readonly)

    @staticmethod
    def _open_folders(folder: Path) -> None:
        """Make every folder in the tree this user's to empty: a task may have closed its own."""
        if sys.platform == WINDOWS:
            return
        for path, names, _ in os.walk(folder):  # top down: a folder is opened before it is read
            for name in names:
                inner = Path(path, name)
                if not inner.is_symlink():
                    inner.chmod(stat.S_IRWXU)

    def end(self, space: Space) -> bool:
        """End the space's isolation, with its container, and keep its folders.

        Returns:
            bool: False when the container may still run; the next call tries again.
        """
        record = self.live.get(space.task_id)
        if record is None or record[0] is not space or space.task_id in self.ended:
            return True
        if self.drop_namespace(space.netns) is False:
            return False
        self.ended.add(space.task_id)
        return True

    def clear(self, task_id: str) -> bool:
        """Remove the folders a worker that is gone left of a task; True when none is left.

        Only after its container has ended, which could write in them.
        """
        if not ID_RE.fullmatch(task_id):
            return False
        if not self.root.exists():
            return True
        if not self.prepare_root():
            return False
        relays = self.root.glob(TaskWorker.relay_prefix(CONTAINER + task_id) + "*")
        try:
            for folder in (self.root / task_id, *relays):
                with contextlib.suppress(FileNotFoundError):
                    self.remove_owned_folder(folder, folder.lstat())
        except OSError:
            return False
        return True

    def release(self, space: Space) -> None:
        """End the space's isolation and remove its folders, which stay while its container may run."""
        record = self.live.get(space.task_id)
        if record is None or record[0] is not space:
            return
        ended = True
        try:
            ended = self.end(space)
        finally:
            del self.live[space.task_id]
            self.ended.discard(space.task_id)
        if not ended:
            return  # the node's next pass tries again (`CloudJobConsumer.recover`)
        folder = self.root / space.task_id
        self.remove_owned_folder(folder, record[1])
