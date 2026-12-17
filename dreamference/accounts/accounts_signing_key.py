"""One key of the primary's signing-key set."""

from dataclasses import dataclass

from cryptography.hazmat.primitives.asymmetric import rsa


@dataclass(frozen=True)
class SigningKey:
    """One key of the set: its id, public half and (until it is deleted) private half."""

    kid: str
    private: rsa.RSAPrivateKey | None
    public: rsa.RSAPublicKey
