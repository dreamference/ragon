"""The test helper that finds leaked memory-watchdog threads must see one that has not begun."""

import _thread

from psi_threads import running

from dreamference.vllm_server.unwaited_thread import UnwaitedThread


def test_a_started_thread_that_has_not_entered_its_function_is_listed(monkeypatch):
    pending = []
    monkeypatch.setattr(_thread, "start_new_thread", lambda fn, args: pending.append((fn, args)))
    thread = UnwaitedThread(lambda: None, "psi-watchdog")

    thread.start()  # The OS thread exists but has not yet run its first statement.

    assert thread.is_alive()
    assert thread in running()
    for fn, args in pending:
        fn(*args)
    assert thread not in running()
