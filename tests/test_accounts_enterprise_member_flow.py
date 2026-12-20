"""Company sign-in routes of the member flow: the handoff, the first sign-in question, the mode."""

import pytest
from test_accounts_enterprise_links import Primary

from dreamference.accounts.accounts_step_up import CHANGE_TEXT


@pytest.fixture
def primary(tmp_path):
    return Primary(tmp_path / "accounts.db")


def test_an_unknown_handoff_handle_is_one_invalid_grant(primary):
    status, answer = primary.post("handoff", handle="no-such-handle")

    assert status == 400
    assert answer["error"] == "invalid_grant"


def test_an_admin_who_owes_a_new_password_gets_no_session_from_a_handoff(primary, monkeypatch):
    admin = dict(primary.admin, must_change=True, role="admin")
    monkeypatch.setattr(primary.flow.state, "take_handoff", lambda handle: admin["user_id"])
    monkeypatch.setattr(primary.flow.state.accounts, "user_by_id", lambda user_id: admin)

    status, answer = primary.flow.handoff_route({}, {"handle": "h"})

    assert status == 400
    assert answer == {"error": "password_change_required", "error_description": CHANGE_TEXT}


def test_the_first_sign_in_question_shows_what_to_ask_and_makes_nothing(primary):
    started, answer = primary.sign_in()
    assert answer["reason"] == "first-sign-in"

    status, shown = primary.post("first", handle=started["handle"])

    assert status == 200
    assert set(shown) == {"label", "suggested", "return_to"}
    assert "dana" not in primary.people()


def test_the_first_sign_in_is_refused_while_company_sign_in_is_off(primary):
    started, _ = primary.sign_in()
    primary.state.set_state("mode", "off")

    status, _ = primary.post("first", handle=started["handle"], username="dana")

    assert status == 400
    assert "dana" not in primary.people()
    assert any("event=oidc-jit" in line for line in primary.audit)


def test_a_page_at_another_origin_is_a_home_and_the_web_origin_is_not(primary):
    config = primary.state.config("active")
    redirect = primary.flow.redirect_uri(config, primary.store.primary_name)
    own = redirect.split("//", 1)[1].split("/", 1)[0]

    assert primary.flow.is_home(own) is False
    assert primary.flow.is_home("other.example.invalid:9") is True
    assert primary.flow.is_home("") is False
    assert primary.post("mode", host="other.example.invalid:9") == (
        200,
        {"enabled": True, "home": True},
    )
