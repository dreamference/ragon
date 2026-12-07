"""Offline tests for scripts/browser_eval.py: the 40-task checker, fixtures and pass bars.

No Chromium, no model server and no ``ragon`` spawn: the reference and negative runs drive the
loopback fixture server over HTTP only.
"""

import importlib.util
import sys
from collections import Counter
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
