"""The default identity link: a proven (iss, sub) maps to nothing, and tokens are kept nowhere."""

import pytest

from dreamference.accounts.accounts_enterprise_identity import EnterpriseIdentity
from dreamference.accounts.accounts_enterprise_refusal import EnterpriseRefusal

ISS = "https://idp.org.example.invalid"
SUB = "acct-1"
CLAIMS = {"iss": ISS, "sub": SUB, "email": "acct-1@org.example.invalid"}


def test_the_default_resolves_to_no_link():
    """Every proven identity gets the no-link refusal, whatever it looks like."""
    refusal = EnterpriseIdentity().resolve_user(ISS, SUB, CLAIMS)

    assert isinstance(refusal, EnterpriseRefusal)
    assert refusal.code == "no-link"
    assert "linked to accounts on this node" in refusal.message


def test_the_refusal_is_stable_across_issuers_subjects_and_claims():
    """Different identities still resolve to the same refusal, never a user."""
    identity = EnterpriseIdentity()

    first = identity.resolve_user(ISS, SUB, CLAIMS)
    second = identity.resolve_user(ISS + "/tenant", "acct-2", {})

    assert (first.code, second.code) == ("no-link", "no-link")
    assert not isinstance(first, dict)
    assert not isinstance(second, dict)


def test_the_refusal_dataclass_is_frozen_and_keeps_its_fields():
    """The refusal carries a code and a sentence to show, and cannot be edited."""
    refusal = EnterpriseRefusal(
        "no-link", "Company sign-in is not yet linked to accounts on this node."
    )

    assert refusal.code == "no-link"
    assert refusal.message == "Company sign-in is not yet linked to accounts on this node."
    with pytest.raises(AttributeError):
        refusal.code = "other"


def test_store_provider_refresh_keeps_nothing_by_default():
    """The default link stores no refresh token anywhere."""
    assert EnterpriseIdentity().store_provider_refresh(ISS, SUB, "provider-refresh-a1") is None
