"""Unit tests for the vLLM server diagnostics line."""

import subprocess
from io import StringIO
from unittest import mock

import pytest

from dreamference.vllm_server import diagnostics as diag
from dreamference.vllm_server.diagnostics import ContainerDiagnostics

HOST = "http://node-a.example.invalid:8123"


def _run(stdout: str = "", returncode: int = 0) -> mock.Mock:
    return mock.Mock(stdout=stdout, returncode=returncode)


def test_swap_counters_parse_and_default() -> None:
    text = "pgmajfault 7\npswpin 3\nother 9\n"
    assert ContainerDiagnostics._swap_counters(text) == {
        "pgmajfault": "7",
        "pswpin": "3",
        "pswpout": "?",
    }


@pytest.mark.parametrize(
    ("gb", "expected"),
    [(6.0, "Healthy"), (3.0, "Unhealthy"), (1.0, "Dangerous"), (-1.0, "Unknown")],
)
def test_ram_status(gb: float, expected: str) -> None:
    assert ContainerDiagnostics._ram_status(gb) == expected


@pytest.mark.parametrize(
    ("pct", "expected"),
    [(-1.0, "Unknown"), (1.0, "Healthy"), (15.0, "Unhealthy"), (30.0, "Dangerous")],
)
def test_io_status(pct: float, expected: str) -> None:
    assert ContainerDiagnostics._io_status(pct) == expected


def test_host_ram_gb_reads_meminfo_and_handles_failure() -> None:
    with mock.patch.object(
        diag, "open", return_value=StringIO("MemAvailable: 2097152 kB\n"), create=True
    ):
        assert ContainerDiagnostics._host_ram_gb() == 2.0
    with mock.patch.object(diag, "open", side_effect=OSError, create=True):
        assert ContainerDiagnostics._host_ram_gb() == -1.0


def test_iowait_pct_needs_a_baseline() -> None:
    d = ContainerDiagnostics(HOST)
    with mock.patch.object(diag, "open", create=True) as op:
        op.return_value = StringIO("cpu 10 0 10 70 10 0 0\n")
        assert d._iowait_pct() == -1.0
        op.return_value = StringIO("cpu 20 0 20 140 20 0 0\n")
        assert d._iowait_pct() == pytest.approx(10.0)
        op.return_value = StringIO("cpu 1 2\n")
        assert d._iowait_pct() == -1.0


def test_format_stats_short_input_passes_through() -> None:
    assert ContainerDiagnostics._format_stats("no data", "r", "i", " | S") == "no data | S"


def test_format_stats_status_by_cpu() -> None:
    with mock.patch.object(diag.os, "cpu_count", return_value=10):
        ok = ContainerDiagnostics._format_stats("1GiB|50%|0B / 0B", "4GB", "1%", "")
        bad = ContainerDiagnostics._format_stats("1GiB|900%|0B / 0B", "4GB", "1%", "")
        junk = ContainerDiagnostics._format_stats("1GiB|n/a|0B / 0B", "4GB", "1%", "")
    assert "CPU: 50% / 700.0% (Healthy)" in ok
    assert "(Dangerous)" in bad
    assert "(Unknown)" in junk
    assert ok.endswith("Host RAM Free: 4GB | IOWait: 1%")


def test_swap_info_formats_and_fails_soft() -> None:
    with mock.patch.object(
        diag.subprocess, "run", return_value=_run("pswpin 1\npswpout 2\npgmajfault 3\n")
    ):
        assert ContainerDiagnostics._swap_info("c") == " | SwapIO: 1in 2out | MajFaults: 3"
    with mock.patch.object(diag.subprocess, "run", return_value=_run(returncode=1)):
        assert ContainerDiagnostics._swap_info("c") == ""
    with mock.patch.object(
        diag.subprocess, "run", side_effect=subprocess.TimeoutExpired("docker", 1)
    ):
        assert ContainerDiagnostics._swap_info("c") == ""


def test_get_diagnostics_line_without_docker_is_none() -> None:
    with mock.patch.object(diag.shutil, "which", return_value=None):
        assert ContainerDiagnostics(HOST).get_diagnostics_line() is None


def test_get_diagnostics_line_uses_port_and_formats() -> None:
    d = ContainerDiagnostics(HOST)
    with (
        mock.patch.object(diag.shutil, "which", return_value="/usr/bin/docker"),
        mock.patch.object(diag.subprocess, "run", return_value=_run("1GiB|5%|0B / 0B\n")) as run,
        mock.patch.object(ContainerDiagnostics, "_swap_info", return_value=""),
        mock.patch.object(ContainerDiagnostics, "_host_ram_gb", return_value=8.0),
        mock.patch.object(d, "_iowait_pct", return_value=-1.0),
    ):
        line = d.get_diagnostics_line()
    assert run.call_args.args[0][-1] == "dreamference-vllm-8123"
    assert line is not None
    assert "Host RAM Free: 8.0GB (Healthy) | IOWait: Unknown" in line


def test_get_diagnostics_line_none_on_docker_failure() -> None:
    with (
        mock.patch.object(diag.shutil, "which", return_value="/usr/bin/docker"),
        mock.patch.object(diag.subprocess, "run", return_value=_run(returncode=1)),
        mock.patch.object(ContainerDiagnostics, "_swap_info", return_value=""),
        mock.patch.object(ContainerDiagnostics, "_host_ram_gb", return_value=-1.0),
    ):
        assert ContainerDiagnostics(HOST).get_diagnostics_line() is None
