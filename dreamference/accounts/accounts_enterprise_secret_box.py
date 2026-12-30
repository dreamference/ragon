"""Encryption at rest of enterprise sign-in's secrets (ruling 3, spec §2).

AES-256-GCM with a key in a file of its own beside the account store, mode 0600, made on first
use. The client secret, a waiting token set and the provider refresh tokens are sealed with it,
each bound to what it is (the associated data), so one sealed value cannot be moved into
another's place.
"""

import base64
import os
import secrets
from pathlib import Path
from typing import Final

from cryptography.exceptions import InvalidTag
from cryptography.hazmat.primitives.ciphers.aead import AESGCM

from dreamference.accounts.accounts_enterprise_error import EnterpriseError
from dreamference.node.service_key import set_windows_acl

SECRET_KEY_FILE: Final[str] = "enterprise-secret.key"
SECRET_KEY_BYTES: Final[int] = 32
NONCE_BYTES: Final[int] = 12
SECRET_KEY_MODE: Final[int] = 0o600


class EnterpriseSecretBox:
    """Seals and opens short texts with the primary's enterprise key."""

    def __init__(self, path: Path) -> None:
        """Names the key file; it is read or made only when something is sealed or opened."""
        self.path = path

    def key(self) -> bytes:
        """The key, written with mode 0600 from its first byte when there is none."""
        if not self.path.exists():
            self.path.parent.mkdir(parents=True, exist_ok=True)
            made = self.path.with_name(f"{self.path.name}.{os.getpid()}.{secrets.token_hex(4)}.new")
            fd = os.open(made, os.O_CREAT | os.O_EXCL | os.O_WRONLY, SECRET_KEY_MODE)
            with os.fdopen(fd, "wb") as handle:
                handle.write(os.urandom(SECRET_KEY_BYTES))
                # On disk before it gets its name: a power cut must not leave it empty.
                handle.flush()
                os.fsync(handle.fileno())
            try:
                # A link never replaces: of two processes making the key, one wins.
                os.link(made, self.path)
            except FileExistsError:
                pass
            finally:
                made.unlink()
        self.path.chmod(SECRET_KEY_MODE)
        set_windows_acl(self.path, private=True)
        key = self.path.read_bytes()
        if len(key) != SECRET_KEY_BYTES:
            raise EnterpriseError("secret-key", "The enterprise secret key file is damaged.")
        return key

    def seal(self, text: str, purpose: str) -> str:
        """Encrypts a text bound to `purpose`."""
        nonce = os.urandom(NONCE_BYTES)
        sealed = AESGCM(self.key()).encrypt(nonce, text.encode(), purpose.encode())
        return base64.b64encode(nonce + sealed).decode("ascii")

    def open(self, sealed: str, purpose: str) -> str:
        """Decrypts what `seal` made for the same purpose."""
        try:
            raw = base64.b64decode(sealed, validate=True)
            plain = AESGCM(self.key()).decrypt(
                raw[:NONCE_BYTES], raw[NONCE_BYTES:], purpose.encode()
            )
        except (ValueError, InvalidTag) as error:
            raise EnterpriseError(
                "secret-key", "A stored secret cannot be decrypted with this node's key."
            ) from error
        return plain.decode()
