"""Small build-host checks for the native proof comparisons."""

import importlib
import json
import os
import socket
import subprocess
from pathlib import Path

import pytest

from hooks_route import check_forward, check_reverse_sockets

HERE = Path(__file__).parent
DESKTOP = importlib.import_module("5012")
SPAN = importlib.import_module("5011")
ADVISOR = importlib.import_module("4540")


def altered(issue):
    """Use the deliberately wrong receipt in the matching red rerun."""
    return os.environ.get("WRONG_RECEIPT") == str(issue)


def test_5012_candidate_must_match_installed_node_and_packages(tmp_path):
    """Show an older or mismatched installed node cannot certify the pair."""
    app = tmp_path / "package"
    app.write_bytes(b"packaged client receipt")
    revision = "a" * 40
    digest = ADVISOR.digest(app)
    receipt = {
        "node_head": ("b" * 40) if altered(5012) else revision,
        "node_platform": "mac",
        "updated_head": revision,
        "discovery": "unavailable",
        "current_sha256": digest,
        "updated_sha256": digest,
    }
    DESKTOP.check_builds(receipt, revision, "mac", {"current": app, "updated": app})


def test_5011_stored_receipt_requires_a_cancelled_span():
    """A successful answer alone does not demonstrate disconnect telemetry."""
    SPAN.check_existing(
        [
            {"span_id": "done", "component": "engine", "outcome": "ok"},
            {
                "span_id": "left",
                "component": "engine",
                "outcome": "ok" if altered(5011) else "cancelled",
            },
        ]
    )


def test_4540_known_image_and_native_controls():
    """An engine ignoring the fixture image cannot certify native vision."""
    ADVISOR.check_vision(
        "known",
        200,
        {"choices": [{"message": {"content": "white" if altered(4540) else "red"}}]},
    )
    ADVISOR.check_vision("blank", 200, {"choices": [{"message": {"content": "white"}}]})
    ADVISOR.check_vision("disabled", 400, {"error": {"message": "image input disabled"}})


def test_4900_two_worker_usage_counts(tmp_path):
    """Demand exact ledger totals plus independently attributed stop tokens."""
    roles = ("left", "right")
    engines = ("primary", "secondary")
    turns = [
        {
            "session": role,
            "key": role,
            "worker": worker,
            "start": i,
            "end": i + 1,
            "input": 5,
            "output": 3,
        }
        for role, worker in zip(roles, engines, strict=True)
        for i in range(3)
    ]
    receipt = {
        "head": "a",
        "engine": "b",
        "turns": turns,
        "keys": {"left": [3, 15, 8 if altered(4900) else 9], "right": [3, 15, 9]},
        "engines": {role: {"counts": [3, 15, 10], "stop_tokens": 1} for role in engines},
        "revocation": {"before": 200, "after": 401, "control": 200, "elapsed": 16, "cache_ttl": 15},
        "disconnect": {"visible_delta": True, "final_usage": False, "counts": [1, 0, 3]},
        "restart": {
            when: {"left": [3, 15, 9], "right": [3, 15, 9], "disconnect": [1, 0, 3]}
            for when in ("before", "after")
        },
    }
    path = tmp_path / "usage.json"
    path.write_text(json.dumps(receipt), encoding="utf-8")
    subprocess.run(
        [
            "jq",
            "-e",
            "--arg",
            "head",
            "a",
            "--arg",
            "pin",
            "b",
            "-f",
            str(HERE / "4900.jq"),
            str(path),
        ],
        capture_output=True,
        check=True,
    )


@pytest.mark.parametrize("filename", ["5016.sh", "4900.sh"])
def test_linux_wrapper_blocks_without_booking(filename):
    """Preflight must exit before contacting an unbooked fixture."""
    result = subprocess.run(
        ["bash", str(HERE / filename)],
        env={"PATH": os.environ["PATH"]},
        text=True,
        capture_output=True,
        check=False,
    )
    assert result.returncode == 75
    assert result.stdout.splitlines() == ["BLOCKED set RUN_REPO"]


def test_5016_closed_forward_rejects_a_live_listener():
    """A forward that still accepts connections must fail the closure proof."""
    with socket.socket() as listener:
        listener.bind(("127.0.0.1", 0))
        port = listener.getsockname()[1]
        listener.listen(1)
        check_forward("127.0.0.1", port, "open")
        if altered(5016):
            check_forward("127.0.0.1", port, "closed")
    check_forward("127.0.0.1", port, "closed")


def test_5016_unrelated_reverse_bind_survives():
    """Only the second tunnel is expected to close."""
    main = "LISTEN 0 128 127.0.0.1:32100 0.0.0.0:*"
    hooks = "LISTEN 0 128 127.0.0.1:32101 0.0.0.0:*"
    check_reverse_sockets([main, hooks], "32100", "32101", "open")
    check_reverse_sockets([main], "32100", "32101", "closed")
