"""The scheduler's helper command for an automation's place (tracker #1120, part 2)."""

import subprocess
import sys
import uuid
from collections.abc import Iterator
from pathlib import Path

import pytest

from dreamference.node.agent_runs.agent_run import AgentRun
from dreamference.node.agent_runs.live_runs import AUTOMATION, CLOUD
from dreamference.node.agent_runs.primary_runs import RUN_MEMORY, PrimaryRuns

HELPER = """
import sys
from dreamference.cli import DreamferenceCLIController
from dreamference.node.agent_runs.live_runs import LiveRuns
from dreamference.node.agent_runs.primary_runs import PrimaryRuns
LiveRuns._runners = staticmethod(list)  # those of this machine are not the test's
PrimaryRuns.available = staticmethod(lambda: 1 << 50)
PrimaryRuns.others = staticmethod(list)
PrimaryRuns.limit = staticmethod(lambda: 1)
DreamferenceCLIController.run_cli(["node", "agent-run", *sys.argv[1:]])
"""


class Scheduler:
    """What the Rust scheduler does: it asks the helper, starts its runner, and answers."""

    def __init__(self) -> None:
        self.runners: list[subprocess.Popen[str]] = []

    def ask(self, run_id: str, answer: str | None = "started") -> str:
        """The helper's word; `answer` None closes the pipe without one."""
        with subprocess.Popen(
            [sys.executable, "-c", HELPER, f"--start={run_id}"],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            text=True,
        ) as helper:
            assert helper.stdin is not None and helper.stdout is not None
            word = helper.stdout.readline().strip()
            if word == "start" and answer == "started":
                self.run(run_id)
            if word == "start" and answer:
                helper.stdin.write(answer + "\n")
                helper.stdin.flush()
            helper.stdin.close()
            assert not helper.stdout.read(), "one word and no more"
        assert helper.returncode == (0 if answer or word == "wait" else 1)
        return word

    def run(self, run_id: str) -> None:
        code = "import time; print('up', flush=True); time.sleep(60)"
        runner = subprocess.Popen(
            [sys.executable, "-c", code, run_id], stdout=subprocess.PIPE, text=True
        )
        assert runner.stdout is not None and runner.stdout.readline() == "up\n"
        self.runners.append(runner)

    def end(self) -> None:
        for runner in self.runners:
            runner.kill()
            runner.communicate()
        self.runners.clear()


@pytest.fixture
def scheduler(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> Iterator[Scheduler]:
    monkeypatch.setenv("HOME", str(tmp_path / "home"))
    found = Scheduler()
    yield found
    found.end()


@pytest.fixture
def names() -> tuple[str, str]:
    """Two run ids that no other process on this machine carries."""
    return f"run-{uuid.uuid4()}", f"run-{uuid.uuid4()}"


def waiting() -> list[str]:
    return [run.run_id for run in PrimaryRuns.queue().waiting()]


def test_automations_over_the_cap_wait_in_order_and_start_when_one_ends(
    scheduler: Scheduler, names: tuple[str, str]
) -> None:
    first, second = names
    assert scheduler.ask(first) == "start"
    assert scheduler.ask(second) == "wait"
    assert waiting() == [second]
    scheduler.end()
    assert scheduler.ask(second) == "start"
    assert waiting() == [] and [run.run_id for run in PrimaryRuns.queue().running()] == [second]


def test_an_automation_waits_for_a_cloud_task_that_came_first(
    scheduler: Scheduler, names: tuple[str, str]
) -> None:
    PrimaryRuns.queue().add(AgentRun("task", CLOUD, RUN_MEMORY, 1.0))
    assert scheduler.ask(names[0]) == "wait"
    assert waiting() == ["task", names[0]]


def test_a_scheduler_that_dies_before_the_start_loses_nothing(
    scheduler: Scheduler, names: tuple[str, str]
) -> None:
    assert scheduler.ask(names[0], answer=None) == "start"
    assert waiting() == [names[0]]
    assert scheduler.ask(names[0]) == "start"


def test_a_runner_whose_scheduler_died_before_it_answered_is_counted(
    scheduler: Scheduler, names: tuple[str, str]
) -> None:
    first, second = names
    assert scheduler.ask(first, answer=None) == "start"
    scheduler.run(first)
    assert scheduler.ask(second) == "wait", "the first one runs, whatever the state says"


def test_a_runner_that_could_not_start_leaves_the_queue(
    scheduler: Scheduler, names: tuple[str, str]
) -> None:
    first, second = names
    assert scheduler.ask(first, answer="failed") == "start"
    assert waiting() == []
    assert scheduler.ask(second) == "start"


def test_a_run_that_will_not_start_gives_up_its_turn(
    scheduler: Scheduler, names: tuple[str, str]
) -> None:
    PrimaryRuns.queue().add(AgentRun(names[0], AUTOMATION, RUN_MEMORY, 1.0))
    left = subprocess.run(
        [sys.executable, "-c", HELPER, f"--leave={names[0]}"], capture_output=True, text=True
    )
    assert (left.returncode, left.stdout) == (0, "")
    assert waiting() == []
