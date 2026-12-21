"""`ragon-admin audit egress --docs` run end to end on a stand-in for strace (specs/DREAMFERENCE_RAGON_EGRESS.md).

No test here runs strace or `ragon-docs`: a stand-in on PATH plays strace and writes the trace.
"""

import json
import shutil
import sys

import pytest

from dreamference.audit import DocsEgressAudit

GITHUB = "140.82.112.3:443"


def _strace(tmp_path, monkeypatch, body: str, alone: bool = False) -> None:
    strace = tmp_path / "bin" / "strace"
    strace.parent.mkdir(exist_ok=True)
    strace.write_text(body)
    strace.chmod(0o755)
    path = str(strace.parent)
    if not alone:
        path = f"{path}:/usr/bin:/bin"
    monkeypatch.setenv("PATH", path)
    monkeypatch.setenv("CODEX_HOME", str(tmp_path / "codex-home"))


def test_a_ragon_docs_whose_trace_cannot_start_fails_the_trace_and_says_why(
    tmp_path, monkeypatch, capsys
):
    # strace is found but cannot be run: its interpreter does not exist, so starting each step
    # raises. PATH holds only the stand-in, so no other strace further down PATH runs instead.
    _strace(tmp_path, monkeypatch, "#!/nonexistent/interpreter\n", alone=True)
    # Executable but unreadable: the result still gets written, without a hash.
    ragon_docs = tmp_path / "ragon-docs"
    ragon_docs.write_text("#!/bin/sh\n")
    ragon_docs.chmod(0o111)
    assert DocsEgressAudit.run(ragon_docs=str(ragon_docs), write_json=True) == 2
    out = capsys.readouterr().out
    assert "Docs egress audit: trace failed" in out
    assert "strace recorded no process" in out
    # Each step's error is shown, so the reason the trace failed is on the screen.
    for step in ("index", "search"):
        assert f"   {step}: [Errno 2] No such file or directory: 'strace'" in out
    [written] = (tmp_path / "codex-home" / "audit").glob("*-docs.json")
    result = json.loads(written.read_text())
    assert result["verdict"] == "trace failed"
    assert result["ragon_docs_sha256"] is None and result["destinations"] == {}


def test_a_ragon_docs_run_that_connects_out_fails_and_names_where_it_went(
    tmp_path, monkeypatch, capsys
):
    # The stand-in writes a trace in which ragon-docs connects to a public address, and prints what
    # a successful index and search print, so only the destination can fail the audit.
    host, port = GITHUB.split(":")
    _strace(
        tmp_path,
        monkeypatch,
        '#!/bin/sh\nwhile [ "$1" != -o ]; do shift; done\n'
        'cat > "$2" <<EOF\n'
        '100 execve("/opt/ragon-docs", ["ragon-docs"], 0x0 /* 30 vars */) = 0\n'
        f"100 connect(9, {{sa_family=AF_INET, sin_port=htons({port}), "
        f'sin_addr=inet_addr("{host}")}}, 16) = -1 EINPROGRESS\n'
        "EOF\n"
        "echo 'documents: ok'\necho 'Petrels nest in burrows.'\n",
    )
    ragon_docs = tmp_path / "ragon-docs"
    ragon_docs.write_text("#!/bin/sh\n")
    ragon_docs.chmod(0o755)
    assert DocsEgressAudit.run(ragon_docs=str(ragon_docs)) == 1
    out = capsys.readouterr().out
    assert "Docs egress audit: fail" in out
    assert f"   - connected or sent to {GITHUB} (2x)" in out
    assert f"Network destinations: {GITHUB}" in out
    # A failed audit is not a failed trace: the steps' output is not repeated.
    assert "   index: " not in out


# The real strace, not a stand-in: only ragon-docs is a fake (a shell script), so what is proved is
# that the audit's trace sees a socket a ragon-docs really opens, and passes one that opens none.
_REAL_STRACE = pytest.mark.skipif(shutil.which("strace") is None, reason="strace is not installed")


def _fake_ragon_docs(tmp_path, monkeypatch, connect: bool):
    monkeypatch.setenv("CODEX_HOME", str(tmp_path / "codex-home"))
    out = ""
    if connect:
        out = (
            f'{sys.executable} -c "import socket; s = socket.socket(); s.setblocking(False); '
            f"s.connect_ex(('192.0.2.1', 443))\"\n"
        )
    script = tmp_path / "ragon-docs"
    script.write_text(
        "#!/bin/sh\n" + out + 'case "$1" in\n  index) echo "documents: ok";;\n'
        '  search) echo "Petrels nest in burrows.";;\nesac\n'
    )
    script.chmod(0o755)
    return str(script)


@_REAL_STRACE
def test_a_ragon_docs_that_opens_no_socket_passes_under_real_strace(tmp_path, monkeypatch, capsys):
    ragon_docs = _fake_ragon_docs(tmp_path, monkeypatch, connect=False)
    assert DocsEgressAudit.run(ragon_docs=ragon_docs) == 0
    assert "Docs egress audit: pass" in capsys.readouterr().out


@_REAL_STRACE
def test_a_ragon_docs_that_opens_an_external_socket_fails_under_real_strace(
    tmp_path, monkeypatch, capsys
):
    ragon_docs = _fake_ragon_docs(tmp_path, monkeypatch, connect=True)
    assert DocsEgressAudit.run(ragon_docs=ragon_docs) == 1
    out = capsys.readouterr().out
    assert "Docs egress audit: fail" in out and "192.0.2.1:443" in out


def test_an_unbuilt_or_failing_ragon_docs_never_passes_the_audit(tmp_path, monkeypatch, capsys):
    """/bin/false indexes nothing, so the audit reports a failed trace (2), never a pass."""
    monkeypatch.setenv("CODEX_HOME", str(tmp_path / "codex-home"))
    if shutil.which("strace") is None:
        pytest.skip("strace is not installed")
    assert DocsEgressAudit.run(ragon_docs="/bin/false") == 2
    assert "Docs egress audit: pass" not in capsys.readouterr().out
    assert DocsEgressAudit.run(ragon_docs=str(tmp_path / "missing")) == 2


def _release_step():
    import pathlib

    import yaml

    path = pathlib.Path(__file__).parent.parent / ".github" / "workflows" / "release-build.yml"
    steps = yaml.safe_load(path.read_text())["jobs"]["ragon"]["steps"]
    [step] = [s for s in steps if s.get("name") == "Egress audit of the local file index"]
    names = [s.get("name") for s in steps]
    return step, names


def test_the_release_build_runs_the_docs_egress_audit_on_the_built_ragon_docs():
    step, names = _release_step()
    run = step["run"]
    for need in ("strace", "bubblewrap", "systemd-run --user --scope", "bwrap --unshare-net"):
        assert need in run
    assert "audit egress --docs --ragon-docs-bin" in run
    assert names.index(step["name"]) < names.index("Package")


def _run_step(tmp_path, admin_exit: int, make_binary: bool):
    """Runs the step's script with the host tools and ragon-admin stubbed.

    Returns:
        tuple: The exit code, the ragon-admin calls, and the built binary's path.
    """
    import os
    import subprocess

    step, _ = _release_step()
    stubs = tmp_path / "stubs"
    stubs.mkdir(parents=True)
    built = tmp_path / "built" / "bin"
    built.mkdir(parents=True)
    if make_binary:
        (built / "ragon-docs").write_text("#!/bin/sh\n")
        (built / "ragon-docs").chmod(0o755)
    log = tmp_path / "calls.txt"
    plain = "#!/bin/sh\nexit 0\n"
    for name in ("systemctl", "loginctl", "systemd-run", "bwrap", "apt-get"):
        (stubs / name).write_text(plain)
    (stubs / "sudo").write_text('#!/bin/sh\nexec "$@"\n')
    (stubs / "python").write_text(f'#!/bin/sh\necho "{built}/ragon"\n')
    (stubs / "ragon-admin").write_text(
        f'#!/bin/sh\necho "$@" >> {log}\ncase "$1 $2" in "audit egress") exit {admin_exit};; esac\n'
    )
    for stub in stubs.iterdir():
        stub.chmod(0o755)
    env = {**os.environ, "PATH": f"{stubs}:{os.environ['PATH']}"}
    result = subprocess.run(
        ["bash", "-c", step["run"]], env=env, capture_output=True, text=True, check=False
    )
    calls = log.read_text() if log.exists() else ""
    return result.returncode, calls, str(built / "ragon-docs")


def test_the_release_step_hands_the_built_binary_to_the_audit_and_takes_its_verdict(tmp_path):
    code, calls, binary = _run_step(tmp_path / "ok", admin_exit=0, make_binary=True)
    assert code == 0 and f"audit egress --docs --ragon-docs-bin {binary}" in calls
    # The audit's failure (1: a socket was opened) turns the step red.
    for sub, exit_code in (("red", 1), ("untraced", 2)):
        code, calls, _ = _run_step(tmp_path / sub, admin_exit=exit_code, make_binary=True)
        assert code == exit_code and "audit egress --docs" in calls


def test_the_release_step_is_red_when_the_built_ragon_docs_is_missing(tmp_path):
    code, calls, _ = _run_step(tmp_path / "nobin", admin_exit=0, make_binary=False)
    assert code != 0 and "audit egress" not in calls
