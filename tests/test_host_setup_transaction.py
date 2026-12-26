"""Exercise reversible host setup through the CLI against an isolated filesystem."""

import io
import os
from pathlib import Path

import pytest

from dreamference.cli import DreamferenceCLIController
from dreamference.vllm_server import host_safety_setup

CURRENT = "10\n"
PROPOSED = "125\n"
COMMAND = ["host", "setup", "--reversible"]


@pytest.fixture
def host(tmp_path, monkeypatch):
    """Provide an isolated sysctl, drop-in directory and transaction directory."""
    if not hasattr(os, "geteuid"):
        pytest.skip("the sysctl adapter requires Linux")
    monkeypatch.setattr(host_safety_setup.sys, "platform", "linux")
    proc = tmp_path / "proc"
    knob = proc / "vm" / "watermark_scale_factor"
    knob.parent.mkdir(parents=True)
    knob.write_text(CURRENT)
    dropins = tmp_path / "sysctl.d"
    dropins.mkdir()
    state = tmp_path / "setup"
    monkeypatch.setattr(host_safety_setup, "SETUP_PROC_SYS", proc, raising=False)
    monkeypatch.setattr(host_safety_setup, "SETUP_SYSCTL_DIR", dropins, raising=False)
    monkeypatch.setattr(host_safety_setup, "SETUP_STATE_DIR", state, raising=False)
    monkeypatch.setattr(host_safety_setup, "WATERMARK_SCALE_FACTOR", int(PROPOSED))
    monkeypatch.setattr(host_safety_setup, "_reversible_owner", os.geteuid, raising=False)
    return knob, dropins, state


def setup(*args):
    """Run the actual argument parser and host command dispatch."""
    with pytest.raises(SystemExit) as exit_info:
        DreamferenceCLIController.run_cli([*COMMAND, *args])
    return exit_info.value.code


def terminal(monkeypatch, response):
    """Supply one response on an interactive input stream."""
    stream = io.StringIO(response)
    monkeypatch.setattr(stream, "isatty", lambda: True)
    monkeypatch.setattr("sys.stdin", stream)


def test_preview_decline_and_unattended_setup_leave_host_and_journal_untouched(
    host, monkeypatch, capsys
):
    knob, dropins, state = host
    assert setup("--dry-run") == 0
    preview = capsys.readouterr().out
    assert "vm.watermark_scale_factor" in preview
    assert "10" in preview and "125" in preview
    assert "administrator" in preview.lower()
    assert "restore" in preview.lower()
    assert not state.exists()

    terminal(monkeypatch, "no\n")
    assert setup() == 0
    assert capsys.readouterr().out.count("[y/N]") == 1
    monkeypatch.setattr("sys.stdin", io.StringIO("yes\n"))
    assert setup() == 0
    assert knob.read_text() == CURRENT
    assert list(dropins.iterdir()) == []
    assert not state.exists()


def test_setup_invalidates_approval_if_a_displayed_value_changes(host, monkeypatch, capsys):
    knob, dropins, state = host
    terminal(monkeypatch, "")

    def change_then_approve(prompt):
        knob.write_text("30\n")
        return "yes"

    monkeypatch.setattr("builtins.input", change_then_approve)
    assert setup() == 1
    assert "changed" in capsys.readouterr().out.lower()
    assert knob.read_text() == "30\n"
    assert list(dropins.iterdir()) == []
    assert not (state / "journal.json").exists()


def test_setup_retries_after_write_and_restores_the_original_value(host, monkeypatch, capsys):
    knob, dropins, state = host
    write_text = Path.write_text

    def interrupt_after_write(path, data, *args, **kwargs):
        result = write_text(path, data, *args, **kwargs)
        if path == knob and data == PROPOSED:
            raise KeyboardInterrupt
        return result

    with monkeypatch.context() as patch:
        patch.setattr(Path, "write_text", interrupt_after_write)
        with pytest.raises(KeyboardInterrupt):
            DreamferenceCLIController.run_cli([*COMMAND, "--yes"])
    assert knob.read_text() == PROPOSED
    assert (state / "journal.json").is_file()
    assert setup("--yes") == 0
    assert len(list(dropins.iterdir())) == 1

    assert setup("--restore", "--dry-run") == 0
    assert knob.read_text() == PROPOSED
    capsys.readouterr()
    terminal(monkeypatch, "yes\n")
    assert setup("--restore") == 0
    assert capsys.readouterr().out.count("[y/N]") == 1
    assert knob.read_text() == CURRENT
    assert list(dropins.iterdir()) == []
    assert setup("--restore", "--yes") == 0


def test_restore_preserves_independent_changes_and_refuses_a_corrupt_record(host, capsys):
    knob, dropins, state = host
    assert setup("--yes") == 0
    assert knob.read_text() == PROPOSED
    knob.write_text("77\n")
    journal = state / "journal.json"
    previous = journal.read_bytes()
    journal.write_bytes(b"{broken")
    assert setup("--restore", "--yes") == 1
    assert knob.read_text() == "77\n"
    assert len(list(dropins.iterdir())) == 1
    assert journal.read_bytes() == b"{broken"

    journal.write_bytes(previous)
    assert setup("--restore", "--yes") == 0
    assert "preserv" in capsys.readouterr().out.lower()
    assert knob.read_text() == "77\n"
    assert list(dropins.iterdir()) == []
