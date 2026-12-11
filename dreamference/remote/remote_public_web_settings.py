"""The node's own setting for the public page: `~/.config/dreamference/web-public.toml` (PW-52, PW-56).

Written by `ragon-admin web public enable`, read by `ragon web serve` (`ragon-rs/web/src/public_wiring.rs`,
which refuses a file that is not ours, is writable by others, or does not parse). It is the node's, never
the repository's: nothing here reads a checkout. The file holds three keys, no secret.
"""

import os
import tempfile
import tomllib
from pathlib import Path
from typing import Final

from dreamference.remote.remote_public_route_error import PublicRouteError
from dreamference.remote.remote_public_web_store import valid_name

SETTINGS_FILE: Final[str] = "~/.config/dreamference/web-public.toml"
FILE_MODE: Final[int] = 0o600
MAX_BYTES: Final[int] = 4096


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

    def read(self) -> tuple[str, bool] | None:
        """`(name, staging)` when the page is on; None when it is off or there is no file.

        Raises:
            PublicRouteError: The file is there but is not a small plain file of ours that parses; the
                caller treats the page as off and says why (the Rust side does the same).
        """
        try:
            meta = self.path.lstat()
        except FileNotFoundError:
            return None
        if not self.path.is_file() or self.path.is_symlink() or meta.st_size > MAX_BYTES:
            raise PublicRouteError(f"{self.path}: not a plain, small file")
        try:
            data = tomllib.loads(self.path.read_text(encoding="utf-8"))
        except (OSError, ValueError) as error:
            raise PublicRouteError(f"{self.path}: cannot be read ({error})") from error
        name, staging = data.get("name"), data.get("staging", False)
        if data.get("enabled") is not True:
            return None
        if not isinstance(name, str) or not valid_name(name) or not isinstance(staging, bool):
            raise PublicRouteError(f"{self.path}: not a usable name or staging flag")
        return name, staging

    def write(self, name: str, *, staging: bool, enabled: bool = True) -> None:
        """Replaces the file by one rename, mode 0600; a name that is not a host name is refused."""
        if not valid_name(name):
            raise PublicRouteError(f"not a usable public name: {name!r}")
        text = (
            f'enabled = {str(enabled).lower()}\nname = "{name}"\nstaging = {str(staging).lower()}\n'
        )
        self.path.parent.mkdir(parents=True, exist_ok=True)
        replace_public_web_file(self.path, text)

    def turn_off(self) -> None:
        """Makes the page off whatever the file holds: keeps the name when it can be read, else removes the file.

        A file that cannot be read is removed, never left: "off" must not depend on parsing it.
        """
        try:
            current = self.read()
        except PublicRouteError:
            self.path.unlink(missing_ok=True)
            return
        if current is not None:
            self.write(current[0], staging=current[1], enabled=False)
