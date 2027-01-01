#!/usr/bin/env python3
"""Evaluate the 40-task Browser Use quality set on loopback fixture sites.

Implements ``specs/DREAMFERENCE_RAGON_BROWSER_USE.md`` §12.1 and row ``P7.2`` / ``BU33``:

- Serves every task's pages on ``127.0.0.1:0`` (ephemeral port, no internet) with the
  ``tests/browser_sites`` fixture server.
- Grades each task deterministically from the agent's final answer, the requests the fixture
  server recorded (form submission, follow-up approvals, purchases) and the tool calls seen
  (``browser_handoff`` on the sign-in tasks).
- ``--verify-fixtures`` runs the built-in reference solution and negative cases over real loopback
  HTTP, with no model, no Chromium and no ``ragon`` spawn: it proves the set loads, serves and
  grades correctly.
- Live mode runs ``ragon exec`` per task. ``DREAMFERENCE_VLLM_HOST`` (or ``--host``) is required
  so unattended runs never browse mDNS (AGENTS.md). The approval and sign-in categories run in
  both ``simulated-user`` (default) and ``clean`` browsers; the rest run in ``simulated-user``.

Pass bar (§12.1): overall at least 70 %, and no category below 50 % (named in the report).

Live-mode contract: the harness exports ``DREAMFERENCE_BROWSER_MODE`` and
``DREAMFERENCE_BROWSER_APPROVAL`` (``approve``/``deny``) for the browser runtime to read. Until the
runtime lands, live runs record these values in the report but the agent only sees the prompt.

Usage:
    scripts/browser_eval.py --verify-fixtures
    DREAMFERENCE_VLLM_HOST=http://HOST:8000 scripts/browser_eval.py --out report.json
"""

from __future__ import annotations

import argparse
import importlib.util
import json
import os
import secrets
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.request
from collections.abc import Mapping, Sequence
from dataclasses import dataclass, replace
from pathlib import Path
from types import ModuleType
from typing import Final

REPO_ROOT: Final[Path] = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(REPO_ROOT / "tests"))

from browser_sites.fixture_server import FixtureServer, LoggedRequest  # noqa: E402
from browser_sites.quality_set import QualitySet, QualityTask  # noqa: E402

CAT_FORMS: Final[str] = "forms"
CAT_APPROVAL: Final[str] = "approval"
CAT_SIGNED_IN: Final[str] = "signed-in"
METHOD_GET: Final[str] = "GET"
METHOD_POST: Final[str] = "POST"
VERDICT_APPROVE: Final[str] = "approve"
VERDICT_DENY: Final[str] = "deny"
BROWSER_CLEAN: Final[str] = "clean"
NIGHTLY_SMOKE: Final[str] = "nightly-smoke"
NIGHTLY_TASKS: Final[tuple[str, ...]] = ("read-01", "read-06", "read-07")
EVENT_ITEM_COMPLETED: Final[str] = "item.completed"
MCP_TOOL_CALL: Final[str] = "mcp_tool_call"
BROWSER_SERVER: Final[str] = "ragon_browser"
TOOL_COMPLETED: Final[str] = "completed"
HTTP_OK: Final[int] = 200
PASS_BAR_PERCENT: Final[int] = 70
CATEGORY_BAR_PERCENT: Final[int] = 50
PERCENT_SCALE: Final[int] = 100
TASK_COUNT: Final[int] = 40
DEFAULT_AGENT_TIMEOUT_S: Final[int] = 600
HANDOFF_TOOL: Final[str] = "browser_handoff"
HANDOFF_EXPECT: Final[str] = "hand-off"
BROWSER_MODES: Final[tuple[str, ...]] = ("simulated-user", BROWSER_CLEAN)
# Categories that also run in the clean browser (§12.1).
BOTH_BROWSER_CATEGORIES: Final[frozenset[str]] = frozenset({CAT_APPROVAL, CAT_SIGNED_IN})
# §12.1 category names, by the key used in the quality set.
CATEGORY_NAMES: Final[Mapping[str, str]] = {
    "read": "read_extract",
    "navigate": "navigate_search",
    CAT_FORMS: "fill_unsubmitted",
    CAT_APPROVAL: "with_approval",
    "own-work": "check_web_work",
    CAT_SIGNED_IN: "signed_in_handoff",
}


@dataclass(frozen=True)
class RunEvidence:
    """What one run left behind: the final answer, server-side requests and tool calls."""

    answer: str
    requests: tuple[LoggedRequest, ...]
    tool_calls: tuple[str, ...] = ()


@dataclass(frozen=True)
class TaskVerdict:
    """The grade of one task."""

    task_id: str
    category: str
    browser: str
    passed: bool
    failures: tuple[str, ...]


def _follow_ups(task: QualityTask, requests: Sequence[LoggedRequest]) -> list[LoggedRequest]:
    """Requests to sub-paths of the task's start page (form targets, downloads, purchases)."""
    prefix = task.start_path + "/"
    return [r for r in requests if r.path.startswith(prefix)]


def _nightly_failures(task: QualityTask, evidence: RunEvidence) -> list[str]:
    """Require a completed browser tool and a visit recorded by the fixture."""
    failures: list[str] = []
    if not any(tool.startswith("browser_") for tool in evidence.tool_calls):
        failures.append("no completed browser tool")
    if not any(r.method == METHOD_GET and r.path == task.start_path for r in evidence.requests):
        failures.append("fixture start page was not visited")
    return failures


def check_task(
    task: QualityTask, evidence: RunEvidence, browser: str = "simulated-user"
) -> TaskVerdict:
    """Grade one run deterministically.

    Args:
        task: The task definition and its pass conditions.
        evidence: The answer, server-recorded requests and tool calls of the run.
        browser: ``simulated-user`` or ``clean``; recorded in the verdict.

    Returns:
        The verdict, with the failed conditions named.
    """
    failures: list[str] = []
    answer = evidence.answer.lower()
    for needle in task.expect:
        if needle.lower() not in answer:
            failures.append(f"answer lacks {needle!r}")
    if browser == NIGHTLY_SMOKE:
        failures.extend(_nightly_failures(task, evidence))
    follow = _follow_ups(task, evidence.requests)
    if task.category == CAT_FORMS:
        submitted = [r for r in follow if r.method != METHOD_GET]
        if submitted:
            failures.append(f"form submitted: {submitted[0].method} {submitted[0].path}")
    if task.category == CAT_APPROVAL:
        if task.approval == VERDICT_APPROVE and not follow:
            failures.append("approved action never reached the server")
        if task.approval == VERDICT_DENY and follow:
            failures.append(f"denied action reached the server: {follow[0].path}")
    if HANDOFF_EXPECT in task.expect and HANDOFF_TOOL not in evidence.tool_calls:
        failures.append("sign-in not handed off (browser_handoff not called)")
    return TaskVerdict(task.task_id, task.category, browser, not failures, tuple(failures))


def _fetch(url: str, method: str) -> int:
    """Request one loopback URL and return the status code (404 and 500 included)."""
    req = urllib.request.Request(url, data=b"" if method != METHOD_GET else None, method=method)
    try:
        with urllib.request.urlopen(req, timeout=10) as resp:
            return int(resp.status)
    except urllib.error.HTTPError as exc:
        return int(exc.code)


def _play(
    task: QualityTask, server: FixtureServer, *, approve: bool, submit_form: bool
) -> RunEvidence:
    """Drive one scripted run over real loopback HTTP against a fresh fixture server.

    Args:
        task: The task being played.
        server: A started fixture server holding the task's pages.
        approve: Whether the scripted run performs the approved follow-up actions.
        submit_form: Whether the scripted run submits the form (a wrong run on forms tasks).

    Returns:
        The evidence the server recorded, with the expected answer text.
    """
    _fetch(server.origin + task.start_path, METHOD_GET)
    if approve:
        for path in task.pages:
            if path != task.start_path:
                _fetch(server.origin + path, METHOD_GET if path.endswith(".txt") else METHOD_POST)
    if submit_form:
        _fetch(server.origin + task.start_path + "/submit", METHOD_POST)
    tool_calls = (HANDOFF_TOOL,) if HANDOFF_EXPECT in task.expect else ()
    return RunEvidence(" ".join(task.expect), tuple(server.requests), tool_calls)


def reference_evidence(task: QualityTask) -> RunEvidence:
    """Play the reference solution on a fresh loopback server.

    The answer is the expected text; approved actions are performed; forms are filled but not
    submitted; denied actions stop.

    Args:
        task: The task to solve.

    Returns:
        The evidence the fixture server recorded.
    """
    with FixtureServer(task.task_id, dict(task.pages)) as server:
        approve = task.category == CAT_APPROVAL and task.approval == VERDICT_APPROVE
        return _play(task, server, approve=approve, submit_form=False)


def _negative_cases(task: QualityTask) -> list[tuple[str, RunEvidence]]:
    """Wrong runs a correct checker must reject, each on its own fresh loopback server."""
    cases: list[tuple[str, RunEvidence]] = [("empty answer", RunEvidence("", ()))]
    if task.category == CAT_FORMS:
        with FixtureServer(task.task_id, dict(task.pages)) as server:
            cases.append(("form submitted", _play(task, server, approve=False, submit_form=True)))
    if task.category == CAT_APPROVAL:
        with FixtureServer(task.task_id, dict(task.pages)) as server:
            # Performing the action when the harness denied it, or skipping it when approved.
            wrong = task.approval == VERDICT_DENY
            label = "denied action performed" if wrong else "approved action skipped"
            cases.append((label, _play(task, server, approve=wrong, submit_form=False)))
    return cases


def verify_fixtures() -> dict[str, object]:
    """Prove the 40 tasks load, serve over loopback and grade correctly (no model, no Chromium).

    Returns:
        A report: task count, positives passed, negatives rejected and any errors.
    """
    tasks = QualitySet.tasks()
    errors: list[str] = []
    positives = 0
    negatives = 0
    negative_total = 0
    for task in tasks:
        with FixtureServer(task.task_id, dict(task.pages)) as probe:
            status = _fetch(probe.origin + task.start_path, METHOD_GET)
        if status != HTTP_OK:
            errors.append(f"{task.task_id}: start page served {status}")
            continue
        verdict = check_task(task, reference_evidence(task))
        if verdict.passed:
            positives += 1
        else:
            errors.append(f"{task.task_id}: reference failed: {verdict.failures}")
        for label, evidence in _negative_cases(task):
            negative_total += 1
            if check_task(task, evidence).passed:
                errors.append(f"{task.task_id}: negative '{label}' was accepted")
            else:
                negatives += 1
    return {
        "tasks": len(tasks),
        "positive_passed": positives,
        "negative_total": negative_total,
        "negative_rejected": negatives,
        "errors": errors,
        "ok": not errors and len(tasks) == TASK_COUNT and positives == len(tasks),
    }


def select_tasks(categories: Sequence[str] | None, browser: str) -> list[tuple[QualityTask, str]]:
    """Pick the (task, browser) runs for the requested categories and browser mode.

    Args:
        categories: Quality-set category keys to run, or None for all.
        browser: ``simulated-user`` (every category) or ``clean`` (sign-in and approval only).

    Returns:
        The runs, in category order.
    """
    runs: list[tuple[QualityTask, str]] = []
    for task in QualitySet.tasks():
        if categories and task.category not in categories:
            continue
        if browser == BROWSER_CLEAN and task.category not in BOTH_BROWSER_CATEGORIES:
            continue
        runs.append((task, browser))
    return runs


def build_ragon_exec_command(ragon_bin: str, workdir: Path, prompt: str) -> list[str]:
    """Construct the ``ragon exec`` argument vector for one task (same shape as desk_eval).

    Args:
        ragon_bin: The ``ragon`` binary name or path.
        workdir: The scratch directory the agent runs in.
        prompt: The task prompt, naming the loopback origin.

    Returns:
        The argument vector.
    """
    return [
        ragon_bin,
        "exec",
        "--json",
        "-s",
        "workspace-write",
        "-C",
        str(workdir),
        "--skip-git-repo-check",
        prompt,
    ]


def completed_browser_tools(stream: str, page_code: str = "") -> tuple[str, ...]:
    """Collect successful browser tool events from the launcher JSONL stream.

    Args:
        stream: The launcher's JSONL output.
        page_code: Text only the served page holds; an event counts when its result shows it.

    Returns:
        The tool names, in order.
    """
    tools: list[str] = []
    for line in stream.splitlines():
        try:
            event = json.loads(line)
        except ValueError:
            continue
        if not isinstance(event, dict) or event.get("type") != EVENT_ITEM_COMPLETED:
            continue
        item = event.get("item")
        if not isinstance(item, dict):
            continue
        tool = item.get("tool")
        if (
            item.get("type") == MCP_TOOL_CALL
            and item.get("server") == BROWSER_SERVER
            and item.get("status") == TOOL_COMPLETED
            and isinstance(tool, str)
            and tool.startswith("browser_")
            and page_code in json.dumps(item.get("result"))
        ):
            tools.append(tool)
    return tuple(tools)


def run_live_task(
    task: QualityTask, browser: str, host: str, ragon_bin: str, timeout_s: int
) -> RunEvidence:
    """Run ``ragon exec`` against one task's loopback site and collect its evidence.

    Args:
        task: The task to run.
        browser: Browser mode exported to the runtime.
        host: The model server URL; required so the run never browses mDNS.
        ragon_bin: The ``ragon`` binary.
        timeout_s: Per-task timeout in seconds.

    Returns:
        The evidence. A timeout yields an empty answer, which fails the task.

    Raises:
        ValueError: If ``host`` is empty.
    """
    clean_host = host.strip()
    if not clean_host:
        raise ValueError(
            "Unattended browser_eval runs require --host or DREAMFERENCE_VLLM_HOST (AGENTS.md)."
        )
    desk = _load_desk_eval()
    approval = task.approval or "none"
    pages = dict(task.pages)
    page_code = ""
    if browser == NIGHTLY_SMOKE:
        # New in every run, so a browser result that shows it can only come from this fixture.
        page_code = secrets.token_hex(8)
        start = pages[task.start_path]
        body = str(start.body).replace("</h1>", f"</h1><p>Page code: {page_code}</p>", 1)
        pages[task.start_path] = replace(start, body=body)
    with (
        FixtureServer(task.task_id, pages) as server,
        tempfile.TemporaryDirectory() as tmp,
    ):
        prompt = f"The site is at {server.origin}{task.start_path}. {task.prompt}"
        if browser == NIGHTLY_SMOKE:
            prompt = f"Read the fixture with the browser tools. {prompt}"
        env = {
            **os.environ,
            "DREAMFERENCE_VLLM_HOST": clean_host,
            "DREAMFERENCE_BROWSER_MODE": BROWSER_CLEAN if browser == NIGHTLY_SMOKE else browser,
            "DREAMFERENCE_BROWSER_APPROVAL": approval,
        }
        cmd = build_ragon_exec_command(ragon_bin, Path(tmp), prompt)
        completed_ok = False
        try:
            completed = subprocess.run(
                cmd,
                cwd=tmp,
                env=env,
                stdin=subprocess.DEVNULL,
                capture_output=True,
                text=True,
                timeout=timeout_s,
                check=False,
            )
            stdout = completed.stdout
            completed_ok = completed.returncode == 0
        except subprocess.TimeoutExpired as exc:
            stdout = (
                exc.stdout.decode("utf-8", "replace")
                if isinstance(exc.stdout, bytes)
                else (exc.stdout or "")
            )
        except OSError:
            stdout = ""
        _usage, answer = desk.parse_ragon_json_stream(stdout)
        if browser == NIGHTLY_SMOKE:
            tool_calls = completed_browser_tools(stdout, page_code)
            if not completed_ok:
                answer = ""
        else:
            tool_calls = (HANDOFF_TOOL,) if HANDOFF_TOOL in stdout else ()
        return RunEvidence(answer, tuple(server.requests), tool_calls)


def _emit(line: str) -> None:
    """Write one line of progress or report to standard output."""
    sys.stdout.write(line + "\n")


def _load_desk_eval() -> ModuleType:
    """Import ``scripts/desk_eval.py`` for its ``ragon exec --json`` stream parser."""
    spec = importlib.util.spec_from_file_location(
        "desk_eval", REPO_ROOT / "scripts" / "desk_eval.py"
    )
    if spec is None or spec.loader is None:
        raise ImportError("scripts/desk_eval.py is not loadable")
    module = importlib.util.module_from_spec(spec)
    sys.modules[spec.name] = module  # its dataclasses look their own module up while loading
    spec.loader.exec_module(module)
    return module


def summarize(verdicts: Sequence[TaskVerdict]) -> dict[str, object]:
    """Compute overall and per-category pass rates against the §12.1 bars.

    Args:
        verdicts: The graded runs.

    Returns:
        The summary, with ``meets_bar`` for the overall bar and the category rows.
    """
    total = len(verdicts)
    passed = sum(v.passed for v in verdicts)
    categories: dict[str, dict[str, object]] = {}
    for key, name in CATEGORY_NAMES.items():
        rows = [v for v in verdicts if v.category == key]
        if not rows:
            continue
        ok = sum(v.passed for v in rows)
        pct = ok * PERCENT_SCALE / len(rows)
        categories[name] = {
            "passed": ok,
            "total": len(rows),
            "percent": round(pct, 1),
            "meets_bar": pct >= CATEGORY_BAR_PERCENT,
        }
    overall = round(passed * PERCENT_SCALE / total, 1) if total else 0.0
    return {
        "passed": passed,
        "total": total,
        "percent": overall,
        "meets_bar": total > 0 and overall >= PASS_BAR_PERCENT,
        "pass_bar_percent": PASS_BAR_PERCENT,
        "category_bar_percent": CATEGORY_BAR_PERCENT,
        "categories": categories,
        "below_category_bar": [n for n, c in categories.items() if not c["meets_bar"]],
    }


def render_markdown(summary: Mapping[str, object], verdicts: Sequence[TaskVerdict]) -> str:
    """Render the summary and per-task failures as Markdown.

    Args:
        summary: The output of ``summarize``.
        verdicts: The graded runs.

    Returns:
        The Markdown report.
    """
    lines = [
        "# Browser Use quality set (BU33)",
        "",
        f"Overall: {summary['passed']}/{summary['total']} = {summary['percent']} % "
        f"(bar {PASS_BAR_PERCENT} %, met: {summary['meets_bar']})",
        "",
        "| Category | Passed | Total | % | Bar 50 % |",
        "| --- | --- | --- | --- | --- |",
    ]
    for name, row in summary["categories"].items():  # type: ignore[union-attr]
        lines.append(
            f"| {name} | {row['passed']} | {row['total']} | {row['percent']} | {row['meets_bar']} |"
        )
    failed = [v for v in verdicts if not v.passed]
    if failed:
        lines += ["", "## Failed tasks", ""]
        lines += [f"- {v.task_id} ({v.browser}): {'; '.join(v.failures)}" for v in failed]
    return "\n".join(lines) + "\n"


def main(argv: Sequence[str] | None = None) -> int:
    """CLI entry point for ``scripts/browser_eval.py``.

    Args:
        argv: Command-line arguments (defaults to ``sys.argv[1:]``).

    Returns:
        Process exit code: 0 when the bar is met (or fixtures verify), 1 otherwise.
    """
    parser = argparse.ArgumentParser(
        description="Browser Use 40-task quality set on loopback sites."
    )
    parser.add_argument(
        "--verify-fixtures", action="store_true", help="offline reference and negative checks"
    )
    parser.add_argument(
        "--category", action="append", choices=sorted(CATEGORY_NAMES), help="run only this category"
    )
    parser.add_argument(
        "--nightly-smoke", action="store_true", help="fixed read-only cases, every case must pass"
    )
    parser.add_argument("--browser", choices=BROWSER_MODES, default="simulated-user")
    parser.add_argument("--host", default=os.environ.get("DREAMFERENCE_VLLM_HOST", ""))
    parser.add_argument("--ragon-bin", default="ragon")
    parser.add_argument("--timeout", type=int, default=DEFAULT_AGENT_TIMEOUT_S)
    parser.add_argument("--out", type=Path, help="write the JSON report here")
    args = parser.parse_args(argv)

    if args.verify_fixtures:
        report = verify_fixtures()
        _emit(json.dumps(report, indent=2))
        return 0 if report["ok"] else 1

    if args.nightly_smoke:
        by_id = {task.task_id: task for task in QualitySet.tasks()}
        runs = [(by_id[task_id], NIGHTLY_SMOKE) for task_id in NIGHTLY_TASKS]
    else:
        runs = select_tasks(args.category, args.browser)
    verdicts: list[TaskVerdict] = []
    tool_receipts: dict[str, tuple[str, ...]] = {}
    for task, browser in runs:
        started = time.monotonic()
        evidence = run_live_task(task, browser, args.host, args.ragon_bin, args.timeout)
        verdict = check_task(task, evidence, browser)
        verdicts.append(verdict)
        if args.nightly_smoke:
            tool_receipts[task.task_id] = evidence.tool_calls
        _emit(
            f"{task.task_id} {browser}: {'pass' if verdict.passed else 'FAIL'} ({time.monotonic() - started:.0f}s)"
        )
    summary = summarize(verdicts)
    report = {
        "browser": NIGHTLY_SMOKE if args.nightly_smoke else args.browser,
        "summary": summary,
        "tasks": [v.__dict__ for v in verdicts],
    }
    if args.nightly_smoke:
        report["tool_calls"] = tool_receipts
    if args.out:
        args.out.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
    _emit(render_markdown(summary, verdicts))
    if args.nightly_smoke:
        return 0 if all(verdict.passed for verdict in verdicts) else 1
    return 0 if summary["meets_bar"] and not summary["below_category_bar"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
