"""Unit tests for the vLLM startup monitor (mocked I/O only)."""

from unittest import mock

from dreamference.vllm_server import vllm_startup_monitor as mod
from dreamference.vllm_server.vllm_startup_monitor import VLLMStartupMonitor


def _monitor(**kw):
    lines = []
    return VLLMStartupMonitor(log_callback=lines.append, **kw), lines


def test_default_callback_is_say(capsys):
    assert VLLMStartupMonitor().log_callback is mod._say
    mod._say("node-a up")
    assert capsys.readouterr().out == "node-a up\n"


def test_notify_extracts_pid_once_and_resets_warned():
    m, _ = _monitor()
    m.warned = True
    m.notify_log_received("(EngineCore pid=149) loading")
    assert m.vllm_pid == 149 and m.warned is False
    m.notify_log_received("(EngineCore pid=7)")
    assert m.vllm_pid == 149
    m2, _ = _monitor()
    m2.notify_log_received("no pid here")
    m2.notify_log_received()
    assert m2.vllm_pid is None


def test_read_process_rss_gb(tmp_path):
    files = {"ok": ("VmRSS:\t 2097152 kB\n", 2.0), "bad": ("VmRSS: abc kB\n", None)}
    files["none"] = ("Name: node-a\n", None)
    real_open = open
    for name, (text, want) in files.items():
        path = tmp_path / name
        path.write_text(text)
        with mock.patch.object(mod, "open", lambda _p, _f=path: real_open(_f), create=True):
            assert VLLMStartupMonitor._read_process_rss_gb(1) == want
    assert VLLMStartupMonitor._read_process_rss_gb(2**31) is None


def test_used_memory_prefers_pid_then_system():
    m, _ = _monitor()
    with mock.patch("dreamference.hardware.get_system_memory", return_value={"used_gb": 12.5}):
        assert m._read_used_memory_gb() == 12.5
    m.vllm_pid = 5
    with mock.patch.object(VLLMStartupMonitor, "_read_process_rss_gb", return_value=3.0):
        assert m._read_used_memory_gb() == 3.0
    with (
        mock.patch.object(VLLMStartupMonitor, "_read_process_rss_gb", return_value=None),
        mock.patch("dreamference.hardware.get_system_memory", side_effect=RuntimeError),
    ):
        assert m._read_used_memory_gb() == 0.0


def test_estimate_progress_and_suffix():
    m, _ = _monitor()
    m.baseline_used_gb = 1.0
    with mock.patch.object(m, "_read_used_memory_gb", return_value=0.5):
        assert m.estimate_progress() == (None, 0.0, None)
        assert m._format_progress_suffix() == "awaiting memory growth"
    with mock.patch.object(m, "_read_used_memory_gb", return_value=3.0):
        assert m._format_progress_suffix() == "+2.0 GB used since start"
        m.expected_memory_gb = 4.0
        assert m.estimate_progress() == (50, 2.0, 4.0)
        assert "~50% (2.0/4 GB since start)" in m._format_progress_suffix()
    with mock.patch.object(m, "_read_used_memory_gb", return_value=100.0):
        assert m.estimate_progress()[0] == 99


def test_maybe_emit_progress_interval_and_force():
    m, lines = _monitor(progress_interval_sec=5.0)
    with mock.patch.object(m, "_read_used_memory_gb", return_value=0.0):
        m._maybe_emit_progress(100.0, 3)
        assert len(lines) == 1 and "3s elapsed" in lines[0]
        m._maybe_emit_progress(101.0, 4)
        assert len(lines) == 1
        m._maybe_emit_progress(101.0, 4, force=True)
        assert len(lines) == 2


def _run_loop(m, now):
    ticks = iter([True, False])

    def fake_sleep(_s):
        m.is_running = next(ticks)

    m.is_running = True
    m.start_time = m.last_log_time = 1000.0
    with (
        mock.patch.object(mod.time, "sleep", fake_sleep),
        mock.patch.object(mod.time, "time", return_value=now),
        mock.patch.object(m, "_read_used_memory_gb", return_value=0.0),
    ):
        m._monitor_loop()


def test_monitor_loop_warn_stuck_and_quiet_paths():
    m, lines = _monitor(warn_timeout_sec=45, stuck_threshold_sec=120)
    _run_loop(m, 1050.0)
    assert "Quiet for 50s" in lines[0] and m.warned
    m, lines = _monitor(warn_timeout_sec=45, stuck_threshold_sec=120)
    _run_loop(m, 1130.0)
    assert "No new logs for 130s" in lines[0] and m.warned
    m, lines = _monitor()
    _run_loop(m, 1010.0)
    assert len(lines) == 1 and "10s elapsed" in lines[0]


def test_start_and_stop_manage_thread():
    m, _ = _monitor(check_interval_sec=0.01)
    with mock.patch.object(m, "_read_used_memory_gb", return_value=2.0):
        m.start()
        assert m.is_running and m.baseline_used_gb == 2.0
        assert m.monitor_thread is not None and m.monitor_thread.daemon
        m.stop()
    assert not m.is_running and not m.monitor_thread.is_alive()
