"""The member hop's wire against a vector neither side computes (audit row 136, Python half).

`ih`, the hash of the request the primary signs, is checked against hand-written canonical text and
digests in `ragon-rs/tests/fixtures/hop_hash_vectors.json`; the Rust primary checks the same file
(`admin::hop::tests`). The envelope is then signed here with a fresh RSA key and the `ih` read from
the file (never from `NodeAdminHop.hop_hash`), and answered by the real `NodeAdminHop.serve` and the
real `hop_run`; only the `ragon-admin admin-exec` child behind it is a script.
"""

import base64
import hashlib
import io
import json
import time
from pathlib import Path

import pytest
from cryptography.hazmat.primitives import hashes, serialization
from cryptography.hazmat.primitives.asymmetric import padding, rsa

from dreamference.node.node_admin_hop import NodeAdminHop as Hop
from dreamference.node.node_admin_runtime import NodeAdminRuntime
from dreamference.node.node_serve import NodeServe
from dreamference.node.node_settings import NodeSettings

VECTORS = json.loads(
    (
        Path(__file__).resolve().parent.parent / "ragon-rs/tests/fixtures/hop_hash_vectors.json"
    ).read_text(encoding="utf-8")
)["vectors"]
KEY = rsa.generate_private_key(public_exponent=65537, key_size=2048)
NODE = "member-node"


def _b64(data: bytes) -> str:
    return base64.urlsafe_b64encode(data).rstrip(b"=").decode()


def _sign(claims: dict) -> str:
    head = _b64(b'{"alg":"RS256","typ":"JWT"}')
    body = _b64(json.dumps(claims).encode())
    sig = KEY.sign(f"{head}.{body}".encode(), padding.PKCS1v15(), hashes.SHA256())
    return f"{head}.{body}.{_b64(sig)}"


@pytest.mark.parametrize("vector", VECTORS, ids=[v["action"] for v in VECTORS])
def test_the_inputs_hash_matches_the_shared_vector(vector):
    assert hashlib.sha256(vector["canonical"].encode("utf-8")).hexdigest() == vector["ih"]
    assert Hop.hop_hash(vector["action"], vector["inputs"]) == vector["ih"]


@pytest.fixture
def member(tmp_path, monkeypatch):
    from dreamference.node.move_primary import MovePrimary

    monkeypatch.setattr(MovePrimary, "WIRED", {})
    pub = KEY.public_key().public_bytes(
        serialization.Encoding.PEM, serialization.PublicFormat.SubjectPublicKeyInfo
    )
    path = Path.home() / ".config" / "dreamference" / "primary-jwt.pub.pem"
    path.parent.mkdir(parents=True, exist_ok=True)
    NodeSettings.set_pinned_primary("primary")
    path.write_bytes(NodeAdminRuntime.pin_bytes("primary", pub))
    monkeypatch.setattr(
        "dreamference.node.node_admin_hop.NodeIdentity.read", classmethod(lambda cls: NODE)
    )
    exe = tmp_path / "ragon-admin"
    exe.write_text(
        '#!/bin/sh\ncat > "$0.request"\nprintf \'%s\\n\' \'{"ok": true, "summary": "ran"}\'\n'
    )
    exe.chmod(0o755)
    monkeypatch.setattr(NodeServe, "admin_executable", classmethod(lambda cls: str(exe)))
    return exe


def _envelope(vector: dict, nonce: str) -> str:
    now = int(time.time())
    claims = {
        "iss": "ragon-primary",
        "sub": "admin-1",
        "name": "a",
        "op": "admin-action",
        "node": NODE,
        "act": vector["action"],
        "ih": vector["ih"],
        "th": "",
        "nonce": nonce,
        "iat": now,
        "exp": now + 100,
    }
    return json.dumps(
        {
            "token": _sign(claims),
            "action": vector["action"],
            "inputs": vector["inputs"],
            "admin": {"id": "admin-1", "username": "a"},
            "ticket": "",
        },
        ensure_ascii=False,
    )


@pytest.mark.parametrize("vector", VECTORS, ids=[v["action"] for v in VECTORS])
def test_a_member_runs_the_request_the_vector_hash_signs(vector, member, capsys):
    assert (
        Hop.serve("admin-action", [], io.StringIO(_envelope(vector, "n-" + vector["action"]))) == 0
    )
    answer = json.loads(capsys.readouterr().out.strip().splitlines()[-1])
    assert answer == {"ok": True, "summary": "ran"}, answer
    sent = json.loads(Path(str(member) + ".request").read_text())
    assert sent["action"] == vector["action"]
    assert sent["inputs"] == vector["inputs"]
