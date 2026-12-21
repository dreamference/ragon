"""The release check of the web page's sign-in (scripts/web_signin_release_check.py): its guards, not a node."""

import importlib.util
import os
from pathlib import Path

import pytest

SCRIPT = Path(__file__).resolve().parent.parent / "scripts" / "web_signin_release_check.py"
SPEC = Path(__file__).resolve().parent.parent / "desktop" / "electron" / "e2e" / "web-signin.e2e.ts"


@pytest.fixture
def check():
    spec = importlib.util.spec_from_file_location("web_signin_release_check", SCRIPT)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


@pytest.fixture
def creds(tmp_path):
    folder = tmp_path / "creds"
    folder.mkdir(mode=0o700)
    (folder / "admin-user").write_text("t-admin\n")
    (folder / "admin-pass").write_text("generated-in-the-test\n")
    return folder


def test_a_plain_http_page_on_another_machine_is_refused(check, creds):
    assert check.refusal("http://192.0.2.5:3100/", creds)
    assert check.refusal("https://node.example:3100/", creds) is None
    assert check.refusal("http://127.0.0.1:3100/", creds) is None


def test_a_folder_that_others_can_read_or_without_the_admin_files_is_refused(check, creds):
    if os.name != "nt":
        creds.chmod(0o755)
        assert "700" in check.refusal("https://node.example:3100/", creds)
        creds.chmod(0o700)
    (creds / "admin-pass").unlink()
    assert "admin-pass" in check.refusal("https://node.example:3100/", creds)


def test_the_spec_gets_the_page_and_the_folder_and_never_a_password(check, creds):
    env = check.environment("https://node.example:3100/", creds, {"PATH": "/usr/bin"})
    assert env["RAGON_WEB_SIGNIN_DIR"] == str(creds)
    assert "generated-in-the-test" not in " ".join(env.values())
    assert not any("PASS" in key for key in env)


def test_the_run_is_headless_one_spec(check):
    run = check.command(Path(), display=True)
    assert run[-1] == "web-signin.e2e.ts" and run[:3] == ["npx", "playwright", "test"]
    assert os.fspath(SPEC).endswith("web-signin.e2e.ts") and SPEC.is_file()


@pytest.mark.parametrize(
    "url",
    [
        "http://127.0.0.1:1@evil.example/",
        "http://localhost:80@evil.example/",
        "https://admin:pw@node.example:3100/",
        "http://127.0.0.1.evil.example:3100/",
        "http://localhost.evil.example/",
        "http://127.0.0.1:99999/",
    ],
)
def test_an_address_that_only_starts_like_a_loopback_or_carries_userinfo_is_refused(
    check, creds, url
):
    assert check.refusal(url, creds)


def test_a_timed_out_spec_is_a_failure_not_a_traceback(check, creds, monkeypatch, capsys):
    def slow(*args, **kwargs):
        raise check.subprocess.TimeoutExpired("npx", 1)

    monkeypatch.setattr(check.subprocess, "run", slow)
    code = check.main(["--url", "http://localhost:3100/", "--creds", str(creds)])
    assert code == 1
    assert "FAILED" in capsys.readouterr().out
