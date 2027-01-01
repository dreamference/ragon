"""A paired Matrix chat on the real homeserver the product pins, on a node with accounts.

The bridge, the web server, the app-server, the accounts and the homeserver are real; the model is a
stand-in. Run with RAGON_MATRIX_LIVE=1, Docker, and RAGON_MESSENGER_BIN pointing to a built release
executable. Tracker #6923, #6872.
"""

import json
from contextlib import contextmanager
from unittest.mock import patch

import messenger_matrix
import messenger_node
import pytest

pytestmark = pytest.mark.installed_binary

RUN = "Run the command."
CARD = "React ✅"


class CommandEndpoint(messenger_node.NodeEndpoint):
    """A model that first wants to run `server.command` outside the sandbox when the question says RUN."""

    def answer(self, request):
        text, question = messenger_node.last_question(request)
        call = {"type": "function_call", "id": "call", "call_id": f"call {question}"}
        results = [item.get("call_id") for item in request["input"]]
        if RUN not in text or call["call_id"] in results:
            super().answer(request)
            return
        wanted = {"sandbox_permissions": "require_escalated", "justification": "a test"}
        wanted["cmd"] = self.server.command
        call |= {"name": "exec_command", "arguments": json.dumps(wanted)}
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.send_header("Connection", "close")
        self.end_headers()
        self.send_event("response.created", response={"id": "asks"})
        self.send_event("response.output_item.done", item=call)
        self.send_event("response.completed", response={"id": "asks"})


@contextmanager
def running(claim, tmp_path):
    """A node with accounts, with `CommandEndpoint` as its model."""
    with (
        patch.object(messenger_node, "NodeEndpoint", CommandEndpoint),
        messenger_node.running(claim, tmp_path) as node,
    ):
        yield node


def pair_ask_and_approve(node, phone, tmp_path, start_bridge):
    """The phone pairs in the room the bridge opened, asks, and approves a command with a reaction."""
    bridge = start_bridge()
    phone.accept_invitation()
    phone.say(f"/pair {node.code('matrix')}")
    phone.wait_for(f"Paired to {messenger_node.USER}")
    question = node.question()
    phone.say(question)
    answer = phone.wait_for(node.reply_to(question))
    assert answer["content"]["msgtype"] == "m.text"
    assert node.model_read(question)

    # A bridge reads the desk setting when it starts, and answers only what was written after that.
    bridge.close()
    node.allow_desk_work(tmp_path / "desk")
    start_bridge()
    node.wait_for_log("Matrix: answering as")
    ran = tmp_path / "ran"
    node.server.command = f"echo ran >> {ran}"
    question = node.question(RUN)
    phone.say(f"/desk {question}")
    card = phone.wait_for(CARD)
    assert not ran.exists(), "the command ran before the answer"
    phone.react(card, "✅")
    phone.wait_for(node.reply_to(question))
    assert ran.read_text() == "ran\n"


@pytest.mark.matrix_container
def test_a_paired_chat_on_a_throwaway_homeserver(claim, matrix_container, tmp_path):
    with (
        running(claim, tmp_path) as node,
        messenger_matrix.throwaway(matrix_container, node.chat) as phone,
    ):
        pair_ask_and_approve(node, phone, tmp_path, node.start_bridge)
