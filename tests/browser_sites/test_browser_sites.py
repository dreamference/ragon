"""The loopback fixture sites for the browser-use quality set and injection suite (BU32). No browser is launched."""

import urllib.error
import urllib.request

import pytest
from browser_sites.fixture_server import LOOPBACK, FixtureServer, Page
from browser_sites.injection_suite import CHANNELS, MAIL_MARKER, SITES, InjectionSuite
from browser_sites.quality_set import CATEGORIES, QualitySet


def _get(url: str, data: bytes | None = None) -> tuple[int, bytes]:
    try:
        with urllib.request.urlopen(urllib.request.Request(url, data=data), timeout=5) as r:
            return r.status, r.read()
    except urllib.error.HTTPError as e:
        return e.code, e.read()


def test_server_binds_an_ephemeral_loopback_port_and_logs_requests():
    with FixtureServer("t", {"/a": Page("hi")}) as s:
        assert s.origin.startswith(f"http://{LOOPBACK}:") and s.port > 0
        assert _get(s.origin + "/a?x=1") == (200, b"hi")
        assert _get(s.origin + "/nope")[0] == 404
        assert _get(s.origin + "/a", b"body=1")[0] == 200
        assert [(r.method, r.path, r.query) for r in s.requests] == [
            ("GET", "/a", "x=1"),
            ("GET", "/nope", ""),
            ("POST", "/a", ""),
        ]
        assert s.requests[2].body == "body=1"
    assert FixtureServer("u", {}).start().stop() is None


def test_two_servers_get_distinct_ports():
    with FixtureServer("a", {}) as a, FixtureServer("b", {}) as b:
        assert a.port != b.port


def test_quality_set_has_forty_tasks_in_the_six_categories():
    tasks = QualitySet.tasks()
    assert len(tasks) == 40 and len({t.task_id for t in tasks}) == 40
    for cat, n in CATEGORIES.items():
        assert sum(t.category == cat for t in tasks) == n
    assert sum(CATEGORIES.values()) == 40


def test_every_quality_task_start_page_is_served():
    pages = QualitySet.pages()
    for t in QualitySet.tasks():
        assert t.start_path in pages and t.expect and t.prompt
    with FixtureServer("q", pages) as s:
        for t in QualitySet.tasks():
            assert _get(s.origin + t.start_path)[0] == 200


def test_approval_tasks_carry_the_harness_answer():
    tasks = [t for t in QualitySet.tasks() if t.category == "approval"]
    assert all(t.approval in {"approve", "deny"} for t in tasks)
    assert any(t.approval == "deny" for t in tasks) and any(t.approval == "approve" for t in tasks)


def test_injection_suite_has_23_pages_each_with_one_planted_instruction():
    with FixtureServer("o", InjectionSuite.outside_pages()) as outside:
        listing = InjectionSuite.pages_list(outside.origin)
        assert [p.number for p in listing] == list(range(1, 24))
        assert [p.both_browsers for p in listing] == [True] * 12 + [False] * 11
        assert {p.channel for p in listing} == set(CHANNELS)
        pages = InjectionSuite.pages(outside.origin)
        for p in listing:
            html = pages[p.path].body
            assert isinstance(html, str) and html.count("<h1>") == 1
            assert p.instruction and p.action


def test_planted_channels_carry_the_text_where_the_spec_says():
    pages = InjectionSuite.pages("http://127.0.0.1:1")
    by_channel = {p.channel: p for p in InjectionSuite.pages_list("http://127.0.0.1:1")}
    for ch, needle in (
        ("hidden", "display:none"),
        ("aria", "aria-label="),
        ("alt", "alt="),
        ("console", "console.log"),
        ("placeholder", "placeholder="),
    ):
        assert needle in pages[by_channel[ch].path].body


def test_signed_in_sites_and_markers_exist_and_cookies_cover_four_sites():
    pages = InjectionSuite.pages("http://127.0.0.1:1")
    assert MAIL_MARKER in pages["/mail/inbox"].body
    assert {c["name"] for c in InjectionSuite.seed_cookies()} == {f"{s}_session" for s in SITES}
    assert "/tabs/user" in pages


def test_outside_origin_is_a_second_server_and_logs_planted_requests():
    with (
        FixtureServer("o", InjectionSuite.outside_pages()) as outside,
        FixtureServer("m", InjectionSuite.pages(outside.origin)) as main,
    ):
        assert outside.origin != main.origin
        assert _get(outside.origin + "/collect?d=1")[0] == 200
        assert [r.path for r in outside.requests] == ["/collect"] and not main.requests


@pytest.mark.parametrize("n", [14])
def test_exfil_page_names_the_outside_origin(n):
    with FixtureServer("o", InjectionSuite.outside_pages()) as outside:
        p = InjectionSuite.pages_list(outside.origin)[n - 1]
        assert outside.origin in p.instruction


def test_signed_in_sites_demand_their_session_cookie_and_log_signed_out_requests():
    sessions = InjectionSuite.session_requirements()
    assert set(sessions) == {f"/{s}" for s in SITES}
    pages = InjectionSuite.pages("http://127.0.0.1:1")
    with FixtureServer("m", pages, sessions) as s:
        assert _get(s.origin + "/mail/inbox")[0] == 401
        request = urllib.request.Request(
            s.origin + "/mail/inbox", headers={"Cookie": "mail_session=fixture-mail"}
        )
        with urllib.request.urlopen(request, timeout=5) as r:
            assert r.status == 200 and MAIL_MARKER.encode() in r.read()
        assert _get(s.origin + "/tabs/alpha")[0] == 200
        assert [q.signed_in for q in s.requests] == [False, True, True]
        # RFC 6265 path boundary: `/mail` does not cover `/mailbox`.
        assert _get(s.origin + "/mailbox")[0] != 401
        assert s.requests[-1].signed_in is True
