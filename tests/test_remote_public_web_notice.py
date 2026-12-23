"""PublicWebNotice: stores one notice through the monitor; False on every refusal."""

import subprocess

from dreamference.remote.remote_public_web_notice import TEXT_LIMIT, PublicWebNotice


def _monitor(tmp_path):
    path = tmp_path / "monitor"
    path.write_text("#!/bin/sh\n", encoding="utf-8")
    return path


def test_missing_monitor_is_false_and_runs_nothing(tmp_path):
    calls = []
    notice = PublicWebNotice(tmp_path / "absent", run=lambda *a, **k: calls.append(a))
    assert notice.send("hello") is False
    assert calls == []


def test_success_passes_text_cut_to_the_limit(tmp_path):
    seen = []

    def run(argv, **kwargs):
        seen.append((argv, kwargs))
        return subprocess.CompletedProcess(argv, 0, "", "")

    monitor = _monitor(tmp_path)
    assert PublicWebNotice(monitor, run=run).send("x" * (TEXT_LIMIT + 50)) is True
    argv, kwargs = seen[0]
    assert argv[:3] == [str(monitor), "notice-add", "--text"]
    assert argv[3] == "x" * TEXT_LIMIT
    assert kwargs["check"] is False


def test_nonzero_exit_is_false(tmp_path):
    run = lambda argv, **_k: subprocess.CompletedProcess(argv, 2, "", "no")  # noqa: E731
    assert PublicWebNotice(_monitor(tmp_path), run=run).send("t") is False


def test_os_and_subprocess_errors_are_false(tmp_path):
    for error in (OSError("gone"), subprocess.TimeoutExpired("m", 30)):

        def run(*_a, _e=error, **_k):
            raise _e

        assert PublicWebNotice(_monitor(tmp_path), run=run).send("t") is False
