"""An air gap that comes on during an answer, and Night Shift's question on Signal (tracker #6875).

Run with RAGON_MESSENGER_BIN pointing to a built release executable, `ragon-signal` beside it.
"""

import json
import subprocess
import time

import messenger_node
import pytest
from messenger_node import HOLD, TelegramApi, until
from messenger_signal_phone import SignalPhone, start_signal
from test_messenger_bound_round_trip import NOT_PAIRED, OTHER_PHONE
from test_messenger_secondary import status_of

pytestmark = pytest.mark.installed_binary

WITHHELD = "The air gap was turned on, so the rest of this answer is not sent to Telegram."


def air_gap(node, level):
    """The user's own switch, in the configuration file."""
    config = node.home / ".config" / "dreamference" / "config.toml"
    config.write_text(f'ragon_airgapped = "{level}"\n[chat]\n')


def test_bound_mode_and_airgap_fail_closed(claim, tmp_path):
    with messenger_node.running(claim, tmp_path) as node, TelegramApi() as telegram:
        bridge = node.start_telegram(telegram, claim())
        node.pair("telegram", telegram)
        bridge.close()
        telegram.forget_polls()

        # The bridge starts before its gate answers, and works on the chat's binding afterwards.
        node.server.gate_open.clear()
        port = claim()
        node.start_telegram(telegram, port)
        telegram.wait_for_poll()
        stranger = node.question()
        telegram.say(stranger, user=OTHER_PHONE)
        telegram.wait_for(NOT_PAIRED, user=OTHER_PHONE)
        assert not node.model_read(stranger)
        node.server.gate_open.set()
        node.wait_for_log("the web gate answered after the bind")
        kept = node.question(HOLD)
        telegram.say(kept)
        assert node.server.held.wait(30), "the model was not asked"

        air_gap(node, "on")
        until(lambda: "air-gapped" in status_of(port), 30, "the bridge did not see the air gap")
        before = len(telegram.sent)
        node.server.release.set()
        time.sleep(3)  # the answer is written within this
        texts = [body.get("text", "") for _, body in telegram.sent[before:]]
        assert all(text.startswith(WITHHELD) for text in texts), f"it sent {texts!r}"

        air_gap(node, "off")
        until(lambda: "air-gapped" not in status_of(port), 30, "the bridge stayed paused")
        question = node.question()
        telegram.say(question)
        telegram.wait_for(node.reply_to(question))
        assert node.model_read(question)
        assert node.reply_to(kept) not in json.dumps(telegram.sent), "the kept answer left later"


def test_night_shift_takes_a_task_from_signal_after_a_yes_only(claim, tmp_path):
    project = tmp_path / "project"
    git = ["git", "-c", "user.name=t", "-c", "user.email=t@example.test", "-C", str(project)]
    subprocess.run(["git", "init", "-q", str(project)], check=True)
    subprocess.run([*git, "commit", "-q", "--allow-empty", "-m", "start"], check=True)
    settings = f"[chat]\nnight_repos = [{json.dumps(str(project))}]\n"
    with (
        messenger_node.running(claim, tmp_path, settings=settings) as node,
        SignalPhone(tmp_path / "signal") as phone,
    ):
        tasks = node.codex_home / "night" / "tasks"
        start_signal(node, phone)
        phone.say("/night add Tidy the first list.")
        phone.wait_for("Queue this for Night Shift tonight, in project?")
        phone.say("NO")
        phone.wait_for("Not queued.")
        assert not list(tasks.glob("*.json"))

        phone.say("/night add Tidy the second list.")
        phone.wait_for("Queue this for Night Shift tonight, in project?")
        assert not list(tasks.glob("*.json")), "queued before the YES"
        phone.say("YES")
        phone.wait_for("Queued ")
        (task,) = (json.loads(path.read_text()) for path in tasks.glob("*.json"))
        assert task["repo"] == str(project.resolve())
        assert "Tidy the second list." in task["task"] and task["status"] == "queued"
