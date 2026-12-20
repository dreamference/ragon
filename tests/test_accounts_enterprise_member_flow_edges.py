"""Member flow edges: the freshness check, the company switch, the proof of the local side."""

import pytest
from test_accounts_enterprise_links import PASSWORD, Primary

from dreamference.accounts.accounts_enterprise_error import EnterpriseError
from dreamference.accounts.accounts_enterprise_provider import SKEW_S


@pytest.fixture
def primary(tmp_path):
    return Primary(tmp_path / "accounts.db")


def code_of(call, *args) -> str:
    with pytest.raises(EnterpriseError) as caught:
        call(*args)
    return caught.value.code


def test_fresh_wants_an_auth_time_that_is_a_number(primary):
    for claims in ({}, {"auth_time": "100"}, {"auth_time": True}, {"auth_time": None}):
        assert code_of(primary.flow.fresh, claims, 100.0) == "no-auth-time"


def test_fresh_allows_the_skew_on_both_sides_and_no_more(primary):
    now = primary.flow.state.clock()
    primary.flow.fresh({"auth_time": now - 10 - SKEW_S}, now - 10)
    primary.flow.fresh({"auth_time": now + SKEW_S}, now - 10)
    assert code_of(primary.flow.fresh, {"auth_time": now - 10 - SKEW_S - 1}, now - 10) == (
        "stale-login"
    )
    assert code_of(primary.flow.fresh, {"auth_time": now + SKEW_S + 1}, now - 10) == "stale-login"


def test_company_is_on_only_with_a_mode_and_a_usable_provider(primary):
    assert primary.flow.company_on() is True
    primary.state.set_state("mode", "off")
    assert primary.flow.company_on() is False
    primary.state.set_state("mode", "optional")
    assert primary.flow.company_on() is True
    primary.flow.state.config = lambda slot: None
    assert primary.flow.company_on() is False


def test_the_mode_route_gives_no_home_while_company_sign_in_is_off(primary):
    primary.state.set_state("mode", "off")

    status, answer = primary.flow.mode_route({}, {"host": "other.example.invalid:9"})

    assert (status, answer) == (200, {"enabled": False, "home": False})


def test_a_default_port_is_the_same_page_with_or_without_it(primary):
    config = primary.state.config("active")
    redirect = primary.flow.redirect_uri(config, primary.store.primary_name)
    host = redirect.split("//", 1)[1].split("/", 1)[0]
    scheme = redirect.split("://", 1)[0]
    bare = host.rsplit(":", 1)[0]
    default = {"https": "443", "http": "80"}[scheme]

    assert primary.flow.is_home(f"{bare}:{default}") is primary.flow.is_home(bare)
    assert primary.flow.is_home("host:not-a-port") is True


def test_the_local_proof_names_why_it_refused(primary):
    user = primary.store.create_user("alice", PASSWORD)
    tokens = primary.session("alice")
    headers = {"authorization": "Bearer " + tokens["access_token"]}
    signed = primary.flow.caller(headers)
    assert signed is not None and signed[0]["user_id"] == user["user_id"]

    assert code_of(primary.flow.signed_in_person, {}, PASSWORD) == "unauthorized"
    assert code_of(primary.flow.signed_in_person, headers, "wrong") == "wrong-password"
    assert primary.flow.signed_in_person(headers, PASSWORD)[0]["username"] == "alice"


def test_a_weak_password_cannot_be_the_local_proof(primary, monkeypatch):
    primary.store.create_user("alice", PASSWORD)
    tokens = primary.session("alice")
    headers = {"authorization": "Bearer " + tokens["access_token"]}
    monkeypatch.setattr(primary.flow.state.accounts.policy, "problem", lambda *_: "too short")

    assert code_of(primary.flow.signed_in_person, headers, PASSWORD) == "below-policy"


def test_the_first_route_answers_a_taken_name_with_409_and_logs_the_collision(primary):
    primary.first("dana")
    primary.provider.claim_changes = {"sub": "subject-0002"}
    started, answer = primary.sign_in()
    assert answer["reason"] == "first-sign-in", answer

    status, refused = primary.choose(started, "dana")

    assert status == 409, refused
    assert refused["error"] == "name-taken"
    assert any("event=oidc-collision" in line for line in primary.audit)


def test_the_sign_in_methods_show_the_masked_subject_and_the_provider_label(primary):
    user, _ = primary.linked_user()

    shown = primary.flow.methods(user)

    assert shown["password"] is True
    assert shown["company"]["subject"] != "subject-0001"
    assert shown["company"]["subject"].startswith("su")
    assert shown["company"]["suspended"] is False
    assert shown["available"] is True
    primary.state.set_state("mode", "off")
    assert primary.flow.methods(user)["available"] is False
