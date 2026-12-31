"""Error paths of the Admin update handlers: release feed, failed update, restart, roll, remote call."""

from __future__ import annotations

import json
import subprocess
import sys
import time
import urllib.error
from pathlib import Path
from typing import Any

import pytest

from dreamference.admin.local_reads import AdminLocalReads
from dreamference.admin.update_power_actions import AdminUpdatePowerActions as Updates
from dreamference.node.node_api_route import NodeApiRoute
from dreamference.node.node_identity import NodeIdentity

LOCAL = "11111111-1111-4111-8111-111111111111"
MEMBER = "22222222-2222-4222-8222-222222222222"


@pytest.fixture(autouse=True)
def _isolated(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> Path:
    home = tmp_path / "home"
    home.mkdir()
    monkeypatch.setenv("HOME", str(home))
    monkeypatch.setenv("USERPROFILE", str(home))
    monkeypatch.setattr(NodeIdentity, "read", classmethod(lambda _c: LOCAL))
    monkeypatch.setattr(AdminLocalReads, "known_node_ids", staticmethod(lambda: [LOCAL, MEMBER]))
    for name in (
        "RELEASE_CHECK",
        "UPDATE_RUNNER",
        "SERVICE_RESTART",
        "POWER_CALL",
        "REMOTE_NODE_CALL",
    ):
        monkeypatch.setattr(Updates, name, None)
    monkeypatch.setattr(Updates, "_ragon_executable", staticmethod(lambda: str(home / "no-binary")))
    return home


def test_update_check_refuses_when_the_feed_fails_or_names_no_tag() -> None:
    def broken(_repo: str) -> dict[str, Any]:
        raise ValueError("Could not reach the release feed.")

    Updates.RELEASE_CHECK = broken
    res = Updates.update_check({})
    assert res["ok"] is False
    assert res["refused"] == "unavailable"
    assert "release feed" in res["summary"]

    Updates.RELEASE_CHECK = lambda _repo: {"tag_name": "  ", "assets": []}
    res = Updates.update_check({})
    assert res["ok"] is False
    assert "no release tag" in res["summary"]


@pytest.mark.skipif(sys.platform == "win32", reason="launcher fixture is a shell executable")
def test_display_hash_on_installed_launcher_matches_release_tag(
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    binary = tmp_path / "ragon"
    binary.write_text("#!/bin/sh\necho 'ragon 0.9.12+g0123456789ab'\n")
    binary.chmod(0o755)
    monkeypatch.setattr(Updates, "_ragon_executable", staticmethod(lambda: str(binary)))
    Updates.RELEASE_CHECK = lambda _repo: {"tag_name": "v0.9.12", "assets": []}
    fields = Updates.update_check({})["fields"]
    assert fields["installedVersion"] == "0.9.12+g0123456789ab"
    assert fields["updateAvailable"] is False


def test_update_check_reports_unsigned_release_and_up_to_date(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    monkeypatch.setattr(Updates, "_installed_version", classmethod(lambda _c: "1.2.3"))
    Updates.RELEASE_CHECK = lambda _repo: {
        "tag_name": "v1.2.4",
        "assets": [{"name": "SHA256SUMS"}, "junk"],
    }
    fields = Updates.update_check({})["fields"]
    assert fields["updateAvailable"] is True
    assert fields["signed"] is False  # signature asset missing
    assert fields["latestVersion"] == "1.2.4"

    Updates.RELEASE_CHECK = lambda _repo: {
        "tag_name": "v1.2.3",
        "assets": [{"name": "SHA256SUMS"}, {"name": "SHA256SUMS.sig"}],
    }
    res = Updates.update_check({})
    assert res["fields"]["updateAvailable"] is False
    assert res["fields"]["signed"] is True
    assert res["summary"] == "Up to date on 1.2.3."


@pytest.mark.xfail(strict=True, reason="bug #4760: Admin offers an older release as an update")
def test_update_check_does_not_offer_an_older_release(monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setattr(Updates, "_installed_version", classmethod(lambda _c: "0.9.12-rc.1"))
    Updates.RELEASE_CHECK = lambda _repo: {
        "tag_name": "v0.9.11",
        "assets": [{"name": "SHA256SUMS"}, {"name": "SHA256SUMS.sig"}],
    }

    result = Updates.update_check({})

    assert result["ok"] is True
    assert result["fields"]["updateAvailable"] is False, result["summary"]


def test_fetch_latest_release_maps_http_and_network_errors(monkeypatch: pytest.MonkeyPatch) -> None:
    def http_404(*_a: Any, **_k: Any) -> Any:
        raise urllib.error.HTTPError("u", 404, "nf", None, None)  # type: ignore[arg-type]

    monkeypatch.setattr("urllib.request.urlopen", http_404)
    with pytest.raises(ValueError, match=r"HTTP 404"):
        Updates._fetch_latest_release("o/r")

    def down(*_a: Any, **_k: Any) -> Any:
        raise OSError("down")

    monkeypatch.setattr("urllib.request.urlopen", down)
    with pytest.raises(ValueError, match="Could not reach"):
        Updates._fetch_latest_release("o/r")


def test_update_run_failure_records_failed_state_and_asks_no_restart(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    monkeypatch.setattr(Updates, "_installed_version", classmethod(lambda _c: "1.0.0"))
    Updates.UPDATE_RUNNER = lambda _binary: (False, "checksum mismatch")
    res = Updates.update_run({})
    assert res["ok"] is False
    assert res["fields"]["restartNeeded"] == []
    assert res["fields"]["changed"] is False
    state = Updates._read_state_json("update-status.json")
    assert state["state"] == "failed"
    assert state["detail"] == "checksum mismatch"
    assert state["version"] == "1.0.0"


def test_read_state_json_tolerates_corrupt_and_non_object_files() -> None:
    state_dir = Updates._admin_state_dir()
    state_dir.mkdir(parents=True)
    (state_dir / "a.json").write_text("{not json", encoding="utf-8")
    (state_dir / "b.json").write_text(json.dumps([1, 2]), encoding="utf-8")
    assert Updates._read_state_json("a.json") == {}
    assert Updates._read_state_json("b.json") == {}
    assert Updates._read_state_json("missing.json") == {}


def test_update_restart_rejects_unknown_group_and_reports_failed_unit() -> None:
    res = Updates.update_restart({"which": "everything"})
    assert res["ok"] is False
    assert res["refused"] == "inputs"

    calls: list[str] = []

    def restarter(unit: str) -> tuple[bool, str]:
        calls.append(unit)
        return False, "unit not found"

    Updates.SERVICE_RESTART = restarter
    res = Updates.update_restart({"which": "web"})
    assert res["ok"] is False
    assert res["summary"] == "unit not found"
    assert res["fields"]["restarted"] == []
    assert res["fields"]["changed"] is False
    assert calls == ["ragon-web.service"]


def test_update_roll_stops_on_first_failure_and_persists_progress() -> None:
    seen: list[str] = []

    def remote(node: str, subpath: str, payload: dict[str, Any]) -> dict[str, Any]:
        seen.append(node)
        return {"ok": False, "summary": "node offline"}

    Updates.REMOTE_NODE_CALL = remote
    res = Updates.update_roll({})
    assert res["ok"] is False
    assert res["fields"]["stoppedOn"] == MEMBER
    assert res["fields"]["completedNodes"] == []
    assert seen == [MEMBER]  # the local primary is never reached
    saved = Updates._read_state_json("update-roll.json")
    assert saved["nodes"] == []
    assert saved["items"][0]["node"] == MEMBER


def test_update_roll_refuses_without_targets(monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setattr(NodeIdentity, "read", classmethod(lambda _c: None))
    monkeypatch.setattr(AdminLocalReads, "known_node_ids", staticmethod(list))
    res = Updates.update_roll({})
    assert res["ok"] is False
    assert res["refused"] == "inputs"


def test_remote_update_call_branches(monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setattr(NodeApiRoute, "credential", staticmethod(lambda _n: None))
    res = Updates._call_remote_update(MEMBER, "updates:run", {})
    assert res["ok"] is False and "no readable" in res["summary"]

    monkeypatch.setattr(NodeApiRoute, "credential", staticmethod(lambda _n: object()))

    def boom(*_a: Any, **_k: Any) -> Any:
        raise OSError("refused")

    monkeypatch.setattr(NodeApiRoute, "send", staticmethod(boom))
    assert "Connection to node" in Updates._call_remote_update(MEMBER, "updates:run", {})["summary"]

    def reply(status: int, body: bytes):
        return staticmethod(lambda *_a, **_k: (status, body))

    monkeypatch.setattr(NodeApiRoute, "send", reply(500, b'{"error": {"message": "disk full"}}'))
    assert Updates._call_remote_update(MEMBER, "updates:run", {})["summary"] == "disk full"

    monkeypatch.setattr(NodeApiRoute, "send", reply(502, b"<html>"))
    assert "HTTP 502" in Updates._call_remote_update(MEMBER, "updates:run", {})["summary"]

    monkeypatch.setattr(NodeApiRoute, "send", reply(200, b'{"result": {"version": "9"}}'))
    ok = Updates._call_remote_update(MEMBER, "updates:run", {})
    assert ok["ok"] is True and ok["fields"] == {"version": "9"}

    # 202 is an accepted Operation: without an id there is nothing to wait for.
    monkeypatch.setattr(NodeApiRoute, "send", reply(202, b'{"result": {"version": "9"}}'))
    lost = Updates._call_remote_update(MEMBER, "updates:run", {})
    assert lost["ok"] is False and "without an operation id" in lost["summary"]

    done = b'{"id": "op-1", "state": "succeeded", "result": {"version": "9"}}'
    monkeypatch.setattr(NodeApiRoute, "send", reply(202, done))
    ran = Updates._call_remote_update(MEMBER, "updates:run", {})
    assert ran["ok"] is True and ran["fields"] == {"version": "9"}


def test_completed_legacy_rollback_restores_version_and_reports_running_unit(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    binary = tmp_path / "bin" / "ragon"
    binary.parent.mkdir()
    binary.write_text("old launcher", encoding="utf-8")
    version = tmp_path / "VERSION"
    version.write_text("v1.0.0\n", encoding="utf-8")
    monkeypatch.setattr(Updates, "_ragon_executable", staticmethod(lambda: str(binary)))
    assert Updates._stash_current_binary(binary, "1.0.0")
    binary.write_text("new launcher", encoding="utf-8")
    version.write_text("v1.1.0\n", encoding="utf-8")
    # update.run records what it installed; rollback refuses a backup without that record.
    kept = Updates._read_state_json("update-previous.json")
    Updates._write_state_json(
        "update-previous.json", {**kept, "installedDigests": Updates._installed_digests(binary)}
    )

    def systemctl(args: list[str], **_kwargs: Any) -> subprocess.CompletedProcess[str]:
        assert args[:3] == ["systemctl", "--user", "show"]
        started = int(time.monotonic() * 1_000_000)
        return subprocess.CompletedProcess(
            args, 0, f"Id=ragon-web.service\nExecMainStartTimestampMonotonic={started}\n"
        )

    monkeypatch.setattr(subprocess, "run", systemctl)
    result = Updates.update_rollback({"nodes": [LOCAL]})

    assert result["ok"] is True
    assert binary.read_text(encoding="utf-8") == "old launcher"
    assert version.read_text(encoding="utf-8") == "v1.0.0\n"
    assert "Rolled back" not in result["summary"]
    assert "ragon-web.service" in result["fields"]["items"][0]["summary"]
    assert "update.restart" in result["fields"]["items"][0]["summary"]
