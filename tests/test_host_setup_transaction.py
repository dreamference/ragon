"""Exercise reversible host setup through the CLI against an isolated filesystem."""

import io
import json
import os
from pathlib import Path

import pytest

from dreamference.cli import DreamferenceCLIController
from dreamference.vllm_server import host_safety_setup, host_setup_sysctl

CURRENT = "10\n"
PROPOSED = "125\n"
BOOT_ID = "00000000-0000-4000-8000-000000000001"
NEXT_BOOT_ID = "00000000-0000-4000-8000-000000000002"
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
    boot_id = proc / "kernel" / "random" / "boot_id"
    boot_id.parent.mkdir(parents=True)
    boot_id.write_text(f"{BOOT_ID}\n")
    dropins = tmp_path / "sysctl.d"
    dropins.mkdir(mode=0o700)
    state = tmp_path / "setup"
    monkeypatch.setattr(host_safety_setup, "SETUP_PROC_SYS", proc, raising=False)
    monkeypatch.setattr(host_safety_setup, "SETUP_SYSCTL_DIR", dropins, raising=False)
    monkeypatch.setattr(host_safety_setup, "SETUP_STATE_DIR", state, raising=False)
    monkeypatch.setattr(host_safety_setup, "SETUP_TRUST_ROOT", tmp_path, raising=False)
    monkeypatch.setattr(host_safety_setup, "WATERMARK_SCALE_FACTOR", int(PROPOSED))
    monkeypatch.setattr(host_safety_setup.VLLMServerManager, "min_free_kbytes", lambda: 1024)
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


@pytest.mark.parametrize("with_other_change", [False, True])
def test_setup_reports_a_skipped_required_sysctl(host, capsys, with_other_change):
    knob, dropins, state = host
    dropin = dropins / f"99-ragon-node-vm.{knob.name}.conf"
    managed = f"vm.{knob.name}=20\n"
    dropin.write_text(managed)
    dropin.chmod(0o644)
    minimum = knob.with_name("min_free_kbytes")
    if with_other_change:
        minimum.write_text("512\n")

    result = setup("--yes")

    assert "existing drop-in is managed independently" in capsys.readouterr().out
    assert knob.read_text() == CURRENT
    assert dropin.read_text() == managed
    if with_other_change:
        assert minimum.read_text() == "1024\n"
        assert (state / "journal.json").is_file()
    else:
        assert not state.exists()
    assert result == 1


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


@pytest.mark.parametrize(
    ("scenario", "expected"),
    [
        pytest.param(
            "reboot",
            0,
            marks=pytest.mark.xfail(strict=True, reason="bug #6200: reboot resets live sysctl"),
        ),
        ("same-boot", 1),
        ("legacy-journal", 1),
        ("independent-live-value", 1),
        ("independent-drop-in", 0),
    ],
)
def test_setup_recovers_unwritten_dropin_only_after_a_reboot(
    host, monkeypatch, capsys, scenario, expected
):
    knob, dropins, state = host
    dropin = dropins / f"99-ragon-node-vm.{knob.name}.conf"

    def fail_dropin(path, text, mode):
        assert path == dropin
        raise OSError("test failure writing drop-in")

    with monkeypatch.context() as patch:
        patch.setattr(host_setup_sysctl, "replace_text", fail_dropin)
        assert setup("--yes") == 1
    assert "test failure writing drop-in" in capsys.readouterr().out
    assert knob.read_text() == PROPOSED
    assert not dropin.exists()

    if scenario != "same-boot":
        boot_id = knob.parent.parent / "kernel" / "random" / "boot_id"
        boot_id.write_text(f"{NEXT_BOOT_ID}\n")
    if scenario == "legacy-journal":
        journal = state / "journal.json"
        saved = json.loads(journal.read_text())
        for action in saved["actions"]:
            action.pop("boot_id", None)
        journal.write_text(json.dumps(saved))
    if scenario == "independent-drop-in":
        dropin.write_text(f"vm.{knob.name}=77\n")
        dropin.chmod(0o644)
    live = "77\n" if scenario == "independent-live-value" else CURRENT
    knob.write_text(live)

    assert setup("--yes") == expected
    if scenario == "reboot":
        assert knob.read_text() == PROPOSED
        assert dropin.read_text() == f"vm.{knob.name}={PROPOSED}"
        assert setup("--restore", "--yes") == 0
        assert knob.read_text() == CURRENT
        assert not dropin.exists()
    else:
        assert knob.read_text() == live
        if scenario == "independent-drop-in":
            assert dropin.read_text() == f"vm.{knob.name}=77\n"
        else:
            assert not dropin.exists()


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


def test_restore_resumes_after_partial_failure_without_replaying_completed_actions(
    host, monkeypatch, capsys
):
    knob, dropins, state = host
    assert setup("--yes") == 0
    dropin = next(dropins.iterdir())
    write_text = Path.write_text

    def fail_restore(path, data, *args, **kwargs):
        if path == knob and data == CURRENT:
            raise OSError("test failure restoring live state")
        return write_text(path, data, *args, **kwargs)

    with monkeypatch.context() as patch:
        patch.setattr(Path, "write_text", fail_restore)
        assert setup("--restore", "--yes") == 1
    assert (state / "journal.json").is_file()
    assert not dropin.exists()
    assert knob.read_text() == PROPOSED
    assert setup("--yes") == 1
    assert "finish restore" in capsys.readouterr().out

    dropin.write_text("vm.watermark_scale_factor=78\n")
    assert setup("--restore", "--yes") == 0
    assert knob.read_text() == CURRENT
    assert dropin.read_text() == "vm.watermark_scale_factor=78\n"
    assert not (state / "journal.json").exists()


def test_restore_without_a_record_does_not_guess_at_an_existing_setting(host):
    knob, dropins, state = host
    knob.write_text(PROPOSED)
    dropin = dropins / "99-ragon-node-vm.watermark_scale_factor.conf"
    dropin.write_text("vm.watermark_scale_factor=125\n")
    assert setup("--restore", "--yes") == 0
    assert knob.read_text() == PROPOSED
    assert dropin.exists()
    assert not state.exists()


def test_both_sysctls_are_restored_in_reverse_order(host, capsys):
    knob, dropins, _ = host
    minimum = knob.with_name("min_free_kbytes")
    minimum.write_text("512\n")
    assert setup("--yes") == 0
    assert minimum.read_text() == "1024\n"
    assert knob.read_text() == PROPOSED
    assert len(list(dropins.iterdir())) == 2

    capsys.readouterr()
    assert setup("--restore", "--yes") == 0
    results = [
        line for line in capsys.readouterr().out.splitlines() if line.startswith("Restored:")
    ]
    assert results == [
        "Restored: vm.watermark_scale_factor drop-in",
        "Restored: vm.watermark_scale_factor",
        "Restored: vm.min_free_kbytes drop-in",
        "Restored: vm.min_free_kbytes",
    ]
    assert minimum.read_text() == "512\n"
    assert knob.read_text() == CURRENT
    assert list(dropins.iterdir()) == []
