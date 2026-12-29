"""Authenticated HTTPS transport for the local primary's pairing administration."""

import json
import ssl
from contextlib import closing
from http import HTTPStatus
from http.client import HTTPSConnection

from dreamference.node.cluster_tls import ClusterTls, ClusterTlsError
from dreamference.node.node_advertiser import NodeAdvertiser
from dreamference.vllm_server.model_gate_tls import CA_CERT, LOOPBACK_NAME, ModelGateTls


class ProvenLocalPrimary:
    """The local node's authenticated model gate, bound to one confirmed cluster authority."""

    def __init__(self, primary_id: str, authority: str, *, timeout: float) -> None:
        """Build a local-only TLS client from this node's installed authority."""
        machine = (ModelGateTls.directory() / CA_CERT).read_bytes()
        accepted = {ModelGateTls.fingerprint(machine).replace(":", "").lower()}
        try:
            cluster = ClusterTls.authority_pem().encode("ascii")
        except ClusterTlsError:
            pass
        else:
            accepted.add(ModelGateTls.fingerprint(cluster).replace(":", "").lower())
        if authority.lower() not in accepted:
            raise ValueError("The stored sign-in belongs to another authority.")
        self._primary = primary_id
        self._timeout = timeout
        self._port = NodeAdvertiser.model_port()
        self._context = ssl.SSLContext(ssl.PROTOCOL_TLS_CLIENT)
        self._context.load_verify_locations(cadata=machine.decode("ascii"))

    def exchange(
        self, path: str, fields: dict[str, str] | None, headers: dict[str, str], limit: int
    ) -> tuple[int, dict[str, object]]:
        """Verify the gate identity over pinned TLS before making the authenticated request."""
        with closing(
            HTTPSConnection(LOOPBACK_NAME, self._port, timeout=self._timeout, context=self._context)
        ) as connection:
            connection.request("GET", "/ragon/v1/info")
            info_reply = connection.getresponse()
            info_bytes = info_reply.read(limit + 1)
            if info_reply.status != HTTPStatus.OK or len(info_bytes) > limit:
                raise ValueError("The local primary could not be verified.")
            info = json.loads(info_bytes)
            if (
                not isinstance(info, dict)
                or info.get("node_id") != self._primary
                or info.get("primary_id", self._primary) != self._primary
                or not info.get("accounts")
                or info.get("follows")
            ):
                raise ValueError("The local gate is not this account's primary.")
            body = json.dumps(fields) if fields is not None else None
            if body is not None:
                headers = {**headers, "Content-Type": "application/json"}
            connection.request("GET" if body is None else "POST", path, body, headers)
            response = connection.getresponse()
            if response.status != HTTPStatus.OK:
                return response.status, {}
            data = response.read(limit + 1)
            if len(data) > limit:
                raise ValueError("Accounts response is too large")
            answer = json.loads(data)
            if not isinstance(answer, dict):
                raise ValueError("Invalid accounts response")
            return response.status, answer
