"""`ragon-admin advisor` as shipped, with no injected environment."""

import json
import socket
import sys
from dataclasses import replace
from itertools import product
from pathlib import Path
from types import SimpleNamespace

import pytest
from advisor_box import PLAIN
from advisor_stage_peer import StagePeer, public_line, write_key
from test_advisor_real import (
    FAKE_STAGE,
    _chat,
    _free_port,
    _tokenizer_json,
    fake_get,
    needs_proc,
)

from dreamference.advisor import AdvisorState, HuggingFaceSource, ModelStore

FAKE_SSH = """#!{python}
import json, os, sys
operation, *rest = sys.argv[-1].split()
if operation == "advisor-probe":
    sys.stdout.buffer.write(bytes(int(rest[0])))
elif operation == "advisor-key":
    print(open({peer!r}).read())
elif operation == "advisor-status":
    print(open({status!r}).read())
elif operation == "advisor-record":  # half 1 of the setup of this box
    state = json.load(open(os.path.expanduser("~/.local/share/dreamference/advisor/state.json")))
    print(json.dumps({{"half": 1, **{{name: state[name] for name in ("build", "manifest", "split")}}}}))
else:
    sys.exit(2)
"""


# Native Windows has its own Advisor preview behind a switch, and cannot start a #! stand-in.
linux_box = pytest.mark.skipif(
    sys.platform == "win32", reason="the Linux box's set-up; Windows has its own Advisor preview"
)


INSTALLED = ".local/share/dreamference/ragon/bin"  # the release's programs


def _program(folder: Path, name: str, text: str) -> None:
    folder.mkdir(parents=True, exist_ok=True)
    path = folder / name
    far = {word: str(folder / word) for word in ("peer", "status")}
    path.write_text(text.format(python=sys.executable, **far))
    path.chmod(0o755)


@pytest.fixture
def shipped(monkeypatch: pytest.MonkeyPatch, tmp_path: Path):
    """`ragon-admin advisor ...` as shipped, in a new home, with only `bin/` on PATH."""
    from dreamference.cli.advisor_command import AdvisorCommand

    monkeypatch.setenv("HOME", str(tmp_path))
    monkeypatch.setenv("PATH", str(tmp_path / "bin"))
    settings = tmp_path / "ragon.toml"  # so these tests do not follow the default of either switch
    settings.write_text(PLAIN)
    monkeypatch.setenv("DREAMFERENCE_CONFIG_PATH", str(settings))
    return lambda *argv: AdvisorCommand.run(list(argv))


def _pair(name: str, node: str, *, pinned: bool = True, **fields: object) -> None:
    from dreamference.node.node_pairing import NodePairing

    path = NodePairing.record_path(node)
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(
        json.dumps({"node": node, "name": name, "user": "u", "old_way": False, **fields})
    )
    if pinned:
        with NodePairing.known_hosts().open("a") as hosts:
            hosts.write(f"{NodePairing.host_alias(node)} ssh-ed25519 AAAAhost\n")


@linux_box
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


@linux_box
def test_the_shipped_setup_refuses_an_untrusted_peer_in_one_line(
    shipped, tmp_path: Path, monkeypatch, capsys: pytest.CaptureFixture[str]
) -> None:
    from dreamference.node.node_pairing import NodePairing

    _program(tmp_path / INSTALLED, "ragon-glm53-pair", FAKE_STAGE)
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


LISTENING_STAGE = """#!{python}
import socket, sys, time
link = socket.create_server(("localhost", int(sys.argv[sys.argv.index("--listen") + 1])))
time.sleep(60)
"""


@pytest.fixture
def paired(shipped, tmp_path: Path, monkeypatch) -> Path:
    """A box paired with "peer"; the network's far ends (ssh, the checkpoint) are fixtures."""
    from dreamference.advisor import hf_model_source, process_engine
    from dreamference.advisor.ssh_reply import SshReply
    from dreamference.advisor.stage_layout import PAIR
    from dreamference.advisor.systemd_host import SystemdHost
    from dreamference.cli import advisor_command
    from dreamference.node.node_pairing import NodePairing

    NodePairing.key_path().parent.mkdir(parents=True)
    own = write_key(NodePairing.key_path())
    Path(f"{NodePairing.key_path()}.pub").write_text(f"{public_line(own)} me@box\n")
    for name in ("far-end", "ssh"):  # this process's ssh, and the front's own
        _program(tmp_path / "bin", name, FAKE_SSH)
    read = SshReply.read
    monkeypatch.setattr(
        SshReply, "read", lambda argv, **limits: read(["far-end", *argv[1:]], **limits)
    )
    _pair("peer", "a" * 32, address="localhost", address_fixed=True)
    root = tmp_path / ".local/share/dreamference/advisor"
    (root / "model").mkdir(parents=True)
    _tokenizer_json(root / "model" / "tokenizer.json")
    pin = ModelStore.manifest_digest(HuggingFaceSource("r/m", fake_get).manifest())
    monkeypatch.setattr(advisor_command, "PAIR", replace(PAIR, manifest=pin))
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
    return root


NATIVE_SSH = """#!{python}
import sys
sys.stderr.write("ragon node serve-job: this key may only ask for Ragon node operations\\n")
sys.exit(2)
"""
PEER_KEY = "ssh-ed25519 AAAApeer"
ASKED = f"node serve-job --key {'0' * 16}"
NATIVE_LINE = rf'command="C:\Ragon\bin\ragon.exe {ASKED}",restrict {PEER_KEY} ragon-node'


def _contents(folder: Path) -> dict[Path, bytes]:
    return {path: path.read_bytes() for path in folder.rglob("*") if path.is_file()}


def _advertises(monkeypatch, found: dict[str, str] | None) -> None:
    from dreamference.node.node_pairing import NodePairing

    monkeypatch.setattr(NodePairing, "_advertised", classmethod(lambda cls, node: found))
    NodePairing.forget_resolved()


# The peer's record: with an address given by hand, without one, and with one an older Ragon stored.
RECORDS = {
    "fixed": {"address": "localhost", "address_fixed": True},
    "found": {},
    "remembered": {"address": "192.0.2.7"},
}


@linux_box
@pytest.mark.parametrize("case", product(("peer", "This box"), ("peer", "new-name"), RECORDS))
def test_the_shipped_setup_refuses_a_native_windows_node_before_it_writes_anything(
    shipped, paired: Path, tmp_path: Path, monkeypatch, capsys, case: tuple[str, str, str]
) -> None:
    """Either box may be the native node, whose program does not answer the Advisor's requests."""
    from dreamference.advisor import ssh_link_probe
    from dreamference.node.node_serve import NodeServe

    native, name, kept = case
    _program(tmp_path / INSTALLED, "ragon-glm53-pair", FAKE_STAGE)
    _pair("peer", "a" * 32, pinned=False, **RECORDS[kept])
    _advertises(monkeypatch, {"address": "localhost", "name": name})
    if native == "peer":
        _program(tmp_path / "bin", "far-end", NATIVE_SSH)
    else:
        (tmp_path / "bin" / "far-end").unlink()  # the other box is not even asked
        NodeServe.authorized_keys().write_text(NATIVE_LINE + "\n")
    before = _contents(tmp_path)
    with socket.create_server(("localhost", 0)) as ssh:
        monkeypatch.setattr(ssh_link_probe, "SSH_PORT", ssh.getsockname()[1])
        for half in ("0", "1"):
            assert shipped("setup", "--half", half, "--peer", "peer") == 1
            out = capsys.readouterr().out
            assert out.startswith(f"❌ {native} cannot be half of an Advisor pair"), out
            assert "native Windows node" in out and out.count("\n") == 1, out
    assert _contents(tmp_path) == before


@linux_box
def test_a_native_node_refuses_setup_without_looking_for_the_other_box(
    shipped, paired: Path, tmp_path: Path, monkeypatch, capsys
) -> None:
    """The other box may be away: the refusal comes first, not "offline" after a minute."""
    from dreamference.node.node_pairing import NodePairing
    from dreamference.node.node_serve import NodeServe

    _program(tmp_path / INSTALLED, "ragon-glm53-pair", FAKE_STAGE)
    _pair("peer", "a" * 32, pinned=False)
    NodeServe.authorized_keys().write_text(NATIVE_LINE + "\n")
    looked: list[str] = []
    monkeypatch.setattr(
        NodePairing, "_advertised", classmethod(lambda cls, node: looked.append(node))
    )
    monkeypatch.setattr(NodePairing, "resolve_wait_s", 0)  # so that a look fails and not waits
    before = _contents(tmp_path)
    assert shipped("setup", "--half", "1", "--peer", "peer") == 1
    assert capsys.readouterr().out.startswith("❌ This box cannot be half of an Advisor pair")
    assert looked == [] and _contents(tmp_path) == before


def test_this_box_runs_the_native_node_when_its_paired_keys_reach_that_program() -> None:
    from dreamference.advisor.native_node import NativeNode
    from dreamference.node.node_pairing import NodePairing
    from dreamference.node.node_serve import NodeServe

    auth = NodeServe.authorized_keys()
    auth.parent.mkdir(parents=True, exist_ok=True)
    windows = NodePairing.authorized_line(
        PEER_KEY, ASKED, windows_executable=r"C:\Program Files\Ragon\ragon-admin.exe"
    )
    linux = NodePairing.authorized_line(PEER_KEY, f"/home/u/.local/bin/ragon-admin {ASKED}")
    assert not NativeNode.here("linux") and not NativeNode.here("win32")  # no key let in
    for lines, native in (
        (windows, False),
        (linux, False),
        (NATIVE_LINE, True),
        (f"{linux}\n{NATIVE_LINE}", True),
        (f"{linux}\n{NATIVE_LINE} # the user's own line", False),
    ):
        auth.write_text(lines + "\n")
        assert (NativeNode.here("linux"), NativeNode.here("win32")) == (native, False), lines
        assert not NativeNode.here("darwin"), lines  # the Mac's own node answers


def test_a_setup_elsewhere_sends_nobody_to_a_windows_box() -> None:
    """Only the Windows half of a pair that is being set up can use the hint to run the setup there."""
    from dreamference.advisor.native_node import NativeNode

    said = NativeNode.refusal("box-b", "linux")
    assert said.startswith("box-b cannot be half of an Advisor pair")
    assert "The Advisor for Windows comes in Ragon 0.9.13." in said
    assert "advisor_windows_pair" not in said
    assert "run it there, and then here again" in NativeNode.refusal("box-b", "win32")


def test_an_older_mac_is_named_and_told_to_update() -> None:
    from dreamference.advisor.native_node import NativeNode

    said = NativeNode.refusal("mini-b", "darwin")
    assert said.startswith("mini-b cannot take part") and "Windows" not in said
    assert "Nothing was fetched or started. Run `ragon update` on mini-b" in said


def _stopped(shipped, root: Path) -> None:
    assert shipped("status") == 3
    assert not list(root.glob("link.k*")) and not (root / "engine.pid").exists()


@needs_proc
def test_the_shipped_setup_runs_a_real_engine_and_remove_stops_it(
    shipped, paired: Path, tmp_path: Path, monkeypatch, capsys: pytest.CaptureFixture[str]
) -> None:
    """Default environment throughout: half 0, and a stage 1 that replies over the link."""
    from dreamference.advisor import process_engine, ssh_link_probe
    from dreamference.node.node_pairing import NodePairing

    _program(tmp_path / INSTALLED, "ragon-glm53-pair", FAKE_STAGE)
    far = SimpleNamespace(path=NodePairing.key_path(), peer="")
    peer = StagePeer(far)
    (tmp_path / "bin" / "peer").write_text(far.peer)
    monkeypatch.setattr(process_engine, "LINK_PORT", peer.port)
    monkeypatch.setattr(ssh_link_probe, "SSH_PORT", peer.port)
    try:
        code = shipped("setup", "--half", "0", "--peer", "peer", "--keep-desktop")
        assert code == 0, capsys.readouterr().out
        assert shipped("status") == 0, (paired / "engine.log").read_text()
        assert "engine: answering" in capsys.readouterr().out
        status, answer = _chat(AdvisorState.read(paired).url)
        assert (status, answer["choices"][0]["message"]["content"]) == (200, "advice given")
        assert peer.adopted == 0
        peer.close()
        with socket.create_server(("localhost", peer.port)):  # a port with no Advisor behind it
            assert shipped("status") == 1
            assert "engine: NOT answering" in capsys.readouterr().out
    finally:
        peer.close()
        removed = shipped("remove")
    assert removed == 0
    _stopped(shipped, paired)
    with pytest.raises(OSError):
        socket.create_connection(("127.0.0.1", process_engine.DEFAULT_PORT), timeout=2)


@needs_proc
@pytest.mark.parametrize("name", ["peer", "new-name"])
def test_the_shipped_half_1_is_healthy_only_when_half_0_says_so(
    shipped, paired: Path, tmp_path: Path, monkeypatch, capsys, name: str
) -> None:
    """Also when the peer was renamed since the pairing, and setup names it as it was paired."""
    from dreamference.advisor import process_engine, ssh_link_probe

    _pair("peer", "a" * 32, pinned=False)
    _advertises(monkeypatch, {"address": "localhost", "name": name})
    _program(tmp_path / INSTALLED, "ragon-glm53-pair", LISTENING_STAGE)
    (tmp_path / "bin" / "peer").write_text("ssh-ed25519 AAAApeer")
    monkeypatch.setattr(process_engine, "LINK_PORT", _free_port())
    try:
        with socket.create_server(("localhost", 0)) as ssh:
            monkeypatch.setattr(ssh_link_probe, "SSH_PORT", ssh.getsockname()[1])
            code = shipped("setup", "--half", "1", "--peer", "peer", "--keep-desktop")
        assert code == 0, capsys.readouterr().out
        for said, healthy in (("not ready", 1), ("ready", 0)):
            (tmp_path / "bin" / "status").write_text(said)
            assert shipped("status") == healthy, said
        (tmp_path / "bin" / "status").unlink()  # a peer that cannot answer the request
        assert shipped("status") == 1
    finally:
        removed = shipped("remove")
    assert removed == 0
    _stopped(shipped, paired)
