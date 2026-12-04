"""`monitor-status` in `node serve-job` (specs/DREAMFERENCE_FLEET_MONITORING.md, row FM-06)."""

import base64
import json
import os
import subprocess
import sys
import time
from pathlib import Path

import pytest

from dreamference.cli.fleet_config import FleetConfig
from dreamference.node import NodeIdentity, NodeMonitorStatus, NodeServe
from dreamference.node import node_monitor_status as status_module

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
FIXTURES = Path(__file__).resolve().parent.parent / "ragon-rs/node-monitor/tests/fixtures/fleet"
WORKTREE_ROOT = Path(__file__).resolve().parent.parent


def _write_status(home: Path | None = None, payload: dict | str = SAMPLE_STATUS) -> Path:
    path = NodeMonitorStatus.status_path(home)
    path.parent.mkdir(mode=0o700, parents=True, exist_ok=True)
    text = payload if isinstance(payload, str) else json.dumps(payload)
    path.write_text(text + "\n", encoding="utf-8")
    return path


def _files_under(folder: Path) -> set[str]:
    return {
        p.relative_to(folder).as_posix() for p in folder.rglob("*") if p.is_file() or p.is_symlink()
    }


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


def test_monitor_status_accepts_padded_and_unpadded_per_node_additions(capsys):
    _write_status()
    additions = {
        "backup": [
            {
                "node": "node-b",
                "path": "/mnt/backup/node-b",
                "mount": True,
                "every": "1h",
            }
        ],
        "mount": [
            {
                "node": "node-b",
                "path": "/mnt/models",
                "min_free": "50G",
            }
        ],
    }
    padded = NodeMonitorStatus.encode_argument(additions)
    unpadded = padded.rstrip("=")

    for token in (padded, unpadded, NodeMonitorStatus.encode_argument({})):
        assert NodeServe.serve(f"monitor-status {token}") == 0
        out = capsys.readouterr()
        assert out.err == ""
        assert json.loads(out.out) == SAMPLE_STATUS


def test_shell_characters_in_paths_stay_data_and_run_no_command(monkeypatch, capsys):
    _write_status()
    fixture_text = (FIXTURES / "good/shell_chars.toml").read_text(encoding="utf-8")
    parsed, errors = FleetConfig.check_text(fixture_text, ["node-a"])
    assert errors == [] and parsed is not None

    per_node = {"backup": parsed["backup"], "mount": parsed["mount"]}
    encoded = NodeMonitorStatus.encode_argument(per_node)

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
        "monitor-status ===",
        "monitor-status abcde",  # length % 4 == 1
        "monitor-status +/==",  # non-urlsafe alphabet
    ],
)
def test_bad_command_shapes_and_encodings_are_refused_without_writing(command, capsys):
    _write_status()
    assert NodeServe.serve(command) == 2
    out = capsys.readouterr()
    assert out.out == "" and out.err != ""
    assert not NodeMonitorStatus.watched_by_path().exists()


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
        b'{"backup": [{"node": "node-b"}]}',  # missing path
        b'{"mount": [{"node": "node-b"}]}',  # missing path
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
        b'{"backup": [{"node": "node-a", "path": "/a"}, {"node": "node-b", "path": "/b"}]}',
    ],
)
def test_every_section_9_refusal_case_is_rejected_by_the_forced_command(raw_json, capsys):
    _write_status()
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


@pytest.mark.skipif(os.name == "nt", reason="POSIX symlinks require privileges on Windows")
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


def test_real_cli_serve_job_over_temporary_home_runs_end_to_end(tmp_path):
    peer_home = tmp_path / "peer"
    peer_home.mkdir()
    _write_status(peer_home)
    encoded = NodeMonitorStatus.encode_argument(
        {"mount": [{"node": "node-b", "path": "/mnt/models", "min_free": "50G"}]}
    )
    env = {
        **os.environ,
        "HOME": str(peer_home),
        "PYTHONPATH": str(WORKTREE_ROOT),
        "SSH_ORIGINAL_COMMAND": f"monitor-status {encoded}",
    }
    done = subprocess.run(
        [
            sys.executable,
            "-c",
            "from dreamference.cli import main; main(['node', 'serve-job', '--key', '0123456789abcdef'])",
        ],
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
