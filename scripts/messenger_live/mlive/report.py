"""The run's results and its two reports: a JSON file and a short Markdown summary.

Every check has a severity. `bridge` checks test the bridge and the messenger (a failure alerts the
owner); `model` checks test what the model says (a failure is a finding, never an alert); `info`
checks only record what happened. A check is skipped when something outside the bridge stopped
it (the model gate held by a SWE-bench run, a messenger that needs the owner to link it again).

A bridge check in `KNOWN_FAILING` fails for a cause outside the bridge that is already being
worked on: its failure becomes severity `known`, stays a row in the report and is counted there,
but never alerts, never sets the release marker and never makes the exit code 1. When such a
check passes, the report says so, so the entry can be removed.
"""

from __future__ import annotations

import json
import time
from collections.abc import Callable
from dataclasses import asdict, dataclass, field
from pathlib import Path
from typing import Any, Final

BRIDGE: Final = "bridge"
MODEL: Final = "model"
KNOWN: Final = "known"
SEVERITIES: Final = (BRIDGE, MODEL, "info", KNOWN)

# Check name -> why it fails today. Every messenger's check of that name is covered.
KNOWN_FAILING: Final[dict[str, str]] = {}
# The messengers a whole run checks, and the checks that show an answer of the model arrived.
# The check itself, as the reports name it beside the messengers.
HARNESS: Final = "harness"
MESSENGERS: Final = ("telegram", "signal")
ANSWER_CHECKS: Final = ("rich answer", "rich answer (styles)")
PASS: Final = "pass"
FAIL: Final = "fail"
SKIP: Final = "skip"
STATUSES: Final = (PASS, FAIL, SKIP, "observed")


@dataclass
class Result:
    """One check's outcome."""

    messenger: str
    check: str
    severity: str
    status: str
    seconds: float | None = None
    latency: float | None = None
    detail: str = ""
    data: dict[str, Any] = field(default_factory=dict)

    def __post_init__(self) -> None:
        """Refuses a severity or status outside the known ones."""
        if self.severity not in SEVERITIES or self.status not in STATUSES:
            raise ValueError(f"bad result {self.severity}/{self.status}")


@dataclass
class Run:
    """A whole run: the results of each messenger, and why a messenger did not run."""

    started: float = field(default_factory=time.time)
    results: list[Result] = field(default_factory=list)
    blocked: dict[str, str] = field(default_factory=dict)
    build: dict[str, str] = field(default_factory=dict)

    def add(self, result: Result) -> Result:
        """Records a result and returns it; a known failure is recorded as severity `known`."""
        why = KNOWN_FAILING.get(result.check)
        if why and result.severity == BRIDGE and result.status == FAIL:
            result.severity = KNOWN
            result.detail = f"{result.detail} ({why})" if result.detail else why
        self.results.append(result)
        return result

    def retried(self, step: Callable[[], Any]) -> None:
        """Runs a check that depends on one model sample; a failure is tried once more.

        The first attempt's failures are dropped from the results and named in the second's detail,
        so a single odd answer (rich answer, typo, search) does not alert and does not block a
        release, while a check that fails twice still does.
        """
        mark = len(self.results)
        step()
        first = [r for r in self.results[mark:] if r.status == FAIL]
        if not first:
            return
        del self.results[mark:]
        step()
        note = "first attempt: " + "; ".join(f"{r.check}: {r.detail}" for r in first)
        for r in self.results[mark:]:
            if r.status in (PASS, FAIL):
                tag = "passed on the retry" if r.status == PASS else "failed twice"
                r.detail = f"{r.detail} ({tag}; {note})" if r.detail else f"{tag}; {note}"

    def gate_held(self, messenger: str, check: str) -> None:
        """Records a check the model gate refused: skipped, and the messenger is not verified."""
        self.blocked.setdefault(messenger, "the model gate was held, so no answer was checked")
        self.add(Result(messenger, check, BRIDGE, SKIP, detail="the model gate is held"))

    def verdicts(self) -> dict[str, str]:
        """Each messenger's verdict: `pass` only when an answer was checked and nothing failed."""
        failed = {r.messenger for r in self.alerts()}
        answered = {
            r.messenger for r in self.results if r.status == PASS and r.check in ANSWER_CHECKS
        }
        found = {}
        for name in MESSENGERS:
            if name in failed:
                found[name] = FAIL
            elif name in self.blocked:
                found[name] = "blocked"
            else:
                found[name] = PASS if name in answered else "missing"
        return found

    def known(self) -> list[Result]:
        """The known failures: reported, never alerting."""
        return [r for r in self.results if r.status == FAIL and r.severity == KNOWN]

    def recovered(self) -> list[Result]:
        """Checks listed as known failing that passed this time."""
        return [r for r in self.results if r.status == PASS and r.check in KNOWN_FAILING]

    def alerts(self) -> list[Result]:
        """The failures worth waking the owner for: bridge checks that failed."""
        return [r for r in self.results if r.status == FAIL and r.severity == BRIDGE]

    def exit_code(self) -> int:
        """0 green, 1 a bridge failure, 3 nothing failed but a messenger needs the owner."""
        if self.alerts():
            return 1
        if self.blocked:
            return 3
        return 0


def to_json(run: Run) -> str:
    """The JSON report."""
    return json.dumps(
        {
            "started": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime(run.started)),
            "exit_code": run.exit_code(),
            "blocked": run.blocked,
            "build": run.build,
            "results": [asdict(r) for r in run.results],
        },
        indent=1,
    )


def to_receipt(run: Run, *, release_blocked: bool = False) -> str:
    """The release gate's verdicts, including any outstanding daily failure."""
    return json.dumps(
        {
            "started": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime(run.started)),
            "exit_code": run.exit_code() or int(release_blocked),
            "messengers": run.verdicts(),
            "build": run.build,
        }
    )


def _seconds(value: float | None) -> str:
    return "" if value is None else f"{value:.1f}"


def to_markdown(run: Run) -> str:
    """The short Markdown report: a verdict line, the blocked messengers, a table per messenger."""
    alerts = run.alerts()
    findings = [r for r in run.results if r.status == FAIL and r.severity == MODEL]
    when = time.strftime("%Y-%m-%d %H:%M UTC", time.gmtime(run.started))
    verdict = "FAIL" if alerts else ("NEEDS OWNER" if run.blocked else "PASS")
    lines = [f"# Live messenger test, {when}: {verdict}", ""]
    passed = sum(r.status == PASS for r in run.results)
    skipped = sum(r.status == SKIP for r in run.results)
    lines.append(
        f"{passed} passed, {len(alerts)} bridge failures, {len(run.known())} known failures, "
        f"{len(findings)} model findings, {skipped} skipped."
    )
    if run.build:
        lines.append("")
        lines.append("Tested: " + ", ".join(f"{k} `{v}`" for k, v in sorted(run.build.items())))
    for r in run.known():
        lines.append(f"- Known failing ({r.messenger}): **{r.check}**, {KNOWN_FAILING[r.check]}")
    for r in run.recovered():
        lines.append(
            f"- **{r.check}** ({r.messenger}) passed although listed in `KNOWN_FAILING`: "
            "remove it from the list"
        )
    for messenger, why in sorted(run.blocked.items()):
        lines.append(f"- **{messenger}** is not verified: {why}")
    for messenger in sorted({r.messenger for r in run.results}):
        lines += [
            "",
            f"## {messenger}",
            "",
            "| Check | Kind | Result | Seconds | First reply (s) | Detail |",
            "| --- | --- | --- | --- | --- | --- |",
        ]
        for r in run.results:
            if r.messenger == messenger:
                detail = r.detail.replace("|", "\\|").replace("\n", " ")
                lines.append(
                    f"| {r.check} | {r.severity} | {r.status} | {_seconds(r.seconds)} | "
                    f"{_seconds(r.latency)} | {detail} |"
                )
    return "\n".join(lines) + "\n"


def _put(path: Path, text: str) -> None:
    """Writes a file in one step: a reader sees the old text or the new one, never a part."""
    new = path.with_name(f".{path.name}.new")
    new.write_text(text)
    new.replace(path)


def write(run: Run, folder: Path) -> tuple[Path, Path]:
    """Writes both reports and `latest.*` into `folder`, named by the run's start."""
    folder.mkdir(parents=True, exist_ok=True)
    stamp = time.strftime("%Y%m%dT%H%M%SZ", time.gmtime(run.started))
    while (folder / f"{stamp}.json").exists():  # two runs that began in one second
        stamp += "-2"
    json_path, md_path = folder / f"{stamp}.json", folder / f"{stamp}.md"
    _put(json_path, to_json(run))
    _put(md_path, to_markdown(run))
    for path in (json_path, md_path):
        new = folder / f".latest{path.suffix}.new"
        new.unlink(missing_ok=True)
        new.symlink_to(path.name)
        new.replace(folder / f"latest{path.suffix}")
    return json_path, md_path


def write_receipt(run: Run, folder: Path, *, release_blocked: bool = False) -> None:
    """Writes the release receipt after the runner has settled the daily failure marker."""
    _put(folder / "receipt.json", to_receipt(run, release_blocked=release_blocked))
