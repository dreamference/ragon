import http.client
import io
import urllib.error
import urllib.request
from collections import deque

import pytest

from dreamference.node.node_shelly_plug import GEN1, GEN2, GENERATIONS, TIMEOUT_S, NodeShellyPlug

PLUG = "plug-a.example.invalid"


def test_valid_host_accepts_plain_names_and_rejects_url_parts() -> None:
    for host in ("a", "0", "node-a", "node-a.local", PLUG, "a" + "b" * 251 + "c"):
        assert NodeShellyPlug.valid_host(host) is True
    bad_shapes = ("", "-node-a", "node-a-", ".example.invalid", "example.invalid.", "a" * 254)
    bad_urls = (f"http://{PLUG}", f"{PLUG}:80", f"{PLUG}/rpc", f"{PLUG}?id=0", f"op@{PLUG}", "a b")
    for host in (*bad_shapes, *bad_urls):
        assert NodeShellyPlug.valid_host(host) is False


def test_get_parses_object_and_wraps_failures_in_oserror(monkeypatch: pytest.MonkeyPatch) -> None:
    calls: list[tuple[str, float]] = []

    def ok_urlopen(url: str, timeout: float) -> io.BytesIO:
        calls.append((url, timeout))
        return io.BytesIO(b'{"output": true, "apower": 14.5}')

    monkeypatch.setattr(urllib.request, "urlopen", ok_urlopen)
    url = f"http://{PLUG}/rpc/Switch.GetStatus?id=0"
    assert NodeShellyPlug._get(url) == {"output": True, "apower": 14.5}
    assert calls == [(url, TIMEOUT_S)]

    errors = (urllib.error.URLError("down"), http.client.BadStatusLine("bad"), TimeoutError("slow"))
    for err in errors:
        monkeypatch.setattr(
            urllib.request, "urlopen", lambda *_a, e=err, **_k: (_ for _ in ()).throw(e)
        )
        with pytest.raises(OSError):
            NodeShellyPlug._get(url)
    for raw in (b"not-json", b"[1, 2]", b'"plain"'):
        monkeypatch.setattr(urllib.request, "urlopen", lambda *_a, b=raw, **_k: io.BytesIO(b))
        with pytest.raises(OSError):
            NodeShellyPlug._get(url)


def test_state_reads_gen2_and_gen1_and_rejects_bad_replies(monkeypatch: pytest.MonkeyPatch) -> None:
    seen: list[str] = []
    replies: deque[dict[str, object]] = deque()
    replies.extend([{"output": True, "apower": 18}, {"output": False}])
    replies.extend([{"ison": True, "power": 9.25}, {"ison": False, "power": "n/a"}])
    monkeypatch.setattr(NodeShellyPlug, "_get", lambda u: (seen.append(u), replies.popleft())[1])
    assert NodeShellyPlug.state(PLUG) == {"on": True, "power_w": 18.0}
    assert NodeShellyPlug.state(PLUG) == {"on": False, "power_w": None}
    assert NodeShellyPlug.state(PLUG, channel=2, generation=GEN1) == {"on": True, "power_w": 9.25}
    assert NodeShellyPlug.state(PLUG, generation=GEN1) == {"on": False, "power_w": None}
    assert seen[0] == f"http://{PLUG}/rpc/Switch.GetStatus?id=0"
    assert seen[2] == f"http://{PLUG}/relay/2"

    bad_cases = ((GEN2, {}), (GEN2, {"output": 1}), (GEN2, {"ison": True}), (GEN1, {"ison": "on"}))
    for gen, bad in bad_cases:
        monkeypatch.setattr(NodeShellyPlug, "_get", lambda _u, r=bad: r)
        with pytest.raises(OSError, match="names no switch state"):
            NodeShellyPlug.state(PLUG, generation=gen)


def test_validate_inputs_and_switch_roundtrip(monkeypatch: pytest.MonkeyPatch) -> None:
    assert GENERATIONS == (GEN1, GEN2)
    monkeypatch.setattr(NodeShellyPlug, "_get", lambda _u: pytest.fail("unexpected I/O"))
    with pytest.raises(ValueError, match="not a plain host name"):
        NodeShellyPlug.state(f"http://{PLUG}")
    with pytest.raises(ValueError, match="not 1 or 2"):
        NodeShellyPlug.switch(PLUG, True, generation=3)

    urls: list[str] = []
    replies: deque[dict[str, object]] = deque()
    replies.extend([{}, {"output": False, "apower": 0.0}, {}, {"output": True}])
    replies.extend([{}, {"ison": True, "power": 5.5}, {}, {"ison": False}])
    monkeypatch.setattr(NodeShellyPlug, "_get", lambda u: (urls.append(u), replies.popleft())[1])
    assert NodeShellyPlug.switch(PLUG, False, channel=1, generation=GEN2) == {
        "on": False,
        "power_w": 0.0,
    }
    assert NodeShellyPlug.switch(PLUG, True, generation=GEN2) == {"on": True, "power_w": None}
    assert NodeShellyPlug.switch(PLUG, True, generation=GEN1) == {"on": True, "power_w": 5.5}
    assert NodeShellyPlug.switch(PLUG, False, channel=1, generation=GEN1) == {
        "on": False,
        "power_w": None,
    }
    assert urls[::2] == [
        f"http://{PLUG}/rpc/Switch.Set?id=1&on=false",
        f"http://{PLUG}/rpc/Switch.Set?id=0&on=true",
        f"http://{PLUG}/relay/0?turn=on",
        f"http://{PLUG}/relay/1?turn=off",
    ]
    mismatch = deque([{}, {"output": False}, {}, {"ison": True}])
    monkeypatch.setattr(NodeShellyPlug, "_get", lambda _u: mismatch.popleft())
    with pytest.raises(OSError, match="reports itself off"):
        NodeShellyPlug.switch(PLUG, True, generation=GEN2)
    with pytest.raises(OSError, match="reports itself on"):
        NodeShellyPlug.switch(PLUG, False, generation=GEN1)
