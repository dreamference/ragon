"""Wire paths and the comparison code of the pairing requests."""

import secrets
from typing import Final

PAIRING_PATH: Final[str] = "/ragon/v1/nodes/pairing"
PAIRING_REQUESTS_PATH: Final[str] = PAIRING_PATH + "/requests"
PAIRING_STATUS_PATH: Final[str] = PAIRING_PATH + "/status"
PAIRING_APPROVE_PATH: Final[str] = PAIRING_PATH + "/approve"
PAIRING_PREPARE_PATH: Final[str] = PAIRING_PATH + "/prepare"
PAIRING_COMPLETE_PATH: Final[str] = PAIRING_PATH + "/complete"

PAIRING_APPROVED: Final[str] = "approved"
PAIRING_COMPLETED: Final[str] = "completed"
# A node without a service key says so as it completes its pairing, and the answer may bring one.
SERVICE_KEY: Final[str] = "service_key"
SERVICE_KEY_WANTED: Final[str] = "wanted"
SERVICE_KEY_RETRY: Final[str] = "service_key_retry"
# Why a completion was refused: this network has no advert of the node.
PAIRING_NOT_ADVERTISED: Final[str] = "not_advertised"
# The node's certificate request in its completion; the answer then carries what was signed.
CERTIFICATE_REQUEST: Final[str] = "certificate_request"
PAIRING_MESSENGER_PATH: Final[str] = PAIRING_PATH + "/messenger"

CODE_GROUPS: Final[int] = 4
GROUP_LEN: Final[int] = 4
ALPHABET: Final[str] = "ABCDEFGHJKMNPQRSTUVWXYZ23456789"  # no 0/O/1/I/L


def comparison_code() -> str:
    """Generates a display code using the existing human-readable alphabet."""
    return "-".join(
        "".join(secrets.choice(ALPHABET) for _ in range(GROUP_LEN)) for _ in range(CODE_GROUPS)
    )
