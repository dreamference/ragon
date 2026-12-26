"""What one packaged Admin case came to, read from Playwright's JSON report and not from an exit code.

release_check_admin_verdict.py CASE EXIT REPORT    EXIT: what the run of the case ended with

exit 0   the case passed
exit 10  FAIL: the case came as far as its last check, and that check is its only error. For restart, cli and
         company: Admin was pressed and does not show the primary. For local: the app shows its account state
         (accounts off) and has no Admin button, or Admin was pressed and does not say that it is opened
         in the browser on the node
else     the case DID NOT RUN to that point: set-up, credentials, browser, app start, a time limit anywhere else,
         a second error, no report. Python's own exit for a crash of this script (1) is one of these

The steps are the named ones of desktop/electron/e2e/admin-entry.e2e.ts.
"""

import json
import re
import sys
from pathlib import Path

PASSED, FAILED, DID_NOT_RUN = 0, 10, 3
STARTED = ["the app tells its version", "the app has started"]
BUTTON, PRESSED, PRIMARY = (
    "the Admin button is there",
    "Admin is pressed",
    "Admin shows the primary",
)
# a node without accounts: the app says Admin is opened in the browser on the node, it asks no primary
BROWSER = "Admin says it is opened in the browser on the node"
SIGNED_IN = [*STARTED, "the person is signed in", BUTTON, PRESSED, PRIMARY]
STEPS = {
    "restart": SIGNED_IN,
    "cli": SIGNED_IN,
    "company": SIGNED_IN,
    "local": [*STARTED, "the account state is shown", BUTTON, PRESSED, BROWSER],
}
GONE = re.compile(r"\b(?:closed|crashed|disconnected)\b", re.IGNORECASE)
SPEC, LOCAL, OK = "admin-entry.e2e.ts", "local", "passed"
FAILS, TEST_FAILED = "failed", "1"
ENDED_WELL = ("0", OK, "expected")
# per last check: the assertion, what it looks for, and how many ms it must have waited in a window that stayed open
CHECKS = {
    BUTTON: (
        "expect(locator).toBeVisible() failed",
        "getByRole('button', { name: 'Admin', exact: true })",
        60_000,
    ),
    PRIMARY: (
        "expect(locator).toHaveValue(expected) failed",
        """locator('[data-admin-control="target-node"]')""",
        30_000,
    ),
    BROWSER: (
        "expect(locator).toHaveText(expected) failed",
        """locator('[data-admin-state="browser-only"]')""",
        30_000,
    ),
}


class NotRunError(Exception):
    """The report does not show a case that came to its last check."""


def plain(error: dict) -> str:
    """The error's words, without the terminal's colours and the excerpt of the test's own source."""
    text = re.sub(r"\x1b\[[0-9;]*m", "", error.get("message") or "")
    return re.sub(r"^[> ]*\d* +\|.*$", "", text, flags=re.MULTILINE).strip()


def one_result(case: str, report: dict) -> tuple[dict, dict]:
    """The report's only test, which must be CASE's, and its only result."""
    if report["errors"]:
        raise NotRunError(f"the test runner: {plain(report['errors'][0])}")
    found = []
    suites = list(report["suites"])
    while suites:
        suite = suites.pop()
        suites += suite.get("suites", [])
        found += [(spec, test) for spec in suite.get("specs", []) for test in spec["tests"]]
    if len(found) != 1:
        raise NotRunError(f"{len(found)} tests in the report, not one")
    spec, test = found[0]
    if spec["file"] != SPEC or not spec["title"].endswith(f" after {case}"):
        raise NotRunError(f"another test: {spec['title']}")
    if len(test["results"]) != 1 or test["expectedStatus"] != OK:
        raise NotRunError("not one plain run of the test")
    return test, test["results"][0]


def last_check(case: str, ended: str, result: dict) -> str:
    """The error of a case that failed at its last check and nowhere else."""
    errors = [plain(error) for error in result["errors"]]
    steps = result.get("steps", [])
    names = [step["title"] for step in steps]
    where = f"after the step '{names[-1]}'" if names else "before the first step"
    if len(errors) != 1:
        raise NotRunError(
            f"{len(errors)} errors, {where}: {' | '.join(e.splitlines()[0] for e in errors)}"
        )
    error = errors[0]
    first = error.splitlines()[0] if error else "an error without words"
    # local has two checks that can fail for the product: no Admin button, or no sentence after it is pressed
    last = PRIMARY if case != LOCAL else BROWSER if BROWSER in names else BUTTON
    expected = STEPS[case][: STEPS[case].index(last) + 1]
    if names != expected or any(s.get("error") or s["duration"] < 0 for s in steps[:-1]):
        raise NotRunError(f"stopped {where}: {first}")
    failed, locator, wait = CHECKS[last]
    said = [line.strip() for line in error.splitlines()]
    if (
        result["status"] != FAILS
        or not steps[-1].get("error")
        or failed not in first
        or f"Locator: {locator}" not in re.sub(r":\s+", ": ", error)
        or not any(line.endswith("element(s) not found") for line in said)
        or steps[-1]["duration"] < wait
        or GONE.search(error)
    ):
        raise NotRunError(f"another error at the step '{last}': {first}")
    # only the test runner's own "a test failed": a run that was ended from outside proves nothing
    if ended != TEST_FAILED:
        raise NotRunError(f"the test runner did not end by itself, after: {first}")
    line = result["errors"][0].get("location", {}).get("line", "?")
    return f"{SPEC}:{line}: {first}: {locator}: element(s) not found"


def verdict(case: str, ended: str, path: Path) -> tuple[int, str]:
    """The exit code and the line for the job's log."""
    try:
        report = json.loads(path.read_text(encoding="utf-8"))
        test, result = one_result(case, report)
        steps = result.get("steps", [])
        if result["status"] == OK:
            whole = [step["title"] for step in steps] == STEPS[case] and not result["errors"]
            if (ended, result["status"], test["status"]) != ENDED_WELL or not whole:
                raise NotRunError(f"a pass in the report, but exit {ended} and {len(steps)} steps")
            return PASSED, "PASS"
        error = last_check(case, ended, result)
        return FAILED, f"FAIL at the step '{steps[-1]['title']}': {error}"
    except NotRunError as why:
        return DID_NOT_RUN, f"DID NOT RUN to its last check (exit {ended}): {why}"
    except (OSError, ValueError, KeyError, TypeError, IndexError, AttributeError) as why:
        return DID_NOT_RUN, f"DID NOT RUN (exit {ended}): no usable report: {type(why).__name__}"


if __name__ == "__main__":
    code, words = verdict(sys.argv[1], sys.argv[2], Path(sys.argv[3]))
    sys.stdout.write(f"release-check-machine: Admin case {sys.argv[1]}: {words[:400]}\n")
    sys.exit(code)
