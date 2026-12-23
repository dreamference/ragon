"""One row of the device table (AUTH §5.5)."""

from dataclasses import dataclass, field


@dataclass
class DeviceEntry:
    """One row of the table of codes."""

    device_id: str
    device_code: str
    user_code: str
    client_id: str
    shape: str
    expires_at: float
    user: str | None = None
    denied: bool = False
    last_poll: float = 0.0
    auth_code: str | None = None
    challenge: str = ""
    verifier: str = ""
    machine: str = field(default="")
    # Wrong attempts against this pending request (spec §6.1).
    wrong: int = 0
    approved_at: float = 0.0
    # What the approval page shows (a lookup by the signed-in approver) and what binds a home.
    created_at: float = 0.0
    home_hash: str = ""
    origin: str = ""
    # Whether the approver's session came from company sign-in: only then is a home's session one.
    company: bool = False
