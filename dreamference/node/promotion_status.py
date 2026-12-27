"""Which paired node was promoted later, asked over the SSH trust that the pairing saved."""

import json
import subprocess
from concurrent.futures import ThreadPoolExecutor
from typing import Any, Final

from dreamference.node.node_browser import NodeBrowser
from dreamference.node.node_identity import NodeIdentity
from dreamference.node.node_model_probe import PairedModelTrust
from dreamference.node.node_pairing import ROLE_OPERATION, NodePairing
from dreamference.node.node_settings import ROLE_PRIMARY, NodeSettings

TIMEOUT: Final = 15  # a slow node loads its command after the login; the nodes are asked at once


class PromotionStatus:
    """Answers `accounts-role`, and asks the paired nodes for it."""

    @classmethod
    def document(cls) -> dict[str, Any]:
        """Answer from current role state; the number is carried by the restored database."""
        from dreamference.accounts.accounts_store import AccountsStore
        from dreamference.accounts.primary_writer import PrimaryWriter

        node = NodeIdentity.read()
        result: dict[str, Any] = {"node": node, "number": 0, "former": []}
        if NodeSettings.role() != ROLE_PRIMARY or PrimaryWriter.refusal():
            return result
        store = AccountsStore.default_path()
        writer, number = PrimaryWriter.promotion(store)
        if writer == node and number:
            result.update(number=number, former=PrimaryWriter.replaces(store))
        return result

    @classmethod
    def records(cls) -> list[dict[str, Any]]:
        """The other nodes that this one is paired with, and can ask."""
        own = NodeIdentity.read()
        return [
            record
            for record in NodePairing.paired()
            if not NodePairing.leaving(record) and record["node"] != own
        ]

    @classmethod
    def peers(cls) -> list[tuple[str, int]]:
        """Return each paired node that proved who it is, and the promotion that replaced this one.

        The number is 0 for a node that did not replace this one. A node that is offline, refuses
        the question or cannot be verified is left out: no answer decides anything.
        """
        own, records = NodeIdentity.read(), cls.records()
        if not own or not records:
            return []
        discover = any(not record.get("address_fixed") for record in records)
        adverts = NodeBrowser.browse(merge=False) if discover else []
        found = {
            item["node"]: item["address"]
            for item in adverts
            if item.get("node") and item.get("address")
        }
        with ThreadPoolExecutor(max_workers=min(8, len(records))) as pool:
            answers = pool.map(lambda record: cls._ask(record, found, own), records)
            return [answer for answer in answers if answer is not None]

    @classmethod
    def _ask(
        cls, record: dict[str, Any], found: dict[str, str], own: str
    ) -> tuple[str, int] | None:
        node = record["node"]
        address = record.get("address") if record.get("address_fixed") else found.get(node)
        address = address or NodePairing._overlay_address(record)
        trust = PairedModelTrust.current(record)
        if not isinstance(address, str) or not address or trust is None:
            return None
        target = f"{record['user']}@{address}"
        try:
            reply = trust.exchange(
                ["ssh", *NodePairing.ssh_options(record), target, ROLE_OPERATION], TIMEOUT
            )
            role = json.loads(reply.stdout) if reply.returncode == 0 else None
        except (OSError, ValueError, subprocess.SubprocessError):
            return None
        if not isinstance(role, dict) or role.get("node") != node:
            return None
        number, former = role.get("number"), role.get("former")
        if type(number) is not int or number < 0 or not isinstance(former, list):
            return None
        # A pairing that was removed or renewed meanwhile no longer vouches for this answer.
        if PairedModelTrust.current(record) != trust:
            return None
        return node, number if own in former else 0
