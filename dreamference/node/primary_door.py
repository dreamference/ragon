"""A primary reached by a node that follows it, also while its model port is closed (tracker #2199)."""

import http.client
import json
import socket
import ssl
from http import HTTPStatus
from typing import Final

from dreamference.config.ports import DOOR_PORT
from dreamference.node.cluster_tls import GATE_PROOF_NAME
from dreamference.node.primary_trust import PrimaryTrust

CA_PATH: Final = "/ragon/v1/ca.pem"
INFO_PATH: Final = "/ragon/v1/info"
# The most of a public document that is read.
DOCUMENT_LIMIT: Final = 64 * 1024


class PrimaryDoor:
    """Opens connections to one primary's door (port 443), each proven before anything is sent.

    The door shows a certificate of the cluster's authority, which signs for every machine of the
    cluster, so each connection is held against the primary's id too (`PrimaryTrust`).
    """

    def __init__(self, address: str, node: str, timeout: float) -> None:
        """Names the door; nothing is opened yet.

        Args:
            address: The primary's host name or address.
            node: The primary's id, as this node pinned it or as the person chose it.
            timeout: For each step of a connection, in seconds.
        """
        self.address = address
        self.node = node
        self.timeout = timeout

    def connect(self, pinned: bytes) -> ssl.SSLSocket:
        """Opens a connection under the authority that this node pinned for the primary (PEM).

        That is the cluster's, or the one of the machine's model port. The machine that holds the
        latter then says itself which authority is its cluster's.

        Raises:
            OSError: Nobody answers, or it is not the pinned primary.
            ValueError: An authority is no certificate.
        """
        try:
            return self._open(pinned)
        except ssl.SSLCertVerificationError:
            return self._open(self._vouched(pinned))

    def first_contact(self) -> bytes:
        """Returns the authority that the door shows (PEM), for a node that has none pinned.

        The certificate has to name the primary's id under that authority; the person compares the
        authority itself, as at the model port.

        Raises:
            OSError: Nobody answers, or it is not the primary with this id.
            ValueError: What it shows is no certificate.
        """
        blind = ssl.SSLContext(ssl.PROTOCOL_TLS_CLIENT)
        blind.check_hostname = False
        blind.verify_mode = ssl.CERT_NONE  # First contact: the public authority alone is read.
        with self._dial() as raw:
            authority = self._get(blind.wrap_socket(raw), CA_PATH)
        self._identify(self._get(self._open(authority), INFO_PATH))
        return authority

    def _dial(self) -> socket.socket:
        return socket.create_connection((self.address, DOOR_PORT), self.timeout)

    def _open(self, authority: bytes) -> ssl.SSLSocket:
        """Connects, and lets nothing be sent unless the certificate is this primary's."""
        der = ssl.PEM_cert_to_DER_cert(authority.decode("ascii").strip())
        trust = PrimaryTrust(der, True, self.node)
        with self._dial() as raw:
            link = trust.wrap_socket(raw)
        try:
            trust.check(link)
        except BaseException:
            link.close()
            raise
        return link

    def _vouched(self, pinned: bytes) -> bytes:
        """The cluster's authority, by the word of the machine whose own authority is `pinned`.

        For the name `localhost` a door shows the model port's own certificate
        (`ClusterTls.door_server_context`): only who holds that key gets through this handshake.
        """
        proof = ssl.SSLContext(ssl.PROTOCOL_TLS_CLIENT)
        proof.load_verify_locations(cadata=pinned.decode("ascii"))

        def said(path: str) -> bytes:
            with self._dial() as raw:
                return self._get(proof.wrap_socket(raw, server_hostname=GATE_PROOF_NAME), path)

        self._identify(said(INFO_PATH))
        return said(CA_PATH)

    def _identify(self, raw: bytes) -> None:
        """Refuses a machine that says another id, or that it follows another primary."""
        info = json.loads(raw)
        said = info.get("node_id") if isinstance(info, dict) else None
        if not isinstance(said, str) or said.lower() != self.node.lower():
            raise OSError(f"the node at {self.address} is {said or 'unnamed'}, not {self.node}")
        primary = info.get("primary_id")
        if primary and str(primary).lower() != self.node.lower():
            raise OSError(f"{self.node} is a secondary of {primary}, not a primary")

    def _get(self, link: ssl.SSLSocket, path: str) -> bytes:
        """One public document over a connection of its own, which it closes."""
        connection = http.client.HTTPConnection(self.address, DOOR_PORT, timeout=self.timeout)
        connection.sock = link
        try:
            connection.request("GET", path)
            with connection.getresponse() as answer:
                raw = answer.read(DOCUMENT_LIMIT + 1)
                if answer.status != HTTPStatus.OK or len(raw) > DOCUMENT_LIMIT:
                    raise OSError(f"its door did not answer {path} (status {answer.status})")
                return raw
        except http.client.HTTPException as error:
            raise OSError(f"its door did not answer {path} ({error})") from error
        finally:
            connection.close()


__all__ = ["DOOR_PORT", "PrimaryDoor"]
