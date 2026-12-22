"""Unit tests for the automated phone-emulator and Matrix QA scripts."""

from __future__ import annotations

import importlib.util
import re
import subprocess
import sys
from pathlib import Path
from typing import Any

import pytest

REPO_ROOT = Path(__file__).resolve().parent.parent
SCRIPTS_QA = REPO_ROOT / "scripts" / "qa"


def _load_module(name: str, path: Path) -> Any:
    """Import a script module from `scripts/qa` without touching global sys.path permanently."""
    inserted = False
    if str(SCRIPTS_QA) not in sys.path:
        sys.path.insert(0, str(SCRIPTS_QA))
        inserted = True
    try:
        spec = importlib.util.spec_from_file_location(name, path)
        assert spec is not None and spec.loader is not None
        module = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(module)
        return module
    finally:
        if inserted:
            sys.path.remove(str(SCRIPTS_QA))


def test_pairing_and_discovery_path_matching() -> None:
    """Commits touching pairing or discovery paths trigger the real-phone rule."""
    phone_qa = _load_module("run_phone_qa", SCRIPTS_QA / "run_phone_qa.py")

    must_match = (
        "ragon-rs/web/src/qr.rs",
        "ragon-rs/web/src/devices.rs",
        "ragon-rs/web/src/auth.rs",
        "ragon-rs/web/src/cli.rs",
        "ragon-rs/web/src/server.rs",
        "ragon-rs/web/static/pair.html",
        "ragon-rs/web/static/pair.js",
        "ragon-rs/web/static/devices.js",
        "ragon-rs/node-locator/src/lib.rs",
        "ragon-web-rs/src/node_locator.rs",
        "ragon-rs/src/auth/commands.rs",
        "ragon-rs/chat/src/bindings.rs",
        "dreamference/node/node_advertiser.py",
        "dreamference/node/node_browser.py",
        "dreamference/node/node_service_file.py",
        "dreamference/node/node_pairing.py",
        "dreamference/node/pairing_requests.py",
        "dreamference/accounts/accounts_bindings.py",
    )
    for path in must_match:
        assert phone_qa.matches_pairing_or_discovery(path), f"expected match for {path}"

    must_ignore = (
        "dreamference/vllm_server/vllm_server.py",
        "ragon-rs/web/src/ask.rs",
        "docs/messengers.md",
        "scripts/qa/run_phone_qa.py",
    )
    for path in must_ignore:
        assert not phone_qa.matches_pairing_or_discovery(path), f"unexpected match for {path}"


def test_detect_changes_and_result_line_flags_real_phone(
    monkeypatch: pytest.MonkeyPatch,
    tmp_path: Path,
) -> None:
    """When git diff reports a pairing/discovery file, result line states 'real phone needed'."""
    phone_qa = _load_module("run_phone_qa", SCRIPTS_QA / "run_phone_qa.py")

    def fake_run(argv: list[str], **_kwargs: Any) -> subprocess.CompletedProcess[str]:
        assert argv[:3] == ["git", "-C", str(tmp_path)]
        return subprocess.CompletedProcess(
            argv,
            0,
            "docs/index.md\nragon-rs/web/src/qr.rs\nragon-rs/node-locator/src/lib.rs\n",
            "",
        )

    monkeypatch.setattr(phone_qa.subprocess, "run", fake_run)
    touched = phone_qa.detect_pairing_or_discovery_changes(tmp_path, "abc1234")
    assert touched == ["ragon-rs/node-locator/src/lib.rs", "ragon-rs/web/src/qr.rs"]

    results = [
        {
            "node": "mac",
            "engine": "android",
            "ok": True,
            "byName": {"ok": False, "detail": "http-421"},
        },
        {
            "node": "spark",
            "engine": "webkit",
            "ok": True,
            "byName": {"ok": True, "detail": "http-200"},
        },
    ]
    line = phone_qa.format_result_line(results, touched)
    assert line.startswith("PHONE-QA PASS:")
    assert "mac/android:by-addr=pass,by-name=fail(http-421)" in line
    assert "spark/webkit:by-addr=pass,by-name=pass(200)" in line
    assert "real phone needed (ragon-rs/node-locator/src/lib.rs, ragon-rs/web/src/qr.rs)" in line

    clean_line = phone_qa.format_result_line(results, [])
    assert "emulator sufficient" in clean_line
    assert "real phone needed" not in clean_line


def test_secret_masking_hides_codes_tokens_and_passwords() -> None:
    """Credentials, JWTs, API keys, and 8-digit pairing codes are masked."""
    phone_qa = _load_module("run_phone_qa", SCRIPTS_QA / "run_phone_qa.py")
    sample = (
        "Authorization: Bearer secret-tok "
        "key=sk-ragon-abcdef123456 "
        "jwt=eyJhbGciOi.eyJzdWIiOi.SflKxwRJ "
        "url=http://10.0.0.2:3140/pair?code=87654321 "
        "login=http://10.0.0.2:3140/login?code=a1b2c3d4e5f60718293a4b5c6d7e8f90 "
        '{"password": "my-secret-value", "ownerLoginUrl": "http://10.0.0.2:3140/login?code=deadbeef01234567"}'
    )
    masked = phone_qa.mask(sample)
    assert "secret-tok" not in masked
    assert "sk-ragon-abcdef123456" not in masked
    assert "eyJhbGciOi" not in masked
    assert "87654321" not in masked
    assert "a1b2c3d4e5f60718293a4b5c6d7e8f90" not in masked
    assert "deadbeef01234567" not in masked
    assert "my-secret-value" not in masked


def test_dry_run_and_units_touch_no_machine(
    capsys: pytest.CaptureFixture[str],
    tmp_path: Path,
) -> None:
    """`--dry-run`, `--mark-real-phone`, and `units` run offline without SSH."""
    phone_qa = _load_module("run_phone_qa", SCRIPTS_QA / "run_phone_qa.py")
    matrix_qa = _load_module("matrix_live_check", SCRIPTS_QA / "matrix_live_check.py")

    stamp = tmp_path / "stamp"
    assert phone_qa.main(["--mark-real-phone", "deadbeef", "--real-phone-stamp", str(stamp)]) == 0
    assert stamp.read_text(encoding="utf-8").strip() == "deadbeef"
    capsys.readouterr()

    rc = phone_qa.main(
        [
            "--dry-run",
            "--node",
            "mac=mac-alias",
            "--node",
            "spark=spark-alias",
            "--repo",
            str(tmp_path),
        ]
    )
    assert rc == 0
    out = capsys.readouterr().out
    assert "DRY-RUN PHONE-QA PASS:" in out

    assert phone_qa.main(["units", "--desktop", "desk", "--node", "mac=mac-alias"]) == 0
    units_out = capsys.readouterr().out
    assert "ragon-phone-qa.service" in units_out
    assert "ragon-phone-qa.timer" in units_out

    assert matrix_qa.main(["--node", "spark-alias", "--dry-run"]) == 0
    mx_out = capsys.readouterr().out
    assert "DRY-RUN MATRIX-QA PASS:" in mx_out


def test_phone_browser_driver_submits_real_pair_form_without_injected_fetch_bypass() -> None:
    """The phone browser driver must click the real /pair form and never fall back to page.evaluate fetch."""
    driver = (SCRIPTS_QA / "phone_browser_drive.mjs").read_text(encoding="utf-8")
    assert 'form[action="/pair"] button[type="submit"]' in driver
    assert "real-form-submit(/pair.js)" in driver
    assert "same-origin-fetch-fallback" not in driver
    assert "page.evaluate" not in driver


def test_phone_browser_driver_waits_for_the_request_the_sign_in_page_really_sends() -> None:
    """The sign-in step waits on the endpoint login.js posts to, not on a path the page never uses."""
    driver = (SCRIPTS_QA / "phone_browser_drive.mjs").read_text(encoding="utf-8")
    login = (REPO_ROOT / "ragon-rs/web/static/login.js").read_text(encoding="utf-8")
    base = re.search(r'var BASE = "([^"]+)"', login)
    assert base and 'post(BASE + "/logins", request)' in login
    assert f'endsWith("{base.group(1)}/logins")' in driver
    assert "/api/auth/session" not in driver


def test_a_windows_node_serves_on_the_port_asked_for() -> None:
    """The node's own firewall rule opens one port; the run can be made to use it."""
    run_phone_qa = _load_module("run_phone_qa", SCRIPTS_QA / "run_phone_qa.py")
    template = run_phone_qa.WIN_SERVE_PS
    assert "$port = (__PORTS__ |" in template
    script = run_phone_qa.win_script(template, "rpe-1", "", OPEN_PORT="$false", PORTS="3100")
    assert "$port = (3100 |" in script and "__" not in script
    args = run_phone_qa.build_parser().parse_args(["--windows-port", "3100"])
    assert args.windows_port == 3100


def test_phone_browser_driver_submits_real_pair_and_devices_forms_without_injected_fetch_bypass() -> (
    None
):
    """The phone browser driver must click the real /pair and all 4 /devices forms without page.evaluate."""
    driver = (SCRIPTS_QA / "phone_browser_drive.mjs").read_text(encoding="utf-8")
    assert 'form[action="/pair"] button[type="submit"]' in driver
    assert "real-form-submit(/pair.js)" in driver
    assert "real-form-submit(/devices.js)" in driver
    for action in ("/devices/pair", "/devices/phone", "/devices/scope", "/devices/revoke"):
        assert action in driver, f"missing real-browser click step for {action}"
    assert "same-origin-fetch-fallback" not in driver
    assert "page.evaluate" not in driver
