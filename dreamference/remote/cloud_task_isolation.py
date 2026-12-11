"""The node's jobs root and the isolated spaces made in it (RS-1)."""

import contextlib
import os
import shutil
import stat
import sys
from collections.abc import Callable
from pathlib import Path

from dreamference.remote.cloud_task_rules import ID_RE, WINDOWS
from dreamference.remote.cloud_task_space import Space


class Isolation:
    """The node's jobs root and the spaces made in it."""

    def __init__(
        self,
        root: str,
        make_namespace: Callable[[str], bool],
        drop_namespace: Callable[[str], None],
    ) -> None:
        """Set up.

        Args:
            root: The node's jobs folder (made 0700 when absent; a symlink or a foreign owner is refused).
            make_namespace: Makes a network namespace by name; False when it could not.
            drop_namespace: Removes one.
        """
        self.root = Path(root)
        self.make_namespace = make_namespace
        self.drop_namespace = drop_namespace
        self.live: dict[str, Space] = {}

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
        """A fresh space for the task; None for a bad id, an id in use, or a namespace that failed."""
        if not isinstance(task_id, str) or not ID_RE.fullmatch(task_id) or task_id in self.live:
            return None
        if not self.prepare_root():
            return None
        folder = self.root / task_id
        try:
            folder.mkdir(mode=0o700)  # never exist_ok: a task id is used once
        except OSError:
            return None
        try:
            work, home = folder / "work", folder / "home"
            work.mkdir(mode=0o700)
            home.mkdir(mode=0o700)
        except OSError:
            shutil.rmtree(folder, ignore_errors=True)
            return None
        space = Space(task_id, folder, work, home, "ragon-task-" + task_id)
        if not self.make_namespace(space.netns):
            shutil.rmtree(folder, ignore_errors=True)
            return None
        self.live[task_id] = space
        return space

    def release(self, space: Space) -> None:
        """Remove the space's folders and its namespace."""
        if self.live.get(space.task_id) is not space:
            return
        self.drop_namespace(space.netns)
        shutil.rmtree(space.root, ignore_errors=True)
        del self.live[space.task_id]
