"""The tar stream of a job's `--out` files, unpacked where a file's mode or time may be refused."""

import contextlib
import tarfile
from typing import TYPE_CHECKING

if TYPE_CHECKING:
    from _typeshed import StrOrBytesPath


class NodeReceivedTar(tarfile.TarFile):
    """Unpacks content strictly; a folder that refuses a file's mode or time loses only those."""

    def chmod(self, tarinfo: tarfile.TarInfo, targetpath: "StrOrBytesPath") -> None:
        """Set the mode where the file system lets us."""
        with contextlib.suppress(tarfile.ExtractError):
            super().chmod(tarinfo, targetpath)

    def utime(self, tarinfo: tarfile.TarInfo, targetpath: "StrOrBytesPath") -> None:
        """Set the time where the file system lets us."""
        with contextlib.suppress(tarfile.ExtractError):
            super().utime(tarinfo, targetpath)
