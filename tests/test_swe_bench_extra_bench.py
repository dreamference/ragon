"""The second-benchmark harness: the end-of-attempt kill must leave the container alive for grading."""

import importlib.util
import subprocess
from pathlib import Path

SCRIPT = Path(__file__).resolve().parents[1] / "scripts" / "swe_bench_extra_bench.py"


def _harness():
    spec = importlib.util.spec_from_file_location("swe_bench_extra_bench", SCRIPT)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def _fake_proc(root: Path) -> None:
    """A process table as `docker run --init ... sleep infinity` shows it, plus two agent leftovers."""
    for pid, argv in {
        1: b"/sbin/docker-init\0--\0sleep\0infinity\0",
        7: b"sleep\0infinity\0",
        20: b"ragon\0exec\0task\0",
        21: b"python3\0-m\0http.server\0",
    }.items():
        (root / str(pid)).mkdir()
        (root / str(pid) / "cmdline").write_bytes(argv)


def test_the_kill_step_spares_init_and_the_sleep_that_keeps_the_container_alive(tmp_path):
    _fake_proc(tmp_path)
    script = _harness().KILL_AGENT_SCRIPT
    done = subprocess.run(
        ["sh", "-c", script],
        env={"PROCFS": str(tmp_path), "KILL": "echo", "PATH": "/usr/bin:/bin"},
        capture_output=True,
        text=True,
        check=False,
    )
    killed = sorted(int(line.split()[-1]) for line in done.stdout.splitlines())
    assert killed == [20, 21]


def test_the_attempt_uses_that_script_not_a_blanket_kill():
    source = SCRIPT.read_text()
    assert "kill -9 -1" not in source.replace("`kill -9 -1`", "")
    assert '"sh", "-c", KILL_AGENT_SCRIPT' in source
