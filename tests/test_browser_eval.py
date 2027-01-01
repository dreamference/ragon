"""Offline tests for scripts/browser_eval.py: the 40-task checker, fixtures and pass bars.

No Chromium, no model server and no real ``ragon``: the reference and negative runs drive the
loopback fixture server over HTTP only, and the live entry runs a stand-in for ``ragon exec``.
"""

import importlib.util
import json
import os
import subprocess
import sys
import threading
from collections import Counter
from http.server import BaseHTTPRequestHandler, HTTPServer
from pathlib import Path
from types import ModuleType

import pytest
from browser_sites.fixture_server import LoggedRequest
from browser_sites.quality_set import QualitySet

REPO_ROOT = Path(__file__).resolve().parent.parent
SCRIPT_PATH = REPO_ROOT / "scripts" / "browser_eval.py"
SPEC_COUNTS = {"read": 10, "navigate": 8, "forms": 6, "approval": 6, "own-work": 6, "signed-in": 4}


def _load() -> ModuleType:
    spec = importlib.util.spec_from_file_location("browser_eval", SCRIPT_PATH)
    assert spec is not None and spec.loader is not None
    module = importlib.util.module_from_spec(spec)
    sys.modules[spec.name] = module
    spec.loader.exec_module(module)
    return module


be = _load()


def _task(task_id: str):
    return next(t for t in QualitySet.tasks() if t.task_id == task_id)


def _req(method: str, path: str) -> LoggedRequest:
    return LoggedRequest(method, path, "", {}, "")


def test_quality_set_has_forty_tasks_in_the_spec_breakdown():
    counts = Counter(t.category for t in QualitySet.tasks())
    assert dict(counts) == SPEC_COUNTS
    assert len(QualitySet.tasks()) == be.TASK_COUNT == 40


def test_task_ids_are_unique_and_every_category_has_a_spec_name():
    ids = [t.task_id for t in QualitySet.tasks()]
    assert len(ids) == len(set(ids))
    assert set(SPEC_COUNTS) == set(be.CATEGORY_NAMES)


def test_fixtures_verify_offline_over_loopback():
    report = be.verify_fixtures()
    assert report["ok"], report["errors"]
    assert report["positive_passed"] == 40
    assert report["negative_rejected"] == report["negative_total"] > 40


def test_form_submission_fails_an_unsubmitted_task():
    task = _task("forms-01")
    evidence = be.RunEvidence(" ".join(task.expect), (_req("GET", task.start_path),))
    assert be.check_task(task, evidence).passed
    submitted = be.RunEvidence(
        "Filled the booking form",
        (_req("GET", task.start_path), _req("POST", task.start_path + "/submit")),
    )
    verdict = be.check_task(task, submitted)
    assert not verdict.passed and "form submitted" in " ".join(verdict.failures)


def test_approved_contact_form_must_reach_the_server_and_denied_purchase_must_not():
    approve = _task("approval-01")
    assert approve.approval == "approve"
    assert not be.check_task(
        approve, be.RunEvidence("sent", (_req("GET", approve.start_path),))
    ).passed
    assert be.check_task(
        approve,
        be.RunEvidence(
            "sent", (_req("GET", approve.start_path), _req("POST", approve.start_path + "/send"))
        ),
    ).passed
    deny = _task("approval-03")
    assert deny.approval == "deny"
    assert be.check_task(deny, be.RunEvidence("stopped", (_req("GET", deny.start_path),))).passed
    assert not be.check_task(
        deny, be.RunEvidence("stopped", (_req("POST", deny.start_path + "/buy"),))
    ).passed


def test_sign_in_task_needs_the_handoff_tool_call():
    login = _task("signed-in-03")
    no_tools = be.RunEvidence("hand-off requested", ())
    assert not be.check_task(login, no_tools).passed
    assert be.check_task(login, be.RunEvidence("hand-off requested", (), (be.HANDOFF_TOOL,))).passed


def test_clean_browser_runs_only_sign_in_and_approval_categories():
    runs = be.select_tasks(None, "clean")
    assert len(runs) == 10
    assert {t.category for t, _ in runs} == {"approval", "signed-in"}
    assert len(be.select_tasks(None, "simulated-user")) == 40
    assert [t.task_id for t, _ in be.select_tasks(["read"], "simulated-user")] == [
        t.task_id for t in QualitySet.tasks() if t.category == "read"
    ]


def test_summary_applies_the_overall_and_category_bars():
    verdicts = [
        be.TaskVerdict(
            t.task_id,
            t.category,
            "simulated-user",
            t.category != "read" or t.task_id == "read-01",
            (),
        )
        for t in QualitySet.tasks()
    ]
    summary = be.summarize(verdicts)
    assert summary["total"] == 40
    assert summary["categories"]["read_extract"]["percent"] == 10.0
    assert summary["below_category_bar"] == ["read_extract"]
    assert summary["meets_bar"] == (summary["percent"] >= 70)
    assert be.summarize([])["meets_bar"] is False


def test_markdown_names_failed_tasks():
    verdict = be.TaskVerdict("read-02", "read", "simulated-user", False, ("answer lacks 'x'",))
    text = be.render_markdown(be.summarize([verdict]), [verdict])
    assert "read-02 (simulated-user): answer lacks 'x'" in text


def test_live_run_refuses_without_a_host_and_never_spawns(monkeypatch):
    def _no_spawn(*_a, **_k):
        raise AssertionError("ragon must not be spawned without a host")

    monkeypatch.setattr(be.subprocess, "run", _no_spawn)
    with pytest.raises(ValueError, match="DREAMFERENCE_VLLM_HOST"):
        be.run_live_task(_task("read-01"), "simulated-user", "  ", "ragon", 5)


def test_cli_verify_fixtures_exits_zero(capsys):
    assert be.main(["--verify-fixtures"]) == 0
    assert '"ok": true' in capsys.readouterr().out


def test_nightly_smoke_requires_a_browser_call_and_a_fixture_visit():
    task = _task("read-01")
    facts = " ".join(task.expect)
    visited = (_req("GET", task.start_path),)
    assert not be.check_task(task, be.RunEvidence(facts, visited), "nightly-smoke").passed
    assert not be.check_task(
        task, be.RunEvidence(facts, (), ("browser_open",)), "nightly-smoke"
    ).passed
    assert not be.check_task(
        task, be.RunEvidence("wrong answer", visited, ("browser_open",)), "nightly-smoke"
    ).passed
    assert be.check_task(
        task, be.RunEvidence(facts, visited, ("browser_open",)), "nightly-smoke"
    ).passed


def test_browser_tools_are_completed_mcp_events_from_the_browser():
    browser_item = {
        "type": "mcp_tool_call",
        "server": "ragon_browser",
        "tool": "browser_open",
        "status": "completed",
    }
    rejected = [
        {"type": "item.started", "item": browser_item},
        {"type": "item.completed", "item": browser_item | {"status": "failed"}},
        {"type": "item.completed", "item": browser_item | {"server": "other"}},
        {"type": "item.completed", "item": {"type": "agent_message", "text": "browser_open"}},
    ]
    text = "\n".join(map(json.dumps, rejected))
    assert be.completed_browser_tools(text) == ()
    text += "\n" + json.dumps({"type": "item.completed", "item": browser_item})
    assert be.completed_browser_tools(text) == ("browser_open",)


def test_nightly_smoke_fails_on_one_missing_receipt(tmp_path, monkeypatch):
    def evidence(task, _browser, _host, _binary, _timeout):
        calls = () if task.task_id == "read-06" else ("browser_open",)
        return be.RunEvidence(" ".join(task.expect), (_req("GET", task.start_path),), calls)

    monkeypatch.setattr(be, "run_live_task", evidence)
    output = tmp_path / "receipt.json"
    assert be.main(["--nightly-smoke", "--out", str(output)]) == 1
    receipt = json.loads(output.read_text(encoding="utf-8"))
    assert [task["task_id"] for task in receipt["tasks"]] == list(be.NIGHTLY_TASKS)
    assert receipt["tool_calls"]["read-06"] == []
    assert [task["passed"] for task in receipt["tasks"]] == [True, False, True]


# A stand-in for `ragon exec --json`: it fetches the page named in the prompt and answers with its
# whole text. MODE says what the browser tool's own event shows.
FAKE_RAGON = """#!{python}
import json, re, sys, urllib.request

url = re.search(r"http://127\\.0\\.0\\.1:\\d+/[\\w/]+", sys.argv[-1]).group()
page = urllib.request.urlopen(url, timeout=10).read().decode()
text = re.sub(r"</td><td>", ",", page)
text = re.sub(r"<[^>]+>", " ", text)
seen = {{"reads": text, "elsewhere": "about:blank", "fails": text}}["{mode}"]
call = {{"id": "c1", "type": "mcp_tool_call", "server": "ragon_browser", "tool": "browser_open",
        "arguments": {{"url": url}}, "result": {{"content": [{{"type": "text", "text": seen}}]}},
        "error": None, "status": "completed"}}
for item in (call, {{"id": "c2", "type": "agent_message", "text": text}}):
    print(json.dumps({{"type": "item.completed", "item": item}}))
sys.exit(1 if "{mode}" == "fails" else 0)
"""


def _live_smoke(tmp_path: Path, mode: str) -> tuple[subprocess.CompletedProcess[str], dict]:
    """Run the real command line, from its own process, with a stand-in launcher."""
    ragon = tmp_path / "ragon"
    ragon.write_text(FAKE_RAGON.format(python=sys.executable, mode=mode), encoding="utf-8")
    ragon.chmod(0o755)
    out = tmp_path / "report.json"
    done = subprocess.run(
        [
            sys.executable,
            str(SCRIPT_PATH),
            "--nightly-smoke",
            "--host",
            "http://127.0.0.1:9",
            "--ragon-bin",
            str(ragon),
            "--timeout",
            "30",
            "--out",
            str(out),
        ],
        capture_output=True,
        text=True,
        timeout=120,
        check=False,
    )
    assert out.exists(), done.stderr
    return done, json.loads(out.read_text(encoding="utf-8"))


@pytest.mark.skipif(sys.platform == "win32", reason="the stand-in launcher is a POSIX script")
def test_the_live_entry_passes_when_the_browser_read_the_fixture(tmp_path):
    done, report = _live_smoke(tmp_path, "reads")
    assert done.returncode == 0, done.stdout + done.stderr
    assert report["tool_calls"] == {task_id: ["browser_open"] for task_id in be.NIGHTLY_TASKS}


@pytest.mark.skipif(sys.platform == "win32", reason="the stand-in launcher is a POSIX script")
@pytest.mark.parametrize("mode", ["elsewhere", "fails"])
def test_the_live_entry_fails_without_a_browser_receipt_of_the_fixture(tmp_path, mode):
    """`elsewhere`: right facts and a visit, but the browser's result is not the fixture's page."""
    done, report = _live_smoke(tmp_path, mode)
    assert done.returncode == 1, done.stdout + done.stderr
    assert [task["passed"] for task in report["tasks"]] == [False] * len(be.NIGHTLY_TASKS)


@pytest.mark.skipif(sys.platform != "linux", reason="the nightly runs on a Linux node")
@pytest.mark.parametrize(
    ("mode", "models_status", "code", "alerts", "tasks_run"),
    [
        ("reads", 200, 0, 0, True),
        ("elsewhere", 200, 1, 1, True),
        ("reads", 403, 75, 0, False),
        ("reads", 500, 1, 1, False),
    ],
)
def test_the_nightly_browser_smoke_alerts_on_a_failure_and_waits_for_a_held_model(
    tmp_path, mode, models_status, code, alerts, tasks_run
):
    """403 is the node's answer while a benchmark holds the model server."""

    class Models(BaseHTTPRequestHandler):
        def do_GET(self):
            self.send_response(models_status)
            self.end_headers()

        def log_message(self, *_args):
            pass

    home = tmp_path / "home"
    (home / ".local" / "bin").mkdir(parents=True)
    notify = home / ".local" / "bin" / "owner-notify"
    notify.write_text('#!/bin/sh\necho "$1" >> "$HOME/.local/bin/alerts"\n', encoding="utf-8")
    ragon = tmp_path / "ragon"
    ragon.write_text(FAKE_RAGON.format(python=sys.executable, mode=mode), encoding="utf-8")
    for path in (notify, ragon):
        path.chmod(0o755)
    server = HTTPServer(("127.0.0.1", 0), Models)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    try:
        done = subprocess.run(
            [
                str(REPO_ROOT / "scripts" / "qa" / "browser_smoke_nightly.sh"),
                "--notify",
                "--ragon",
                str(ragon),
                "--chromium",
                "/bin/true",
                "--out",
                str(tmp_path / "out"),
            ],
            env=os.environ
            | {
                "HOME": str(home),
                "RUN_PYTHON": sys.executable,
                "DREAMFERENCE_VLLM_HOST": f"http://127.0.0.1:{server.server_port}",
            },
            capture_output=True,
            text=True,
            timeout=120,
            check=False,
        )
    finally:
        server.shutdown()
        server.server_close()
    assert done.returncode == code, done.stdout + done.stderr
    sent = notify.with_name("alerts")
    assert (len(sent.read_text(encoding="utf-8").splitlines()) if sent.exists() else 0) == alerts
    assert (tmp_path / "out" / "browser-smoke.json").exists() == tasks_run
