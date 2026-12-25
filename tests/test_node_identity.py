"""Unit tests for dreamference.node.node_identity."""

import uuid
from pathlib import Path

import pytest

from dreamference.node import NodeIdentity as ExportedNodeIdentity
from dreamference.node.node_identity import NodeIdentity

SAMPLE_UUID = "550e8400-e29b-41d4-a716-446655440000"
GENERATED_UUID = uuid.UUID("00000000-0000-4000-8000-000000000001")


@pytest.fixture
def isolated_home(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> Path:
    monkeypatch.setenv("HOME", str(tmp_path))
    monkeypatch.setenv("USERPROFILE", str(tmp_path))
    return tmp_path


def test_package_reexports_node_identity() -> None:
    assert ExportedNodeIdentity is NodeIdentity


def test_path_resolves_against_current_home_at_call_time(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    home_a = tmp_path / "node-a"
    home_b = tmp_path / "node-b"
    monkeypatch.setenv("HOME", str(home_a))
    monkeypatch.setenv("USERPROFILE", str(home_a))
    first = NodeIdentity.path()

    monkeypatch.setenv("HOME", str(home_b))
    monkeypatch.setenv("USERPROFILE", str(home_b))
    second = NodeIdentity.path()

    assert first == home_a / ".config" / "dreamference" / "node-id"
    assert second == home_b / ".config" / "dreamference" / "node-id"


def test_read_returns_none_when_file_missing(isolated_home: Path) -> None:
    assert not NodeIdentity.path().exists()
    assert NodeIdentity.read() is None


def test_read_returns_none_on_os_error(
    isolated_home: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    def raise_permission_error(_self: Path, *_args: object, **_kwargs: object) -> str:
        raise PermissionError("denied")

    monkeypatch.setattr(Path, "read_text", raise_permission_error)
    assert NodeIdentity.read() is None


def test_read_returns_none_when_path_is_directory(isolated_home: Path) -> None:
    NodeIdentity.path().mkdir(parents=True)
    assert NodeIdentity.read() is None


@pytest.mark.parametrize(
    "invalid_content",
    ["", "   \n\t  ", "node-a", "example.invalid", "550e8400-e29b-41d4-a716-notauuid"],
)
def test_read_returns_none_for_non_uuid_contents(isolated_home: Path, invalid_content: str) -> None:
    target = NodeIdentity.path()
    target.parent.mkdir(parents=True, exist_ok=True)
    target.write_text(invalid_content)
    assert NodeIdentity.read() is None


@pytest.mark.parametrize(
    "raw_text",
    [
        SAMPLE_UUID,
        f"  {SAMPLE_UUID}\n",
        SAMPLE_UUID.upper(),
        SAMPLE_UUID.replace("-", ""),
        f"{{{SAMPLE_UUID.upper()}}}",
    ],
)
def test_read_normalizes_valid_uuid_representations(isolated_home: Path, raw_text: str) -> None:
    target = NodeIdentity.path()
    target.parent.mkdir(parents=True, exist_ok=True)
    target.write_text(raw_text)
    assert NodeIdentity.read() == SAMPLE_UUID


def test_ensure_creates_uuid4_file_atomically(
    isolated_home: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setattr("dreamference.node.node_identity.os.getpid", lambda: 4242)
    created = NodeIdentity.ensure()

    parsed = uuid.UUID(created)
    assert parsed.version == 4
    target = NodeIdentity.path()
    assert target.read_text() == f"{created}\n"
    assert not target.with_name(".node-id.4242.tmp").exists()
    assert NodeIdentity.read() == created


def test_ensure_preserves_existing_id_without_rewriting(
    isolated_home: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    target = NodeIdentity.path()
    target.parent.mkdir(parents=True, exist_ok=True)
    raw = f"  {SAMPLE_UUID.upper()}\n"
    target.write_text(raw)
    monkeypatch.setattr(
        "dreamference.node.node_identity.uuid.uuid4",
        lambda: (_ for _ in ()).throw(AssertionError("uuid4 must not be called")),
    )

    assert NodeIdentity.ensure() == SAMPLE_UUID
    assert target.read_text() == raw


def test_ensure_replaces_corrupt_file_with_new_uuid(
    isolated_home: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    target = NodeIdentity.path()
    target.parent.mkdir(parents=True, exist_ok=True)
    target.write_text("node-a.example.invalid\n")
    monkeypatch.setattr("dreamference.node.node_identity.uuid.uuid4", lambda: GENERATED_UUID)

    assert NodeIdentity.ensure() == str(GENERATED_UUID)
    assert target.read_text() == f"{GENERATED_UUID}\n"


def test_read_returns_none_when_file_is_not_utf8(isolated_home: Path) -> None:
    """Tracker #2563: the door's handshake callback asks this for every client naming a VPN host."""
    path = NodeIdentity.path()
    path.parent.mkdir(parents=True)
    path.write_bytes(b"\xff\xfe\x00not text")
    assert NodeIdentity.read() is None


def test_the_machines_vpn_name_is_none_when_node_id_is_not_utf8(isolated_home: Path) -> None:
    """Tracker #2563: ModelGateTls.vpn_name runs in the door's sni callback, outside any suppress."""
    from dreamference.vllm_server.model_gate_tls import ModelGateTls

    path = NodeIdentity.path()
    path.parent.mkdir(parents=True)
    path.write_bytes(b"\xff\xfe\x00not text")
    assert ModelGateTls.vpn_name() is None
