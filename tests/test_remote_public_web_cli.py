"""`ragon-admin web public status|renew|deny|allow|unlock|log` from the command line, on a scratch home.

`ragon-rs/web/tests/public_deny_cli.rs` runs the same commands against the node's sign-in.
"""

import hashlib
import json
import os
import stat
import sys
import time
from pathlib import Path

import pytest

from dreamference.cli.dreamference_cli_controller import main
from dreamference.node.service_key import set_windows_acl
from dreamference.remote import remote_public_web_admin
from dreamference.remote.remote_public_web_settings import PublicWebSettings
from dreamference.remote.remote_public_web_store import PublicWebStore
from dreamference.remote.remote_public_web_timer import PublicWebTimer

NAME = "node.example.test"

NEEDS_PAGE = pytest.mark.skipif(
    sys.platform == "win32", reason="only a node that runs Linux or macOS serves the page"
)


def run(*args: str) -> int:
    with pytest.raises(SystemExit) as exit_info:
        main(["web", "public", *args])
    return int(exit_info.value.code or 0)


def test_deny_bars_and_allow_lifts_the_bar(capsys) -> None:
    assert run("deny", " Ann ") == 0
    assert PublicWebStore().denied() == ["ann"]
    assert "ann is barred from the internet" in capsys.readouterr().out
    assert run("allow", "ANN") == 0
    assert PublicWebStore().denied() == []
    assert "ann may sign in from the internet" in capsys.readouterr().out


def test_unlock_leaves_the_request_the_sign_in_reads(capsys) -> None:
    assert run("unlock", " Ann ") == 0
    wanted = PublicWebStore().root / "unlock" / hashlib.sha256(b"ann").hexdigest()
    assert wanted.is_file()
    assert "ann is unlocked at its next sign-in" in capsys.readouterr().out


def access_log(days_ago: int, *routes: str, segment: str = "", at: int = 0) -> Path:
    """The web server's file of that UTC day (`public_log.rs`), a record a second from `at` on."""
    folder = Path("~/.local/state/dreamference/web-public").expanduser()
    folder.mkdir(mode=0o700, parents=True, exist_ok=True)
    day = int(time.time()) // 86_400 - days_ago
    path = folder / f"access-{day}{segment}.jsonl"
    rows = [{"time": day * 86_400 + at + n, "route": route} for n, route in enumerate(routes)]
    path.touch(mode=0o600)
    path.write_text("".join(json.dumps(row) + "\n" for row in rows), encoding="utf-8")
    return path


def shown(capsys) -> list[str]:
    return [json.loads(line)["route"] for line in capsys.readouterr().out.splitlines()]


@NEEDS_PAGE
def test_log_shows_the_newest_lines_of_the_access_log_in_order(capsys) -> None:
    assert run("log") == 0
    assert "No request from the internet has been logged." in capsys.readouterr().out
    access_log(3, "day-one")
    access_log(2, "two-early", segment=".older")
    access_log(2, "two-late", "two-last", at=5)
    assert run("log", "--lines", "3") == 0
    assert shown(capsys) == ["two-early", "two-late", "two-last"]
    assert run("log") == 0
    assert shown(capsys) == ["day-one", "two-early", "two-late", "two-last"]
    assert run("log", "--failures") == 0
    assert "No refused request from the internet has been logged." in capsys.readouterr().out


CUT_ROWS = [b'{"time":', '{"time": 1, "account": "é'.encode()[:-1]]


@NEEDS_PAGE
@pytest.mark.parametrize("cut", CUT_ROWS)
def test_log_shows_the_rows_before_a_cut_last_line(capsys, cut: bytes) -> None:
    with access_log(0, "before").open("ab") as log:
        log.write(cut)
    access_log(1, "day-before")
    assert run("log") == 0
    assert shown(capsys) == ["day-before", "before"]


@pytest.mark.parametrize("cut", CUT_ROWS)
def test_the_windows_reader_leaves_out_a_cut_last_line(monkeypatch, cut: bytes) -> None:
    path = access_log(0, "before")
    with path.open("ab") as log:
        log.write(cut)
    monkeypatch.setattr("dreamference.node.service_key.is_private_path", lambda _: True)
    rows = remote_public_web_admin.PublicWebAdmin._windows_events(path.parent, 0)
    assert [row["route"] for row in rows] == ["before"]


LONGEST_ROW = 8192  # `public_log::MAX_ROW_BYTES`
UNREADABLE = [
    pytest.param(
        b'{"time": 1, "account": "\xff"}\n',
        id="not-utf-8",
        marks=pytest.mark.xfail(strict=True, reason="bug #5400: shown with another name"),
    ),
    pytest.param(b'{"time":\n', id="not-json"),
    pytest.param(
        b"x" * LONGEST_ROW,
        id="tail-longer-than-a-row",
        marks=pytest.mark.xfail(strict=True, reason="bug #5400: left out in silence"),
    ),
]


@NEEDS_PAGE
@pytest.mark.parametrize("damage", UNREADABLE)
def test_log_reports_a_damaged_file(capsys, damage: bytes) -> None:
    with access_log(0, "before").open("ab") as log:
        log.write(damage)
    assert run("log") == 1
    assert "Could not read the public access log" in capsys.readouterr().out


@pytest.mark.parametrize("damage", UNREADABLE)
def test_the_windows_reader_reports_a_damaged_file(monkeypatch, damage: bytes) -> None:
    path = access_log(0, "before")
    with path.open("ab") as log:
        log.write(damage)
    monkeypatch.setattr("dreamference.node.service_key.is_private_path", lambda _: True)
    with pytest.raises(ValueError, match=r"decode|Expecting|longer"):
        list(remote_public_web_admin.PublicWebAdmin._windows_events(path.parent, 0))


@NEEDS_PAGE
def test_log_reads_rows_past_its_first_read_and_a_tail_just_short_of_a_row(capsys) -> None:
    routes = [f"route-{n}" for n in range(4000)]
    with access_log(1, *routes).open("ab") as log:
        log.write(b"x" * (LONGEST_ROW - 1))
    assert run("log", "--lines", "5000") == 0
    assert shown(capsys) == routes


@NEEDS_PAGE
@pytest.mark.xfail(strict=True, reason="bug #5400: refusals have no file of their own")
@pytest.mark.parametrize(("active", "count"), [(0, 9), (1, 10)])
def test_log_and_status_read_the_count_in_force(capsys, active: int, count: int) -> None:
    now = int(time.time())
    path = access_log(0, segment=".refused.recent")
    row = {"time": now, "route": "/auth/login", "status": 403, "count": [9, 10, active]}
    path.write_text(json.dumps(row) + "\n", encoding="utf-8")
    assert run("log") == 0
    assert json.loads(capsys.readouterr().out)["count"] == count
    assert run("status") == 0
    assert f"{count} failed sign-ins, 0 lockouts" in capsys.readouterr().out


@NEEDS_PAGE
@pytest.mark.xfail(strict=True, reason="bug #5400: a count has no two places")
@pytest.mark.parametrize("slots", [[1, 2, 2], [1, 2, -1], [1, 2], ["1", 2, 0]])
def test_log_reports_a_count_it_cannot_read(capsys, slots: list[object]) -> None:
    path = access_log(0)
    path.write_text(json.dumps({"time": int(time.time()), "count": slots}) + "\n", encoding="utf-8")
    assert run("log") == 1
    assert "Could not read the public access log" in capsys.readouterr().out


@NEEDS_PAGE
def test_log_removes_what_is_past_its_30_days_and_never_shows_it(capsys) -> None:
    expired = [
        access_log(31, "old-visitor"),
        access_log(31, "older-visitor", segment=".older"),
        access_log(30, "just-expired", segment=".failed"),
    ]
    other = expired[0].with_name("access-notes.jsonl")
    other.write_text("not-a-day\n", encoding="utf-8")
    assert run("log") == 0
    assert capsys.readouterr().out == "No request from the internet has been logged.\n"
    assert not any(path.exists() for path in expired)
    assert other.exists()
    kept = access_log(28, "recent-visitor")
    access_log(31, "old-visitor")
    assert run("log") == 0
    assert shown(capsys) == ["recent-visitor"]
    assert kept.exists()


@NEEDS_PAGE
def test_log_does_not_show_an_expired_file_it_cannot_remove(capsys, monkeypatch) -> None:
    def refuse(path: str, *, dir_fd: int | None = None) -> None:
        raise PermissionError(13, "Permission denied", path)

    path = access_log(31, "old-visitor")
    monkeypatch.setattr(os, "unlink", refuse)
    assert run("log") == 1
    out = capsys.readouterr().out
    assert "old-visitor" not in out
    assert f"{path} is past its 30 days and could not be removed" in out


@NEEDS_PAGE
def test_log_removes_nothing_from_a_folder_others_can_read(capsys) -> None:
    path = access_log(31, "old-visitor")
    path.parent.chmod(0o755)
    assert run("log") == 1
    assert "the access log directory is not private" in capsys.readouterr().out
    assert path.exists()


def test_log_on_windows_removes_nothing_and_still_hides_what_is_past_its_days(
    capsys, monkeypatch
) -> None:
    # Not only on Windows: its branch of the command runs here too, on this machine's files.
    monkeypatch.setattr(remote_public_web_admin, "POSIX", "")
    monkeypatch.setattr(stat, "FILE_ATTRIBUTE_REPARSE_POINT", 0x400 if os.name == "nt" else 0)
    expired = [access_log(31, "old-visitor"), access_log(30, "just-expired", segment=".failed")]
    kept = access_log(1, "recent-visitor")
    for path in (kept.parent, kept):
        set_windows_acl(path)
    before = {path: path.read_bytes() for path in (*expired, kept)}
    assert run("log") == 0
    assert shown(capsys) == ["recent-visitor"]
    assert {path: path.read_bytes() for path in kept.parent.iterdir()} == before


@NEEDS_PAGE
def test_log_with_zero_lines_shows_no_record(capsys) -> None:
    access_log(0, "visitor")
    assert run("log", "--lines", "0") == 0
    assert capsys.readouterr().out == ""


@NEEDS_PAGE
def test_log_removes_nothing_through_a_link(capsys) -> None:
    path = access_log(31, "old-visitor")
    moved = path.parent.with_name("elsewhere")
    path.parent.rename(moved)
    path.parent.symlink_to(moved)
    assert run("log") == 1
    assert "Could not read the public access log" in capsys.readouterr().out
    assert (moved / path.name).exists()


def test_status_and_renew_with_the_page_off(capsys) -> None:
    assert run("status") == 0
    assert "The public page is off." in capsys.readouterr().out
    assert run("renew") == 0
    assert capsys.readouterr().out == ""


@NEEDS_PAGE
def test_status_with_the_page_on(capsys, monkeypatch) -> None:
    monkeypatch.setattr(PublicWebTimer, "state", classmethod(lambda cls: "installed"))
    PublicWebSettings().write(NAME, staging=True)
    assert run("status") == 0
    out = capsys.readouterr().out
    assert f"no certificate is kept for {NAME}" in out
    assert f"public page: on, name {NAME}, authority staging" in out
    assert "renewal timer: installed" in out


@NEEDS_PAGE
def test_renew_with_the_page_on_renews_the_recorded_name(capsys, monkeypatch) -> None:
    from dreamference.remote.remote_public_web_certificate import PublicWebCertificate

    asked: list[tuple[str, bool]] = []

    def renew_if_due(self, name: str, *, staging: bool = False) -> str:
        asked.append((name, staging))
        return "kept"

    monkeypatch.setattr(PublicWebCertificate, "renew_if_due", renew_if_due)
    PublicWebSettings().write(NAME, staging=True)
    assert run("renew") == 0
    assert asked == [(NAME, True)]
    assert f"renewal for {NAME}: kept" in capsys.readouterr().out


def test_the_release_build_runs_the_command_line_bar_test() -> None:
    """Without this line the `#[ignore]`d Rust test would run nowhere."""
    root = Path(__file__).resolve().parents[1]
    workflow = (root / ".github/workflows/release-build.yml").read_text(encoding="utf-8")
    assert "--test public_deny_cli -- --ignored" in workflow
    assert 'RAGON_SOURCE_ROOT="$GITHUB_WORKSPACE"' in workflow


def test_log_reports_no_events_from_a_new_scratch_home(capsys) -> None:
    assert run("log") == 0
    assert "usage:" not in capsys.readouterr().err


@NEEDS_PAGE
def test_log_and_status_read_rotated_events_from_the_scratch_home(capsys) -> None:
    now = int(time.time())
    folder = Path.home() / ".local/state/dreamference/web-public"
    folder.mkdir(mode=0o700, parents=True)
    records = [
        {"time": now - 90000, "route": "/auth/login", "status": 401, "reason": "ExpiredFixture"},
        {
            "time": now,
            "route": "/auth/login",
            "status": 401,
            "reason": "WrongPassword",
            "lockout": True,
        },
        {"time": now, "route": "/auth/login", "status": 200, "reason": "Signed"},
    ]
    records.insert(1, {"time": now - 2, "route": "/auth/login", "status": 401, "reason": "BadName"})
    records.insert(
        2,
        {
            "time": now - 1,
            "route": "/auth/login",
            "status": 0,
            "reason": "RefusedSummary",
            "count": 3,
        },
    )
    for row, suffix in zip(
        records, ("", ".failed", ".counts-00.older", ".older", ".recent"), strict=True
    ):
        path = folder / f"access-{row['time'] // 86400}{suffix}.jsonl"
        path.touch(mode=0o600)
        with path.open("a") as out:
            print(json.dumps(row), file=out)
    assert run("log") == 0
    assert [json.loads(line) for line in capsys.readouterr().out.splitlines()] == records
    assert run("log", "--failures") == 0
    assert [json.loads(line)["reason"] for line in capsys.readouterr().out.splitlines()] == [
        "ExpiredFixture",
        "BadName",
        "RefusedSummary",
        "WrongPassword",
    ]
    assert run("status") == 0
    assert "5 failed sign-ins, 1 lockouts" in capsys.readouterr().out
