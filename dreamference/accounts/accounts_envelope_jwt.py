"""The Admin envelope signer: its own key, never rolled with the JWT key set (ENTERPRISE_AUTH §6.2).

Members pin the primary's envelope public key at pairing, so the JWT rollover must never change
it. `admin-envelope-key.pem` sits beside `signing-key.pem`; on an upgrade it is a copy of the
existing signing key (every existing pin keeps verifying, nobody re-pairs). Its rotation belongs
with node certificates and fleet PKI (3.0).
"""

from pathlib import Path

from dreamference.accounts.accounts_jwt import KEY_FILE, AccountsJwt
from dreamference.accounts.accounts_key_set import ENVELOPE_FILE, AccountsKeySet


class AccountsEnvelopeJwt(AccountsJwt):
    """An `AccountsJwt` over the envelope key, with no rollover."""

    ROLLING = False

    @classmethod
    def open(cls, accounts_dir: Path, issuer: str, create: bool = True) -> "AccountsEnvelopeJwt":
        """Opens the envelope signer beside the account store.

        Args:
            accounts_dir: The folder of the account store.
            issuer: The envelope issuer.
            create: Make the envelope key (a copy of `signing-key.pem`, else a new key) when it is
                missing. False signs with `signing-key.pem` itself (the same key until the first
                rollover) and writes nothing: a move's relay on the old primary.
        """
        path = accounts_dir / ENVELOPE_FILE
        if create:
            path = AccountsKeySet.ensure_envelope(accounts_dir / KEY_FILE)
        elif not path.exists():
            path = accounts_dir / KEY_FILE
        return cls(path, issuer)
