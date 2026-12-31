"""Error and edge paths of the Admin `signal.*` actions that the happy-path tests do not reach."""

from __future__ import annotations

import json
import subprocess
import sys
from pathlib import Path
from typing import Any

import pytest

from dreamference.admin.signal_server_actions import AdminSignalServerActions as Sig


@pytest.fixture
def stub(monkeypatch: pytest.MonkeyPatch, tmp_path: Path) -> list[tuple[list[str], Any]]:
    """Isolates the Signal root and records every command the action would run."""
    monkeypatch.setattr(Sig, "SIGNAL_ROOT", tmp_path / "root")
    monkeypatch.setattr(Sig, "_ragon_executable", staticmethod(lambda: "ragon-stub"))
    calls: list[tuple[list[str], Any]] = []
    monkeypatch.setattr(
        "dreamference.admin.signal_server_actions.subprocess.run",
        lambda cmd, **kw: (
            calls.append((list(cmd), kw.get("input")))
            or subprocess.CompletedProcess(cmd, 0, b"fine\n", b"")
        ),
    )
    return calls


def _answer(monkeypatch: pytest.MonkeyPatch, **kw: Any) -> None:
    def fake(cmd: list[str], **_kw: Any) -> subprocess.CompletedProcess[bytes]:
        if "raises" in kw:
            raise kw["raises"]
        return subprocess.CompletedProcess(cmd, kw["code"], kw.get("out", b""), kw.get("err", b""))

    monkeypatch.setattr("dreamference.admin.signal_server_actions.subprocess.run", fake)


def test_a_missing_ragon_binary_is_reported_not_raised(monkeypatch, stub) -> None:
    _answer(monkeypatch, raises=FileNotFoundError("ragon"))
    out = Sig.signal_start({"name": "work"})
    assert out["ok"] is False
    assert out["summary"] == "Signal command is unavailable on this node."
    assert out["fields"] == {"instance": "work", "changed": False}


def test_a_timeout_is_reported_as_a_timeout(monkeypatch, stub) -> None:
    _answer(monkeypatch, raises=subprocess.TimeoutExpired("ragon", 1))
    out = Sig.signal_stop({})
    assert out["ok"] is False
    assert out["summary"] == "Signal command timed out."
    assert out["fields"]["instance"] == "default"


def test_the_summary_is_the_last_nonblank_line_and_failure_keeps_changed_false(
    monkeypatch, stub
) -> None:
    _answer(monkeypatch, code=1, out=b"step one\n\n", err=b"  boom happened  \n\n")
    out = Sig.signal_remove({"name": "work"})
    assert (out["ok"], out["summary"], out["fields"]["changed"]) == (False, "boom happened", False)
    _answer(monkeypatch, code=1)
    assert Sig.signal_remove({})["summary"] == "Failed."
    _answer(monkeypatch, code=0)
    assert Sig.signal_remove({})["summary"] == "Done."


def test_output_beyond_the_limit_is_cut_and_bad_bytes_are_replaced(monkeypatch, stub) -> None:
    _answer(monkeypatch, code=0, out=b"x" * 70_000 + b"\xff", err=b"")
    ok, summary, combined = Sig._run_signal_cli(["start"])
    assert ok is True
    assert len(combined) == 64 * 1024
    assert summary == "x" * 64 * 1024


def test_setup_builds_its_flags_from_the_inputs(stub) -> None:
    Sig.signal_setup({"name": "work", "number": " +100 ", "voice": True, "dryRun": True})
    assert stub[-1][0] == [
        "ragon-stub", "signal", "setup", "--name", "work", "--number", "+100", "--voice",
        "--dry-run",
    ]  # fmt: skip
    # voice without a number is dropped; refresh ignores number and voice
    Sig.signal_setup({"voice": True})
    assert stub[-1][0] == ["ragon-stub", "signal", "setup"]
    Sig.signal_setup({"refresh": True, "number": "+100", "voice": True})
    assert stub[-1][0] == ["ragon-stub", "signal", "setup", "--refresh"]


def test_setup_emits_no_qr_when_the_command_failed_or_printed_none(monkeypatch, stub) -> None:
    uri = b"sgnl://linkdevice?uuid=1&pub_key=2\n"
    _answer(monkeypatch, code=1, out=uri)
    out = Sig.signal_setup({"dryRun": True})
    assert out["ok"] is False
    assert out["fields"]["changed"] is False
    assert "once" not in out
    _answer(monkeypatch, code=0, out=b"Linked.\n")
    done = Sig.signal_setup({})
    assert done["summary"] == "Linked."
    assert done["fields"]["changed"] is True
    # a dry run never claims a change even when it succeeds
    assert Sig.signal_setup({"dryRun": True})["fields"]["changed"] is False


def test_trust_refuses_an_identity_with_no_pending_change_and_runs_nothing(stub) -> None:
    for inputs in (
        {},
        {"identity": "  "},
        {"identity": "stranger"},
        {"name": "work", "identity": "x"},
    ):
        out = Sig.signal_trust(inputs)
        assert out["ok"] is False
        assert "no pending safety-number change" in out["summary"]
    assert stub == []


def test_delivery_refuses_an_unknown_mode_and_runs_nothing(stub) -> None:
    for mode in (None, "", "EDIT", "both"):
        out = Sig.signal_delivery({"mode": mode})
        assert out["ok"] is False
        assert "'edit' or 'messages'" in out["summary"]
    assert stub == []
    Sig.signal_delivery({"mode": "messages"})
    assert stub[-1][0] == ["ragon-stub", "signal", "delivery", "messages"]


def _tree(root: Path) -> Path:
    var = root / "var/lib"
    var.mkdir(parents=True)
    return var


def test_instances_skip_symlinks_files_reserved_and_malformed_names(tmp_path, monkeypatch) -> None:
    monkeypatch.setattr(Sig, "SIGNAL_ROOT", tmp_path / "r")
    var = _tree(tmp_path / "r")
    (var / "ragon-signal").mkdir()
    (var / "ragon-signal-zeta").mkdir()
    (var / "ragon-signal-alpha").mkdir()
    for bad in ("ragon-signal-default", "ragon-signal-bridge", "ragon-signal-Upper",
                "ragon-signal-1x", "ragon-signal-" + "a" * 13, "ragon-signal-", "other"):  # fmt: skip
        (var / bad).mkdir()
    (var / "ragon-signal-afile").write_text("x")
    (var / "ragon-signal-linked").symlink_to(var / "ragon-signal-zeta")
    assert Sig.signal_instances() == ["default", "alpha", "zeta"]


def test_no_signal_tree_means_no_instances_and_a_not_set_up_summary(tmp_path, monkeypatch) -> None:
    monkeypatch.setattr(Sig, "SIGNAL_ROOT", tmp_path / "absent")
    assert Sig.signal_instances() == []
    out = Sig.signal_status({})
    assert out["ok"] is True
    assert out["fields"]["instances"] == []
    assert "not set up" in out["summary"]


def test_a_corrupt_or_non_object_status_file_reads_as_empty(tmp_path, monkeypatch) -> None:
    monkeypatch.setattr(Sig, "SIGNAL_ROOT", tmp_path / "r")
    _tree(tmp_path / "r")
    run = tmp_path / "r/run/ragon-signal-work"
    run.mkdir(parents=True)
    for text in ("{not json", json.dumps([1, 2])):
        (run / "status.json").write_text(text)
        assert Sig._signal_runtime_status("work") == {}
    assert Sig._signal_runtime_status("missing") == {}


def test_untrusted_identities_merge_the_list_and_the_refusal_count_without_duplicates() -> None:
    status = {"untrustedIdentities": ["a", "", 5, "b", "a"], "identityRefusals": 2, "owner": "o"}
    assert Sig._untrusted_from_status(status) == ["a", "b", "a", "o"]
    assert Sig._untrusted_from_status({"identityRefusals": 1}) == ["owner"]
    assert Sig._untrusted_from_status({"identityRefusals": 0, "untrustedIdentities": "x"}) == []


@pytest.mark.skipif(sys.platform == "win32", reason="sudo and a /bin/sh stand-in: not on Windows")
@pytest.mark.parametrize(
    "refusal",
    [
        "sudo: a terminal is required to read the password; "
        "either use the -S option to read from standard input or configure an askpass helper",
        "sudo: a password is required",
    ],
)
def test_a_sudo_refusal_says_to_run_the_command_in_a_terminal(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, refusal: str
) -> None:
    """Admin runs `ragon signal` with no terminal, so a `sudo` that asks for a password refuses."""
    ragon = tmp_path / "ragon"
    ragon.write_text(f'#!/bin/sh\necho "{refusal}" >&2\nexit 1\n', encoding="utf-8")
    ragon.chmod(0o755)
    monkeypatch.setattr(Sig, "_ragon_executable", staticmethod(lambda: str(ragon)))

    monkeypatch.setattr(
        Sig, "untrusted_identities", staticmethod(lambda _name: ["pending-identity"])
    )
    cases = (
        (Sig.signal_delivery, {"name": "work", "mode": "edit"}, "delivery edit --name work"),
        (Sig.signal_trust, {"name": "work", "identity": "pending-identity"}, "trust --name work"),
    )
    for handler, inputs, command in cases:
        result = handler(inputs)
        assert not result["ok"]
        assert not result["fields"]["changed"]
        assert f"run `ragon signal {command}` in a terminal" in result["summary"]
