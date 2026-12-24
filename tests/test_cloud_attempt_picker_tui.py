"""The attempts of one cloud task in the candidate `ragon cloud`, on a real terminal (tracker #877).

The task is submitted to a real gate, each attempt is finished by its own signed node report, and the
candidate's own terminal client shows them. Only the node's runner is a stand-in: the test reports
the answers. Every outcome is read from the screen.

Gated: RAGON_E2E_RAGON is the candidate `ragon` binary; RAGON_E2E_REQUIRE=1 turns a missing gate into
a failure, so the release check cannot go green without running it.
"""

import asyncio
import base64
import json
import os
import shutil
import subprocess
import sys
import time

import pytest
from test_cloud_gate_routes import (
    CREATE,
    environment,
    report_doc,
    set_remote_sessions,
    spooled,
    turn_on,
    user_call,
)
from test_model_gate_placement import ALICE, cluster, run
from test_model_gate_session_ws import body, status

from dreamference.remote.cloud_job_consumer import default_report_sender
from dreamference.vllm_server import model_gate_cloud as mgc

RAGON = os.environ.get("RAGON_E2E_RAGON", "")
REQUIRED = os.environ.get("RAGON_E2E_REQUIRE") == "1"
pytestmark = [
    pytest.mark.installed_binary,
    pytest.mark.skipif(sys.platform == "win32", reason="tmux and the node's spool are POSIX only"),
    pytest.mark.skipif(
        not RAGON and not REQUIRED, reason="needs RAGON_E2E_RAGON (the candidate ragon)"
    ),
]
TITLE = "Two attempts of one task"
ANSWERS = ("The first attempt answers", "The second attempt answers")


async def two_finished_attempts(c):
    """Submits one task with two attempts and finishes them, the second one first."""
    doc = {
        **CREATE,
        "new_task": {"environment_id": environment(c)},
        "input_items": [
            {
                "type": "message",
                "role": "user",
                "content": [{"content_type": "text", "text": TITLE}],
            }
        ],
        "metadata": {"best_of_n": 2},
    }
    made = await user_call(c, "POST", "/backend-api/wham/tasks", doc=doc)
    assert status(made) == 200
    identifier = json.loads(body(made))["id"]
    await asyncio.gather(*c.nodes["P"]["gate"].cloud_jobs)
    # The primary runs its cloud tasks itself: its runner leaves each result beside the store.
    state = c.nodes["P"]["state"]
    (state / mgc.STORE_DIR).mkdir(mode=0o700, exist_ok=True)
    jobs = sorted(spooled(c, "P"), key=lambda job: job["task_id"] != identifier)
    assert len(jobs) == 2
    for job, text in reversed(list(zip(jobs, ANSWERS, strict=True))):
        report = {"status": "completed", "turns": [{"role": "assistant", "text": text}]}
        result = {**report_doc(job, report), "created_at": time.time()}
        assert default_report_sender(state, result) == 200
        await c.nodes["P"]["gate"].sync_cloud_away()


def sign_in(home):
    """A signed-in home: the gate reads the access token, the client only the account's id."""
    claims = {"https://api.openai.com/auth": {"chatgpt_account_id": "fixture"}}
    payload = base64.urlsafe_b64encode(json.dumps(claims).encode()).decode().rstrip("=")
    tokens = {
        "id_token": f"e30.{payload}.fixture",
        "access_token": ALICE,
        "refresh_token": "fixture-only",
        "account_id": "fixture",
    }
    folder = home / ".ragon"
    folder.mkdir(parents=True)
    stamp = time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime())
    (folder / "auth.json").write_text(
        json.dumps({"auth_mode": "chatgpt", "tokens": tokens, "last_refresh": stamp})
    )


class Screen:
    """`ragon cloud` in a terminal of its own."""

    def __init__(self, folder, env):
        tmux = shutil.which("tmux")
        assert tmux, "this test drives a terminal through tmux, which is not installed"
        self.command = [tmux, "-f", "/dev/null", "-S", str(folder / "tmux")]
        self.env = env

    async def tmux(self, *args):
        return await asyncio.to_thread(
            subprocess.run,
            [*self.command, *args],
            env=self.env,
            capture_output=True,
            text=True,
            timeout=10,
            check=False,
        )

    async def shows(self, *parts, wait=20):
        """The screen once every part is on it."""
        deadline = time.monotonic() + wait
        while True:
            text = (await self.tmux("capture-pane", "-p")).stdout
            if all(part in text for part in parts):
                return text
            assert time.monotonic() < deadline, f"{parts} are not on the screen:\n{text}"
            await asyncio.sleep(0.1)


async def every_attempt_in_order(screen):
    """Forward and back again: each attempt with its own number, status and answer."""
    for key, number in ((None, 1), ("Tab", 2), ("BTab", 1)):
        if key:
            await screen.tmux("send-keys", key)
        text = await screen.shows(f"Attempt {number}/2", "Completed", ANSWERS[number - 1])
        assert ANSWERS[2 - number] not in text


async def the_first_attempt_only(screen):
    """No picker, and Tab leads nowhere."""
    await screen.shows("Completed", ANSWERS[0])
    await screen.tmux("send-keys", "Tab")
    await asyncio.sleep(1)  # nothing may appear, so there is nothing to wait for
    text = await screen.shows("Completed", ANSWERS[0])
    assert "Attempt " not in text
    assert ANSWERS[1] not in text


@pytest.mark.parametrize(
    ("enabled", "check"),
    [(True, every_attempt_in_order), (False, the_first_attempt_only)],
    ids=["on", "off"],
)
def test_the_picker_shows_every_attempt_in_order_only_with_the_switch(tmp_path, enabled, check):
    assert RAGON, "RAGON_E2E_REQUIRE=1 but RAGON_E2E_RAGON is not set"

    async def go():
        async with cluster(tmp_path) as c:
            turn_on(c, "P", "S")
            set_remote_sessions(c.nodes["P"]["state"], True)
            await two_finished_attempts(c)
            set_remote_sessions(c.nodes["P"]["state"], enabled)
            home = tmp_path / "client"
            sign_in(home)
            env = {
                "HOME": str(home),
                "PATH": os.defpath,
                "TERM": "xterm-256color",
                "LANG": "C.UTF-8",
                "DREAMFERENCE_VLLM_HOST": f"127.0.0.1:{c.nodes['P']['port']}",
                "SSL_CERT_FILE": c.cas["P"],
            }
            screen = Screen(tmp_path, env)
            await screen.tmux("new-session", "-d", "-x", "110", "-y", "35", RAGON, "cloud")
            try:
                await screen.shows(TITLE)
                await screen.tmux("send-keys", "Enter")
                await check(screen)
            finally:
                await screen.tmux("kill-server")

    run(go())
