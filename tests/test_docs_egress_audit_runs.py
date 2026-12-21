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


def test_the_release_build_runs_the_docs_egress_audit_on_the_built_ragon_docs():
    import pathlib

    import yaml

    path = pathlib.Path(__file__).parent.parent / ".github" / "workflows" / "release-build.yml"
    steps = yaml.safe_load(path.read_text())["jobs"]["ragon"]["steps"]
    [step] = [s for s in steps if s.get("name") == "Egress audit of the local file index"]
    assert "audit egress --docs --ragon-docs-bin" in step["run"] and "strace" in step["run"]
    names = [s.get("name") for s in steps]
    assert names.index(step["name"]) < names.index("Package")
