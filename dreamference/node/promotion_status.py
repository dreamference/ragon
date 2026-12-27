"""Public accounts role status, verified against the machine identity saved at pairing."""

import contextlib
import hashlib
import json
import re
import ssl
import subprocess
import tempfile
from collections.abc import Callable
from pathlib import Path
from typing import Any, Final

from dreamference.node.node_browser import NodeBrowser
from dreamference.node.node_identity import NodeIdentity
from dreamference.node.node_model_probe import _pinned_keys
from dreamference.node.node_pairing import NodePairing
from dreamference.node.node_settings import ROLE_PRIMARY, NodeSettings
from dreamference.node.primary_door import PrimaryDoor

STATUS_PATH: Final = "/ragon/v1/accounts-role"
SIGNING_NAMESPACE: Final = "ragon-accounts-role-ca-v1"
MATCH: Final = "match"
TIMEOUT: Final = 3


class PromotionStatus:
    """Ask the current machine at a fresh address, using its permanent pairing pins."""

    @staticmethod
    def binding_path() -> Path:
        """Public host signatures for the machine's TLS authority, saved at promotion."""
        return NodeSettings.path().with_name("accounts-role-binding.json")

    @classmethod
    def bind(cls, code: str, check: Callable[[str], subprocess.CompletedProcess[str]]) -> bool:
        """Have the emergency helper attest the status channel before retiring the pairing."""
        from dreamference.vllm_server.model_gate_tls import CA_CERT, ModelGateTls

        ca = (ModelGateTls.ensure() / CA_CERT).read_bytes()
        digest = hashlib.sha256(ca).hexdigest()
        result = check(f"{code}:{digest}")
        lines = result.stdout.splitlines()
        if result.returncode or not lines or lines[0] != MATCH:
            return False
        signatures = re.findall(
            r"-----BEGIN SSH SIGNATURE-----\n[A-Za-z0-9+/=\n]+-----END SSH SIGNATURE-----\n?",
            result.stdout,
        )
        if not signatures:
            raise ValueError("Install the current root helper and check the SSH host keys.")
        payload = {"ca": ca.decode("ascii"), "signatures": signatures}
        ModelGateTls.write_private(cls.binding_path(), json.dumps(payload).encode("ascii"))
        return True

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
        if writer != node or not number:
            return result
        result.update(number=number, former=PrimaryWriter.replaces(store))
        with contextlib.suppress(FileNotFoundError):
            result["binding"] = json.loads(cls.binding_path().read_bytes())
        return result

    @staticmethod
    def _authority(binding: object, keys: list[str]) -> bytes:
        """Verify the exact public CA against the host keys enrolled for this peer."""
        if not isinstance(binding, dict):
            raise ValueError("No paired role authority.")
        pem, signatures = binding.get("ca"), binding.get("signatures")
        if not isinstance(pem, str) or not isinstance(signatures, list):
            raise ValueError("Invalid role authority.")
        body = pem.encode("ascii")
        message = hashlib.sha256(body).hexdigest().encode("ascii")
        with tempfile.TemporaryDirectory() as folder:
            signers = Path(folder) / "signers"
            signers.write_text("".join(f"peer {key}\n" for key in keys), encoding="ascii")
            signature = Path(folder) / "signature"
            for item in signatures[:3]:
                if not isinstance(item, str):
                    continue
                signature.write_text(item, encoding="ascii")
                result = subprocess.run(
                    [
                        "ssh-keygen",
                        "-Y",
                        "verify",
                        "-f",
                        str(signers),
                        "-I",
                        "peer",
                        "-n",
                        SIGNING_NAMESPACE,
                        "-s",
                        str(signature),
                    ],
                    input=message,
                    capture_output=True,
                    timeout=TIMEOUT,
                    check=False,
                )
                if result.returncode == 0:
                    return body
        raise ValueError("The paired host did not attest this role authority.")

    @classmethod
    def _door(cls, address: str, node: str, keys: list[str]) -> dict[str, Any]:
        door = PrimaryDoor(address, node, TIMEOUT)
        # As in first_contact(), this first exchange supplies public certificates only.
        # The role decision is read on a new connection verified by the enrolled identity.
        bootstrap = ssl.SSLContext(ssl.PROTOCOL_TLS_CLIENT)
        bootstrap.check_hostname = False
        bootstrap.verify_mode = ssl.CERT_NONE
        with door._dial() as sock:
            public = json.loads(
                door._get(bootstrap.wrap_socket(sock, server_hostname="localhost"), STATUS_PATH)
            )
        if not isinstance(public, dict):
            raise ValueError("Invalid public role binding.")
        ca = cls._authority(public.get("binding"), keys)
        return json.loads(door._get(door._own_word(ca), STATUS_PATH))

    @classmethod
    def _ssh(cls, record: dict[str, Any], address: str) -> dict[str, Any]:
        # Ordinary peers still accept the original constrained login. A promoted node
        # retires that login and answers only through its attested public role channel.
        reply = subprocess.run(
            [
                "ssh",
                "-F",
                "none",
                "-o",
                "GlobalKnownHostsFile=none",
                "-o",
                "ControlPath=none",
                "-o",
                "IdentityAgent=none",
                "-o",
                "UpdateHostKeys=no",
                *NodePairing.ssh_options(record),
                "--",
                f"{record['user']}@{address}",
                "info",
            ],
            capture_output=True,
            text=True,
            timeout=TIMEOUT,
            check=False,
        )
        if reply.returncode:
            raise OSError("Paired SSH did not answer.")
        info = json.loads(reply.stdout)
        if not isinstance(info, dict) or info.get("node") != record["node"]:
            raise ValueError("The SSH peer has another node ID.")
        return info.get("accounts_role", {"node": record["node"], "number": 0, "former": []})

    @classmethod
    def peers(cls) -> list[tuple[str, int]]:
        """Return each authenticated peer and its applicable promotion number."""
        records = [record for record in NodePairing.paired() if not NodePairing.leaving(record)]
        if not records:
            return []
        discover = any(not record.get("address_fixed") for record in records)
        adverts = NodeBrowser.browse(merge=False) if discover else []
        addresses = {
            item["node"]: item["address"]
            for item in adverts
            if item.get("node") and item.get("address")
        }
        own = NodeIdentity.read()
        replies = []
        for record in records:
            node = record["node"]
            address = record.get("address") if record.get("address_fixed") else addresses.get(node)
            address = address or NodePairing._overlay_address(record)
            if not isinstance(address, str) or not address or node == own:
                continue
            try:
                keys = _pinned_keys(NodePairing.host_alias(node))
                if not keys:
                    continue
                try:
                    role = cls._ssh(record, address)
                except (KeyError, OSError, ValueError, subprocess.SubprocessError):
                    role = cls._door(address, node, keys)
                if (
                    not isinstance(role, dict)
                    or role.get("node") != node
                    or not NodePairing.is_member(node)
                    or NodePairing.stored(node) != record
                    or _pinned_keys(NodePairing.host_alias(node)) != keys
                ):
                    continue
                number = role.get("number")
                if type(number) is int and number >= 0 and isinstance(role.get("former"), list):
                    replies.append((node, number if own and own in role["former"] else 0))
            except (OSError, ValueError, subprocess.SubprocessError):
                continue
        return replies
