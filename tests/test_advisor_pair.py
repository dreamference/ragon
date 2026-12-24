"""The advisor pair finds and trusts its peer through the node pairing; the link is encrypted ssh."""

import shutil
import subprocess
from pathlib import Path

import pytest

from dreamference.advisor import AdvisorPair, PairRefusedError
from dreamference.node.node_pairing import NodePairing

NODE = "a" * 32
OTHER = "b" * 32
HOSTKEY = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIFakeKeyForTests"


@pytest.fixture
def home(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> Path:
    """Points the node pairing at a temporary directory."""
    monkeypatch.setattr(NodePairing, "nodes_dir", staticmethod(lambda: tmp_path / "nodes"))
    monkeypatch.setattr(NodePairing, "key_path", staticmethod(lambda: tmp_path / "ragon-key"))
    (tmp_path / "nodes").mkdir()
    return tmp_path


def pair_node(home: Path, node: str, name: str, pin: bool = True) -> None:
    """Writes a paired node's record and, unless `pin` is off, its pinned host key."""
    import json

    (home / "nodes" / f"{node}.json").write_text(
        json.dumps({"node": node, "name": name, "user": "adv", "ssh_port": 22, "old_way": False})
    )
    if pin:
        with (home / "nodes" / "known_hosts").open("a") as handle:
            handle.write(f"{NodePairing.host_alias(node)} {HOSTKEY}\n")


def pair() -> AdvisorPair:
    """An advisor pair whose peer address is fixed (no network browse)."""
    return AdvisorPair(resolve=lambda record: "192.0.2.7")


def test_unpaired_box_is_refused(home: Path) -> None:
    pair_node(home, NODE, "box-one")
    with pytest.raises(PairRefusedError, match="not paired"):
        pair().trust("box-two")


def test_unpaired_node_id_is_refused(home: Path) -> None:
    pair_node(home, NODE, "box-one")
    with pytest.raises(PairRefusedError, match="not paired"):
        pair().trust(OTHER)


def test_paired_box_without_pinned_host_key_is_refused(home: Path) -> None:
    pair_node(home, NODE, "box-one", pin=False)
    with pytest.raises(PairRefusedError, match="host key"):
        pair().trust("box-one")


def test_pinned_key_of_another_node_does_not_trust(home: Path) -> None:
    pair_node(home, NODE, "box-one", pin=False)
    pair_node(home, OTHER, "box-two")
    with pytest.raises(PairRefusedError, match="host key"):
        pair().trust("box-one")


def test_paired_box_is_trusted_by_name_and_id_with_its_existing_key(home: Path) -> None:
    pair_node(home, NODE, "box-one")
    peer = pair().trust("box-one")
    assert peer.node == NODE
    assert peer.identity == NodePairing.key_path()
    assert pair().trust(NODE).node == NODE


@pytest.mark.skipif(shutil.which("ssh-keygen") is None, reason="ssh-keygen hashes the names")
def test_a_host_key_pinned_under_a_hashed_name_is_trusted_and_only_for_its_node(home: Path) -> None:
    """`HashKnownHosts yes`, the default on Debian and Ubuntu, stores a hash of the name."""
    pair_node(home, NODE, "box-one", pin=False)
    pair_node(home, OTHER, "box-two", pin=False)
    key = home / "host-key"
    subprocess.run(["ssh-keygen", "-q", "-t", "ed25519", "-N", "", "-f", key], check=True)
    known = home / "nodes" / "known_hosts"
    known.write_text(f"{NodePairing.host_alias(NODE)} {key.with_suffix('.pub').read_text()}")
    # Windows' `ssh-keygen -H` never ends when its output is a pipe.
    quiet = {"stdout": subprocess.DEVNULL, "stderr": subprocess.DEVNULL}
    subprocess.run(["ssh-keygen", "-q", "-H", "-f", known], check=True, **quiet)
    assert known.read_text().startswith("|1|") and NODE not in known.read_text()

    assert pair().trust("box-one").node == NODE
    assert pair().link_argv("box-one")[-1] == "advisor-pair"
    with pytest.raises(PairRefusedError, match="no pinned host key"):
        pair().trust("box-two")


def test_a_pinned_name_without_a_key_does_not_trust(home: Path) -> None:
    pair_node(home, NODE, "box-one", pin=False)
    (home / "nodes" / "known_hosts").write_text(f"{NodePairing.host_alias(NODE)}\n\n")
    with pytest.raises(PairRefusedError, match="host key"):
        pair().trust("box-one")


def test_link_command_is_strict_ssh_with_the_pairing_key_and_pinned_hosts(home: Path) -> None:
    pair_node(home, NODE, "box-one")
    argv = pair().link_argv("box-one")
    assert argv[0] == "ssh"
    joined = " ".join(argv)
    assert f"-i {NodePairing.key_path()}" in joined
    assert "IdentitiesOnly=yes" in argv
    assert "StrictHostKeyChecking=yes" in argv
    assert "BatchMode=yes" in argv
    assert f"UserKnownHostsFile={home / 'nodes' / 'known_hosts'}" in argv
    assert argv[-2:] == ["adv@192.0.2.7", "advisor-pair"]


def test_link_to_unpaired_box_builds_no_command(home: Path) -> None:
    with pytest.raises(PairRefusedError):
        pair().link_argv("box-two")


def test_link_options_are_authenticated_encryption_only(home: Path) -> None:
    """The effective options: AEAD ciphers only, no plaintext, no password, no compression.

    The suite forbids a real ssh, so the options are read from the command that would run.
    """
    pair_node(home, NODE, "box-one")
    argv = pair().link_argv("box-one")
    options = {a.split("=", 1)[0]: a.split("=", 1)[1] for a in argv if "=" in a}
    ciphers = options["Ciphers"].split(",")
    assert ciphers
    assert all("gcm@" in c or c == "chacha20-poly1305@openssh.com" for c in ciphers)
    assert not {"none", "aes128-cbc", "aes256-cbc", "3des-cbc"} & set(ciphers)
    assert options["PasswordAuthentication"] == "no"
    assert options["Compression"] == "no"
    assert options["HostKeyAlias"] == NodePairing.host_alias(NODE)
    assert "-o" in argv
    assert not any(a.startswith(("Ciphers=none", "StrictHostKeyChecking=no")) for a in argv)
