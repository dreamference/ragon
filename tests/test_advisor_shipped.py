"""`ragon-admin advisor` as shipped, with no injected environment."""

import json
import socket
import sys
import time
from pathlib import Path

import pytest
from test_advisor_real import FAKE_STAGE, _chat, _free_port, _tokenizer_json, fake_get

from dreamference.advisor import AdvisorState, HuggingFaceSource, ModelStore

FAKE_SSH = """#!{python}
import sys
operation, *rest = sys.argv[-1].split()
if operation == "advisor-probe":
    sys.stdout.buffer.write(bytes(int(rest[0])))
elif operation == "advisor-key":
    print("ssh-ed25519 AAAApeer")
else:
    sys.exit(2)
"""


def _program(folder: Path, name: str, text: str) -> None:
    folder.mkdir(exist_ok=True)
    path = folder / name
    path.write_text(text.format(python=sys.executable))
    path.chmod(0o755)


@pytest.fixture
def shipped(monkeypatch: pytest.MonkeyPatch, tmp_path: Path):
    """`ragon-admin advisor ...` as shipped, in a new home, with only `bin/` on PATH."""
    from dreamference.cli.advisor_command import AdvisorCommand

    monkeypatch.setenv("HOME", str(tmp_path))
    monkeypatch.setenv("PATH", str(tmp_path / "bin"))
    return lambda *argv: AdvisorCommand.run(list(argv))


def _pair(name: str, node: str, *, pinned: bool = True, **fields: object) -> None:
    from dreamference.node.node_pairing import NodePairing

    path = NodePairing.record_path(node)
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps({"node": node, "name": name, "user": "u", **fields}))
    if pinned:
        with NodePairing.known_hosts().open("a") as hosts:
            hosts.write(f"{NodePairing.host_alias(node)} ssh-ed25519 AAAAhost\n")


@pytest.mark.parametrize("half", ["0", "1"])
def test_the_shipped_setup_says_no_engine_is_available_and_changes_nothing(
    shipped, tmp_path: Path, capsys: pytest.CaptureFixture[str], half: str
) -> None:
    _pair("peer", "a" * 32, address="localhost", address_fixed=True)
    before = sorted(tmp_path.rglob("*"))
    assert shipped("setup", "--half", half, "--peer", "peer") == 1
    out = capsys.readouterr().out
    assert out.count("\n") == 1 and "not available on this box" in out
    assert "ragon-glm53-pair" in out and "Nothing was changed" in out
    assert sorted(tmp_path.rglob("*")) == before
    assert shipped("status") == 3
    assert "not available on this box" in capsys.readouterr().out


def test_the_shipped_setup_refuses_an_untrusted_peer_in_one_line(
    shipped, tmp_path: Path, monkeypatch, capsys: pytest.CaptureFixture[str]
) -> None:
    from dreamference.node.node_pairing import NodePairing

    _program(tmp_path / "bin", "ragon-glm53-pair", FAKE_STAGE)
    monkeypatch.setattr(NodePairing, "resolve_wait_s", 0)
    monkeypatch.setattr(NodePairing, "_advertised", classmethod(lambda cls, node: None))
    _pair("unpinned", "a" * 32, pinned=False, address="localhost", address_fixed=True)
    _pair("offline", "b" * 32)
    for name, reason in (
        ("stranger", "is not paired"),
        ("unpinned", "no pinned host key"),
        ("offline", "not on the network"),
    ):
        assert shipped("setup", "--half", "0", "--peer", name) == 1
        out = capsys.readouterr().out
        assert reason in out and out.startswith("❌") and out.count("\n") == 1, out
        assert not (tmp_path / ".local/share/dreamference/advisor/state.json").exists()


def test_the_shipped_setup_runs_a_real_engine_and_remove_stops_it(
    shipped, tmp_path: Path, monkeypatch, capsys: pytest.CaptureFixture[str]
) -> None:
    """Default environment throughout; the network's far ends (ssh, the checkpoint) are fixtures."""
    from dreamference.advisor import hf_model_source, process_engine, ssh_link_probe
    from dreamference.advisor.ssh_reply import SshReply
    from dreamference.advisor.systemd_host import SystemdHost
    from dreamference.cli import advisor_command
    from dreamference.node.node_pairing import NodePairing

    NodePairing.key_path().parent.mkdir(parents=True)
    NodePairing.key_path().write_text("PRIVATE")
    Path(f"{NodePairing.key_path()}.pub").write_text("ssh-ed25519 AAAAown me@box\n")
    _program(tmp_path / "bin", "far-end", FAKE_SSH)
    read = SshReply.read
    monkeypatch.setattr(
        SshReply, "read", lambda argv, **limits: read(["far-end", *argv[1:]], **limits)
    )
    _program(tmp_path / "bin", "ragon-glm53-pair", FAKE_STAGE)
    _pair("peer", "a" * 32, address="localhost", address_fixed=True)
    root = tmp_path / ".local/share/dreamference/advisor"
    (root / "model").mkdir(parents=True)
    _tokenizer_json(root / "model" / "tokenizer.json")
    pin = ModelStore.manifest_digest(HuggingFaceSource("r/m", fake_get).manifest())
    monkeypatch.setattr(advisor_command, "MANIFEST_SHA256", pin)
    monkeypatch.setattr(SystemdHost, "default_target", lambda self: "graphical.target")
    real_urlopen = hf_model_source.urllib.request.urlopen

    def urlopen(url, *args, **kwargs):
        if isinstance(url, str) and url.startswith("https://huggingface.co/"):
            return fake_get(url)
        return real_urlopen(url, *args, **kwargs)

    monkeypatch.setattr(hf_model_source.urllib.request, "urlopen", urlopen)
    monkeypatch.setattr(process_engine, "DEFAULT_PORT", _free_port())
    # The front is started as `python -m`: it finds the package from the checkout.
    monkeypatch.setenv("PYTHONPATH", str(Path(__file__).resolve().parent.parent))
    with socket.create_server(("localhost", 0)) as peer:
        port = peer.getsockname()[1]
        monkeypatch.setattr(process_engine, "LINK_PORT", port)
        monkeypatch.setattr(ssh_link_probe, "SSH_PORT", port)
        try:
            code = shipped("setup", "--half", "0", "--peer", "peer", "--keep-desktop")
            assert code == 0, capsys.readouterr().out
            deadline = time.monotonic() + 30
            while shipped("status") != 0 and time.monotonic() < deadline:
                time.sleep(0.2)
            assert shipped("status") == 0, (root / "engine.log").read_text()
            assert "engine: answering" in capsys.readouterr().out
            status, answer = _chat(AdvisorState.read(root).url)
            assert (status, answer["choices"][0]["message"]["content"]) == (200, "advice given")
        finally:
            removed = shipped("remove")
    assert removed == 0
    assert shipped("status") == 3
    assert not list(root.glob("link.k*")) and not (root / "engine.pid").exists()
    with pytest.raises(OSError):
        socket.create_connection(("127.0.0.1", process_engine.DEFAULT_PORT), timeout=2)
