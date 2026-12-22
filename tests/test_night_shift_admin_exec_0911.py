"""admin-exec runs as a no-session launcher subcommand, so night shift never counts it as a person."""

from dreamference.night_shift.night_shift_host import NightShiftHost


def test_admin_exec_is_not_an_interactive_session() -> None:
    assert not NightShiftHost.is_interactive(["admin-exec"])
    assert not NightShiftHost.is_interactive(["admin-exec", "--job", "abc"])


def test_admin_exec_after_a_global_flag_is_still_not_interactive() -> None:
    assert not NightShiftHost.is_interactive(["--compat", "claude", "admin-exec"])


def test_an_unknown_subcommand_with_a_prompt_stays_interactive() -> None:
    assert NightShiftHost.is_interactive(["fix the bug"])
