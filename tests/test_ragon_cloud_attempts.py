"""The built `ragon cloud` picks one attempt of a cloud task and leaves the checkout alone.

The client submits, shows and applies for real, against the two loopback gates of the cloud route
tests; the test plays the primary's runner and leaves each attempt's report beside the store. No account, no
model, no network beyond loopback.
"""

import asyncio
import base64
import contextlib
import json
import os
import subprocess
import sys
import time
from datetime import UTC, datetime
from pathlib import Path

import pytest
from test_cloud_gate_routes import (
    GOOD,
    SPOOL_POSIX,
    environment,
    report_doc,
    set_remote_sessions,
    spooled,
    turn_on,
)
from test_model_gate_placement import ALICE, cluster, run

from dreamference.remote.cloud_job_consumer import default_report_sender
from dreamference.runner.codex_branded_builder import CodexBrandedBuilder
from dreamference.vllm_server import model_gate_cloud as mgc
from dreamference.vllm_server.model_gate_cloud import CloudTasks

GATE = os.environ.get("RAGON_RELEASE_GATE") == "1"
# Never whatever this machine has installed: an older ragon has no attempt numbers, or no cloud at all.
RAGON = os.environ.get("RAGON_BIN") or (CodexBrandedBuilder.executable_path() if GATE else "")
FILES = ("first.txt", "second.txt")

pytestmark = [
    pytest.mark.installed_binary,
    pytest.mark.skipif(sys.platform == "win32", reason=SPOOL_POSIX),
]


@pytest.fixture(autouse=True)
def _need_built_ragon():
    """No built ragon: skip, or fail under the release gate (`RAGON_RELEASE_GATE=1`)."""
    if not Path(RAGON).is_file():
        message = f"no built ragon at {RAGON or 'RAGON_BIN'}"
        if GATE:
            pytest.fail(message)
        pytest.skip(message)


class Checkout:
    """A clean disposable Git checkout, and one real patch for each of its two files."""

    def __init__(self, folder: Path):
        self.folder = folder
        folder.mkdir()
        self.git("init", "-q")
        for name in FILES:
            (folder / name).write_text("original\n", encoding="utf-8")
        self.git("add", ".")
        who = ("-c", "user.name=Fixture", "-c", "user.email=fixture@example.test")
        self.git(*who, "commit", "-qm", "base")
        self.head = self.git("rev-parse", "HEAD")
        self.patches = [self.patch(name) for name in FILES]

    def git(self, *args: str) -> str:
        command = ["git", "-c", "core.autocrlf=false", *args]
        return subprocess.check_output(command, cwd=self.folder, text=True)

    def patch(self, name: str) -> str:
        (self.folder / name).write_text("changed\n", encoding="utf-8")
        text = self.git("diff", "--", name)
        self.git("restore", "--", name)
        return text

    def changed(self) -> list[str]:
        return [line[3:] for line in self.git("status", "--porcelain").splitlines()]


def sign_in(codex_home: Path) -> None:
    """The client's file-backed sign-in, with the gate's test key as its token."""
    codex_home.mkdir(parents=True)
    claims = {"https://api.openai.com/auth": {"chatgpt_account_id": "fixture"}}
    payload = base64.urlsafe_b64encode(json.dumps(claims).encode()).decode().rstrip("=")
    tokens = {
        "id_token": f"eyJ0eXAiOiJKV1QifQ.{payload}.fixture",
        "access_token": ALICE,
        "refresh_token": "fixture",
        "account_id": "fixture",
    }
    document = {
        "auth_mode": "chatgpt",
        "tokens": tokens,
        "last_refresh": datetime.now(UTC).isoformat(),
    }
    (codex_home / "auth.json").write_text(json.dumps(document), encoding="utf-8")


@contextlib.asynccontextmanager
async def submitted(tmp_path, checkout, patches, *, switched_on=True, before_report=None):
    """Submit with two attempts, report `patches` for them in order; yield the client's `cloud`.

    `before_report` is awaited with the same `cloud` while no attempt has been reported.
    """
    codex_home = tmp_path / "cli" / "codex"
    sign_in(codex_home)
    async with cluster(tmp_path) as c:
        turn_on(c, "P", "S")
        state = c.nodes["P"]["state"]
        (state / mgc.STORE_DIR).mkdir(mode=0o700, exist_ok=True)
        if switched_on:
            set_remote_sessions(state, True)
        gate = f"http://127.0.0.1:{c.nodes['P']['port']}"
        env = {
            "PATH": os.environ["PATH"],
            "HOME": str(tmp_path / "cli"),
            "CODEX_HOME": str(codex_home),
            "DREAMFERENCE_VLLM_HOST": gate,
            "CODEX_CLOUD_TASKS_BASE_URL": gate + "/backend-api",
        }

        async def cloud(*args):
            pipes = {"stdout": subprocess.PIPE, "stderr": subprocess.PIPE}
            process = await asyncio.create_subprocess_exec(
                RAGON, "cloud", *args, cwd=checkout.folder, env=env, **pipes
            )
            out, err = await asyncio.wait_for(process.communicate(), 60)
            return process.returncode, out.decode(), err.decode()

        submit = ("exec", "--env", environment(c), "--attempts", "2", "--branch", "main")
        code, out, err = await cloud(*submit, "change one file")
        assert code == 0, out + err
        await asyncio.gather(*c.nodes["P"]["gate"].cloud_jobs)
        tasks = CloudTasks(str(state)).load()["tasks"]
        jobs = sorted(
            spooled(c, "P"), key=lambda job: tasks[job["task_id"]].get(mgc.ATTEMPT_PLACEMENT, 0)
        )
        assert len(jobs) == (2 if switched_on else 1)
        task_id = jobs[0]["task_id"]

        def client(command, *args):
            return cloud(command, task_id, *args)

        if before_report:
            await before_report(client)
        for job, patch in zip(jobs, patches, strict=False):
            report = report_doc(job, {**GOOD, "diff": patch})
            left = {**report, "created_at": time.time()}
            assert await asyncio.to_thread(default_report_sender, state, left) == 200
        yield client
        assert not (checkout.folder / "error.log").exists()


@pytest.mark.parametrize("switched_on", [True, False], ids=["on", "off"])
def test_cloud_diff_shows_the_chosen_attempt_and_leaves_the_checkout_clean(tmp_path, switched_on):
    checkout = Checkout(tmp_path / "checkout")

    async def go():
        async with submitted(
            tmp_path, checkout, checkout.patches, switched_on=switched_on
        ) as cloud:
            assert checkout.changed() == []
            for attempt, patch in enumerate(checkout.patches, start=1):
                code, out, err = await cloud("diff", "--attempt", str(attempt))
                assert checkout.changed() == []
                if switched_on or attempt == 1:
                    assert (code, out) == (0, patch), err
                else:
                    assert code != 0 and not out
                    assert "Attempt 2 not available; only 1 attempt(s) found" in err

    run(go())


def test_cloud_diff_keeps_the_number_of_an_attempt_after_one_without_a_patch(tmp_path):
    checkout = Checkout(tmp_path / "checkout")

    async def go():
        async with submitted(tmp_path, checkout, ["", checkout.patches[1]]) as cloud:
            code, out, err = await cloud("diff", "--attempt", "1")
            assert code != 0 and not out
            assert "Attempt 1 has no diff" in err
            code, out, err = await cloud("diff", "--attempt", "2")
            assert (code, out) == (0, checkout.patches[1]), err
            assert checkout.changed() == []

    run(go())


@pytest.mark.parametrize("switched_on", [True, False], ids=["on", "off"])
def test_cloud_apply_lands_only_the_chosen_attempt(tmp_path, switched_on):
    checkout = Checkout(tmp_path / "checkout")
    # With the switch off there is one attempt, so the second is one more invalid choice.
    found = 2 if switched_on else 1
    refused = {
        "0": "attempts must be between 1 and 4",
        "two": "attempts must be an integer between 1 and 4",
        str(found + 1): f"Attempt {found + 1} not available; only {found} attempt(s) found",
    }

    async def go():
        async with submitted(
            tmp_path, checkout, checkout.patches, switched_on=switched_on
        ) as cloud:
            for attempt, message in refused.items():
                code, _, err = await cloud("apply", "--attempt", attempt)
                assert code != 0 and message in err
                assert checkout.changed() == []
            code, out, err = await cloud("apply", "--attempt", str(found))
            assert code == 0, out + err
            assert checkout.changed() == [FILES[found - 1]]
            assert (checkout.folder / FILES[found - 1]).read_text(encoding="utf-8") == "changed\n"
            assert checkout.git("rev-parse", "HEAD") == checkout.head

    run(go())


def test_cloud_apply_never_lands_another_attempt_for_one_without_a_patch(tmp_path):
    checkout = Checkout(tmp_path / "checkout")

    async def go():
        async with submitted(tmp_path, checkout, ["", checkout.patches[1]]) as cloud:
            for chosen in ((), ("--attempt", "1")):
                code, _, err = await cloud("apply", *chosen)
                assert code != 0 and "Attempt 1 has no diff" in err
                assert checkout.changed() == []
            code, out, err = await cloud("apply", "--attempt", "2")
            assert code == 0, out + err
            assert checkout.changed() == [FILES[1]]

    run(go())


@pytest.mark.parametrize("switched_on", [True, False], ids=["on", "off"])
def test_cloud_apply_without_an_attempt_lands_the_first(tmp_path, switched_on):
    checkout = Checkout(tmp_path / "checkout")

    async def go():
        async with submitted(
            tmp_path, checkout, checkout.patches, switched_on=switched_on
        ) as cloud:
            code, out, err = await cloud("apply")
            assert code == 0, out + err
            assert checkout.git("status", "--porcelain") == f"M  {FILES[0]}\n"
            assert checkout.git("diff", "--cached") == checkout.patches[0]
            texts = [(checkout.folder / name).read_text(encoding="utf-8") for name in FILES]
            assert texts == ["changed\n", "original\n"]
            assert checkout.git("rev-parse", "HEAD") == checkout.head

    run(go())


@pytest.mark.parametrize("switched_on", [True, False], ids=["on", "off"])
def test_cloud_apply_leaves_a_conflicting_checkout_as_it_was(tmp_path, switched_on):
    checkout = Checkout(tmp_path / "checkout")

    async def go():
        async with submitted(
            tmp_path, checkout, checkout.patches, switched_on=switched_on
        ) as cloud:
            (checkout.folder / FILES[0]).write_text("my own edit\n", encoding="utf-8")
            before = checkout.git("diff", "HEAD")
            code, out, err = await cloud("apply")
            assert code == 1, out + err
            assert "Apply failed for task" in out and "(applied=0, skipped=1, conflicts=0)" in out
            assert checkout.git("status", "--porcelain") == f" M {FILES[0]}\n"
            assert checkout.git("diff", "HEAD") == before
            assert (checkout.folder / FILES[0]).read_text(encoding="utf-8") == "my own edit\n"

    run(go())


@pytest.mark.xfail(
    strict=True, raises=AssertionError, reason="bug #3830: the gate's task details lack the task"
)
def test_cloud_status_prints_the_state_the_task_is_in(tmp_path):
    checkout = Checkout(tmp_path / "checkout")

    async def pending(cloud):
        code, out, err = await cloud("status")
        # `status` exits 1 until the task has a result.
        assert (code, out.splitlines()[:1]) == (1, ["[PENDING] change one file"]), out + err

    async def go():
        async with submitted(tmp_path, checkout, checkout.patches, before_report=pending) as cloud:
            code, out, err = await cloud("status")
            assert (code, out.splitlines()[:1]) == (0, ["[READY] change one file"]), out + err
            assert checkout.changed() == []

    run(go())
