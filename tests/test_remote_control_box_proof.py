"""scripts/remote_control_box_proof.py: the T15 box proof's dry run, refusals, stand and controller.

The stand and one leg's controller run against the T15 harness's scripted host on loopback; the
real-binary legs need two machines and run as the box proof.
"""

import asyncio
import importlib.util
import json
import os
import shutil
import socket
import subprocess
import sys
import time
from collections.abc import Callable
from pathlib import Path

import pytest
from test_remote_control_t15 import CodexHost, require_ragon_binary

REPO = Path(__file__).resolve().parent.parent
SCRIPT = REPO / "scripts" / "remote_control_box_proof.py"
spec = importlib.util.spec_from_file_location("remote_control_box_proof", SCRIPT)
proof = importlib.util.module_from_spec(spec)
spec.loader.exec_module(proof)


def script(*args, env=None):
    return subprocess.run(
        [sys.executable, str(SCRIPT), *args],
        capture_output=True,
        text=True,
        timeout=60,
        env={**os.environ, **(env or {})},
        check=False,
    )


def test_the_dry_run_names_every_step_and_runs_nothing(tmp_path):
    marker = tmp_path / "called"
    stub = tmp_path / "stub"
    stub.write_text(f"#!/bin/sh\ntouch {marker}\nexit 1\n")
    stub.chmod(0o755)
    done = script(
        "run",
        "--primary",
        "p-1",
        "--host",
        "h-2",
        "--primary-name",
        "prim.local",
        "--ragon-bin",
        "/opt/ragon",
        "--dry-run",
        env={"SSH": str(stub), "RSYNC": str(stub)},
    )
    assert done.returncode == 0, done.stderr
    assert not marker.exists(), "the dry run called ssh or rsync"
    out = done.stdout
    assert "DRY h-2: " in out and "DRY p-1: " in out
    assert "relay-forward --port 18321 --to https://prim.local:18443" in out
    assert "codex remote-control" in out
    assert (
        "DREAMFERENCE_VLLM_HOST=https://prim.local:18443 "
        "SSL_CERT_FILE=/tmp/t15-box-proof/homes/trust.pem /tmp/t15-box-proof/ragon remote-control"
        in out
    )
    assert "stand --name prim.local --port 18443" in out
    assert out.count(" kill ") + out.count(": kill ") >= 3
    assert "rm -rf /tmp/t15-box-proof" in out
    dry = [line for line in out.splitlines() if line.startswith("T15B ")]
    assert len(dry) == 18 and all(line.split()[3] == "dry" for line in dry)


@pytest.mark.parametrize("bad", ["a;b", "-oProxyCommand=x", "x y", ""])
def test_a_machine_name_that_is_not_a_name_is_refused(bad):
    done = script("run", "--primary", bad, "--host", "h", "--dry-run")
    assert done.returncode == 2


def test_the_stand_and_one_legs_controller_pass_against_a_scripted_host(tmp_path):
    stand = subprocess.Popen(
        [
            sys.executable,
            str(SCRIPT),
            "stand",
            "--name",
            "localhost",
            "--port",
            "0",
            "--work",
            str(tmp_path),
            "--bind",
            "127.0.0.1",
        ],
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
    )
    try:
        ready_file = tmp_path / "stand.json"
        ready = _wait_for_stand_ready(stand, ready_file, stand.stderr.read)
        if sys.platform != "win32":  # Windows has no POSIX mode bits.
            assert oct(ready_file.stat().st_mode & 0o777) == "0o600"
        ca = tmp_path / "ca.pem"
        ca.write_text(ready["ca"])
        front = proof.Front("localhost", ready["port"], str(ca), ready["entries"])

        async def main():
            import ssl

            async def dial():
                context = ssl.create_default_context(cafile=str(ca))
                return await asyncio.open_connection(
                    "127.0.0.1", ready["port"], ssl=context, server_hostname="localhost"
                )

            host = CodexHost(dial, f"localhost:{ready['port']}")
            await host.enrol(front.bearer["owner-a"])
            await host.link()
            try:
                return await proof.control_leg(
                    front, "codex", "owner-a", ready["ids"]["owner-a"], ready["audit"], 10
                )
            finally:
                await host.stop()

        verdicts = asyncio.run(asyncio.wait_for(main(), 60))
        assert verdicts == ["pass"] * 9
        actions = [a["action"] for a in proof.audit_actions(ready["audit"])]
        assert actions == ["session.watch.start", "session.watch.end"]
    finally:
        stand.terminate()
        stand.wait(10)


@pytest.mark.parametrize("work", ["/", "/tmp", "/home/x", "/tmp/x; touch /tmp/pwn", "/tmp/../etc"])
def test_an_unsafe_work_folder_is_refused_before_anything_is_planned(work):
    done = script("run", "--primary", "p", "--host", "h", "--work", work, "--dry-run")
    assert done.returncode == 2
    assert "DRY" not in done.stdout and "rm -rf" not in done.stdout


def test_a_cleanup_step_that_times_out_does_not_skip_the_removal(monkeypatch):
    calls = []

    def fake_run(argv, **_kw):
        calls.append(argv[-1])
        if argv[-1].startswith("kill"):
            raise subprocess.TimeoutExpired(argv, 5)
        return subprocess.CompletedProcess(argv, 0, "", "")

    monkeypatch.setattr(proof.subprocess, "run", fake_run)
    box = proof.Box(False, 600)
    assert box.ssh("h", "kill -- -1", check=False) == ""
    with pytest.raises(subprocess.TimeoutExpired):
        box.ssh("h", "kill -- -1")


def _free_tcp_port() -> int:
    with socket.socket() as probe:
        probe.bind(("127.0.0.1", 0))
        return int(probe.getsockname()[1])


def _bwrap_usable(tmp_path: Path) -> bool:
    bwrap = shutil.which("bwrap")
    if bwrap is None:
        return False
    probe_dir = tmp_path / "bwrap-probe"
    probe_dir.mkdir(mode=0o700, exist_ok=True)
    done = subprocess.run(
        [
            bwrap,
            "--bind",
            "/",
            "/",
            "--dev",
            "/dev",
            "--proc",
            "/proc",
            "--bind",
            str(probe_dir),
            "/tmp",
            "--",
            "true",
        ],
        capture_output=True,
        timeout=10,
        check=False,
    )
    return done.returncode == 0


def _container_cmd(
    use_bwrap: bool,
    container_tmp: Path,
    ro_binds: list[tuple[str, str]],
    inner_argv: list[str],
) -> list[str]:
    if not use_bwrap:
        return inner_argv
    bwrap = shutil.which("bwrap")
    assert bwrap is not None
    cmd = [
        bwrap,
        "--die-with-parent",
        "--bind",
        "/",
        "/",
        "--dev",
        "/dev",
        "--proc",
        "/proc",
        "--bind",
        str(container_tmp),
        "/tmp",
    ]
    for src, dst in ro_binds:
        target = Path(container_tmp, dst.removeprefix("/tmp/"))
        if Path(src).is_dir():
            target.mkdir(parents=True, exist_ok=True)
        else:
            target.parent.mkdir(parents=True, exist_ok=True)
            target.touch(exist_ok=True)
        cmd.extend(["--ro-bind", src, dst])
    cmd.append("--")
    cmd.extend(inner_argv)
    return cmd


def _stage_host_homes(host_tmp: Path, ready: dict, forward_port: int) -> None:
    homes = host_tmp / "homes"
    for leg, owner in proof.LEGS.items():
        proof.signed_in_home(homes / f"ragon-home-{leg}", ready["entries"][owner], ready["ca"])
    codex_home = homes / "codex-home"
    codex_home.mkdir(parents=True, exist_ok=True)
    (codex_home / "auth.json").write_text(
        json.dumps(ready["entries"][proof.LEGS["codex"]]), encoding="utf-8"
    )
    forward = f"http://127.0.0.1:{forward_port}"
    (codex_home / "config.toml").write_text(
        f'chatgpt_base_url = "{forward}/backend-api/"\n'
        f'model = "{proof.STUB_MODEL}"\nmodel_provider = "primary"\n'
        "check_for_update_on_startup = false\n\n[model_providers.primary]\n"
        f'name = "primary"\nbase_url = "{forward}/v1"\nwire_api = "responses"\n'
        "requires_openai_auth = true\n",
        encoding="utf-8",
    )
    sys_bundle = Path("/etc/ssl/certs/ca-certificates.crt")
    prefix = sys_bundle.read_text(encoding="utf-8") + "\n" if sys_bundle.is_file() else ""
    (homes / "trust.pem").write_text(prefix + ready["ca"], encoding="utf-8")
    for item in homes.rglob("*"):
        item.chmod(0o700 if item.is_dir() else 0o600)


def _stop_procs(procs: list[tuple[subprocess.Popen, object]]) -> None:
    for proc, handle in reversed(procs):
        handle.close()
        proc.terminate()
        try:
            proc.wait(10)
        except subprocess.TimeoutExpired:
            proc.kill()
            proc.wait()


def _start_staged_codex_leg(
    use_bwrap: bool,
    host_tmp: Path,
    binaries: tuple[str, str],
    ports: tuple[int, int],
) -> list[tuple[subprocess.Popen, object]]:
    ragon_bin, codex_bin = binaries
    gate_port, forward_port = ports
    view_root = "/tmp" if use_bwrap else str(host_tmp)
    ragon_view = "/tmp/bin/ragon" if use_bwrap else ragon_bin
    codex_view = "/tmp/bin/codex" if use_bwrap else codex_bin
    binds = [(ragon_bin, "/tmp/bin/ragon"), (codex_bin, "/tmp/bin/codex")]
    keep = {k: v for k, v in os.environ.items() if k in ("PATH", "LANG", "TZ")}
    preexec = (lambda: os.umask(0o022)) if hasattr(os, "umask") and os.name != "nt" else None

    fwd_log = (host_tmp / "relay-forward.log").open("w", encoding="utf-8")
    fwd_cmd = _container_cmd(
        use_bwrap,
        host_tmp,
        binds,
        [
            ragon_view,
            "relay-forward",
            "--port",
            str(forward_port),
            "--to",
            f"https://localhost:{gate_port}",
        ],
    )
    fwd_proc = subprocess.Popen(
        fwd_cmd,
        env={
            **keep,
            "HOME": f"{view_root}/home",
            "CODEX_HOME": f"{view_root}/homes/ragon-home-codex",
            "TMPDIR": f"{view_root}/rc-tmp",
            "RUST_LOG": "off",
        },
        stdin=subprocess.DEVNULL,
        stdout=fwd_log,
        stderr=subprocess.STDOUT,
        preexec_fn=preexec,
    )

    host_env = {
        **keep,
        "HOME": f"{view_root}/home",
        "CODEX_HOME": f"{view_root}/homes/codex-home",
        "TMPDIR": f"{view_root}/rc-tmp",
        "CODEX_REFRESH_TOKEN_URL_OVERRIDE": f"http://127.0.0.1:{forward_port}/oauth/token",
        "RUST_LOG": "off",
    }
    rc_log = (host_tmp / "codex-host.log").open("w", encoding="utf-8")
    rc_cmd = _container_cmd(use_bwrap, host_tmp, binds, [codex_view, "remote-control"])
    rc_proc = subprocess.Popen(
        rc_cmd,
        env=host_env,
        stdin=subprocess.DEVNULL,
        stdout=rc_log,
        stderr=subprocess.STDOUT,
        preexec_fn=preexec,
    )
    return [(fwd_proc, fwd_log), (rc_proc, rc_log)]


def _run_ragon_leg(
    use_bwrap: bool,
    host_tmp: Path,
    ragon_bin: str,
    gate_port: int,
) -> list[tuple[subprocess.Popen, object]]:
    view_root = "/tmp" if use_bwrap else str(host_tmp)
    ragon_view = "/tmp/bin/ragon" if use_bwrap else ragon_bin
    binds = [(ragon_bin, "/tmp/bin/ragon")]
    keep = {k: v for k, v in os.environ.items() if k in ("PATH", "LANG", "TZ")}
    preexec = (lambda: os.umask(0o022)) if hasattr(os, "umask") and os.name != "nt" else None
    rc_log = (host_tmp / "ragon-host.log").open("w", encoding="utf-8")
    rc_cmd = _container_cmd(use_bwrap, host_tmp, binds, [ragon_view, "remote-control"])
    rc_proc = subprocess.Popen(
        rc_cmd,
        env={
            **keep,
            "HOME": f"{view_root}/home",
            "CODEX_HOME": f"{view_root}/homes/ragon-home-ragon",
            "TMPDIR": f"{view_root}/rc-tmp",
            "DREAMFERENCE_VLLM_HOST": f"https://localhost:{gate_port}",
            "SSL_CERT_FILE": f"{view_root}/homes/trust.pem",
            "CODEX_CA_CERTIFICATE": f"{view_root}/homes/ragon-home-ragon/nodes/{proof.PRIMARY_ID}/ca.pem",
            "RUST_LOG": "off",
        },
        stdin=subprocess.DEVNULL,
        stdout=rc_log,
        stderr=subprocess.STDOUT,
        preexec_fn=preexec,
    )
    return [(rc_proc, rc_log)]


def _assert_leg_passes(
    front: object,
    leg_info: tuple[str, str, str],
    audit_path: str,
    procs: list[tuple[subprocess.Popen, object]],
    log_files: tuple[Path, ...],
) -> None:
    leg, owner, owner_id = leg_info
    try:
        verdicts = asyncio.run(
            asyncio.wait_for(proof.control_leg(front, leg, owner, owner_id, audit_path, 30), 90)
        )
        if verdicts != ["pass"] * 9:
            logs = "\n".join(
                path.read_text(encoding="utf-8", errors="replace")[-500:] for path in log_files
            )
            raise AssertionError(f"{leg} leg failed ({verdicts}):\n{logs}")
    finally:
        _stop_procs(procs)


def _wait_for_stand_ready(
    stand: subprocess.Popen, ready_file: Path, diagnostic: Callable[[], str | bytes]
) -> dict:
    deadline = time.monotonic() + 30
    while True:
        try:
            return json.loads(ready_file.read_text(encoding="utf-8"))
        except (FileNotFoundError, json.JSONDecodeError) as error:
            # The stand creates the file before writing its complete readiness record.
            assert stand.poll() is None, diagnostic()
            if time.monotonic() >= deadline:
                raise AssertionError("stand did not write a complete stand.json in time") from error
            time.sleep(0.1)


def _unmodified_codex() -> str:
    """The unmodified Codex of the first leg, or a skip (a failure where the release build asks).

    A ragon cannot take its place: it reads no sign-in but the one its launcher found bound to a
    primary. The variable of its own leaves the conformance suites on the built ragon.
    """
    for name in ("RAGON_BOX_PROOF_CODEX", "RAGON_CONFORM_CODEX"):
        path = os.environ.get(name, "")
        if path and Path(path).is_file():
            return path
    message = "RAGON_BOX_PROOF_CODEX / RAGON_CONFORM_CODEX names no unmodified Codex"
    if os.environ.get("RAGON_REQUIRE_CONFORM") == "1":
        pytest.fail(message)
    pytest.skip(message)


@pytest.mark.installed_binary
def test_the_stand_and_both_real_binary_legs_pass_in_loopback_containers(tmp_path):
    ragon_bin = require_ragon_binary()
    codex_bin = _unmodified_codex()
    use_bwrap = _bwrap_usable(tmp_path)

    primary_tmp = tmp_path / "primary-container"
    host_tmp = tmp_path / "host-container"
    for folder in (
        primary_tmp / "work",
        primary_tmp / "home",
        host_tmp / "home",
        host_tmp / "rc-tmp",
    ):
        folder.mkdir(parents=True, mode=0o700, exist_ok=True)

    stand_cmd = _container_cmd(
        use_bwrap,
        primary_tmp,
        [(str(REPO), "/tmp/repo")],
        [
            sys.executable,
            "/tmp/repo/scripts/remote_control_box_proof.py" if use_bwrap else str(SCRIPT),
            "stand",
            "--name",
            "localhost",
            "--port",
            "0",
            "--work",
            "/tmp/work" if use_bwrap else str(primary_tmp / "work"),
            "--bind",
            "127.0.0.1",
        ],
    )
    stand_log_path = tmp_path / "stand.log"
    stand_log = stand_log_path.open("w", encoding="utf-8")
    stand = subprocess.Popen(
        stand_cmd,
        env={**os.environ, "HOME": "/tmp/home" if use_bwrap else str(primary_tmp / "home")},
        stdin=subprocess.DEVNULL,
        stdout=stand_log,
        stderr=subprocess.STDOUT,
    )
    try:
        ready = _wait_for_stand_ready(
            stand,
            primary_tmp / "work" / "stand.json",
            lambda: stand_log_path.read_text(encoding="utf-8"),
        )
        if use_bwrap:
            isolated = subprocess.run(
                _container_cmd(
                    use_bwrap, host_tmp, [], ["test", "!", "-e", "/tmp/work/stand.json"]
                ),
                check=False,
                timeout=10,
            )
            assert isolated.returncode == 0
        ca = tmp_path / "ca.pem"
        ca.write_text(ready["ca"], encoding="utf-8")
        front = proof.Front("localhost", ready["port"], str(ca), ready["entries"])
        audit_path = str(primary_tmp / "work" / "audit.jsonl")

        forward_port = _free_tcp_port()
        _stage_host_homes(host_tmp, ready, forward_port)
        codex_procs = _start_staged_codex_leg(
            use_bwrap, host_tmp, (ragon_bin, codex_bin), (ready["port"], forward_port)
        )
        _assert_leg_passes(
            front,
            ("codex", "owner-a", ready["ids"]["owner-a"]),
            audit_path,
            codex_procs,
            (host_tmp / "relay-forward.log", host_tmp / "codex-host.log"),
        )

        ragon_procs = _run_ragon_leg(use_bwrap, host_tmp, ragon_bin, ready["port"])
        _assert_leg_passes(
            front,
            ("ragon", "owner-b", ready["ids"]["owner-b"]),
            audit_path,
            ragon_procs,
            (host_tmp / "ragon-host.log",),
        )

        entries = proof.audit_actions(audit_path)
        assert [a["action"] for a in entries] == [
            "session.watch.start",
            "session.watch.end",
            "session.watch.start",
            "session.watch.end",
        ]
    finally:
        stand_log.close()
        stand.terminate()
        try:
            stand.wait(10)
        except subprocess.TimeoutExpired:
            stand.kill()
            stand.wait()
