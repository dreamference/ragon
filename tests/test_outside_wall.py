"""Black-box contract for the Linux release-check wall."""

import contextlib
import json
import os
import socket
import subprocess
import sys
import threading
from collections.abc import Iterator
from pathlib import Path
from typing import Final

import pytest
from outside_wall_lab import OUTSIDE, OUTSIDE_V6, PORT, PRIVATE, line, peer

WALL: Final = Path(__file__).resolve().parents[1] / "scripts" / "outside_wall.py"
LAB: Final = Path(__file__).with_name("outside_wall_lab.py").resolve()
ADDRESSES: Final = ("--dns", PRIVATE, "--allow-net", "10.77.0.0/24")
PARENT_NET: Final = os.environ.get("TEST_WALL_PARENT_NET")
isolated = pytest.mark.skipif(
    sys.platform != "linux" or not PARENT_NET,
    reason="requires a dedicated Linux test container with NET_ADMIN and SYS_ADMIN",
)


def _argv(state: Path, *args: str) -> list[str]:
    return [sys.executable, str(WALL), "--state", str(state), *args]


def _invoke(state: Path, *args: str) -> subprocess.CompletedProcess[str]:
    result = subprocess.run(_argv(state, *args), capture_output=True, text=True, timeout=15)
    assert f"can't open file '{WALL}'" not in result.stderr, result.stderr
    return result


def _run(*command: str, suite: str = "check") -> tuple[str, ...]:
    return ("run", "--suite", suite, "--", *command)


def _probe(kind: str, target: str, tag: str = "probe") -> tuple[str, ...]:
    return (sys.executable, str(LAB), kind, target, tag)


def _receipt(state: Path, suite: str = "check") -> list[str]:
    result = _invoke(state, "report", "--suite", suite)
    assert result.returncode == 0, result
    record = json.loads(result.stdout)
    assert record["suite"] == suite
    return record["outside"]


def _refused(result: subprocess.CompletedProcess[str], name: str, suite: str = "check") -> None:
    assert result.returncode == 1, result
    assert f"suite: {suite}" in result.stdout.splitlines() + result.stderr.splitlines()
    assert (
        f"outside request refused: {name}"
        in result.stdout.splitlines() + result.stderr.splitlines()
    )


@pytest.fixture
def lab(tmp_path: Path) -> Iterator[tuple[Path, Path]]:
    """Require a fresh dedicated network namespace before creating any links."""
    assert PARENT_NET and str(Path("/proc/self/ns/net").readlink()) != PARENT_NET
    assert {name for _, name in socket.if_nameindex()} == {"lo"}
    log = tmp_path / "peer.log"
    log.touch()
    state = tmp_path / "state"
    with peer(log), contextlib.ExitStack() as cleanup:
        cleanup.callback(_down_all, state)
        for kind, target in (
            ("name", "engine.test"),
            ("ipv6", OUTSIDE_V6),
            ("udp", OUTSIDE),
            ("dns", OUTSIDE),
        ):
            baseline = subprocess.run(
                _probe(kind, target, "baseline"), capture_output=True, text=True, timeout=5
            )
            assert baseline.returncode == 0 and "delivered" in baseline.stdout, baseline
        assert log.read_text().splitlines() == ["baseline", "baseline", "baseline", "other-dns"]
        log.write_text("")
        yield state, log


def _down_all(state: Path) -> None:
    for directory in (state, state / "report", state / "refuse"):
        if directory.is_dir() and WALL.is_file():
            result = _invoke(directory, "down", "--force")
            assert result.returncode == 0, result


def _up(state: Path, *options: str) -> None:
    result = _invoke(state, "up", *ADDRESSES, *options)
    assert result.returncode == 0, result


@contextlib.contextmanager
def _running(state: Path, *command: str, suite: str = "check") -> Iterator[subprocess.Popen[str]]:
    with subprocess.Popen(
        _argv(state, *_run(*command, suite=suite)),
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
    ) as process:
        try:
            ready = line(process)
            assert ready == "ready", (
                ready,
                process.stderr.read() if process.poll() is not None and process.stderr else "",
            )
            yield process
        finally:
            if process.poll() is None:
                process.kill()
            process.communicate(timeout=5)


def _finished(process: subprocess.Popen[str]) -> subprocess.CompletedProcess[str]:
    stdout, stderr = process.communicate(input="go\n", timeout=10)
    return subprocess.CompletedProcess(process.args, process.returncode, stdout, stderr)


def _gated(*command: str) -> tuple[str, ...]:
    code = "import os,sys; print('ready',flush=True); input(); os.execv(sys.argv[1],sys.argv[1:])"
    return (sys.executable, "-c", code, *command)


@isolated
def test_a_refused_name_makes_its_suite_red_with_that_name(lab: tuple[Path, Path]) -> None:
    state, log = lab
    _up(state)
    result = _invoke(state, *_run(*_probe("name", "engine.test")))
    _refused(result, "engine.test")
    assert "suite assertions green" in result.stdout
    assert "blocked" in result.stdout
    assert _receipt(state) == ["engine.test"]
    assert log.read_bytes() == b""


@isolated
@pytest.mark.parametrize("depth", [1, 2, "detached", "container"])
def test_suite_descendants_are_behind_the_wall(lab: tuple[Path, Path], depth: int | str) -> None:
    state, log = lab
    _up(state)
    command = _probe("name", "engine.test")
    if depth == "container":
        command = ("unshare", "--mount", "--pid", "--fork", "--mount-proc", *command)
    elif depth == "detached":
        child = (
            "import os,select,sys; select.select([int(sys.argv[1])],[],[],5)[0] or sys.exit(3); "
            "os.execv(sys.argv[2],sys.argv[2:])"
        )
        parent = (
            "import os,subprocess,sys; fd=os.pidfd_open(os.getpid()); "
            "subprocess.Popen([sys.executable,'-c',sys.argv[1],str(fd),*sys.argv[2:]],"
            "pass_fds=(fd,),start_new_session=True,stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL)"
        )
        command = (sys.executable, "-c", parent, child, *command)
    else:
        assert isinstance(depth, int)
        for _ in range(depth):
            child = "import subprocess,sys; subprocess.run(sys.argv[1:],check=True)"
            command = (sys.executable, "-c", child, *command)
    _refused(_invoke(state, *_run(*command)), "engine.test")
    assert log.read_bytes() == b""


@isolated
@pytest.mark.parametrize(
    ("kind", "target"),
    [("tcp", OUTSIDE), ("ipv6", OUTSIDE_V6), ("udp", OUTSIDE), ("dns", OUTSIDE)],
)
def test_nonstandard_egress_is_refused(lab: tuple[Path, Path], kind: str, target: str) -> None:
    state, log = lab
    _up(state)
    _refused(_invoke(state, *_run(*_probe(kind, target))), target)
    assert _receipt(state) == [target]
    assert log.read_bytes() == b""


@isolated
def test_loopback_and_an_allowed_private_service_work(lab: tuple[Path, Path]) -> None:
    state, log = lab
    _up(state, "--allow-name", "copy.test")
    with socket.socket() as listener:
        listener.bind(("localhost", PORT))
        listener.listen()
        listener.settimeout(4)

        def reply() -> None:
            with contextlib.suppress(TimeoutError), listener.accept()[0] as connection:
                connection.recv(128)
                connection.sendall(b"ok")

        thread = threading.Thread(target=reply)
        thread.start()
        try:
            local = _invoke(state, *_run(*_probe("tcp", "localhost"), suite="local"))
            assert local.returncode == 0 and "delivered" in local.stdout, local
        finally:
            thread.join(timeout=5)
    assert _receipt(state, "local") == []
    private = _invoke(state, *_run(*_probe("name", "copy.test")))
    assert private.returncode == 0 and "delivered" in private.stdout, private
    assert _receipt(state) == []
    assert log.read_text().splitlines() == ["probe"]
    failing = _invoke(state, *_run(sys.executable, "-c", "raise SystemExit(7)", suite="failed"))
    assert failing.returncode == 7, failing
    assert _receipt(state, "failed") == []


@isolated
def test_report_and_refuse_observe_the_same_names(lab: tuple[Path, Path]) -> None:
    root, log = lab
    names = []
    for mode in ("report", "refuse"):
        state = root / mode
        _up(state, "--mode", mode)
        result = _invoke(state, *_run(*_probe("name", "engine.test", mode)))
        assert result.returncode == (0 if mode == "report" else 1), result
        assert ("delivered" if mode == "report" else "blocked") in result.stdout
        names.append(_receipt(state))
        for _ in range(2):
            down = _invoke(state, "down")
            assert down.returncode == 0, down
        assert _receipt(state) == ["engine.test"]
    assert names == [["engine.test"], ["engine.test"]]
    assert log.read_text().splitlines() == ["report"]


@pytest.mark.parametrize("action", ["run", "report"])
def test_missing_state_fails_closed(tmp_path: Path, action: str) -> None:
    ran = tmp_path / "ran"
    args = (
        _run(
            sys.executable,
            "-c",
            "from pathlib import Path; import sys; Path(sys.argv[1]).touch()",
            str(ran),
        )
        if action == "run"
        else ("report", "--suite", "check")
    )
    result = _invoke(tmp_path / "absent", *args)
    assert result.returncode == 2 and result.stderr.strip(), result
    assert not ran.exists()


@isolated
@pytest.mark.parametrize("damage", ["missing", "cut"])
def test_missing_or_cut_receipt_cannot_report_green(lab: tuple[Path, Path], damage: str) -> None:
    state, _ = lab
    _up(state)
    result = _invoke(state, *_run(sys.executable, "-c", "pass"))
    assert result.returncode == 0, result
    assert _receipt(state) == []
    data = state / "receipts" / "check.json"
    if damage == "missing":
        data.unlink()
    else:
        data.write_bytes(data.read_bytes()[:8])
    result = _invoke(state, "report", "--suite", "check")
    assert result.returncode == 2 and result.stderr.strip() and not result.stdout, result
    retry = _invoke(state, *_run(sys.executable, "-c", "pass"))
    assert retry.returncode == 0, retry
    assert _receipt(state) == []


@isolated
def test_two_live_suites_keep_their_own_refusals(lab: tuple[Path, Path]) -> None:
    state, log = lab
    _up(state)
    with (
        _running(state, *_gated(*_probe("name", "alpha.test")), suite="alpha") as alpha,
        _running(state, *_gated(*_probe("name", "beta.test")), suite="beta") as beta,
    ):
        busy = _invoke(state, "down")
        assert busy.returncode == 2 and busy.stderr.strip(), busy
        _refused(_finished(beta), "beta.test", "beta")
        _refused(_finished(alpha), "alpha.test", "alpha")
    assert _receipt(state, "alpha") == ["alpha.test"]
    assert _receipt(state, "beta") == ["beta.test"]
    assert log.read_bytes() == b""


@isolated
def test_force_down_during_a_live_suite_fails_closed(lab: tuple[Path, Path]) -> None:
    state, log = lab
    _up(state)
    with _running(state, *_gated(*_probe("tcp", OUTSIDE))) as active:
        down = _invoke(state, "down", "--force")
        assert down.returncode == 0, down
        stopped = _finished(active)
        assert stopped.returncode == 2 and stopped.stderr.strip(), stopped
    report = _invoke(state, "report", "--suite", "check")
    assert report.returncode == 2 and report.stderr.strip(), report
    assert log.read_bytes() == b""


@isolated
def test_interrupt_before_receipt_and_retry_same_suite(lab: tuple[Path, Path]) -> None:
    state, log = lab
    _up(state)
    first = _invoke(state, *_run(sys.executable, "-c", "pass"))
    assert first.returncode == 0 and _receipt(state) == [], first
    with _running(state, *_gated(*_probe("tcp", OUTSIDE))) as interrupted:
        incomplete = _invoke(state, "report", "--suite", "check")
        assert incomplete.returncode == 2 and incomplete.stderr.strip(), incomplete
        interrupted.kill()
        interrupted.wait(timeout=5)
    absent = _invoke(state, "report", "--suite", "check")
    assert absent.returncode == 2 and absent.stderr.strip(), absent
    retry = _invoke(state, *_run(*_probe("name", "engine.test")))
    _refused(retry, "engine.test")
    assert _receipt(state) == ["engine.test"]
    assert log.read_bytes() == b""


@isolated
@pytest.mark.parametrize(
    ("name", "refused"),
    [("copy.test.lookalike.test", "copy.test.lookalike.test"), ("alias.test", "elsewhere.test")],
)
def test_name_exception_cannot_allow_another_destination(
    lab: tuple[Path, Path], name: str, refused: str
) -> None:
    state, log = lab
    _up(state, "--allow-name", "copy.test", "--allow-name", "alias.test")
    _refused(_invoke(state, *_run(*_probe("name", name))), refused)
    assert _receipt(state) == [refused]
    assert log.read_bytes() == b""


@isolated
@pytest.mark.parametrize("mode", ["refuse", "report"])
def test_up_refuses_missing_linux_rights(lab: tuple[Path, Path], mode: str) -> None:
    state, _ = lab
    result = subprocess.run(
        [
            "setpriv",
            "--bounding-set=-net_admin,-sys_admin",
            "--inh-caps=-all",
            "--ambient-caps=-all",
            "--no-new-privs",
            *_argv(state, "up", *ADDRESSES, "--mode", mode),
        ],
        capture_output=True,
        text=True,
        timeout=10,
    )
    assert f"can't open file '{WALL}'" not in result.stderr, result.stderr
    assert result.returncode == 2, result
    assert any(
        word in result.stderr.lower() for word in ("capability", "permission", "privilege")
    ), result
    unavailable = _invoke(state, *_run(sys.executable, "-c", "raise SystemExit(73)"))
    assert unavailable.returncode == 2, unavailable
