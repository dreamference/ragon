"""The node's own setting for the public page: `~/.config/dreamference/web-public.toml` (PW-52, PW-56).

Written by `ragon-admin web public enable`, read by `ragon web serve` (`ragon-rs/web/src/public_wiring.rs`,
which refuses a file that is not ours, is writable by others, or does not parse). It is the node's, never
the repository's: nothing here reads a checkout. The file holds three keys, no secret.
A sibling .resume file holds one start permission.
The service consumes it before binding.
"""

import os
import stat
import tempfile
import tomllib
from pathlib import Path
from typing import BinaryIO, Final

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


def read_plain_file(path: Path, limit: int) -> bytes:
    """The bytes of a small plain file, read through one no-follow open and bounded.

    A link (also one swapped in after an earlier check), a non-regular file, a file over `limit` and
    a read that runs past it are all refused, so nothing outside input is read unbounded.

    Raises:
        FileNotFoundError: There is no such file.
        PublicRouteError: The file is a link, not a plain file, or over `limit`.
        OSError: The open or the read failed.
    """
    flags = os.O_RDONLY | getattr(os, "O_NOFOLLOW", 0) | getattr(os, "O_NONBLOCK", 0)
    try:
        fd = os.open(path, flags)
    except FileNotFoundError:
        raise
    except OSError as error:
        raise PublicRouteError(f"{path}: cannot be opened as a plain file ({error})") from error
    try:
        meta = os.fstat(fd)
        if not stat.S_ISREG(meta.st_mode) or meta.st_size > limit:
            raise PublicRouteError(f"{path}: not a plain file of at most {limit} bytes")
    except BaseException:
        os.close(fd)
        raise
    with os.fdopen(fd, "rb") as stream:
        raw = stream.read(limit + 1)
    if len(raw) > limit:
        raise PublicRouteError(f"{path}: exceeds its limit")
    return raw


def replace_public_web_file(path: Path, text: str) -> None:
    """Publishes complete UTF-8 text as an owner-only file in an existing user directory."""
    handle, temporary = tempfile.mkstemp(dir=path.parent, prefix=".web-public-")
    try:
        with os.fdopen(handle, "w", encoding="utf-8") as stream:
            if hasattr(os, "fchmod"):
                os.fchmod(stream.fileno(), FILE_MODE)
            stream.write(text)
        Path(temporary).replace(path)
    except BaseException:
        Path(temporary).unlink(missing_ok=True)
        raise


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

    def read(self) -> tuple[str, bool] | None:
        """`(name, staging)` when the page is on; None when it is off or there is no file.

        Raises:
            PublicRouteError: The file is there but is not a small plain file of ours that parses; the
                caller treats the page as off and says why (the Rust side does the same).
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
            data = tomllib.loads(raw.decode("utf-8"))
        except FileNotFoundError:
            return None
        except (OSError, ValueError) as error:
            raise PublicRouteError(f"{self.path}: cannot be read ({error})") from error
        name, staging = data.get("name"), data.get("staging", False)
        if data.get("enabled") is not True:
            return None
        if not isinstance(name, str) or not valid_name(name) or not isinstance(staging, bool):
            raise PublicRouteError(f"{self.path}: not a usable name or staging flag")
        return (name, staging) if self._authorized() else None

    def recorded_on(self) -> bool:
        """True when the file says on, whatever the restart permission says; False when off or absent.

        Raises:
            PublicRouteError: The file is there but is not usable.
        """
        try:
            raw = read_plain_file(self.path, MAX_BYTES)
            return tomllib.loads(raw.decode("utf-8")).get("enabled") is True
        except FileNotFoundError:
            return False
        except (OSError, ValueError) as error:
            raise PublicRouteError(f"{self.path}: cannot be read ({error})") from error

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
        """Replaces the file by one rename, mode 0600; a name that is not a host name is refused."""
        if not valid_name(name):
            raise PublicRouteError(f"not a usable public name: {name!r}")
        text = (
            f'enabled = {str(enabled).lower()}\nname = "{name}"\nstaging = {str(staging).lower()}\n'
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

    def turn_off(self) -> None:
        """Makes the page off whatever the file holds: keeps the name when it can be read, else removes the file.

        A file that cannot be read is removed, never left: "off" must not depend on parsing it. The
        file is turned off even when no start permission is granted, and a running service that holds
        its spent permission does not block this.
        """
        try:
            on = self.recorded_on()
            current = self._raw_name() if on else None
        except PublicRouteError:
            self.path.unlink(missing_ok=True)
            return
        if current is not None:
            self.write(current[0], staging=current[1], enabled=False, live_responder=True)

    def _raw_name(self) -> tuple[str, bool] | None:
        """`(name, staging)` as recorded, with no regard to the restart permission; None when unusable."""
        try:
            data = tomllib.loads(read_plain_file(self.path, MAX_BYTES).decode("utf-8"))
        except (OSError, ValueError) as error:
            raise PublicRouteError(f"{self.path}: cannot be read ({error})") from error
        name, staging = data.get("name"), data.get("staging", False)
        if not isinstance(name, str) or not valid_name(name) or not isinstance(staging, bool):
            raise PublicRouteError(f"{self.path}: not a usable name or staging flag")
        return name, staging
