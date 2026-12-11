"""Kernel resources held by one cloud task until their removal is confirmed."""

import json
from collections.abc import Callable
from dataclasses import dataclass, field
from typing import Final

Run = Callable[[list[str], str], tuple[int, str]]
OUTPUT_LIMIT: Final[int] = 256 * 1024
IP_FAMILY: Final[str] = "ip"
TABLE: Final[str] = "table"
NAMESPACE: Final[str] = "namespace"
ACQUISITIONS: Final = (TABLE, NAMESPACE, "link")


@dataclass
class EgressReservation:
    """Track only confirmed acquisitions, in the order they were made."""

    namespace: str
    link: str
    table: str
    owned: list[str] = field(default_factory=list)
    table_handle: int | None = None

    def release(self, run: Run) -> bool:
        """Stop at the first uncertain deletion, retaining the remaining ownership for retry."""
        while self.owned:
            if not self._remove(run, self.owned[-1]):
                return False
            self.owned.pop()
        return True

    def _remove(self, run: Run, step: str) -> bool:
        try:
            if step == TABLE:
                return self._release_table(run)
            if step == NAMESPACE:
                argv = ["ip", "netns", "delete", self.namespace]
            else:
                argv = ["ip", "link", "delete", self.link]
            return run(argv, "")[0] == 0 or self._gone(run, step)
        except (OSError, ValueError, RecursionError):
            return False

    @staticmethod
    def _inventory(run: Run, argv: list[str]) -> object:
        code, output = run(argv, "")
        if code != 0 or len(output) > OUTPUT_LIMIT:
            raise ValueError("unreadable inventory")
        return json.loads(output)

    def _gone(self, run: Run, step: str) -> bool:
        """Only a successful, complete link or namespace inventory can prove absence."""
        if step == NAMESPACE:
            argv, field, target = ["ip", "-j", "netns", "list"], "name", self.namespace
        else:
            argv, field, target = ["ip", "-j", "link", "show"], "ifname", self.link
        rows = self._inventory(run, argv)
        if not isinstance(rows, list):
            return False
        for row in rows:
            if not isinstance(row, dict) or not isinstance(row.get(field), str):
                return False
            if not row[field] or row[field] == target:
                return False
        return True

    def _table_handle(self, run: Run) -> int | None:
        """Read the identity of the reservation, including after a lost delete reply."""
        inventory = self._inventory(run, ["nft", "-j", "-a", "list", "tables"])
        if not isinstance(inventory, dict) or not isinstance(inventory.get("nftables"), list):
            raise ValueError("invalid table inventory")
        result = None
        for row in inventory["nftables"]:
            if isinstance(row, dict) and set(row) == {"metainfo"}:
                continue
            table = row.get("table") if isinstance(row, dict) else None
            if not isinstance(table, dict) or not all(
                isinstance(table.get(k), str) for k in ("name", "family")
            ):
                raise ValueError("invalid table entry")
            if table["family"] == IP_FAMILY and table["name"] == self.table:
                handle = table.get("handle")
                if type(handle) is not int or handle <= 0 or result is not None:
                    raise ValueError("invalid table handle")
                result = handle
        return result

    def _release_table(self, run: Run) -> bool:
        current = self._table_handle(run)
        if current is None or (self.table_handle is not None and current != self.table_handle):
            return True
        self.table_handle = current
        return run(["nft", "delete", "table", "ip", "handle", str(current)], "")[0] == 0
