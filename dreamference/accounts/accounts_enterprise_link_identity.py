"""The identity hook of enterprise sign-in, answered from the account links (spec §4.1)."""

from collections.abc import Mapping
from typing import Any

from dreamference.accounts.accounts_enterprise_error import EnterpriseError
from dreamference.accounts.accounts_enterprise_identity import EnterpriseIdentity
from dreamference.accounts.accounts_enterprise_links import AccountsEnterpriseLinks
from dreamference.accounts.accounts_enterprise_refusal import EnterpriseRefusal


class EnterpriseLinkIdentity(EnterpriseIdentity):
    """`(iss, sub)` to the linked local account."""

    def __init__(self, links: AccountsEnterpriseLinks) -> None:
        """Binds the hook to the links."""
        self.links = links

    def resolve_user(
        self, iss: str, sub: str, claims: Mapping[str, Any]
    ) -> dict[str, Any] | EnterpriseRefusal:
        """The linked user; `no-link` for an unlinked identity, else why it is refused."""
        del claims
        try:
            user = self.links.signed_in(iss, sub)
        except EnterpriseError as error:
            return EnterpriseRefusal(error.code, str(error))
        if user is None:
            return EnterpriseRefusal("no-link", "This company account is not linked yet.")
        return user

    def store_provider_refresh(self, iss: str, sub: str, token: str) -> None:
        """Keeps the provider's refresh token on the link, sealed."""
        self.links.keep_refresh(iss, sub, token)
