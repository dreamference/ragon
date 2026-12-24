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
MACHINE_CA_PATH: Final = "/ragon/v1/machine-ca.pem"
# The most of a public document that is read.
DOCUMENT_LIMIT: Final = 64 * 1024
# What a door says while the gate behind it does not run (`ClusterDoor.MESSAGES`); a gate that runs and
# is busy has other words.
GATE_DOWN: Final = "model_down"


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
        # Whether the last `connect` found the pinned authority to be the cluster's own.
        self.pinned_is_clusters = False

    def connect(self, pinned: bytes) -> ssl.SSLSocket:
        """Opens a connection under the authority that this node pinned for the primary (PEM).

        That is the cluster's, or the one of the machine's model port. The machine that holds the
        latter then says itself which authority is its cluster's.

        Raises:
            OSError: Nobody answers, or it is not the pinned primary.
            ValueError: An authority is no certificate.
        """
        try:
            return self.direct(pinned)
        except ssl.SSLCertVerificationError:
            return self._open(self._vouched(pinned))

    def direct(self, pinned: bytes) -> ssl.SSLSocket:
        """Opens a connection when the pinned authority is the cluster's own, and no other way.

        Raises:
            OSError: Nobody answers, or the door shows no certificate of that authority that names the
                primary's id.
            ValueError: The authority is no certificate.
        """
        self.pinned_is_clusters = False
        link = self._open(pinned)
        self.pinned_is_clusters = True
        return link

    def machine_authority(self, pinned: bytes) -> bytes:
        """The authority (PEM) that the primary's model port shows, for a node that pinned the cluster's.

        The door that has the primary's id in its certificate gives it. Then the machine proves that it
        has the key under it, and says itself that `pinned` is its cluster's (tracker #2321).

        Raises:
            OSError: Nobody answers, the door is older, or one of the two proofs fails.
            ValueError: What it gives is no certificate.
        """
        own = self._get(self._open(pinned), MACHINE_CA_PATH)
        cluster = ssl.PEM_cert_to_DER_cert(self._vouched(own).decode("ascii").strip())
        if cluster != ssl.PEM_cert_to_DER_cert(pinned.decode("ascii").strip()):
            raise OSError(f"the machine at {self.address} is of another cluster")
        return own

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

    def gate_is_down(self, pinned: bytes) -> bool:
        """Whether the pinned primary's own door says that its gate does not run.

        The door's socket is systemd's and listens on without a gate. Only that primary's word counts:
        its certificate under the cluster's authority with its id in it, or the one of its model port.
        Whatever else comes back, or nothing at all, is no such word.
        """
        try:
            try:
                link = self._open(pinned)
            except ssl.SSLCertVerificationError:
                link = self._own_word(pinned)
            status, raw = self._ask(link, INFO_PATH)
            said = json.loads(raw)
        except (OSError, ValueError):
            return False
        error = said.get("error") if isinstance(said, dict) else None
        return (
            status == HTTPStatus.SERVICE_UNAVAILABLE
            and isinstance(error, dict)
            and error.get("code") == GATE_DOWN
        )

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
        """The cluster's authority, by the word of the machine whose own authority is `pinned`."""
        self._identify(self._get(self._own_word(pinned), INFO_PATH))
        return self._get(self._own_word(pinned), CA_PATH)

    def _own_word(self, pinned: bytes) -> ssl.SSLSocket:
        """Connects to the machine whose own authority is `pinned`, for what it says itself.

        For the name `localhost` a door shows the model port's own certificate
        (`ClusterTls.door_server_context`): only who holds that key gets through this handshake.
        """
        proof = ssl.SSLContext(ssl.PROTOCOL_TLS_CLIENT)
        proof.load_verify_locations(cadata=pinned.decode("ascii"))
        with self._dial() as raw:
            return proof.wrap_socket(raw, server_hostname=GATE_PROOF_NAME)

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
        status, raw = self._ask(link, path)
        if status != HTTPStatus.OK:
            raise OSError(f"its door did not answer {path} (status {status})")
        return raw

    def _ask(self, link: ssl.SSLSocket, path: str) -> tuple[int, bytes]:
        """The status and the body of one answer; the connection is closed after it."""
        connection = http.client.HTTPConnection(self.address, DOOR_PORT, timeout=self.timeout)
        connection.sock = link
        try:
            connection.request("GET", path)
            with connection.getresponse() as answer:
                raw = answer.read(DOCUMENT_LIMIT + 1)
                if len(raw) > DOCUMENT_LIMIT:
                    raise OSError(f"its door's answer to {path} is too large")
                return answer.status, raw
        except http.client.HTTPException as error:
            raise OSError(f"its door did not answer {path} ({error})") from error
        finally:
            connection.close()


__all__ = ["DOOR_PORT", "PrimaryDoor"]
