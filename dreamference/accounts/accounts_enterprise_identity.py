"""Where the identity links plug into enterprise sign-in (spec §4).

Lane 1 proves who the person is at the provider. Which local account that is, whether one is
made, and where the provider's refresh token is kept belong to the links. Until those are in,
every sign-in is refused.
"""

from collections.abc import Mapping
from typing import Any

from dreamference.accounts.accounts_enterprise_refusal import EnterpriseRefusal


class EnterpriseIdentity:
    """Maps a proven `(iss, sub)` to a local account. This default refuses everyone."""

    def resolve_user(
        self, iss: str, sub: str, claims: Mapping[str, Any]
    ) -> dict[str, Any] | EnterpriseRefusal:
        """The local user of an identity, as `AccountsStore` returns users, or a refusal.

        Args:
            iss: The validated issuer, exactly as configured.
            sub: The validated subject.
            claims: The validated ID token's claims.

        Returns:
            dict[str, Any] | EnterpriseRefusal: The active user, or why there is none.
        """
        del iss, sub, claims
        return EnterpriseRefusal(
            "no-link", "Company sign-in is not yet linked to accounts on this node."
        )

    def store_provider_refresh(self, iss: str, sub: str, token: str) -> None:
        """Keeps the provider's refresh token of a linked identity, encrypted, for the re-check."""
        del iss, sub, token
