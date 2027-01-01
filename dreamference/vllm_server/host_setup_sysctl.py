"""The Linux sysctl adapter for reversible host setup."""

import os
import stat
from pathlib import Path
from typing import Final

from dreamference.vllm_server.host_setup_store import (
    HostSetupStore,
    replace_text,
    sync_directory,
)
from dreamference.vllm_server.setup_record import SetupValue, valid_boot_id
from dreamference.vllm_server.setup_target import SetupTarget

_ASSIGN: Final = "="


def read_boot_id(proc: Path) -> str | None:
    """Read the kernel boot ID, or disable reboot recovery if it is unavailable."""
    try:
        boot_id = (proc / "kernel/random/boot_id").read_text(encoding="utf-8").strip()
    except (OSError, UnicodeError):
        return None
    return boot_id if valid_boot_id(boot_id) else None


class HostSetupSysctl:
    """Expose fixed runtime and drop-in targets for a single integer sysctl."""

    def __init__(
        self, name: str, floor: int, proc: Path, dropins: Path, store: HostSetupStore
    ) -> None:
        """Bind the allowlisted sysctl to its runtime and persistent paths."""
        self.name = name
        self.floor = floor
        self.runtime = proc.joinpath(*name.split("."))
        self.dropin = dropins / f"99-ragon-node-{name}.conf"
        self.text = f"{name}={floor}\n"
        self.store = store

    def targets(self) -> dict[str, SetupTarget]:
        """Run the kernel write before persistence, and restore in the reverse order."""
        return {
            self.name: SetupTarget(
                self._read_runtime,
                self._write_runtime,
                self._valid_runtime_inverse,
                self._propose_runtime,
                "live Linux kernel",
                missing_ok=True,
                persistent_target=f"{self.name} drop-in",
            ),
            f"{self.name} drop-in": SetupTarget(
                self._read_dropin,
                self._write_dropin,
                self._valid_dropin_inverse,
                self._propose_dropin,
                str(self.dropin),
            ),
        }

    def _read_runtime(self) -> int:
        return int(self.runtime.read_text(encoding="utf-8").strip())

    @staticmethod
    def _valid_runtime(value: SetupValue) -> bool:
        return type(value) is int and value >= 0

    @staticmethod
    def _valid_runtime_inverse(before: SetupValue, after: SetupValue) -> bool:
        return type(before) is int and type(after) is int and 0 <= before < after

    def _write_runtime(self, value: SetupValue) -> None:
        if not self._valid_runtime(value):
            raise ValueError(f"invalid value for {self.name}")
        self.runtime.write_text(f"{value}\n", encoding="utf-8")

    def _read_dropin(self) -> str | None:
        self.store.trusted_directory(self.dropin.parent)
        try:
            fd = os.open(self.dropin, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
        except FileNotFoundError:
            return None
        with os.fdopen(fd, encoding="utf-8", newline="") as handle:
            info = os.fstat(handle.fileno())
            if (
                not stat.S_ISREG(info.st_mode)
                or info.st_uid != self.store.owner
                or info.st_mode & 0o022
                or info.st_nlink != 1
            ):
                raise ValueError(f"unprotected drop-in: {self.dropin}")
            return handle.read()

    def _valid_dropin_inverse(self, before: SetupValue, after: SetupValue) -> bool:
        # This adapter only creates a drop-in, and only for its fixed sysctl.
        if before is not None or not isinstance(after, str):
            return False
        key, equals, setting = after.partition(_ASSIGN)
        return (
            key == self.name
            and equals == _ASSIGN
            and setting.endswith("\n")
            and setting[:-1].isascii()
            and setting[:-1].isdecimal()
        )

    def _write_dropin(self, value: SetupValue) -> None:
        if value is None:
            self.dropin.unlink()
            sync_directory(self.dropin.parent)
            return
        if value != self.text or self._read_runtime() != self.floor:
            raise ValueError(f"{self.name} changed before its drop-in could be written")
        replace_text(self.dropin, self.text, mode=0o644)

    def _propose_runtime(self, current: SetupValue) -> tuple[SetupValue, str]:
        if not isinstance(current, int) or current >= self.floor:
            return current, ""
        try:
            dropin = self._read_dropin()
        except (OSError, ValueError) as error:
            return current, str(error)
        if dropin not in (None, self.text):
            return current, "existing drop-in is managed independently"
        if not os.access(self.runtime, os.W_OK) or not os.access(self.dropin.parent, os.W_OK):
            return current, "the sysctl or its drop-in directory is not writable"
        return self.floor, ""

    def _propose_dropin(self, current: SetupValue) -> tuple[SetupValue, str]:
        if current == self.text:
            return current, ""
        try:
            runtime = self._read_runtime()
            wanted, reason = self._propose_runtime(runtime)
        except FileNotFoundError:
            return current, ""
        except (OSError, ValueError) as error:
            return current, str(error)
        if wanted == runtime:
            return current, reason
        return self.text, ""
