"""RS-5: the primary's install script updates a node only while an admin has switched it on."""

from collections.abc import Mapping
from pathlib import Path
from typing import Any, Final

from dreamference.accounts.accounts_error import AccountsError
from dreamference.accounts.accounts_remote_io import NOT_ADMIN, is_admin, read_json, write_json

UPDATE_FILE: Final[str] = "update-policy.json"


class UpdateSwitch:
    """RS-5: the primary's install script updates a node only while an admin has switched it on."""

    def __init__(self, folder: Path) -> None:
        """Keeps the switch in `folder`."""
        self.path = Path(folder) / UPDATE_FILE

    def enabled(self) -> bool:
        """True only when an admin has switched it on."""
        data = read_json(self.path)
        return isinstance(data, dict) and data.get("auto_update") is True

    def set(self, actor: Mapping[str, Any] | None, on: bool) -> None:
        """An admin turns automatic updates on or off."""
        if not is_admin(actor):
            raise AccountsError(NOT_ADMIN)
        write_json(self.path, {"auto_update": bool(on)})

    def serve_update(self, requested_by_node: bool) -> bool:
        """True when the install script may run as an update; a first install is never gated."""
        return self.enabled() if requested_by_node else True
