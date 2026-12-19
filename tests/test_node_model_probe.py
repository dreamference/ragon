"""Unit tests for the model probe trust helpers."""

import json
import subprocess
import sys
from types import SimpleNamespace

import pytest

from dreamference.node import node_model_probe as probe
from dreamference.node.node_model_probe import PairedModelTrust
from dreamference.node.node_pairing import NodePairing

NODE = "node-a"


@pytest.fixture
def paired(tmp_path, monkeypatch):
    record = tmp_path / "record.json"
    key = tmp_path / "id"
    hosts = tmp_path / "known_hosts"
    for item in (record, key, hosts):
        item.write_text("{}")
    monkeypatch.setattr(NodePairing, "nodes_dir", staticmethod(lambda: tmp_path))
    monkeypatch.setattr(NodePairing, "record_path", staticmethod(lambda _n: record))
    monkeypatch.setattr(NodePairing, "key_path", staticmethod(lambda: key))
    monkeypatch.setattr(NodePairing, "known_hosts", staticmethod(lambda: hosts))
    monkeypatch.setattr(NodePairing, "host_alias", staticmethod(lambda n: f"{n}.example.invalid"))
    return SimpleNamespace(record=record, key=key, dir=tmp_path)


def _trust(paired):
    return PairedModelTrust(
        NODE, probe._stamp(paired.record), probe._stamp(paired.key), ["ssh-ed25519 AAAA"]
    )


def _result(payload, code=0):
    return subprocess.CompletedProcess([], code, stdout=payload, stderr="")


@pytest.mark.skipif(
    sys.platform == "win32", reason="the probe refuses links with O_NOFOLLOW, which Windows lacks"
)
def test_read_regular_bytes_limits_and_refuses_symlinks(tmp_path):
    small = tmp_path / "small"
    small.write_bytes(b"abc")
    assert probe._read_regular_bytes(small, 3) == b"abc"
    assert probe._read_regular_bytes(small, 2) is None
    link = tmp_path / "link"
    link.symlink_to(small)
    with pytest.raises(OSError):
        probe._read_regular_bytes(link, 10)


@pytest.mark.parametrize(
    ("change", "valid"),
    [
        ({}, True),
        ({"port": 0}, False),
        ({"port": 65536}, False),
        ({"port": True}, False),
        ({"leaf": "x" * (probe.MAX_LEAF + 1)}, False),
        ({"node": "node-b"}, False),
        ({"keys": []}, False),
        ({"record": [9]}, False),
    ],
)
def test_valid_proof_fields(change, valid):
    proof = {"node": NODE, "port": 8443, "leaf": "pem", "record": [1], "identity": [2]}
    proof |= {"keys": ["k"], **change}
    assert probe._valid_proof_fields(proof, NODE, [1], [2]) is valid


@pytest.mark.parametrize(
    ("out", "code", "expected"),
    [
        (
            "# c\nnode-a ssh-ed25519 AAAA\nnode-a ssh-rsa B c\n",
            0,
            ["ssh-ed25519 AAAA", "ssh-rsa B"],
        ),
        ("|1|salt|hash ssh-ed25519 AAAA\n", 0, ["ssh-ed25519 AAAA"]),
        ("@revoked node-a ssh-ed25519 AAAA\n", 0, []),
        ("*.example.invalid ssh-ed25519 AAAA\n", 0, []),
        ("node-a ssh-ed25519 AAAA\n", 1, []),
    ],
)
def test_pinned_keys(monkeypatch, paired, out, code, expected):
    monkeypatch.setattr(subprocess, "run", lambda *_a, **_k: _result(out, code))
    assert probe._pinned_keys(NODE) == expected


def test_direct_config_compares_isolated_settings(monkeypatch):
    seen = iter(["port 22\nsendenv X\n", "port 22\n"])
    monkeypatch.setattr(subprocess, "run", lambda *_a, **_k: _result(next(seen)))
    assert probe._direct_config(["ssh", "-p", "22", "u@h", "info"])
    other = iter(["port 22\n", "port 2222\n"])
    monkeypatch.setattr(subprocess, "run", lambda *_a, **_k: _result(next(other)))
    assert not probe._direct_config(["ssh", "u@h", "info"])


def test_current_requires_matching_record_and_pins(monkeypatch, paired):
    monkeypatch.setattr(probe, "sys", SimpleNamespace(platform="linux"))
    paired.record.write_text(json.dumps({"node": NODE, "user": "u", "ssh_port": 22}))
    monkeypatch.setattr(probe, "_pinned_keys", lambda _a: ["ssh-ed25519 AAAA"])
    record = {"node": NODE, "user": "u", "ssh_port": 22}
    assert PairedModelTrust.current(record).keys == ["ssh-ed25519 AAAA"]
    assert PairedModelTrust.current(record | {"user": "x"}) is None
    assert PairedModelTrust.current({}) is None
    monkeypatch.setattr(probe, "_pinned_keys", lambda _a: [])
    assert PairedModelTrust.current(record) is None


def test_current_is_none_off_linux(monkeypatch, paired):
    paired.record.write_text(json.dumps({"node": NODE, "user": "u", "ssh_port": 22}))
    monkeypatch.setattr(probe, "_pinned_keys", lambda _a: ["ssh-ed25519 AAAA"])
    monkeypatch.setattr(probe, "sys", SimpleNamespace(platform="darwin"))
    assert PairedModelTrust.current({"node": NODE, "user": "u", "ssh_port": 22}) is None


def test_publish_then_enrolled_port_round_trip(monkeypatch, paired):
    trust = _trust(paired)
    monkeypatch.setattr(probe, "_pinned_keys", lambda _a: trust.keys)
    body = json.dumps({"node": NODE, "model_port": 8443, "model_probe_leaf": "pem"})
    trust._publish(_result(body))
    assert PairedModelTrust.enrolled_port(NODE, trust.record) == 8443
    assert PairedModelTrust.enrolled_port(NODE, [0, 0, 0]) is None
    monkeypatch.setattr(probe, "_pinned_keys", lambda _a: ["ssh-rsa OTHER"])
    assert PairedModelTrust.enrolled_port(NODE, trust.record) is None


@pytest.mark.parametrize("payload", ["not json", "{}", '{"node": "node-a", "model_port": 0}'])
def test_publish_invalid_info_removes_cache(paired, payload):
    cache = paired.dir / "model-probe" / f"{NODE}.json"
    cache.parent.mkdir()
    cache.write_text("{}")
    _trust(paired)._publish(_result(payload))
    assert not cache.exists()
