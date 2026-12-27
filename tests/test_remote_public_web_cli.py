"""`ragon-admin web public status|renew|deny|allow|unlock|log` from the command line, on a scratch home.

`ragon-rs/web/tests/public_deny_cli.rs` runs the same commands against the node's sign-in.
"""

import hashlib
import sys
from pathlib import Path

import pytest

from dreamference.cli.dreamference_cli_controller import main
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


def test_log_shows_the_newest_lines_of_the_access_log_in_order(capsys) -> None:
    assert run("log") == 0
    assert "No request from the internet has been logged." in capsys.readouterr().out
    folder = Path("~/.local/state/dreamference/web-public").expanduser()
    folder.mkdir(parents=True)
    (folder / "access-2026-01-01.log").write_text("day-one\n", encoding="utf-8")
    (folder / "access-2026-01-02.log.1").write_text("two-early\n", encoding="utf-8")
    (folder / "access-2026-01-02.log").write_text("two-late\ntwo-last\n", encoding="utf-8")
    assert run("log", "--lines", "3") == 0
    assert capsys.readouterr().out == "two-early\ntwo-late\ntwo-last\n"
    assert run("log") == 0
    assert capsys.readouterr().out == "day-one\ntwo-early\ntwo-late\ntwo-last\n"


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
