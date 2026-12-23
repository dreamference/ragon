"""The rendered quality check's rules, the publish workflow's gates, and the rollback script."""

from __future__ import annotations

import importlib.util
import subprocess
import sys
from pathlib import Path
from types import ModuleType
from typing import Any

import pytest
import yaml

ROOT = Path(__file__).resolve().parent.parent


def _load() -> ModuleType:
    spec = importlib.util.spec_from_file_location(
        "site_quality", ROOT / "scripts" / "site_quality.py"
    )
    assert spec is not None and spec.loader is not None
    module = importlib.util.module_from_spec(spec)
    sys.modules[spec.name] = module
    spec.loader.exec_module(module)
    return module


SQ = _load()


def _probe(**changes: Any) -> dict[str, Any]:
    probe: dict[str, Any] = {
        "defaults": {
            "bodyFont": "Times",
            "bodyMargin": "8px",
            "h1Font": "Times",
            "h1Weight": "700",
        },
        "sheets": [{"href": "/next/next.css", "rules": 300}],
        "body": {
            "font": "Inter",
            "margin": "0px",
            "background": "rgb(15, 20, 28)",
            "htmlBackground": "rgba(0, 0, 0, 0)",
            "color": "rgb(238, 242, 247)",
        },
        "tokens": {
            "bg": ["--color-bg", "rgb(15, 20, 28)"],
            "ink": ["--color-ink", "rgb(238, 242, 247)"],
        },
        "scrollWidth": 1440,
        "clientWidth": 1440,
        "innerHeight": 900,
        "pictures": [
            {
                "tag": "img",
                "name": "a.svg",
                "width": 400,
                "column": 600,
                "height": 300,
                "clipped": False,
            }
        ],
        "top": {"height": 64, "items": 8, "rows": 1, "bullets": 0},
        "heading": {
            "size": 56,
            "font": "Inter",
            "weight": "800",
            "spacing": "normal",
            "lineHeight": "60px",
            "color": "rgb(238, 242, 247)",
            "fill": "rgba(0, 0, 0, 0)",
            "background": "rgb(15, 20, 28)",
        },
        "largest": {"tag": "p", "text": "lead", "size": 20},
    }
    for key, value in changes.items():
        probe[key] = value
    return probe


def _judge(probe: dict[str, Any], errors: list[str] | None = None, width: int = 1440) -> list[str]:
    return SQ.judge(SQ.Shot(path="/", width=width, height=900, probe=probe, errors=errors or []))


def test_a_styled_page_passes() -> None:
    assert _judge(_probe()) == []


def test_an_unstyled_page_fails_on_the_tokens() -> None:
    body = {
        **_probe()["body"],
        "background": "rgba(0, 0, 0, 0)",
        "color": "rgb(0, 0, 0)",
        "font": "Times",
    }
    failed = _judge(_probe(body=body))
    assert any("not the token --color-bg" in line for line in failed)
    assert any("not the token --color-ink" in line for line in failed)
    assert any("browser default (Times)" in line for line in failed)


def test_layout_rules() -> None:
    failed = _judge(
        _probe(
            scrollWidth=1600,
            top={"height": 400, "items": 8, "rows": 6, "bullets": 8},
            pictures=[
                {
                    "tag": "img",
                    "name": "big.png",
                    "width": 900,
                    "column": 600,
                    "height": 1200,
                    "clipped": False,
                }
            ],
            largest={"tag": "p", "text": "huge", "size": 80},
        )
    )
    for part in (
        "overflow",
        "900 px wide in a 600",
        "1200 px tall",
        "6 rows",
        "bullet list",
        "not a bar",
        "larger than",
    ):
        assert any(part in line for line in failed), part


def test_heading_contrast() -> None:
    heading = {**_probe()["heading"], "color": "rgb(30, 35, 45)"}
    assert any("contrast" in line for line in _judge(_probe(heading=heading)))
    assert round(SQ.contrast("rgb(0, 0, 0)", "rgb(255, 255, 255)"), 1) == 21.0


def test_console_errors_and_failed_requests() -> None:
    events = [
        {
            "method": "Network.requestWillBeSent",
            "params": {"requestId": "1", "request": {"url": "/a.js"}},
        },
        {
            "method": "Network.loadingFailed",
            "params": {"requestId": "1", "errorText": "net::ERR_FAILED"},
        },
        {
            "method": "Network.responseReceived",
            "params": {"response": {"url": "/favicon.ico", "status": 404}},
        },
        {
            "method": "Runtime.consoleAPICalled",
            "params": {"type": "error", "args": [{"value": "boom"}]},
        },
        {
            "method": "Runtime.consoleAPICalled",
            "params": {"type": "log", "args": [{"value": "fine"}]},
        },
    ]
    errors = SQ.console_errors(events)
    assert errors == [
        "request /a.js failed: net::ERR_FAILED",
        "request /favicon.ico answered 404",
        "console.error: boom",
    ]
    assert any("console: console.error: boom" in line for line in _judge(_probe(), errors))


def test_the_publish_workflow_gates_and_verifies() -> None:
    workflow = yaml.safe_load(
        (ROOT / ".github" / "workflows" / "docs.yml").read_text(encoding="utf-8")
    )
    steps = workflow["jobs"]["build"]["steps"]
    runs = [step.get("run", "") + step.get("uses", "") for step in steps]
    upload = next(i for i, run in enumerate(runs) if "upload-pages-artifact" in run)
    for command in ("site_static_check.py _site", "--stamp", "site_quality.py _site"):
        assert next(i for i, run in enumerate(runs) if command in run) < upload, command
    verify = workflow["jobs"]["verify"]
    assert verify["needs"] == "deploy"
    verify_runs = " ".join(step.get("run", "") for step in verify["steps"])
    assert "site_quality.py https://ragon.dreamference.ai/ --expect-build" in verify_runs
    assert "git push" not in verify_runs and "revert" not in verify_runs
    assert verify["permissions"] == {"contents": "read"}


@pytest.mark.skipif(
    sys.platform == "win32", reason="scripts/site_rollback.sh is validated with POSIX bash -n"
)
def test_the_rollback_script_parses_and_never_pushes() -> None:
    script = ROOT / "scripts" / "site_rollback.sh"
    subprocess.run(["bash", "-n", str(script)], check=True)
    commands = [
        line
        for line in script.read_text(encoding="utf-8").splitlines()
        if not line.lstrip().startswith(("#", "echo"))
    ]
    assert not any("git push" in line for line in commands)


def test_a_chrome_that_starts_silent_is_closed_and_started_again(monkeypatch: Any) -> None:
    starts: list[Any] = []

    class FakeChrome:
        def __init__(self, binary: str, no_sandbox: bool) -> None:
            self.closed = False
            self.silent = len(starts) < 2
            starts.append(self)

        def send(self, method: str, timeout: float = 30) -> dict[str, Any]:
            if self.silent:
                raise RuntimeError(f"Chrome did not answer {method} in {timeout:.0f} s")
            return {}

        def close(self) -> None:
            self.closed = True

    monkeypatch.setattr(SQ, "Chrome", FakeChrome)
    monkeypatch.setattr(SQ.time, "sleep", lambda _s: None)
    chrome = SQ.started_chrome("chrome", True)
    assert chrome is starts[2] and [c.closed for c in starts] == [True, True, False]


def test_a_chrome_that_never_answers_still_fails_the_check(monkeypatch: Any) -> None:
    class Mute:
        def __init__(self, binary: str, no_sandbox: bool) -> None:
            pass

        def send(self, method: str, timeout: float = 30) -> dict[str, Any]:
            raise RuntimeError("silent")

        def close(self) -> None:
            pass

    monkeypatch.setattr(SQ, "Chrome", Mute)
    monkeypatch.setattr(SQ.time, "sleep", lambda _s: None)
    try:
        SQ.started_chrome("chrome", True)
    except RuntimeError:
        return
    raise AssertionError("a silent Chrome must fail the check")


def test_chrome_disables_desktop_keychain_prompts(monkeypatch: Any) -> None:
    seen: list[list[str]] = []

    class DummyProc:
        def wait(self, timeout: float | None = None) -> int:
            return 0

        def kill(self) -> None:
            pass

    def fake_popen(args: list[str], **kwargs: Any) -> DummyProc:
        seen.append(list(args))
        return DummyProc()

    monkeypatch.setattr(SQ.subprocess, "Popen", fake_popen)
    chrome = SQ.Chrome("google-chrome", True)
    try:
        assert "--password-store=basic" in seen[0]
        assert "--use-mock-keychain" in seen[0]
    finally:
        chrome.close()
