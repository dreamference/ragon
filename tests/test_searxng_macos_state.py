"""The SearXNG LaunchDaemon state read out of `launchctl print` (SIDECARS SC6)."""

from dreamference.chat.searxng_macos_state import DaemonState

RUNNING_TEXT = """system/ai.example.searxng = {
\tactive count = 1
\tstate = running
\tpid = 4242
\tlast exit code = 0
}
"""

STOPPED_TEXT = """system/ai.example.searxng = {
\tstate = waiting
\tlast exit code = -15
}
"""


def test_running_daemon_reports_pid_and_exit_code():
    state = DaemonState.parse(RUNNING_TEXT)
    assert state == DaemonState(loaded=True, running=True, pid=4242, last_exit=0)


def test_waiting_daemon_is_loaded_but_not_running_and_keeps_negative_exit():
    state = DaemonState.parse(STOPPED_TEXT)
    assert state.loaded is True
    assert state.running is False
    assert state.pid is None
    assert state.last_exit == -15


def test_empty_text_is_still_loaded_with_nothing_known():
    state = DaemonState.parse("")
    assert state == DaemonState(loaded=True, running=False, pid=None, last_exit=None)


def test_a_state_word_that_only_contains_running_is_not_running():
    assert DaemonState.parse("\tstate = not running\n").running is False
