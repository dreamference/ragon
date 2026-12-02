"""Memories are on by default in the launcher and off for unattended callers (memories.rs)."""

from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent


def _text(path: str) -> str:
    return (ROOT / path).read_text(encoding="utf-8")


def test_unattended_callers_turn_memories_off_on_the_command_line():
    for path in (
        "dreamference/swe_bench/swe_bench_instance_run.py",
        "dreamference/night_shift/night_shift_task_run.py",
        "ragon-rs/src/night_run.rs",
    ):
        assert "features.memories=false" in _text(path), path


def test_the_egress_audit_runs_with_memories_on():
    assert "features.memories=true" in _text("dreamference/audit/egress_audit.py")


def test_the_launcher_wires_memories_before_the_notice_is_published():
    lib = _text("ragon-rs/src/lib.rs")
    assert lib.index("memories::prepare(") < lib.index("notice::publish(")
    assert lib.index("let one_shot") < lib.index("memories::prepare(")


def test_the_user_page_is_in_the_navigation():
    assert "terminal/memories.md" in _text("mkdocs.yml")
    assert (ROOT / "docs/terminal/memories.md").is_file()
