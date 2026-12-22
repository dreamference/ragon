"""The flow's small decisions: redirect address, masking, refusals, limiter, gates, handoff."""

from types import SimpleNamespace

import pytest

from dreamference.accounts.accounts_enterprise_error import EnterpriseError
from dreamference.accounts.accounts_enterprise_flow import (
    RATE_LIMITED,
    REDIRECT_PATH,
    AccountsEnterpriseFlow,
)
from dreamference.accounts.accounts_enterprise_limiter import EnterpriseLimiter


class FakeState:
    def __init__(self, mode="optional", configs=None, handoffs=None, users=None):
        self._mode = mode
        self.configs = configs or {}
        self.handoffs = dict(handoffs or {})
        self.accounts = SimpleNamespace(user_by_id=lambda user_id: (users or {}).get(user_id))

    def mode(self):
        return self._mode

    def config(self, slot):
        return self.configs.get(slot)

    def take_handoff(self, handle):
        return self.handoffs.pop(handle, None)


def flow(state=None, limiter=None, opened=None):
    return AccountsEnterpriseFlow(
        state or FakeState(),
        (lambda user: opened.append(user) or {"session": 1})
        if opened is not None
        else (lambda u: {}),
        provider=object(),
        identity=object(),
        limiter=limiter,
    )


class Fixed(EnterpriseLimiter):
    def __init__(self, wait):
        self.wait = wait
        self.seen = []

    def admit(self, point, source):
        self.seen.append((point, source))
        return self.wait


def test_redirect_uri_uses_the_configured_origin_without_a_double_slash():
    assert AccountsEnterpriseFlow.redirect_uri({"web_origin": "https://sso.test/"}, "n1") == (
        "https://sso.test" + REDIRECT_PATH
    )
    assert AccountsEnterpriseFlow.redirect_uri({"web_origin": ""}, "n1") == (
        "https://n1.local:3100" + REDIRECT_PATH
    )


@pytest.mark.parametrize(
    ("subject", "shown"),
    [("", "…"), ("abcd", "…"), ("abcde", "ab…de"), ("a-long-subject-id", "a-…id")],
)
def test_mask_shows_only_the_ends_and_hides_a_short_subject(subject, shown):
    assert AccountsEnterpriseFlow.mask(subject) == shown


def test_text_returns_only_strings():
    fields = {"a": "x", "b": 5, "c": None, "d": ["x"]}
    assert [AccountsEnterpriseFlow.text(fields, k) for k in "abcde"] == ["x", "", "", "", ""]


def test_refusal_carries_retry_after_only_when_limited():
    plain = AccountsEnterpriseFlow.refusal(400, EnterpriseError("off", "Not on."))
    limited = AccountsEnterpriseFlow.refusal(429, EnterpriseError(RATE_LIMITED, "Slow.", 7))

    assert plain == (400, {"error": "off", "error_description": "Not on."})
    assert limited == (429, {"error": RATE_LIMITED, "error_description": "Slow.", "retry_after": 7})


def test_source_of_prefers_the_services_resolved_source():
    assert AccountsEnterpriseFlow.source_of({":source": "203.0.113.9"}) == "203.0.113.9"
    assert AccountsEnterpriseFlow.source_of({"x-ragon-local": "1"}) == "local"


def test_limited_raises_with_the_wait_and_passes_at_zero():
    ok = Fixed(0)
    flow(limiter=ok).limited("start", "1.2.3.4")
    assert ok.seen == [("start", "1.2.3.4")]

    with pytest.raises(EnterpriseError) as refused:
        flow(limiter=Fixed(9)).limited("start", "1.2.3.4")
    assert (refused.value.code, refused.value.wait) == (RATE_LIMITED, 9)
    assert "9 s" in str(refused.value)


def test_require_on_refuses_only_while_off():
    flow(FakeState("optional")).require_on()
    with pytest.raises(EnterpriseError) as refused:
        flow(FakeState("off")).require_on()
    assert refused.value.code == "off"


@pytest.mark.parametrize(
    ("config", "revision", "code"),
    [
        (None, None, "changed"),
        ({"revision": 3, "approved": True, "client_id": "c", "sealed_secret": "s"}, 2, "changed"),
        (
            {"revision": 3, "approved": False, "client_id": "c", "sealed_secret": "s"},
            3,
            "not-configured",
        ),
        (
            {"revision": 3, "approved": True, "client_id": "", "sealed_secret": "s"},
            None,
            "not-configured",
        ),
        (
            {"revision": 3, "approved": True, "client_id": "c", "sealed_secret": ""},
            None,
            "not-configured",
        ),
    ],
)
def test_usable_refuses_a_missing_stale_or_incomplete_revision(config, revision, code):
    with pytest.raises(EnterpriseError) as refused:
        flow(FakeState(configs={"active": config})).usable("active", revision)
    assert refused.value.code == code


def test_usable_returns_a_complete_approved_current_revision():
    config = {"revision": 3, "approved": True, "client_id": "c", "sealed_secret": "s"}
    assert flow(FakeState(configs={"active": config})).usable("active", 3) is config


def test_start_route_maps_a_refusal_to_400_and_a_limit_to_429():
    off = flow(FakeState("off"), limiter=Fixed(0))
    audited = []
    off.audit = lambda purpose, username, result: audited.append((purpose, username, result))
    off.start = lambda *a: (_ for _ in ()).throw(EnterpriseError("off", "Not on."))
    assert off.start_route({}, {})[0] == 400
    off.start = lambda *a: (_ for _ in ()).throw(EnterpriseError(RATE_LIMITED, "Slow.", 4))
    status, body = off.start_route({}, {})

    assert (status, body["retry_after"]) == (429, 4)
    assert audited == [("start", "-", "off"), ("start", "-", RATE_LIMITED)]


def test_handoff_opens_a_session_once_and_an_unknown_handle_is_invalid_grant():
    opened = []
    state = FakeState(handoffs={"h1": "u1"}, users={"u1": {"username": "ann"}})
    f = flow(state, opened=opened)

    assert f.handoff_route({}, {"handle": "h1"}) == (200, {"session": 1})
    assert f.handoff_route({}, {"handle": "h1"})[0] == 400
    assert f.handoff_route({}, {"handle": 5})[1]["error"] == "invalid_grant"
    assert opened == [{"username": "ann"}]


def test_handoff_for_a_removed_user_is_refused_and_opens_nothing():
    opened = []
    f = flow(FakeState(handoffs={"h": "gone"}, users={}), opened=opened)

    assert f.handoff_route({}, {"handle": "h"})[0] == 400
    assert opened == []
