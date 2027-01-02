"""Every step of the phone page's browser test ends, and says which step did not (tracker #2903).

Playwright's own limit does not cover `page.evaluate`, and the test read the driver's answer without one.
Here a page never settles what it is asked, and then a driver never answers. Each case waits in a thread,
so a step without a limit is a failed assertion and not a run that hangs.
"""

import json
import os
import subprocess
import sys
import threading
from collections.abc import Callable
from pathlib import Path
from typing import Any

import pytest

from tests import test_phone_page_browser as phone_page

# How long a case may take that has a limit of a second or less. Only a program's start is in it.
CASE_SECONDS = 30

# A `playwright` whose pages settle nothing they evaluate, and refuse a click at once.
PLAYWRIGHT = """
const never = () => new Promise(() => {});
const page = {
  setDefaultTimeout() {},
  on() {},
  isClosed: () => false,
  evaluate: never,
  locator: () => ({ first: () => ({ click: async () => { throw new Error("nothing to click"); } }) }),
};
const context = { newPage: async () => page, close: async () => {} };
exports.chromium = { launchPersistentContext: async () => context };
"""


def ended(what: str, work: Callable[[], Any], process: subprocess.Popen[str]) -> Any:
    """What `work` returned or raised; `process` is ended when it waits longer than the case may take."""
    results: list[Any] = []

    def run() -> None:
        try:
            results.append(work())
        except BaseException as error:  # noqa: BLE001 - the case looks at it
            results.append(error)

    waiting = threading.Thread(target=run, daemon=True)
    waiting.start()
    waiting.join(CASE_SECONDS)
    late = waiting.is_alive()
    if late:
        process.kill()
        waiting.join(CASE_SECONDS)
    assert not late, f"{what} has no limit"
    return results[0]


@pytest.mark.skipif(phone_page.NODE is None, reason="needs node")
@pytest.mark.parametrize(
    ("step", "said"),
    [
        (
            {"do": "ask", "method": "GET", "to": "/phone"},
            ["ask: ", "not done within 300 ms", "phone"],
        ),
        # The step's own error stays, when the page cannot say what it showed.
        ({"do": "click", "at": "#send"}, ["click: nothing to click"]),
    ],
)
def test_a_step_of_the_driver_that_never_settles_is_named(
    tmp_path: Path, step: dict[str, str], said: list[str]
) -> None:
    stand_in = tmp_path / "node_modules" / "playwright"
    stand_in.mkdir(parents=True)
    (stand_in / "index.js").write_text(PLAYWRIGHT)
    env = {
        **os.environ,
        "BASE": "http://127.0.0.1:9",
        "NODE_PATH": str(tmp_path / "node_modules"),
        "TMPDIR": str(tmp_path),
        "PHONE_STEP_MS": "300",
    }
    assert phone_page.NODE is not None
    driver = subprocess.Popen(
        [phone_page.NODE, str(phone_page.DRIVER)],
        env=env,
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        text=True,
    )
    assert driver.stdin is not None and driver.stdout is not None
    try:
        for line in ({"do": "open", "tab": "phone"}, {"tab": "phone", **step}):
            driver.stdin.write(json.dumps(line) + "\n")
        driver.stdin.flush()
        opened = ended("the driver's start", driver.stdout.readline, driver)
        assert json.loads(opened) == {"ok": None}
        answer = json.loads(ended(f"the step {step['do']}", driver.stdout.readline, driver))
        assert all(part in answer["error"] for part in said), answer
        assert answer["page"] == ""
    finally:
        driver.kill()
        driver.wait(10)
        driver.stdin.close()
        driver.stdout.close()


def test_a_driver_that_never_answers_is_a_failed_step_with_its_name(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    silent = tmp_path / "driver.py"
    silent.write_text("import sys\nfor line in sys.stdin:\n    pass\n")
    monkeypatch.setattr(phone_page, "NODE", sys.executable)
    monkeypatch.setattr(phone_page, "DRIVER", silent)
    monkeypatch.setattr(phone_page, "PLAYWRIGHT_DIR", str(tmp_path))
    monkeypatch.setattr(phone_page, "ANSWER_SECONDS", 1, raising=False)
    with phone_page.browser("http://127.0.0.1:9") as opened:
        error = ended(
            "the wait for the driver's answer",
            lambda: opened("see", "stale", at="#log", text="ready"),
            opened.process,
        )
    assert isinstance(error, AssertionError), error
    assert all(part in str(error) for part in ("see", "stale", "1 s")), error


def test_a_driver_that_ended_is_named_with_the_step(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    gone = tmp_path / "driver.py"
    gone.write_text("import sys\nsys.stdin.readline()\n")
    monkeypatch.setattr(phone_page, "NODE", sys.executable)
    monkeypatch.setattr(phone_page, "DRIVER", gone)
    monkeypatch.setattr(phone_page, "PLAYWRIGHT_DIR", str(tmp_path))
    with phone_page.browser("http://127.0.0.1:9") as opened:
        error = ended("the driver's end", lambda: opened("open", "later"), opened.process)
    assert isinstance(error, AssertionError), error
    assert all(part in str(error) for part in ("the browser ended", "open", "later")), error
