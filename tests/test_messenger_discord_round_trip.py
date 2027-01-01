"""A paired Discord chat on a node with accounts, through the real bridge, web server and app-server.

Only Discord (`messenger_discord`) and the model are stand-ins. Run with RAGON_MESSENGER_BIN pointing to
a built release executable. Tracker #6860.
"""

import json
import time

import messenger_node
import pytest
from messenger_discord import APPLICATION, DiscordApi

pytestmark = pytest.mark.installed_binary


def test_a_paired_discord_chat_gets_the_models_answer(claim, tmp_path):
    with (
        messenger_node.running(claim, tmp_path) as node,
        DiscordApi(tmp_path / "discord-tls") as discord,
    ):
        setup = {"token": discord.TOKEN, "consented": 1, "application_id": APPLICATION, "users": {}}
        (node.chat / "discord.json").write_text(json.dumps(setup))
        node.start("chat", "serve", RAGON_API_KEY=node.service_key, **discord.bridge_env())

        before = node.question()
        discord.say(before)
        discord.wait_for("ragon pair discord")
        discord.command("pair", code=node.code("discord"))
        discord.wait_for(f"Paired to {messenger_node.USER}")
        assert not node.model_read(before), "a chat that was not paired reached the model"

        for text in ("What is the capital of France?", "And of Spain?"):
            question = node.question(text)
            discord.say(question)
            discord.wait_for(node.reply_to(question))
            assert node.model_read(question)
            # A question right behind an answer can get that answer again (tracker #6933).
            time.sleep(1)
        assert not discord.refused, "Discord would not have taken a call of the bridge"
