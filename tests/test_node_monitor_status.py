"""`monitor-status` in `node serve-job` (specs/DREAMFERENCE_FLEET_MONITORING.md, row FM-06)."""

import base64
import json
import os
import subprocess
import sys
import time
import uuid
from pathlib import Path

import pytest

from dreamference.cli.fleet_config import FleetConfig
from dreamference.node import NodeIdentity, NodeMonitorStatus, NodeServe
from dreamference.node import node_monitor_status as status_module
from dreamference.node.node_refusal import ADMIN_REFUSES, LAUNCHER_REFUSES

SAMPLE_STATUS = {
    "node": {"state": "ok"},
    "version": "0.9.10",
    "heartbeat": 1764850000,
    "items": [
        {"name": "model_server", "state": "ok", "detail": "serving"},
        {"name": "disk:/", "state": "ok", "detail": "400 GiB free"},
    ],
}
OTHER_UUID = "7c1e0c7a-58a4-4b0c-9a7e-0d7a54f6b099"
SECOND_UUID = "9d4b2f10-31c8-4e2a-8b11-5f20a9c3d401"
FIXTURES = Path(__file__).resolve().parent.parent / "ragon-rs/node-monitor/tests/fixtures/fleet"
WORKTREE_ROOT = Path(__file__).resolve().parent.parent
REQUIRES_POSIX = pytest.mark.skipif(
    os.name == "nt", reason="monitor-status requires descriptor-anchored directory traversal"
)


def _write_status(home: Path | None = None, payload: dict | str = SAMPLE_STATUS) -> Path:
    path = NodeMonitorStatus.status_path(home)
    path.parent.mkdir(mode=0o700, parents=True, exist_ok=True)
    text = payload if isinstance(payload, str) else json.dumps(payload)
    path.write_text(text + "\n", encoding="utf-8")
    return path


def _write_config(text: str) -> None:
    path = Path.home() / ".config" / "dreamference" / "config.toml"
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(text.encode())


def _write_node_id(home: Path, text: str) -> Path:
    path = home / ".config" / "dreamference" / "node-id"
    path.parent.mkdir(mode=0o700, parents=True, exist_ok=True)
    path.write_text(text, encoding="utf-8")
    return path


def _files_under(folder: Path) -> set[str]:
    return {
        p.relative_to(folder).as_posix() for p in folder.rglob("*") if p.is_file() or p.is_symlink()
    }


@pytest.mark.skipif(sys.platform != "linux", reason="checks Linux dir_fd capability detection")
def test_linux_supports_descriptor_traversal():
    assert status_module.SUPPORTS_DIR_FD


@pytest.mark.parametrize("with_additions", [False, True])
def test_monitor_status_fails_closed_without_descriptor_traversal(
    monkeypatch, capsys, with_additions
):
    status_file = _write_status()
    files_before = _files_under(Path.home())
    encoded = NodeMonitorStatus.encode_argument(
        {"mount": [{"node": OTHER_UUID, "path": "/mnt/models", "min_free": "50G"}]}
    )
    command = f"monitor-status {encoded}" if with_additions else "monitor-status"
    monkeypatch.setattr(status_module, "SUPPORTS_DIR_FD", False)

    result = NodeServe.serve(command)
    out = capsys.readouterr()
    assert out.out == ""
    assert "requires descriptor-anchored directory traversal" in out.err
    with pytest.raises(OSError, match="requires descriptor-anchored directory traversal"):
        NodeMonitorStatus.read_status_json()
    with pytest.raises(OSError, match="requires descriptor-anchored directory traversal"):
        NodeMonitorStatus.write_watched_by()
    assert _files_under(Path.home()) == files_before
    assert json.loads(status_file.read_text(encoding="utf-8")) == SAMPLE_STATUS
    assert result == 2


@REQUIRES_POSIX
def test_monitor_status_prints_status_json_and_writes_only_watched_by(capsys):
    home = Path.home()
    status_file = _write_status()
    before = int(time.time())
    assert NodeServe.serve("monitor-status") == 0
    after = int(time.time())

    captured = capsys.readouterr()
    assert captured.err == ""
    assert json.loads(captured.out) == SAMPLE_STATUS
    assert captured.out.strip() == status_file.read_text(encoding="utf-8").strip()

    watched = NodeMonitorStatus.watched_by_path()
    stamp = int(watched.read_text(encoding="utf-8").strip())
    assert before <= stamp <= after
    if os.name != "nt":
        assert watched.stat().st_mode & 0o777 == 0o600
    assert _files_under(home) == {
        ".local/share/dreamference/monitor/node/status.json",
        ".local/share/dreamference/monitor/node/watched-by",
    }


@REQUIRES_POSIX
def test_monitor_status_accepts_padded_and_unpadded_per_node_additions(capsys):
    _write_status()
    own_id = NodeIdentity.ensure()
    additions = {
        "backup": [
            {
                "node": own_id,
                "path": "/mnt/backup/node-b",
                "mount": True,
                "every": "1h",
            }
        ],
        "mount": [
            {
                "node": own_id,
                "path": "/mnt/models",
                "min_free": "50G",
            }
        ],
    }
    padded = NodeMonitorStatus.encode_argument(additions)
    unpadded = padded.rstrip("=")
    omitted_node = NodeMonitorStatus.encode_argument(
        {"mount": [{"path": "/mnt/models", "min_free": "50G"}]}
    )

    for token in (padded, unpadded, omitted_node, NodeMonitorStatus.encode_argument({})):
        assert NodeServe.serve(f"monitor-status {token}") == 0
        out = capsys.readouterr()
        assert out.err == ""
        assert json.loads(out.out) == SAMPLE_STATUS


@REQUIRES_POSIX
def test_shell_characters_in_paths_stay_data_and_run_no_command(monkeypatch, capsys):
    _write_status()
    own_id = NodeIdentity.ensure()
    fixture_text = (FIXTURES / "good/shell_chars.toml").read_text(encoding="utf-8")
    parsed, errors = FleetConfig.check_text(fixture_text, ["node-a"])
    assert errors == [] and parsed is not None

    # Unresolved paired node names from fleet.toml are refused on the wire before any write.
    unresolved = NodeMonitorStatus.encode_argument(
        {"backup": parsed["backup"], "mount": parsed["mount"]}
    )
    assert NodeServe.serve(f"monitor-status {unresolved}") == 2
    assert not NodeMonitorStatus.watched_by_path().exists()
    capsys.readouterr()

    # Primary resolves paired node names to canonical UUIDs before calling monitor-status.
    resolved_mounts = [{**entry, "node": own_id} for entry in parsed["mount"]]
    resolved_backups = [{**entry, "node": own_id} for entry in parsed["backup"]]
    encoded = NodeMonitorStatus.encode_argument(
        {"backup": resolved_backups, "mount": resolved_mounts}
    )

    def forbidden(*_args, **_kwargs):
        raise AssertionError("monitor-status attempted to run a command")

    for attr in ("run", "Popen", "call", "check_output"):
        monkeypatch.setattr(subprocess, attr, forbidden)
    monkeypatch.setattr(os, "system", forbidden)
    assert "subprocess" not in Path(status_module.__file__).read_text(encoding="utf-8")

    assert NodeServe.serve(f"monitor-status {encoded}") == 0
    assert json.loads(capsys.readouterr().out) == SAMPLE_STATUS


@pytest.mark.parametrize(
    "command",
    [
        "monitor-status ''",
        "monitor-status a b",
        "monitor-status 'unterminated",
        "monitor-status-extra",
        "monitor-status v2",
        "monitor-status --json",
        "monitor-status ; id",
        "monitor-status\nid",
        "MONITOR-STATUS",
        "monitor-restart web",
        "monitor-status ===",
        "monitor-status abcde",  # length % 4 == 1
        "monitor-status +/==",  # non-urlsafe alphabet
    ],
)
@REQUIRES_POSIX
def test_bad_command_shapes_and_encodings_are_refused_without_writing(command, capsys):
    _write_status()
    assert NodeServe.serve(command) == 2
    out = capsys.readouterr()
    assert out.out == "" and out.err != ""
    assert not NodeMonitorStatus.watched_by_path().exists()


@REQUIRES_POSIX
@pytest.mark.parametrize("identity", [{}, {"product": "0.9.12rc1", "hardware": "nvidia-gb10"}])
def test_the_versioned_health_snapshot_passes_the_forced_command_unchanged(identity, capsys):
    fixture = Path(__file__).parents[1] / "ragon-rs/node-monitor/tests/fixtures/health-v1.json"
    text = fixture.read_text(encoding="utf-8").strip()
    if identity:  # what a node knows about itself is optional in the same version
        snapshot = json.loads(text)
        snapshot["health"].update(identity)
        text = json.dumps(snapshot)
    _write_status().write_text(text, encoding="utf-8")
    _write_config("[features]\nnode_health = true\n")
    assert NodeServe.serve("monitor-status") == 0
    out = capsys.readouterr().out
    assert out == text + "\n"
    assert json.loads(out)["health"]["version"] == 1


@REQUIRES_POSIX
@pytest.mark.parametrize(
    "config",
    [
        None,
        "",
        "[features]\nnode_health = false\n",
        '[features]\nnode_health = "true"\n',
        "[features]\nnode_health = 1\n",
        "node_health = true\n",
        "features = true\n",
        "[features]\nnode_health = true\n[broken",
        "[features]\rnode_health = true\r",
    ],
)
def test_a_health_snapshot_left_behind_is_not_served_once_reporting_is_off(config, capsys):
    fixture = Path(__file__).parents[1] / "ragon-rs/node-monitor/tests/fixtures/health-v1.json"
    text = fixture.read_text(encoding="utf-8")
    status = _write_status(payload=text)
    if config is not None:
        _write_config(config)
    # Exit 1 without output is what the primary reads as "no report", as for a missing file.
    assert NodeServe.serve("monitor-status") == 1
    captured = capsys.readouterr()
    assert captured.out == ""
    assert "health reporting is switched off" in captured.err
    assert status.read_text(encoding="utf-8") == text + "\n", "a read removes nothing"
    # The status without a version is older than the switch and is served as before.
    _write_status()
    assert NodeServe.serve("monitor-status") == 0
    assert json.loads(capsys.readouterr().out) == SAMPLE_STATUS


@REQUIRES_POSIX
def test_the_switch_is_read_through_a_link_and_never_waited_for(tmp_path):
    fixture = Path(__file__).parents[1] / "ragon-rs/node-monitor/tests/fixtures/health-v1.json"
    _write_status(tmp_path, fixture.read_text(encoding="utf-8"))
    config = tmp_path / ".config" / "dreamference" / "config.toml"
    config.parent.mkdir(parents=True)
    program = (
        "import sys; from pathlib import Path;"
        "from dreamference.node.node_monitor_status import NodeMonitorStatus as status;"
        "sys.exit(status.serve([], home=Path(sys.argv[1])))"
    )

    def serve() -> subprocess.CompletedProcess[str]:
        return subprocess.run(
            [sys.executable, "-c", program, str(tmp_path)],
            env={**os.environ, "PYTHONPATH": str(WORKTREE_ROOT)},
            capture_output=True,
            text=True,
            timeout=20,
            check=False,
        )

    os.mkfifo(config)  # nobody writes to it: a plain open would not return
    done = serve()
    assert (done.returncode, done.stdout) == (1, ""), done.stderr
    assert "health reporting is switched off" in done.stderr
    config.unlink()
    (tmp_path / "kept.toml").write_text("[features]\r\nnode_health = true\r\n", newline="")
    config.symlink_to(tmp_path / "kept.toml")
    done = serve()
    assert done.returncode == 0, done.stderr
    assert json.loads(done.stdout)["health"]["version"] == 1


@REQUIRES_POSIX
def test_non_canonical_or_oversized_or_non_utf8_base64_is_refused(capsys):
    _write_status()
    # Non-zero pad bits: "e30=" is "{}", "e31=" decodes to "{}" under sloppy decoders.
    non_canonical = "e31="
    non_utf8 = base64.urlsafe_b64encode(b"\xff\xfe").decode("ascii")
    oversized = "A" * (status_module.MAX_ARGUMENT_BYTES + 4)

    for bad in (non_canonical, non_utf8, oversized):
        assert NodeServe.serve(f"monitor-status {bad}") == 2, bad
        out = capsys.readouterr()
        assert out.out == "" and out.err != ""
    assert not NodeMonitorStatus.watched_by_path().exists()


@pytest.mark.parametrize(
    "raw_json",
    [
        b"[]",
        b'"text"',
        b"123",
        b"null",
        b'{"backup": NaN}',
        b'{"backup": [], "backup": []}',
        b'{"backup": [{"path": "/a", "path": "/b"}]}',
        b'{"defaults": {"daily_hour": "08:00"}}',
        b'{"client": {"desk-1": {"always_on": true}}}',
        b'{"component": {"node-b/power": {"class": "critical"}}}',
        b'{"unknown": []}',
        b'{"backup": "not-a-list"}',
        b'{"mount": {}}',
        b'{"backup": ["not-an-object"]}',
        b'{"mount": [1]}',
        b'{"backup": [{"node": "7c1e0c7a-58a4-4b0c-9a7e-0d7a54f6b099"}]}',  # missing path
        b'{"mount": [{"node": "7c1e0c7a-58a4-4b0c-9a7e-0d7a54f6b099"}]}',  # missing path
        b'{"backup": [{"path": ""}]}',
        b'{"backup": [{"path": "relative/path"}]}',
        b'{"backup": [{"path": "/mnt/../etc"}]}',
        b'{"mount": [{"path": "/.."}]}',
        b'{"mount": [{"path": "/mnt/a\\nb"}]}',
        b'{"mount": [{"path": "/mnt/a\\u0000b"}]}',
        b'{"backup": [{"path": "/mnt/b", "mount": "yes"}]}',
        b'{"backup": [{"path": "/mnt/b", "mount": 1}]}',
        b'{"backup": [{"path": "/mnt/b", "every": "1 hour"}]}',
        b'{"backup": [{"path": "/mnt/b", "every": "05m"}]}',
        b'{"backup": [{"path": "/mnt/b", "every": "0h"}]}',
        b'{"backup": [{"path": "/mnt/b", "every": "99999999999999d"}]}',
        b'{"backup": [{"path": "/mnt/b", "every": 5}]}',
        b'{"mount": [{"path": "/mnt/m", "min_free": "50 GB"}]}',
        b'{"mount": [{"path": "/mnt/m", "min_free": "050G"}]}',
        b'{"mount": [{"path": "/mnt/m", "min_free": "0G"}]}',
        b'{"mount": [{"path": "/mnt/m", "min_free": "5"}]}',
        b'{"mount": [{"path": "/mnt/m", "min_free": 50}]}',
        b'{"backup": [{"path": "/mnt/b", "extra": "x"}]}',
        b'{"mount": [{"path": "/mnt/m", "extra": "x"}]}',
        b'{"backup": [{"node": "", "path": "/mnt/b"}]}',
        b'{"backup": [{"node": "bad/name", "path": "/mnt/b"}]}',
        b'{"backup": [{"node": " space", "path": "/mnt/b"}]}',
        b'{"backup": [{"node": "node-b", "path": "/mnt/b"}]}',
        (
            b'{"backup": ['
            b'{"node": "7c1e0c7a-58a4-4b0c-9a7e-0d7a54f6b099", "path": "/a"}, '
            b'{"node": "9d4b2f10-31c8-4e2a-8b11-5f20a9c3d401", "path": "/b"}'
            b"]}"
        ),
    ],
)
@REQUIRES_POSIX
def test_every_section_9_refusal_case_is_rejected_by_the_forced_command(raw_json, capsys):
    _write_status()
    _write_node_id(Path.home(), OTHER_UUID + "\n")
    token = base64.urlsafe_b64encode(raw_json).decode("ascii")
    assert NodeServe.serve(f"monitor-status {token}") == 2, raw_json
    out = capsys.readouterr()
    assert out.out == "" and "invalid monitor-status argument" in out.err
    assert not NodeMonitorStatus.watched_by_path().exists()


def test_entry_and_container_caps_are_enforced():
    too_many_entries = {
        "mount": [{"path": f"/mnt/m{i}"} for i in range(status_module.MAX_ENTRIES + 1)]
    }
    with pytest.raises(ValueError, match="too many"):
        NodeMonitorStatus.check_argument(NodeMonitorStatus.encode_argument(too_many_entries))

    many_containers = b'{"backup":[' + b",".join([b"{}"] * status_module.MAX_CONTAINERS) + b"]}"
    encoded = base64.urlsafe_b64encode(many_containers).decode("ascii")
    with pytest.raises(ValueError, match="container limit"):
        NodeMonitorStatus.check_argument(encoded)


@REQUIRES_POSIX
def test_long_paths_and_status_strings_with_braces_brackets_and_escapes_pass_container_cap(capsys):
    own_id = NodeIdentity.ensure()
    # 567-char mount path with 560 '{'/'[' chars (> MAX_CONTAINERS=512) and >550-char backup path.
    mount_path = "/mnt/s/" + "[{" * 280
    backup_path = "/mnt/backups/" + r"dir\"{[snap]}\\" * 38 + "/latest"
    assert len(mount_path) == 567
    assert len(backup_path) > 550
    assert mount_path.count("[") + mount_path.count("{") > status_module.MAX_CONTAINERS

    status_with_braces = {
        **SAMPLE_STATUS,
        "items": [
            {
                "name": "mount:/mnt/shares",
                "state": "ok",
                "detail": 'ok "' + "{[healthy]}\\" * 2200 + '"',
            }
        ],
    }
    _write_status(payload=status_with_braces)

    encoded = NodeMonitorStatus.encode_argument(
        {
            "backup": [{"node": own_id, "path": backup_path, "mount": True, "every": "6h"}],
            "mount": [{"node": own_id, "path": mount_path, "min_free": "100G"}],
        }
    )
    checked = NodeMonitorStatus.check_argument(encoded, local_node_id=own_id)
    assert checked["mount"][0]["path"] == mount_path
    assert checked["backup"][0]["path"] == backup_path

    assert NodeServe.serve(f"monitor-status {encoded}") == 0
    out = capsys.readouterr()
    assert out.err == ""
    assert json.loads(out.out) == status_with_braces

    # Structural containers after an escaped trailing backslash ("\\") still count against the cap.
    after_escaped_backslash = (
        b'{"mount":[{"path":"/mnt/x\\\\"}],"backup":['
        + b",".join([b"{}"] * status_module.MAX_CONTAINERS)
        + b"]}"
    )
    bad_encoded = base64.urlsafe_b64encode(after_escaped_backslash).decode("ascii")
    with pytest.raises(ValueError, match="container limit"):
        NodeMonitorStatus.check_argument(bad_encoded, local_node_id=own_id)


@REQUIRES_POSIX
def test_node_uuid_in_argument_must_match_this_nodes_identity(capsys):
    _write_status()
    own_id = NodeIdentity.ensure()
    good = NodeMonitorStatus.encode_argument({"mount": [{"node": own_id, "path": "/mnt/models"}]})
    wrong = NodeMonitorStatus.encode_argument(
        {"mount": [{"node": OTHER_UUID, "path": "/mnt/models"}]}
    )

    assert NodeServe.serve(f"monitor-status {wrong}") == 2
    assert not NodeMonitorStatus.watched_by_path().exists()
    capsys.readouterr()

    assert NodeServe.serve(f"monitor-status {good}") == 0
    assert json.loads(capsys.readouterr().out) == SAMPLE_STATUS
    assert NodeMonitorStatus.watched_by_path().is_file()


@REQUIRES_POSIX
def test_missing_or_malformed_local_node_id_refuses_uuid_targeted_input_without_writing(
    tmp_path, capsys
):
    _write_status()
    targeted_mount = NodeMonitorStatus.encode_argument(
        {"mount": [{"node": OTHER_UUID, "path": "/mnt/models"}]}
    )
    targeted_backup = NodeMonitorStatus.encode_argument(
        {"backup": [{"node": OTHER_UUID, "path": "/mnt/backup", "every": "1h"}]}
    )

    # Missing local node-id file (NodeIdentity.read() is None).
    NodeIdentity.path().unlink(missing_ok=True)
    assert NodeIdentity.read() is None
    for token in (targeted_mount, targeted_backup):
        assert NodeServe.serve(f"monitor-status {token}") == 2
        out = capsys.readouterr()
        assert out.out == "" and "invalid monitor-status argument" in out.err
        assert not NodeMonitorStatus.watched_by_path().exists()

    # Malformed local node-id contents (NodeIdentity.read() returns None).
    for bad_local in ("", "\n", "not-a-uuid\n", "node-b\n", "12345\n"):
        _write_node_id(Path.home(), bad_local)
        assert NodeIdentity.read() is None
        assert NodeServe.serve(f"monitor-status {targeted_mount}") == 2
        out = capsys.readouterr()
        assert out.out == "" and "local node identity unavailable" in out.err
        assert not NodeMonitorStatus.watched_by_path().exists()

    # Explicit peer home override also fails closed when node-id is missing or malformed.
    peer_home = tmp_path / "peer-no-id"
    peer_home.mkdir()
    _write_status(peer_home)
    assert NodeMonitorStatus.serve([targeted_mount], home=peer_home, now=123) == 2
    capsys.readouterr()
    assert not NodeMonitorStatus.watched_by_path(peer_home).exists()

    _write_node_id(peer_home, "corrupt-uuid\n")
    assert NodeMonitorStatus.serve([targeted_mount], home=peer_home, now=123) == 2
    capsys.readouterr()
    assert not NodeMonitorStatus.watched_by_path(peer_home).exists()


@REQUIRES_POSIX
def test_non_uuid_and_non_canonical_node_fields_are_refused_without_writing(capsys):
    _write_status()
    own_id = NodeIdentity.ensure()

    invalid_wire_nodes = [
        "node-a",
        "node-b",
        "node-primary",
        own_id.upper(),
        f"{{{own_id}}}",
        f"urn:uuid:{own_id}",
        own_id.replace("-", ""),
    ]
    for candidate in invalid_wire_nodes:
        token = NodeMonitorStatus.encode_argument(
            {"mount": [{"node": candidate, "path": "/mnt/models"}]}
        )
        assert NodeServe.serve(f"monitor-status {token}") == 2, candidate
        out = capsys.readouterr()
        assert out.out == "" and "canonical UUID" in out.err
        assert not NodeMonitorStatus.watched_by_path().exists()

    mixed = NodeMonitorStatus.encode_argument(
        {
            "backup": [{"node": own_id, "path": "/mnt/a"}],
            "mount": [{"node": SECOND_UUID, "path": "/mnt/b"}],
        }
    )
    assert NodeServe.serve(f"monitor-status {mixed}") == 2
    capsys.readouterr()
    assert not NodeMonitorStatus.watched_by_path().exists()


@REQUIRES_POSIX
def test_missing_or_corrupt_status_json_records_watched_by_and_exits_one(capsys):
    assert NodeMonitorStatus.serve([], now=1700000123) == 1
    out = capsys.readouterr()
    assert out.out == "" and "monitor status unavailable" in out.err
    assert NodeMonitorStatus.watched_by_path().read_text(encoding="utf-8") == "1700000123\n"

    _write_status(payload="not json")
    assert NodeMonitorStatus.serve([], now=1700000456) == 1
    out = capsys.readouterr()
    assert out.out == "" and "invalid JSON" in out.err
    assert NodeMonitorStatus.watched_by_path().read_text(encoding="utf-8") == "1700000456\n"

    _write_status(payload="[1, 2, 3]")
    assert NodeMonitorStatus.serve([], now=1700000789) == 1
    assert capsys.readouterr().out == ""


@REQUIRES_POSIX
def test_oversized_status_json_is_refused(tmp_path, capsys):
    home = tmp_path / "peer-home"
    state = NodeMonitorStatus.state_dir(home)
    state.mkdir(mode=0o700, parents=True)
    (state / "status.json").write_text(
        '{"pad":"' + ("x" * status_module.MAX_STATUS_BYTES) + '"}',
        encoding="utf-8",
    )
    assert NodeMonitorStatus.serve([], home=home, now=300) == 1
    assert capsys.readouterr().out == ""


@REQUIRES_POSIX
def test_symlinks_in_monitor_state_are_refused(tmp_path, capsys):
    secret = tmp_path / "outside.json"
    secret.write_text('{"secret": true}\n', encoding="utf-8")

    home = tmp_path / "peer-home"
    state = NodeMonitorStatus.state_dir(home)
    state.mkdir(mode=0o700, parents=True)

    # Symlink status.json is never followed.
    (state / "status.json").symlink_to(secret)
    assert NodeMonitorStatus.serve([], home=home, now=100) == 1
    assert capsys.readouterr().out == ""
    (state / "status.json").unlink()
    (state / "watched-by").unlink()

    # Symlink watched-by is never overwritten.
    victim = tmp_path / "victim.txt"
    victim.write_text("keep\n", encoding="utf-8")
    _write_status(home)
    (state / "watched-by").symlink_to(victim)
    assert NodeMonitorStatus.serve([], home=home, now=200) == 1
    assert victim.read_text(encoding="utf-8") == "keep\n"
    capsys.readouterr()
    (state / "watched-by").unlink()

    # Symlink ancestor directory is refused.
    linked_home = tmp_path / "linked-home"
    (linked_home / ".local/share/dreamference").mkdir(parents=True)
    (linked_home / ".local/share/dreamference/monitor").symlink_to(tmp_path)
    assert NodeMonitorStatus.serve([], home=linked_home, now=400) == 1
    capsys.readouterr()


@REQUIRES_POSIX
def test_concurrent_ancestor_swap_cannot_redirect_watched_by_write(tmp_path, monkeypatch, capsys):
    outside = tmp_path / "outside"
    outside_node = outside / "node"
    outside_node.mkdir(parents=True)
    (outside_node / "watched-by").write_text("keep\n", encoding="utf-8")
    real_open = os.open

    # 1. Ancestor swapped right after state dir_fd is opened, before watched-by temp create/replace.
    home_write = tmp_path / "home-write-swap"
    _write_status(home_write)
    monitor_dir = home_write / ".local/share/dreamference/monitor"
    displaced_write = home_write / ".local/share/dreamference/monitor-displaced"
    swapped = {"done": False}

    def swap_before_temp_open(path, flags, mode=0o777, *, dir_fd=None):
        if not swapped["done"] and isinstance(path, str) and path.startswith(".watched-by-"):
            swapped["done"] = True
            monitor_dir.rename(displaced_write)
            monitor_dir.symlink_to(outside)
        return real_open(path, flags, mode, dir_fd=dir_fd)

    monkeypatch.setattr(os, "open", swap_before_temp_open)
    NodeMonitorStatus.write_watched_by(home_write, now=555)
    assert swapped["done"] is True
    assert (displaced_write / "node/watched-by").read_text(encoding="utf-8") == "555\n"
    assert (outside_node / "watched-by").read_text(encoding="utf-8") == "keep\n"
    assert set(outside_node.iterdir()) == {outside_node / "watched-by"}

    # 2. Ancestor swapped mid-traversal during write_watched_by is refused by O_NOFOLLOW.
    home_mid_write = tmp_path / "home-mid-write"
    _write_status(home_mid_write)
    mid_monitor = home_mid_write / ".local/share/dreamference/monitor"
    mid_displaced = home_mid_write / ".local/share/dreamference/monitor-orig"
    mid_swapped = {"done": False}

    def swap_mid_traversal(path, flags, mode=0o777, *, dir_fd=None):
        fd = real_open(path, flags, mode, dir_fd=dir_fd)
        if not mid_swapped["done"] and path == "dreamference" and mid_monitor.exists():
            mid_swapped["done"] = True
            mid_monitor.rename(mid_displaced)
            mid_monitor.symlink_to(outside)
        return fd

    monkeypatch.setattr(os, "open", swap_mid_traversal)
    assert NodeMonitorStatus.serve([], home=home_mid_write, now=666) == 1
    assert mid_swapped["done"] is True
    assert capsys.readouterr().out == ""
    assert (outside_node / "watched-by").read_text(encoding="utf-8") == "keep\n"


@REQUIRES_POSIX
def test_concurrent_ancestor_swap_cannot_redirect_status_json_read(tmp_path, monkeypatch):
    outside = tmp_path / "outside"
    outside_node = outside / "node"
    outside_node.mkdir(parents=True)
    (outside_node / "status.json").write_text('{"secret": true}\n', encoding="utf-8")
    real_open = os.open

    # 1. Ancestor swapped right after state dir_fd is opened, before status.json open.
    home_read = tmp_path / "home-read-swap"
    _write_status(home_read)
    read_monitor = home_read / ".local/share/dreamference/monitor"
    displaced_read = home_read / ".local/share/dreamference/monitor-displaced"
    read_swapped = {"done": False}

    def swap_before_status_open(path, flags, mode=0o777, *, dir_fd=None):
        if not read_swapped["done"] and path == status_module.STATUS_FILE:
            read_swapped["done"] = True
            read_monitor.rename(displaced_read)
            read_monitor.symlink_to(outside)
        return real_open(path, flags, mode, dir_fd=dir_fd)

    monkeypatch.setattr(os, "open", swap_before_status_open)
    loaded = json.loads(NodeMonitorStatus.read_status_json(home_read))
    assert read_swapped["done"] is True
    assert loaded == SAMPLE_STATUS

    # 2. Subsequent read_status_json encountering the swapped symlink ancestor fails closed.
    monkeypatch.setattr(os, "open", real_open)
    with pytest.raises(OSError):
        NodeMonitorStatus.read_status_json(home_read)


@REQUIRES_POSIX
def test_real_cli_serve_job_over_temporary_home_runs_end_to_end(tmp_path):
    peer_home = tmp_path / "peer"
    peer_home.mkdir()
    _write_status(peer_home)
    peer_id = str(uuid.uuid4())
    encoded = NodeMonitorStatus.encode_argument(
        {"mount": [{"node": peer_id, "path": "/mnt/models", "min_free": "50G"}]}
    )
    env = {
        **os.environ,
        "HOME": str(peer_home),
        "PYTHONPATH": str(WORKTREE_ROOT),
        "SSH_ORIGINAL_COMMAND": f"monitor-status {encoded}",
    }
    cmd = [
        sys.executable,
        "-c",
        "from dreamference.cli import main; main(['node', 'serve-job', '--key', '0123456789abcdef'])",
    ]

    # Without node-id in peer_home, UUID-targeted request exits 2 without writing watched-by.
    refused = subprocess.run(
        cmd,
        cwd=peer_home,
        env=env,
        capture_output=True,
        text=True,
        timeout=30,
        check=False,
    )
    assert refused.returncode == 2, refused.stderr
    assert refused.stdout == ""
    assert not NodeMonitorStatus.watched_by_path(peer_home).exists()

    # With matching node-id in peer_home, request succeeds and records watched-by.
    _write_node_id(peer_home, peer_id + "\n")
    done = subprocess.run(
        cmd,
        cwd=peer_home,
        env=env,
        capture_output=True,
        text=True,
        timeout=30,
        check=False,
    )
    assert done.returncode == 0, done.stderr
    assert json.loads(done.stdout) == SAMPLE_STATUS
    watched = NodeMonitorStatus.watched_by_path(peer_home)
    assert int(watched.read_text(encoding="utf-8").strip()) > 0


def test_the_health_pull_knows_both_refusals_by_the_words_the_nodes_print():
    """#5983: the primary is Rust and the nodes are Python and Rust, so the words are written twice."""
    crates = WORKTREE_ROOT / "ragon-rs"
    pull = (crates / "node-monitor/src/health_pull.rs").read_text(encoding="utf-8")
    launcher = (crates / "src/node_pairing.rs").read_text(encoding="utf-8")
    mac = (crates / "src/node_job_macos.rs").read_text(encoding="utf-8")

    for words, node in ((ADMIN_REFUSES, mac), (LAUNCHER_REFUSES, launcher)):
        assert f'"{words}"' in pull
        assert f'pub const REFUSAL: &str = "{words}' in node
