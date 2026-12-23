"""The cloud-task box proofs (T16 and row 4's native sandboxes) in their dry-run form.

The real runs need two nodes, a Mac and a Windows node; here the scripts only print what they
would run, so their argument checks, phases and record format stay sound between box holds.
"""

import shutil
import subprocess
import sys
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parents[1]
T16 = ROOT / "scripts" / "cloud_proof" / "t16.sh"
ROW4 = ROOT / "scripts" / "cloud_proof" / "row4_sandbox_probe.py"
NODES = ("node-one.example", "node-two.example")
needs_bash = pytest.mark.skipif(
    sys.platform == "win32" or shutil.which("bash") is None, reason="the T16 driver is bash"
)


def t16(tmp_path, *extra):
    return subprocess.run(
        ["bash", str(T16), "--primary", NODES[0], "--secondary", NODES[1], *extra],
        capture_output=True, text=True, timeout=60, cwd=tmp_path, check=False,
    )  # fmt: skip


@needs_bash
def test_t16_dry_run_walks_every_phase_and_records_roles_not_hosts(tmp_path):
    out = tmp_path / "out"
    done = t16(tmp_path, "--repo", "https://forge.example/t/p.git", "--dry-run", "--out", str(out),
               "--primary-down", "a", "--primary-up", "b", "--secondary-down", "c",
               "--secondary-up", "d")  # fmt: skip
    assert done.returncode == 0, done.stderr
    record = (out / "results.txt").read_text()
    verdicts = [line.split()[1] for line in record.splitlines()]
    assert set(verdicts) == {"start", "DRY", "end"}
    assert not any(node in record for node in NODES)
    for role in ("primary", "secondary", "client"):
        assert f"[dry-run] {role}: " in done.stderr
    assert "ragon cloud exec --env env_dryrun" in done.stderr
    assert "ragon apply task_dryrun" in done.stderr and "ragon-admin cloud off" in done.stderr


@needs_bash
def test_t16_stand_prefixes_reach_every_command_of_each_role(tmp_path):
    done = t16(tmp_path, "--repo", "https://forge.example/t/p.git", "--dry-run", "--out", str(tmp_path / "o"),
               "--env-prefix", "export HOME=NODESTAND", "--client-env-prefix", "export HOME=CLIENTSTAND",
               "--consumer-unit", "stand.timer")  # fmt: skip
    assert done.returncode == 0, done.stderr
    lines = [line for line in done.stderr.splitlines() if line.startswith("[dry-run] ")]
    assert lines
    for line in lines:
        role = line.split()[1].rstrip(":")
        want = "CLIENTSTAND" if role == "client" else "NODESTAND"
        assert f"export HOME={want}; " in line, line
        assert ("NODESTAND" if want == "CLIENTSTAND" else "CLIENTSTAND") not in line


@needs_bash
def test_t16_phases_share_their_state_without_an_out_argument(tmp_path):
    repo = ("--repo", "https://forge.example/t/p.git", "--dry-run")
    assert t16(tmp_path, *repo, "--phase", "setup").returncode == 0
    done = t16(tmp_path, *repo, "--phase", "run")
    record = (tmp_path / "t16-results" / "results.txt").read_text()
    assert done.returncode == 0 and "no environment" not in record
    assert "T16_ENV=env_dryrun" in (tmp_path / "t16-results" / "state.env").read_text()
    assert "ragon cloud exec --env env_dryrun" in done.stderr


@needs_bash
@pytest.mark.parametrize(
    ("extra", "message"),
    [
        (["--phase", "run"], "--repo is required"),
        (["--repo", "x", "--phase", "nope"], "t16.sh --primary"),
    ],
)
def test_t16_refuses_missing_or_odd_arguments(tmp_path, extra, message):
    done = t16(tmp_path, *extra)
    assert done.returncode == 2 and message in done.stderr


@pytest.mark.parametrize("platform", ["darwin", "win32"])
def test_row4_probe_dry_run_lists_its_probes_and_runs_nothing(tmp_path, platform):
    out = tmp_path / "row4.txt"
    argv = [sys.executable, str(ROW4), "--platform", platform, "--dry-run", "--out", str(out),
            "--ragon", "/opt/ragon/bin/ragon", "--windows-evidence"]  # fmt: skip
    done = subprocess.run(argv, capture_output=True, text=True, timeout=60, check=False)
    assert done.returncode == 0, done.stderr
    lines = out.read_text().splitlines()
    assert lines and all(line.split()[1] == "DRY" for line in lines)
    names = {line.split()[2] for line in lines}
    if platform == "darwin":
        assert {
            "write-user-home",
            "read-user-home",
            "net-outside",
            "net-model-port",
            "ragon-runs",
            "keychain-secret",
        } <= names
        assert "sandbox-exec" in done.stdout and str(Path.home()) not in done.stdout
    else:
        assert {"windows-gate", "net-outside", "read-user-home"} <= names


def _probe(tmp_path, codes):
    """The probe module with `run` answering from `codes`, one exit code per command."""
    import importlib.util
    import types

    spec = importlib.util.spec_from_file_location("row4_probe_under_test", ROW4)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    args = types.SimpleNamespace(dry_run=False, out=str(tmp_path / "row4.txt"))
    probe = module.Probe(args)
    answers = iter(codes)
    probe.run = lambda argv: next(answers)
    return module, probe


def test_row4_probe_space_supplies_both_canonical_seatbelt_paths(tmp_path):
    module, probe = _probe(tmp_path, ())
    try:
        argv = module.plat.seatbelt_argv(
            probe.space, ["/usr/bin/true"], port=None, tools="/usr", exists=lambda _path: True
        )
        assert f"WORK={probe.space.work.resolve()}" in argv
        assert f"HOME={probe.space.home.resolve()}" in argv
    finally:
        probe.close()
    assert not probe.root.exists()


@pytest.mark.parametrize(
    "codes, allowed, refusal, verdict",
    [
        ((0, 3), False, 3, "PASS"),  # control works, the sandbox refuses with exit 3
        ((1, 3), False, 3, "INCONCLUSIVE"),  # no control: a refusal proves nothing
        ((0, 1), False, 3, "FAIL"),  # exit 1 is an error (the launcher failed), not a refusal
        ((0, 0), False, 3, "FAIL"),  # the sandbox let it through
        ((0, 51), False, None, "PASS"),  # a system command: any non-zero after a good control
        ((0,), True, 3, "PASS"),  # an allow probe has no control
        ((3,), True, 3, "FAIL"),
    ],
)
def test_row4_probe_counts_only_exit_3_as_refused_and_needs_a_control(
    tmp_path, codes, allowed, refusal, verdict
):
    _module, probe = _probe(tmp_path, codes)
    probe.expect("p", ["sandboxed"], allowed=allowed, control=["bare"], refusal=refusal)
    assert probe.lines[-1].split()[1] == verdict
    assert probe.close() == (0 if verdict == "PASS" else 1)


def test_row4_probe_starts_a_sandboxed_child_where_a_job_starts_it(tmp_path, monkeypatch):
    """From the checkout, under the user's home, Python failed before the probe itself (#1245)."""
    module, probe = _probe(tmp_path, ())
    del probe.run
    calls = []

    def ran(argv, **options):
        calls.append(options)
        return subprocess.CompletedProcess(argv, 1, b"", b"Traceback\nPermissionError: denied\n")

    monkeypatch.setattr(module.subprocess, "run", ran)
    try:
        probe.expect("p", [module.plat.SANDBOX_EXEC, "x"], allowed=False, control=["bare"])
        probe.expect("q", [module.plat.SANDBOX_EXEC, "x"], allowed=True)
    finally:
        probe.close()
    control, boxed, _ = calls
    assert control["cwd"] is None and control["env"] is None
    assert boxed["cwd"] == probe.space.work
    assert boxed["env"]["HOME"] == boxed["env"]["TMPDIR"] == str(probe.space.home)
    # A failed line says why.
    assert probe.lines[1] == "ROW4 FAIL q error (exit 1); PermissionError: denied"


def _fake_ssh(tmp_path, failing):
    """A stand-in `ssh` that fails a command containing ``failing`` and answers `inactive` to the timer."""
    bin_dir = tmp_path / "bin"
    bin_dir.mkdir()
    ssh = bin_dir / "ssh"
    ssh.write_text(
        '#!/bin/bash\ncase "$*" in *"is-active"*) echo inactive; exit 3 ;; '
        f"*{failing}*) exit 1 ;; esac\nexit 0\n"
    )
    ssh.chmod(0o755)
    return bin_dir


@needs_bash
def test_t16_cleanup_fails_when_the_environment_was_not_removed(tmp_path):
    out = tmp_path / "out"
    out.mkdir()
    (out / "state.env").write_text("T16_ENV=env_1\n")
    env = {
        "PATH": f"{_fake_ssh(tmp_path, '*environments*remove')}:/usr/bin:/bin",
        "HOME": str(tmp_path),
    }
    done = subprocess.run(
        ["bash", str(T16), "--primary", NODES[0], "--secondary", NODES[1], "--phase", "cleanup",
         "--out", str(out)],
        capture_output=True, text=True, timeout=60, cwd=tmp_path, check=False, env=env,
    )  # fmt: skip
    record = (out / "results.txt").read_text()
    assert "T16 FAIL environment-removed" in record
    assert "T16 PASS environment-removed" not in record
    assert done.returncode == 1
