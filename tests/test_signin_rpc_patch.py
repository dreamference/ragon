"""Row 79: the sign-in request must reload the running server's auth (patch 0042).

The desktop's sign-in saves a session through `ragon_launcher::auth::signin_rpc::sign_in_with_replacement`; the
server only sees it, and the open thread only stays signed in under the right account, when the
handler then reloads the auth manager and announces the account. A handler that saved without
reloading leaves the desktop signed out while the session is valid. The real proof is the packaged
smoke (scripts/auth_e2e.sh E7, needs a Codex build); this checks the added handler's order on the
patch itself, so dropping the reload fails here without a build.
"""

import re
from pathlib import Path

PATCH = (
    Path(__file__).resolve().parent.parent / "codex-patches" / "0042-ragon-account-signin-rpc.patch"
)


def _handler() -> list[str]:
    added = [
        line[1:]
        for line in PATCH.read_text(encoding="utf-8").splitlines()
        if line.startswith("+") and not line.startswith("+++")
    ]
    start = next(i for i, line in enumerate(added) if "fn ragon_sign_in" in line)
    end = next(i for i in range(start + 1, len(added)) if added[i].startswith("    }"))
    return [line.strip() for line in added[start : end + 1]]


def _at(body: list[str], needle: str) -> int:
    hits = [i for i, line in enumerate(body) if needle in line]
    assert hits, f"the handler no longer has `{needle}`"
    return hits[0]


def test_a_successful_sign_in_reloads_the_servers_auth_before_it_answers():
    body = _handler()
    saved = _at(body, "signin_rpc::sign_in_with_replacement(")
    guard = _at(body, "if result.is_ok()")
    # Awaited: `reload` is async in the pinned Codex, and a future nobody awaits reloads nothing (#67).
    reload = _at(body, "self.auth_manager.reload().await;")
    answer = _at(body, "send_result(request_id")
    assert saved < guard < reload < answer


def test_the_reload_runs_only_on_success():
    body = _handler()
    guard = _at(body, "if result.is_ok()")
    reload = _at(body, "self.auth_manager.reload().await;")
    # the guard's block holds exactly the reload: one line, closed right after it.
    assert reload == guard + 1 and body[reload + 1] == "}"


def test_every_window_is_told_of_the_new_account_after_a_success():
    body = _handler()
    answer = _at(body, "send_result(request_id")
    signed = _at(body, "if signed_in")
    note = _at(body, "ServerNotification::AccountUpdated")
    assert answer < signed < note


HUNK = re.compile(r"@@ -\d+(?:,(\d+))? \+\d+(?:,(\d+))? @@")


def _miscounted(text: str) -> list[str]:
    """The hunk headers whose line counts are not the lines that follow them."""
    lines, wrong, at = text.splitlines(), [], 0
    while at < len(lines):
        header = lines[at]
        at += 1
        if not (match := HUNK.match(header)):
            continue
        body = []
        while at < len(lines) and lines[at][:1] in (" ", "+", "-", "\\"):
            if re.match(r"--- (a/|/dev/null)", lines[at]):
                break
            body.append(lines[at][0])
            at += 1
        old, new = (int(count or 1) for count in match.groups())
        if (old, new) != (
            len(body) - body.count("+") - body.count("\\"),
            len(body) - body.count("-") - body.count("\\"),
        ):
            wrong.append(header)
    return wrong


def test_every_hunk_header_counts_its_own_lines():
    # `git apply` stops at the header's count and drops the lines after it without a word: 0042 once
    # lost the last two braces of its account types that way, and only the Codex build noticed.
    patches = sorted(PATCH.parent.glob("*.patch"))
    assert PATCH in patches
    wrong = {
        p.name: found for p in patches if (found := _miscounted(p.read_text(encoding="utf-8")))
    }
    assert wrong == {}
    short = PATCH.read_text(encoding="utf-8").replace("+829,37 @@", "+829,35 @@")
    assert _miscounted(short) == ["@@ -829 +829,35 @@"]
