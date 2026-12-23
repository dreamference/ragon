"""Every order in which the answers to a browser's sign-ins and sign-outs can arrive (tracker #707).

The rule: a sign-in replaces only the sign-in that was there when it was submitted, a sign-out ends only
the sign-in it was clicked on, and "Signed out." is said only when the node has ended it. Two tabs run
the shipped pages; the harness holds each answer, with its cookies, until the test delivers it.
"""

from __future__ import annotations

import json
import shutil
import subprocess
from pathlib import Path

import pytest

STATIC = Path(__file__).resolve().parent.parent / "ragon-rs" / "web" / "static"
HARNESS = Path(__file__).resolve().parent / "signin_orders_harness.js"
NODE = shutil.which("node")
DEVICE_JS = (STATIC / "device-session.js").read_text()
FAILED = "Request failed."

pytestmark = pytest.mark.skipif(NODE is None, reason="node is not installed")

PAGES = {"device": "login.js", "plain": "login.js", "account": "account.js"}


def run(page: str, steps: list[list[str]], js: str | None = None, **others: object) -> dict:
    script = js or (STATIC / PAGES[page]).read_text()
    payload = {"deviceJs": DEVICE_JS, "js": script, "page": page, "steps": steps, **others}
    done = subprocess.run(
        [NODE, str(HARNESS)], input=json.dumps(payload), capture_output=True, text=True, timeout=60
    )
    assert done.returncode == 0, done.stderr[-2000:]
    return json.loads(done.stdout)


def grant(page: str) -> str:
    return "token" if page == "account" else "logins"


def end(page: str) -> str:
    return "account:sign-out" if page == "account" else "session"


@pytest.mark.parametrize("page", PAGES)
@pytest.mark.parametrize("stored", [None, 5])
@pytest.mark.parametrize("numbers", [[6, 7], [7, 6]])
@pytest.mark.parametrize("first", ["a", "b"])
def test_of_two_sign_ins_on_their_way_the_first_answer_stands(page, stored, numbers, first):
    if page == "device" and stored:
        pytest.skip("covered below: this page is shown to a browser that is signed out")
    second = "b" if first == "a" else "a"
    what = grant(page)
    steps = [["a", "submit"], ["b", "submit"], ["answer", first, what], ["answer", second, what]]
    out = run(page, steps, numbers=numbers, stored=stored)
    kept = numbers[0] if first == "a" else numbers[1]
    lost = next(n for n in numbers if n != kept)
    assert out["held"] == kept
    assert kept in out["alive"] and lost not in out["alive"], "only the overtaken grant is ended"
    if page == "device":
        assert out["cookies"] == [kept]
    if page == "plain":
        assert out["node"] == kept


@pytest.mark.parametrize("numbers", [[6, 7], [7, 6]])
@pytest.mark.parametrize("first", ["a", "b"])
def test_a_device_sign_in_over_a_stored_one_replaces_it_once(numbers, first):
    second = "b" if first == "a" else "a"
    steps = [["a", "submit"], ["b", "submit"]]
    steps += [["answer", first, "logins"], ["answer", second, "logins"]]
    out = run("device", steps, numbers=numbers, stored=5)
    kept = numbers[0] if first == "a" else numbers[1]
    assert out["held"] == kept and max(out["cookies"]) == kept


@pytest.mark.parametrize("page", PAGES)
@pytest.mark.parametrize("first", ["out", "in"])
def test_a_sign_in_after_the_click_on_sign_out_stands_in_both_orders(page, first):
    answers = {"out": ["answer", "a", end(page)], "in": ["answer", "b", grant(page)]}
    order = [answers["out"], answers["in"]] if first == "out" else [answers["in"], answers["out"]]
    out = run(page, [["a", "signOut"], ["b", "submit"], *order], numbers=[7], stored=6)
    assert (out["held"], out["alive"]) == (7, [6, 7] if page == "plain" else [7])
    if page == "device":
        assert out["cookies"] == [7], "the answer to the sign-out took the new cookie"
    if page == "plain":
        assert out["node"] == 7


@pytest.mark.parametrize("page", PAGES)
@pytest.mark.parametrize("first", ["out", "in"])
def test_a_sign_out_clicked_after_a_sign_in_was_sent_ends_both(page, first):
    answers = {"out": ["answer", "a", end(page)], "in": ["answer", "b", grant(page)]}
    order = [answers["out"], answers["in"]] if first == "out" else [answers["in"], answers["out"]]
    out = run(page, [["b", "submit"], ["a", "signOut"], *order], numbers=[7], stored=6)
    assert (out["held"], out["cookies"], 7 in out["alive"]) == (None, [], False)
    assert page == "account" or out["node"] is None


@pytest.mark.parametrize("page", ["device", "plain"])
@pytest.mark.parametrize("how", [502, "offline"])
def test_signed_out_is_said_only_when_the_node_has_ended_it(page, how):
    once = run(page, [["a", "signOut"]], stored=6, fail=[how])
    assert (once["said"]["a"], once["held"], once["left"]["a"]) == (FAILED, 6, [])
    again = run(page, [["a", "signOut"], ["a", "signOut"]], stored=6, fail=[how])
    assert (again["held"], again["cookies"], again["node"]) == (None, [], None)
    assert again["left"]["a"] == ["/"] if page == "device" else again["said"]["a"] == "Signed out."


@pytest.mark.parametrize("page", ["device", "plain"])
def test_a_failed_sign_out_keeps_the_renewed_tokens_for_the_next_try(page):
    # The access token ran out: the page renews it, and the second request to the node fails.
    out = run(page, [["a", "signOut"]], stored=6, fail=[401, 502])
    assert (out["said"]["a"], out["held"], out["refresh"]) == (FAILED, 6, "rt6-2")
    out = run(page, [["a", "signOut"], ["a", "signOut"]], stored=6, fail=[401, 502])
    assert (out["held"], out["node"], out["cookies"]) == (None, None, [])


def test_a_failed_sign_out_no_longer_stands_in_the_way_of_a_sign_in():
    steps = [["b", "submit"], ["a", "signOut"], ["answer", "b", "logins"]]
    out = run("plain", steps, stored=6, numbers=[7], fail=["offline"])
    assert (out["held"], out["node"]) == (7, 7)


def test_a_second_click_on_sign_out_is_newer_than_the_sign_in_between():
    steps = [["a", "signOut"], ["b", "submit"], ["a", "signOut"], ["answer", "b", "logins"]]
    out = run("plain", steps, stored=6, numbers=[7], fail=["offline"])
    assert (out["held"], out["node"], out["alive"]) == (None, None, [6])


def test_a_sign_out_ends_a_newer_sign_in_whose_page_never_stored_it():
    out = run("device", [["a", "signOut"]], stored=6, abandoned=7)
    assert (out["held"], out["cookies"], out["alive"]) == (None, [], [])


def test_a_sign_out_while_another_tab_renews_ends_the_renewed_sign_in():
    steps = [["a", "signOut"], ["renew"], ["answer", "a", "session"]]
    out = run("plain", steps, stored=6)
    assert (out["held"], out["node"]) == (None, None)


@pytest.mark.parametrize("kept", ["a", "b", "c"])
def test_the_sign_in_that_three_tabs_agreed_on_keeps_its_cookie(kept):
    numbers = {"a": 6, "b": 7, "c": 8}
    order = [kept, *(tab for tab in numbers if tab != kept)]
    steps = [[tab, "submit"] for tab in numbers] + [["answer", tab, "logins"] for tab in order]
    out = run("device", steps, numbers=list(numbers.values()), older=[4, 5])
    assert (out["held"], out["cookies"][-1]) == (numbers[kept], numbers[kept])
    # The older cookies stay until the stored sign-in shows itself; its sign-out ends them too.
    out = run("device", [*steps, ["a", "signOut"]], numbers=list(numbers.values()), older=[4, 5])
    assert (out["held"], out["cookies"], out["alive"]) == (None, [], [])


@pytest.mark.parametrize("sent", ["before", "after"])
def test_a_failed_second_sign_out_leaves_the_first_one_standing(sent):
    # Tab a's answer is on its way when the click in tab b fails.
    clicks = [["a", "signOut"], ["b", "signOut"]]
    steps = (
        [["c", "submit"], *clicks]
        if sent == "before"
        else [clicks[0], ["c", "submit"], *clicks[1:]]
    )
    steps += [["answer", "c", "logins"], ["answer", "a", "session"]]
    out = run("plain", steps, stored=6, numbers=[7], fail=["ok", "offline"])
    assert out["said"]["b"] == FAILED
    if sent == "before":
        assert (out["held"], out["node"], 7 in out["alive"]) == (None, None, False)
    else:
        assert (out["held"], out["node"]) == (7, 7), "sent after the click that stands"


@pytest.mark.parametrize("failed", [502, "offline", "lost"])
@pytest.mark.parametrize("request_", ["fail", "failDrop"])
def test_the_next_try_ends_what_a_failed_sign_out_left(failed, request_):
    once = run("device", [["a", "signOut"]], stored=6, abandoned=7, **{request_: [failed]})
    assert (once["said"]["a"], once["held"], once["left"]["a"]) == (FAILED, 6, [])
    again = [["a", "signOut"], ["a", "signOut"]]
    out = run("device", again, stored=6, abandoned=7, **{request_: [failed]})
    assert (out["held"], out["cookies"], out["alive"], out["left"]["a"]) == (None, [], [], ["/"])


def test_a_plain_sign_out_ends_the_older_cookies_and_the_nodes_session():
    out = run("plain", [["a", "signOut"]], stored=6, older=[4])
    assert (out["said"]["a"], out["cookies"], out["node"]) == ("Signed out.", [], None)


OLD_CLICK = {"of": 6, "turn": 0.25}  # as the script before the list of clicks stored it


def test_a_click_kept_by_the_previous_script_is_read():
    kept = {"ragon.session.leaving": json.dumps(OLD_CLICK)}
    out = run("plain", [["a", "submit"]], numbers=[7], kept=kept)
    assert (out["held"], out["node"]) == (7, 7)
    out = run("plain", [["a", "signOut"]], stored=6, kept=kept)
    assert (out["said"]["a"], out["held"], out["node"]) == ("Signed out.", None, None)
    # The old click is older than this sign-in, and a new one is newer.
    steps = [["b", "submit"], ["a", "signOut"], ["answer", "b", "logins"]]
    out = run("plain", steps, stored=6, numbers=[7], kept=kept)
    assert (out["held"], out["node"]) == (None, None)


@pytest.mark.parametrize("mark", [None, OLD_CLICK])
@pytest.mark.parametrize("session", [None, 6])
def test_what_a_sign_in_noted_with_the_previous_script_is_read(mark, session):
    """A company sign-in was begun with the previous script and comes back to this one."""
    then = {"session": session, "account": None, "mark": mark}
    kept = {"ragon.session.leaving": json.dumps(OLD_CLICK)} if mark else {}
    out = run("plain", [["a", "replaces", then]], stored=session, kept=kept)
    assert out["replaces"] is True
    newer = {"ragon.session.leaving": json.dumps([OLD_CLICK, {"of": 6, "turn": 0.5}])}
    out = run("plain", [["a", "replaces", then]], stored=session, kept=newer)
    assert out["replaces"] is False, "a click after it was sent"
