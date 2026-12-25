"""What the public pages say about port 8000 matches what the node asks for there (#3006)."""

from pathlib import Path

from dreamference.node.node_settings import NodeSettings

ROOT = Path(__file__).resolve().parents[1]


def test_mac_page_does_not_say_a_spark_asks_for_a_key_by_default(tmp_path, monkeypatch):
    monkeypatch.setenv("HOME", str(tmp_path))
    # A node with no setting of its own serves a request that brings no sign-in and no key.
    assert NodeSettings.auth_enforce() is False
    page = (ROOT / "docs/nodes/mac.md").read_text(encoding="utf-8")
    assert "Unlike a DGX Spark node, a Mac node has nothing in front of the model" not in page
    assert "by default also serves a request that brings no sign-in or key" in page
