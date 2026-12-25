"""What the public pages say about port 8000 matches what the node asks for there (#3006)."""

import asyncio
import json
from pathlib import Path

from dreamference.node.node_settings import NodeSettings
from dreamference.vllm_server.model_gate_auth import ModelGateAuth

ROOT = Path(__file__).resolve().parents[1]


def _keyless(state: Path) -> str:
    """What a DGX Spark's gate does with a model request that brings no sign-in and no key."""
    gate = ModelGateAuth(str(state), ("127.0.0.1", 1))
    head = b"POST /v1/chat/completions HTTP/1.1\r\n\r\n"
    return asyncio.run(gate.check(head, "POST", "/v1/chat/completions", []))["verdict"]


def _page(name: str) -> str:
    return " ".join((ROOT / "docs" / name).read_text(encoding="utf-8").split())


def test_the_pages_say_what_a_spark_asks_for_on_port_8000(tmp_path, monkeypatch):
    monkeypatch.setenv("HOME", str(tmp_path))
    # Off is what a node with no setting of its own does; on, the same request is refused.
    assert NodeSettings.auth_enforce() is False
    assert _keyless(tmp_path) == "serve"
    (tmp_path / "auth.json").write_text(json.dumps({"enforce": True}), encoding="utf-8")
    assert _keyless(tmp_path) == "refuse"
    mac = _page("nodes/mac.md")
    assert "Unlike a DGX Spark node" not in mac
    assert "by default also serves a request that brings no sign-in or key" in mac
    # "It" in the next sentence has to stay the Mac.
    assert "no per-person request count. It stays open on a network marked public." in mac
    assert "The model server listens on every interface at port 8000, with no API key" in _page(
        "reference/privacy.md"
    )
    assert "`Authorization: Bearer <key>`" in _page("messengers-wechat-addon.md")
