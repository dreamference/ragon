"""What a machine that joins trusts: one authority, and under it one primary (FRONTDOOR R35)."""

import socket
import ssl
from typing import Final, Self

from dreamference.node.cluster_tls import ClusterTls, ClusterTlsError

# Names a primary in the certificate of its door.
PRIMARY_ORGANIZATION: Final = "ragon-primary"


class PrimaryTrust(ssl.SSLContext):
    """Holds the certificate of every connection to one primary against that primary's id.

    The door's authority signs a certificate for every machine of the cluster, and a former primary
    keeps its own, so neither the signature nor the role is enough. The root helper writes the role
    (host_root_helper.py, `sign-node`, `sign-primary`), and the primary has its node name put in
    beside the door's names. A machine's own authority, at the model port, signs for itself only:
    its certificate has no role and no node name.
    """

    def __new__(cls, *_args: object) -> Self:
        """Makes the context of a client, which `__init__` fills."""
        return super().__new__(cls, ssl.PROTOCOL_TLS_CLIENT)

    def __init__(self, authority: bytes, at_door: bool, node: str | None) -> None:
        """Starts with the id that the person chose, if one is known.

        Args:
            authority: The one certificate to trust (DER).
            at_door: The port is the door's, where a certificate without a role is refused too.
            node: The primary's id; None until it says one (`belongs_to`).
        """
        self.check_hostname = False  # A typed IP has no name; the node's name is compared instead.
        self.load_verify_locations(cadata=authority)
        self._at_door = at_door
        self._node = node
        self._has_role = False
        self._names: list[str] | None = None

    def wrap_socket(
        self,
        sock: socket.socket,
        server_side: bool = False,
        do_handshake_on_connect: bool = True,
        suppress_ragged_eofs: bool = True,
        server_hostname: str | bytes | None = None,
        session: ssl.SSLSession | None = None,
    ) -> ssl.SSLSocket:
        """Connects without naming the server, as with a typed IP: no name is compared here.

        For `localhost`, by which a relay on this machine is reached, the door would show the model
        port's own certificate (`cluster_tls.GATE_PROOF_NAME`), which is of another authority.
        """
        return super().wrap_socket(
            sock, server_side, do_handshake_on_connect, suppress_ragged_eofs, None, session
        )

    def check(self, link: ssl.SSLSocket) -> None:
        """Checks whose certificate a connection shows, before anything is sent on it.

        Raises:
            OSError: The certificate is another machine's.
        """
        from cryptography import x509
        from cryptography.x509.oid import NameOID

        certificate = x509.load_der_x509_certificate(link.getpeercert(binary_form=True) or b"")
        roles = certificate.subject.get_attributes_for_oid(NameOID.ORGANIZATION_NAME)
        if any(role.value != PRIMARY_ORGANIZATION for role in roles):
            raise OSError("it showed another machine's certificate, not a primary's")
        try:
            names = certificate.extensions.get_extension_for_class(x509.SubjectAlternativeName)
            self._names = names.value.get_values_for_type(x509.DNSName)
        except x509.ExtensionNotFound:
            self._names = []
        self._has_role = bool(roles)
        if self._node is not None:
            self._check_name(self._node)

    def belongs_to(self, node: str) -> None:
        """Takes the id that the primary said on the connection checked last, and keeps it.

        Raises:
            OSError: That connection's certificate does not name this id.
        """
        self._node = node
        if self._names is not None:
            self._check_name(node)

    def _check_name(self, node: str) -> None:
        if not self._has_role and not self._at_door:
            return
        try:
            named = ClusterTls.node_name(node) in (self._names or [])
        except ClusterTlsError:  # an id that no certificate can name
            named = False
        if not named:
            raise OSError(f"its certificate does not name node {node}")


__all__ = ["PRIMARY_ORGANIZATION", "PrimaryTrust"]
