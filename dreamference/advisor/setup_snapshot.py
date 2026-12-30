"""What a setup may change on this box, recorded before it starts so that a failed one can undo it."""

import os
from dataclasses import dataclass, replace
from pathlib import Path
from typing import Final

from dreamference.advisor.link_binding import LINK_FILES
from dreamference.advisor.state import STATE_NAME, AdvisorState
from dreamference.advisor.system import HostSystem

UNREADABLE: Final = (
    "{name} of the installed Advisor cannot be read ({reason}); make it readable, "
    "or remove the Advisor first with: ragon-admin advisor remove"
)


@dataclass
class SetupSnapshot:
    """The state file, the pairing's link files and the boot target as they were."""

    root: Path
    state: AdvisorState
    files: dict[str, bytes | None]
    target: str | None

    @classmethod
    def take(cls, root: Path, system: HostSystem | None) -> "SetupSnapshot":
        """Records them; `system` is None when the setup does not switch the boot target.

        Raises:
            RuntimeError: A file of an installed Advisor cannot be read, so it could not be put back.
        """
        state = AdvisorState.read(root)
        kept = (*LINK_FILES, STATE_NAME) if state.installed else (STATE_NAME,)
        files = {
            name: cls._read(root / name, state.installed) if name in kept else None
            for name in (*LINK_FILES, STATE_NAME)
        }
        return cls(root, state, files, system.default_target() if system else None)

    @staticmethod
    def _read(path: Path, installed: bool) -> bytes | None:
        try:
            return path.read_bytes() if path.is_file() else None
        except OSError as error:
            if installed:
                raise RuntimeError(
                    UNREADABLE.format(name=path.name, reason=error.strerror)
                ) from error
            return None

    @staticmethod
    def _staged(path: Path) -> Path:
        """Where `write_private` has the new bytes of `path` until they replace it."""
        return path.with_name(f".{path.name}.tmp")

    @classmethod
    def staged(cls, root: Path) -> list[Path]:
        """The files that a killed `write_private` left in `root`; one can hold the link's key."""
        paths = [cls._staged(root / name) for name in (*LINK_FILES, STATE_NAME)]
        return [path for path in paths if path.is_symlink() or path.exists()]

    @classmethod
    def remove_link_files(cls, root: Path) -> None:
        """Removes the pairing's link files and what a killed write left. The caller has the lock."""
        for path in (*(root / name for name in LINK_FILES), *cls.staged(root)):
            path.unlink(missing_ok=True)

    @staticmethod
    def write_private(path: Path, data: bytes) -> None:
        """Replaces `path` with an owner-only file that never existed with wider permissions.

        The bytes go to a file beside it first, so a write that fails leaves the old one whole.
        """
        tmp = SetupSnapshot._staged(path)
        tmp.unlink(missing_ok=True)
        fd = os.open(tmp, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
        try:
            with os.fdopen(fd, "wb") as handle:
                handle.write(data)
            tmp.replace(path)
        except BaseException:
            tmp.unlink(missing_ok=True)
            raise

    def restore_files(self, stopped: AdvisorState) -> None:
        """Puts the state and link files back; one that did not exist is removed.

        A setup that was killed left a half on record, but none that serves, so that half goes: it
        would keep the services off.

        Args:
            stopped: The record of the setup that failed. What it stopped, and what is still
                stopping, is written with the state, so that an undo which is cut off after this has
                it on record.
        """
        state = replace(self.state, services_off=stopped.services_off, stopping=stopped.stopping)
        if not state.installed:
            state.forget_setup()
        for path in self.staged(self.root):
            path.unlink(missing_ok=True)
        for name, data in self.files.items():
            if name == STATE_NAME and state != self.state:
                state.write(self.root)
            elif data is None:
                (self.root / name).unlink(missing_ok=True)
            else:
                self.write_private(self.root / name, data)

    def restore_target(self, system: HostSystem) -> None:
        """Puts the boot target back; if that fails, records it so that `remove` can still do it."""
        if self.target is None:
            return
        try:
            if system.default_target() != self.target:
                system.set_default_target(self.target)
        except Exception:
            state = AdvisorState.read(self.root)
            state.previous_target = self.target
            state.write(self.root)
            raise
