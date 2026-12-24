"""The node's own setting for the public page: `~/.config/dreamference/web-public.toml` (PW-52, PW-56).

Written by `ragon-admin web public enable`, read by `ragon web serve` (`ragon-rs/web/src/public_wiring.rs`,
which refuses a file that is not ours, is writable by others, or does not parse). It is the node's, never
the repository's: nothing here reads a checkout. A sibling .resume file holds one start permission.
The service consumes it before binding. An admin may add a `[limits]` table (PUBLIC_WEB §8): the
service checks its numbers, and every rewrite here keeps them.
"""

import os
import re
import stat
import tempfile
from pathlib import Path
from typing import BinaryIO, Final

from dreamference import toml_reader
from dreamference.remote.remote_public_route_error import PublicRouteError
from dreamference.remote.remote_public_web_store import valid_name

try:
    import fcntl
except ImportError:
    fcntl = None  # type: ignore[assignment]

READY: Final[bytes] = b"1"
SETTINGS_FILE: Final[str] = "~/.config/dreamference/web-public.toml"
FILE_MODE: Final[int] = 0o600
MAX_BYTES: Final[int] = 4096
LIMIT_KEY: Final[re.Pattern[str]] = re.compile(r"[a-z_]+")


def replace_private_file(path: Path, text: str) -> None:
    """Replaces `path` (a link in its place included) by one rename with an owner-only file."""
    handle, temporary = tempfile.mkstemp(dir=path.parent, prefix=".web-public-")
    try:
        with os.fdopen(handle, "w", encoding="utf-8") as stream:
            stream.write(text)
        Path(temporary).replace(path)
    finally:
        Path(temporary).unlink(missing_ok=True)


class PublicWebSettings:
    """Whether the public page is on, for which name, and against which authority."""

    def __init__(self, path: Path | None = None) -> None:
        """Takes the default file under the user's home when none is given."""
        self.path: Path = (path or Path(SETTINGS_FILE)).expanduser()

    def _permit(self, *, create: bool) -> BinaryIO:
        """Opens the stable lock inode shared with the web service. Only its owner may write it."""
        if fcntl is None:
            raise PublicRouteError("private restart permissions are unavailable on this platform")
        path = self.path.with_suffix(".resume")
        flags = os.O_RDWR | os.O_NONBLOCK | os.O_NOFOLLOW
        fd = os.open(path, flags | (os.O_CREAT if create else 0), FILE_MODE)
        meta = os.fstat(fd)
        if not (
            stat.S_ISREG(meta.st_mode)
            and meta.st_nlink == 1
            and meta.st_uid == os.geteuid()
            and stat.S_IMODE(meta.st_mode) == FILE_MODE
        ):
            os.close(fd)
            raise PublicRouteError(f"{path}: not a private restart permission")
        return os.fdopen(fd, "r+b", buffering=0)

    def _authorized(self) -> bool:
        """An idle service needs a fresh grant. A running service holds the lock on its spent grant."""
        try:
            with self._permit(create=False) as permit:
                try:
                    fcntl.flock(permit, fcntl.LOCK_SH | fcntl.LOCK_NB)
                except BlockingIOError:
                    return True
                return permit.read(2) == READY
        except FileNotFoundError:
            return False
        except OSError as error:
            raise PublicRouteError(
                f"cannot check the public restart permission ({error})"
            ) from error

    def _record(self) -> dict[str, object] | None:
        """The file's keys; None when there is no file.

        Raises:
            PublicRouteError: The file is there but is not a small plain file of ours that parses.
        """
        try:
            flags = os.O_RDONLY | getattr(os, "O_NOFOLLOW", 0) | getattr(os, "O_NONBLOCK", 0)
            if self.path.is_symlink():
                raise PublicRouteError("settings file is a link")
            with os.fdopen(os.open(self.path, flags), "rb") as stream:
                meta = os.fstat(stream.fileno())
                if not stat.S_ISREG(meta.st_mode) or meta.st_size > MAX_BYTES:
                    raise PublicRouteError("settings file is not a small plain file")
                if fcntl is not None and (meta.st_uid != os.geteuid() or meta.st_mode & 0o022):
                    raise PublicRouteError("settings file is not ours or is writable by others")
                raw = stream.read(MAX_BYTES + 1)
            if len(raw) > MAX_BYTES:
                raise PublicRouteError("settings file exceeds its limit")
            return toml_reader.loads(raw.decode("utf-8"))
        except FileNotFoundError:
            return None
        except (OSError, ValueError) as error:
            raise PublicRouteError(f"{self.path}: cannot be read ({error})") from error

    def recorded_on(self) -> bool:
        """Whether the file says on, whatever the restart permission says; an unusable file counts."""
        try:
            return (self._record() or {}).get("enabled") is True
        except PublicRouteError:
            return True

    def recorded_name(self) -> str | None:
        """The name in the file, also of a page that is off; None when there is none to read."""
        try:
            name = (self._record() or {}).get("name")
        except PublicRouteError:
            return None
        return name if isinstance(name, str) and valid_name(name) else None

    def turn_off(self) -> None:
        """Records the page as off; keeps the name when it can be read, else removes the file.

        A running web server that holds its start permission does not block this.
        """
        if not self.recorded_on():
            return
        name = self.recorded_name()
        if name is None:
            self.path.unlink(missing_ok=True)
            return
        staging = (self._record() or {}).get("staging") is True
        self.write(name, staging=staging, enabled=False, live_responder=True)

    def read(self) -> tuple[str, bool] | None:
        """`(name, staging)` when the page is on; None when it is off or there is no file.

        Raises:
            PublicRouteError: The file is there but is not a small plain file of ours that parses; the
                caller treats the page as off and says why (the Rust side does the same).
        """
        data = self._record()
        if data is None:
            return None
        name, staging = data.get("name"), data.get("staging", False)
        if data.get("enabled") is not True:
            return None
        if not isinstance(name, str) or not valid_name(name) or not isinstance(staging, bool):
            raise PublicRouteError(f"{self.path}: not a usable name or staging flag")
        return (name, staging) if self._authorized() else None

    def _limits(self, *, strict: bool) -> str:
        """The file's `[limits]` table as text; empty when there is none or the file cannot be read.

        Raises:
            PublicRouteError: `strict`, and an entry is not a whole number under a plain key.
        """
        try:
            found = (self._record() or {}).get("limits", {})
        except PublicRouteError:
            return ""
        table = found if isinstance(found, dict) else {}
        kept = {k: v for k, v in table.items() if type(v) is int and LIMIT_KEY.fullmatch(k)}
        if strict and kept != found:
            raise PublicRouteError(f"{self.path}: [limits] takes whole numbers only")
        lines = "".join(f"{key} = {value}\n" for key, value in kept.items())
        return f"\n[limits]\n{lines}" if lines else ""

    def _publish(self, temporary: Path, *, enabled: bool, live_responder: bool) -> None:
        """Publish the setting and grant a start only when no service owns the spent permission."""
        with self._permit(create=True) as permit:
            try:
                fcntl.flock(permit, fcntl.LOCK_EX | fcntl.LOCK_NB)
            except BlockingIOError:
                if not live_responder:
                    raise PublicRouteError(
                        "public restart permission is busy; retry enable"
                    ) from None
                # A verified running responder keeps its grant spent until a clean shutdown.
                idle = False
            else:
                idle = True
                permit.truncate(0)
                os.fsync(permit.fileno())
            temporary.replace(self.path)
            directory = os.open(self.path.parent, os.O_RDONLY | os.O_DIRECTORY)
            try:
                os.fsync(directory)
            finally:
                os.close(directory)
            if idle and enabled:
                permit.write(READY)
                os.fsync(permit.fileno())

    def write(
        self, name: str, *, staging: bool, enabled: bool = True, live_responder: bool = False
    ) -> None:
        """Replaces the file by one rename, mode 0600, its limits kept; a name that is no host name is refused."""
        if not valid_name(name):
            raise PublicRouteError(f"not a usable public name: {name!r}")
        if fcntl is None:
            # Before any file: without the lock no web server here could start the page (PW-53).
            raise PublicRouteError("only a node that runs Linux or macOS can open the public page.")
        text = (
            f'enabled = {str(enabled).lower()}\nname = "{name}"\nstaging = {str(staging).lower()}\n'
            + self._limits(strict=enabled)
        )
        self.path.parent.mkdir(parents=True, exist_ok=True)
        handle, temporary = tempfile.mkstemp(dir=self.path.parent, prefix=".web-public-")
        try:
            os.fchmod(handle, FILE_MODE)
            with os.fdopen(handle, "w", encoding="utf-8") as stream:
                stream.write(text)
                stream.flush()
                os.fsync(stream.fileno())
            self._publish(Path(temporary), enabled=enabled, live_responder=live_responder)
        finally:
            Path(temporary).unlink(missing_ok=True)
