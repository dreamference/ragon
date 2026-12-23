"""The release check of the web page's sign-in (scripts/web_signin_release_check.py): its guards, not a node."""

import importlib.util
import json
import os
import re
from pathlib import Path

import pytest
import yaml

ROOT = Path(__file__).resolve().parent.parent
SCRIPT = ROOT / "scripts" / "web_signin_release_check.py"
SPEC = ROOT / "desktop" / "electron" / "e2e" / "web-signin.e2e.ts"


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


@pytest.fixture
def browsers():
    path = ROOT / "scripts" / "web_signin_browser_run.py"
    spec = importlib.util.spec_from_file_location("web_signin_browser_run", path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def _report(folder: Path, browsers, **stats: int) -> Path:
    """Playwright's JSON report of a run in which every account journey passed, with these counts."""
    specs = [
        {"title": f"{case} — it", "ok": True, "tests": [{"status": "expected"}]}
        for case in browsers.ACCOUNT_CASES
    ]
    counts = {"expected": len(specs), "skipped": 0, "unexpected": 0, "flaky": 0, **stats}
    path = folder / "report.json"
    path.write_text(json.dumps({"stats": counts, "suites": [{"specs": specs}]}))
    return path


@pytest.mark.parametrize("left", ["skipped", "unexpected", "flaky"])
def test_a_browser_run_holds_only_when_every_test_ran_and_passed(browsers, tmp_path, left):
    def holds(**stats: int) -> bool:
        report = _report(tmp_path, browsers, **stats)
        return browsers.check_report(report, "chromium", require_accounts=True)

    assert holds()
    assert not holds(**{left: 1})
    # The one journey left to the release check on a real node is named as the spec names it.
    assert f'test("{browsers.SIGNED_IN_AGENT_JOURNEY}' in SPEC.read_text()


@pytest.mark.parametrize("report", ["", "not json", "{}"])
def test_a_browser_run_without_a_report_does_not_hold(browsers, tmp_path, report):
    path = tmp_path / "report.json"
    path.write_text(report)
    assert not browsers.check_report(path, "chromium", require_accounts=True)


def test_a_browser_node_runs_the_built_ragon_in_a_home_of_its_own(browsers, tmp_path, monkeypatch):
    """Without an agent a signed-in user never gets past "Starting": the journeys would test nothing."""
    monkeypatch.setenv("CODEX_HOME", "/the/callers/own")
    ragon = tmp_path / "ragon"
    ragon.write_text("")
    node = tmp_path / "node"
    node.mkdir()
    env = browsers.node_env(node, ragon, 1234)
    assert (node / "no-ragon").resolve() == ragon
    assert env["HOME"] == env["CODEX_HOME"] == str(node / "home")
    assert env["DREAMFERENCE_VLLM_HOST"] == "127.0.0.1:1234"
    with pytest.raises(FileNotFoundError):
        browsers.node_env(node, tmp_path / "missing", 1234)


def _release_job(job: str) -> list[dict]:
    workflow = yaml.safe_load((ROOT / ".github" / "workflows" / "release-build.yml").read_text())
    return workflow["jobs"][job]["steps"]


def test_the_release_build_runs_the_browser_sign_in_on_every_surface(browsers):
    engines = {"chromium", "firefox", "webkit"}
    assert set(browsers.SURFACES) == {*engines, "chromium:phone", "webkit:phone"}
    steps = _release_job("ragon")
    runs = [step.get("run", "") for step in steps]
    gate = next(i for i, run in enumerate(runs) if "web_signin_browser_run.py" in run)
    installed = " ".join(
        re.findall(r"playwright install --with-deps ([^)\n]*)", " ".join(runs[: gate + 1]))
    )
    assert engines <= set(installed.split())
    assert "--ragon" in runs[gate]
    # Every surface, and nothing that lets a failure pass.
    assert "--surfaces" not in runs[gate] and "--grep" not in runs[gate] and "||" not in runs[gate]
    assert not steps[gate].get("continue-on-error") and "if" not in steps[gate]


def test_the_desktop_build_gives_the_packaged_sign_in_spec_its_accounts_service():
    step = next(
        s for s in _release_job("desktop") if s.get("name") == "Packaged app against the real ragon"
    )
    assert "export RAGON_E2E_ACCOUNTS_PYTHON=" in step["run"]
    spec = (ROOT / "desktop" / "electron" / "e2e" / "real-accounts.e2e.ts").read_text()
    # Set or not, the spec never skips on it: a missing input fails.
    assert "throw new Error" in spec and spec.count("test.skip(") == 1
