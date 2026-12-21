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
        self.live: dict[str, tuple[Space, os.stat_result]] = {}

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
            identity = folder.lstat()
        except OSError:
            return None
        try:
            work, home = folder / "work", folder / "home"
            work.mkdir(mode=0o700)
            home.mkdir(mode=0o700)
        except OSError:
            self.remove_owned_folder(folder, identity)
            return None
        space = Space(task_id, folder, work, home, "ragon-task-" + task_id)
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
                if sys.version_info >= (3, 12):
                    shutil.rmtree(folder, onexc=cls._clear_readonly)
                else:
                    shutil.rmtree(
                        folder,
                        onerror=lambda func, target, info: cls._clear_readonly(
                            func, target, info[1]
                        ),
                    )

    def release(self, space: Space) -> None:
        """Remove the space's folders and its namespace."""
        record = self.live.get(space.task_id)
        if record is None or record[0] is not space:
            return
        del self.live[space.task_id]
        self.drop_namespace(space.netns)
        self.remove_owned_folder(self.root / space.task_id, record[1])
