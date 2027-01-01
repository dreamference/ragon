"""WeCom, WeChat and KakaoTalk on a node with accounts, from the pairing to the model's answer.

The bridge, `ragon web`, the app-server and the accounts service are the real ones, and the bridge
calls each messenger at its own address (`messenger_vendors`); the messengers and the model are
stand-ins. Run with RAGON_MESSENGER_BIN pointing to a built release executable. Tracker #6861.
"""

import json
import secrets
import shutil
import sys
import time
from pathlib import Path
from queue import Empty

import messenger_node
import pytest
import test_messenger_round_trip as round_trip
from messenger_vendors import (
    KAKAO,
    WECHAT,
    WECOM,
    Internet,
    KakaoApi,
    WeChatApi,
    WeComApi,
    walled_ragon,
)

from dreamference.vllm_server.model_gate_tls import ModelGateTls

pytestmark = pytest.mark.installed_binary


def write_private(path, value):
    path.write_text(json.dumps(value))
    path.chmod(0o600)


def pair_and_ask(node, kind, messenger, paired=f"Paired to {messenger_node.USER}"):
    """Before the pairing the model reads nothing of the chat; after it each question is answered."""
    stranger = node.question("Let me in.")
    messenger.say(stranger)
    messenger.wait_for("")  # any word of the bridge
    messenger.say(f"/pair {node.code(kind)}")
    messenger.wait_for(paired)
    for text in ("What is the capital of France?", "And of Spain?"):
        if isinstance(messenger, WeComApi):
            question = ask_over_wecom_stream(node, messenger, text)
        else:
            question = node.question(text)
            messenger.say(question)
            answer = messenger.wait_for(node.reply_to(question))
            if isinstance(messenger, KakaoApi):
                assert answer["callback"], "the model answer did not arrive via the callback"
        assert node.model_read(question)
    assert not node.model_read(stranger)


def ask_over_wecom_stream(node, messenger, text):
    question = node.question(f"{text} {messenger_node.HOLD}")
    node.server.release.clear()
    messenger.say(question)
    request = f"{messenger.PHONE}:{messenger.number}"
    try:
        deadline = time.monotonic() + 30
        while True:
            try:
                draft_request, stream_id = messenger.drafts.get(
                    timeout=max(0, deadline - time.monotonic())
                )
            except Empty:
                pytest.fail("the phone received no draft for the held answer")
            if draft_request == request:
                break
    finally:
        node.server.release.set()
    answer = messenger.wait_for(node.reply_to(question))
    assert (answer["request"], answer["stream_id"]) == (request, stream_id)
    return question


def test_a_paired_wechat_chat_gets_the_models_answer(claim, tmp_path):
    with (
        messenger_node.running(claim, tmp_path) as node,
        WeChatApi() as wechat,
        Internet(tmp_path / "vendors", {WECHAT: wechat.server_port}) as internet,
    ):
        setup = {"enabled": True, "bot_token": wechat.TOKEN, "ilink_bot_id": wechat.BOT}
        setup |= {"baseurl": f"https://{WECHAT}", "ilink_user_id": wechat.PHONE, "consented": 1}
        write_private(node.chat / "wechat.json", setup | {"users": []})
        node.start("chat", "serve", RAGON_API_KEY=node.service_key, **internet.env)
        pair_and_ask(node, "wechat", wechat)


def test_a_paired_kakaotalk_chat_gets_the_models_answer(claim, tmp_path):
    with (
        messenger_node.running(claim, tmp_path) as node,
        KakaoApi() as kakao,
        Internet(tmp_path / "vendors", {KAKAO: kakao.server_port}) as internet,
    ):
        port, secret = claim(), secrets.token_hex(22)[:43]
        hooks = node.home / ".config/dreamference/remote"
        hooks.mkdir()
        tls = ModelGateTls.ensure(tmp_path / "hooks", ["box.example.org"])
        shutil.copy(tls / "server.pem", hooks / "hooks_cert.pem")
        shutil.copy(tls / "server.key", hooks / "hooks_key.pem")
        settings = {"enabled": True, "port": port, "name": "box.example.org"}
        write_private(hooks / "hooks.json", settings)
        (hooks / "hooks_secret").write_text(secret)
        (hooks / "hooks_secret").chmod(0o600)
        setup = {"enabled": True, "bot_id": kakao.BOT, "consented": 1, "users": []}
        write_private(node.chat / "kakao.json", setup)
        kakao.skill = f"https://127.0.0.1:{port}/kakao/{secret}"
        node.start("chat", "serve", RAGON_API_KEY=node.service_key, **internet.env)
        node.wait_for_log("hooks listener on")
        pair_and_ask(node, "kakao", kakao, paired="Paired")


@pytest.mark.skipif(sys.platform != "linux", reason="needs a network namespace")
def test_a_paired_wecom_chat_gets_the_models_answer(claim, tmp_path, monkeypatch):
    with (
        messenger_node.running(claim, tmp_path) as node,
        WeComApi() as wecom,
        Internet(tmp_path / "vendors", {WECOM: wecom.server_port}) as internet,
    ):
        config = Path(node.env["DREAMFERENCE_CONFIG_PATH"])
        config.write_text("[features]\nmessenger_groups = true\n")
        # The accounts service, which runs in this process, reads the same switch.
        monkeypatch.setenv("HOME", str(node.home))
        setup = {"enabled": True, "bot_id": wecom.BOT, "secret": wecom.secret, "consented": 1}
        write_private(node.chat / "wecom.json", setup | {"users": [], "bot_name": ""})
        web = json.loads((node.codex_home / "web" / "server.json").read_text())["port"]
        ports = [web, node.server.server_port]
        walled = walled_ragon(tmp_path / "wall", node.binary, internet, WECOM, ports)
        env = {**node.env, "RAGON_API_KEY": node.service_key}
        env["SSL_CERT_FILE"] = internet.env["SSL_CERT_FILE"]
        node.stack.enter_context(round_trip.foreground(walled, ["chat", "serve"], node.home, env))
        pair_and_ask(node, "wecom", wecom)
