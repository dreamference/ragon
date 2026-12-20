"""Edges of the per-account home transaction (enterprise sign-in §3): refusals, one take, expiry."""

import json
import secrets

import pytest
from test_accounts_enterprise_clients import APPROVE, as_json
from test_accounts_enterprise_links import Primary
from test_accounts_enterprise_modes import HOME_ORIGIN, USER_PW, home

from dreamference.accounts.accounts_enterprise_home import (
    HOME_START_PATH,
    HOME_TAKE_PATH,
    MIN_HANDLE,
)
from dreamference.accounts.accounts_enterprise_preview import AccountsEnterprisePreview


@pytest.fixture
def p(tmp_path, monkeypatch):
    """A primary in Optional with the local user `ann` (the same set-up as the modes tests)."""
    monkeypatch.setattr(AccountsEnterprisePreview, "paired_members", classmethod(lambda cls: []))
    primary = Primary(tmp_path / "accounts.db")
    primary.store.create_user("ann", USER_PW)
    return primary


def open_home(p, handle=None):
    """Starts a home transaction; returns its handle and the code to enter at the primary."""
    handle = handle or secrets.token_urlsafe(24)
    status, started = home(p, HOME_START_PATH, handle=handle, origin=HOME_ORIGIN)
    assert status == 200, started
    return handle, started["user_code"]


def approve(p, tokens, code):
    status, _h, answer = as_json(p, APPROVE, {"user_code": code}, tokens["access_token"])
    assert (status, answer) == (200, {"approved": True})


def test_a_handle_shorter_than_the_minimum_is_refused_at_start(p):
    status, answer = home(p, HOME_START_PATH, handle="x" * (MIN_HANDLE - 1), origin=HOME_ORIGIN)
    assert (status, answer["error"]) == (400, "invalid")


def test_a_home_without_an_origin_is_refused_at_start(p):
    status, answer = home(p, HOME_START_PATH, handle=secrets.token_urlsafe(24), origin="")
    assert (status, answer["error"]) == (400, "invalid")


def test_a_home_cannot_start_while_company_sign_in_is_off(p):
    p.state.set_state("mode", "off")
    status, answer = home(p, HOME_START_PATH, handle=secrets.token_urlsafe(24), origin=HOME_ORIGIN)
    assert (status, answer["error"]) == (400, "off")


def test_a_take_before_the_approval_is_pending_and_keeps_the_code(p):
    p.oauth.device.clock = p.clock
    tokens = p.first("dana")
    handle, code = open_home(p)
    status, answer = home(p, HOME_TAKE_PATH, handle=handle, origin=HOME_ORIGIN)
    assert (status, answer["error"]) == (400, "authorization_pending")
    approve(p, tokens, code)
    status, session = home(p, HOME_TAKE_PATH, handle=handle, origin=HOME_ORIGIN)
    assert status == 200 and "refresh_token" in session


def test_a_wrong_origin_gets_nothing_and_leaves_the_approved_code_for_the_right_one(p):
    p.oauth.device.clock = p.clock
    tokens = p.first("dana")
    handle, code = open_home(p)
    approve(p, tokens, code)
    status, answer = home(p, HOME_TAKE_PATH, handle=handle, origin="https://evil.test")
    assert (status, answer["error"]) == (400, "invalid_grant")
    status, session = home(p, HOME_TAKE_PATH, handle=handle, origin=HOME_ORIGIN)
    assert status == 200 and "refresh_token" in session


def test_an_unknown_handle_is_an_expired_token(p):
    status, answer = home(p, HOME_TAKE_PATH, handle=secrets.token_urlsafe(24), origin=HOME_ORIGIN)
    assert (status, answer["error"]) == (400, "expired_token")


def test_the_token_set_is_given_once(p):
    p.oauth.device.clock = p.clock
    tokens = p.first("dana")
    handle, code = open_home(p)
    approve(p, tokens, code)
    assert home(p, HOME_TAKE_PATH, handle=handle, origin=HOME_ORIGIN)[0] == 200
    status, answer = home(p, HOME_TAKE_PATH, handle=handle, origin=HOME_ORIGIN)
    assert (status, answer["error"]) == (400, "expired_token")


def test_a_code_expires_after_five_minutes_even_when_approved(p):
    p.oauth.device.clock = p.clock
    tokens = p.first("dana")
    handle, code = open_home(p)
    approve(p, tokens, code)
    p.clock.now += 301
    status, answer = home(p, HOME_TAKE_PATH, handle=handle, origin=HOME_ORIGIN)
    assert (status, answer["error"]) == (400, "expired_token")


def test_starting_again_with_the_same_handle_drops_the_earlier_code(p, monkeypatch):
    p.oauth.device.clock = p.clock
    tokens = p.first("dana")
    handle = secrets.token_urlsafe(24)
    codes = iter(["ABCD2345", "EFGH6789"])
    monkeypatch.setattr(type(p.oauth.device), "new_user_code", classmethod(lambda cls: next(codes)))
    handle, first_code = open_home(p, handle)
    _same, second_code = open_home(p, handle)
    assert first_code != second_code
    status, _h, _answer = as_json(p, APPROVE, {"user_code": first_code}, tokens["access_token"])
    assert status != 200
    approve(p, tokens, second_code)
    assert home(p, HOME_TAKE_PATH, handle=handle, origin=HOME_ORIGIN)[0] == 200


def take_from(p, source, handle):
    """A take of `handle` as seen from the peer address `source`."""
    body = json.dumps({"handle": handle, "origin": HOME_ORIGIN}).encode()
    headers = {"content-type": "application/json", "x-ragon-peer": source}
    status, _h, answer = p.oauth.handle("POST", HOME_TAKE_PATH, headers, body)
    return status, answer


def test_takes_are_rate_limited_per_source_with_429(p):
    handle = secrets.token_urlsafe(24)
    statuses = [take_from(p, "192.0.2.9", handle)[0] for _ in range(40)]
    assert statuses[0] == 400
    assert statuses[-1] == 429
    status, answer = take_from(p, "192.0.2.77", handle)
    assert (status, answer["error"]) == (400, "expired_token")
