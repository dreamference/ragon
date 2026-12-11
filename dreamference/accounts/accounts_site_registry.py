"""RS-10: one primary per account; a second site's nodes join it as secondaries over the overlay."""

from pathlib import Path
from typing import Any, Final

from dreamference.accounts.accounts_error import AccountsError
from dreamference.accounts.accounts_remote_io import exclusive, read_json_strict, write_json

SITES_FILE: Final[str] = "sites.json"


class SiteRegistry:
    """RS-10: one primary per account; other sites' nodes are its secondaries over the overlay."""

    def __init__(self, folder: Path) -> None:
        """Keeps the registry in `folder`."""
        self.path = Path(folder) / SITES_FILE

    def _doc(self) -> dict[str, Any]:
        data = read_json_strict(self.path)
        if data is None:
            return {}
        if not isinstance(data, dict) or not all(self.valid(k, v) for k, v in data.items()):
            raise AccountsError("The stored state is damaged; nothing was changed.")
        return data

    @staticmethod
    def valid(account: object, entry: object) -> bool:
        """Checks every persisted relationship before the registry is used or replaced."""
        if not isinstance(account, str) or not account or not isinstance(entry, dict):
            return False
        primary, peers = entry.get("primary"), entry.get("secondaries")
        return (
            isinstance(primary, str)
            and bool(primary)
            and isinstance(peers, dict)
            and primary not in peers
            and all(isinstance(k, str) and k and isinstance(v, str) and v for k, v in peers.items())
        )

    def primary_of(self, account: str) -> str | None:
        """The account's primary node id, or None."""
        entry = self._doc().get(account)
        return entry.get("primary") if isinstance(entry, dict) else None

    def secondaries_of(self, account: str) -> dict[str, str]:
        """The account's secondaries: node id to site name."""
        entry = self._doc().get(account)
        found = entry.get("secondaries") if isinstance(entry, dict) else None
        return dict(found) if isinstance(found, dict) else {}

    def set_primary(self, account: str, node_id: str) -> None:
        """The account's one primary; a second, different primary is refused."""
        with exclusive(self.path):
            document = self._doc()
            entry = document.setdefault(account, {"primary": None, "secondaries": {}})
            if entry["primary"] not in (None, node_id):
                raise AccountsError("This account already has a primary.")
            if node_id in entry["secondaries"]:
                raise AccountsError("That node is a secondary of this account.")
            entry["primary"] = node_id
            if not self.valid(account, entry):
                raise AccountsError("Invalid site registration.")
            write_json(self.path, document)

    def join(self, account: str, node_id: str, site: str, over_overlay: bool) -> None:
        """Adds a node of another site as a secondary; it must come in over the overlay."""
        with exclusive(self.path):
            document = self._doc()
            entry = document.get(account)
            if not isinstance(entry, dict) or not entry.get("primary"):
                raise AccountsError("This account has no primary yet.")
            if node_id == entry["primary"]:
                raise AccountsError("That node is the primary.")
            if not over_overlay:
                raise AccountsError("A node of another site joins over the overlay.")
            entry["secondaries"][node_id] = site
            if not self.valid(account, entry):
                raise AccountsError("Invalid site registration.")
            write_json(self.path, document)
