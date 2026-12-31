"""`ragon-admin audit egress --docs` and its release-build gate (specs/DREAMFERENCE_RAGON_EGRESS.md)."""

import json
import os
import pathlib
import shutil
import subprocess
import sys

import pytest
import yaml

from dreamference.audit import DocsEgressAudit

GITHUB = "140.82.112.3:443"
TEST_NET_TARGET = "192.0.2.1:443"
_PASS_OUT = (
    "Docs egress audit: pass\n"
    "Network destinations: none\n"
    "Processes started: ragon-docs (4), systemd-run (2), bwrap (2)\n"
)
_SYSTEMD_RUN_PASSTHROUGH = (
    "#!/bin/sh\n"
    "while [ $# -gt 0 ]; do\n"
    '  case "$1" in\n'
    "    --) shift; break ;;\n"
    "    -p) shift 2 ;;\n"
    "    --*) shift ;;\n"
    "    *) break ;;\n"
    "  esac\n"
    "done\n"
    'exec "$@"\n'
)
_BWRAP_PASSTHROUGH = (
    "#!/bin/sh\n"
    "while [ $# -gt 0 ]; do\n"
    '  case "$1" in\n'
    "    --) shift; break ;;\n"
    "    --ro-bind|--bind|--setenv) shift 3 ;;\n"
    "    --dev|--proc|--tmpfs|--chdir) shift 2 ;;\n"
    "    --*) shift ;;\n"
    "    *) break ;;\n"
    "  esac\n"
    "done\n"
    'exec "$@"\n'
)


def _strace(tmp_path, monkeypatch, body: str, alone: bool = False) -> None:
    strace = tmp_path / "bin" / "strace"
    strace.parent.mkdir(exist_ok=True)
    strace.write_text(body, encoding="utf-8")
    strace.chmod(0o755)
    path = str(strace.parent)
    if not alone:
        path = f"{path}:/usr/bin:/bin"
    monkeypatch.setenv("PATH", path)
    monkeypatch.setenv("CODEX_HOME", str(tmp_path / "codex-home"))


@pytest.mark.skipif(
    sys.platform == "win32", reason="strace-based egress audit is Linux-only by design"
)
def test_a_ragon_docs_whose_trace_cannot_start_fails_the_trace_and_says_why(
    tmp_path, monkeypatch, capsys
):
    # strace is found but cannot be run: its interpreter does not exist, so starting each step
    # raises. PATH holds only the stand-in, so no other strace further down PATH runs instead.
    _strace(tmp_path, monkeypatch, "#!/nonexistent/interpreter\n", alone=True)
    # Executable but unreadable: the result still gets written, without a hash.
    ragon_docs = tmp_path / "ragon-docs"
    ragon_docs.write_text("#!/bin/sh\n", encoding="utf-8")
    ragon_docs.chmod(0o111)
    assert DocsEgressAudit.run(ragon_docs=str(ragon_docs), write_json=True) == 2
    out = capsys.readouterr().out
    assert "Docs egress audit: trace failed" in out
    assert "strace recorded no process" in out
    # Each step's error is shown, so the reason the trace failed is on the screen.
    for step in ("index", "search"):
        assert f"   {step}: [Errno 2] No such file or directory: 'strace'" in out
    [written] = (tmp_path / "codex-home" / "audit").glob("*-docs.json")
    result = json.loads(written.read_text(encoding="utf-8"))
    assert result["verdict"] == "trace failed"
    assert result["ragon_docs_sha256"] is None and result["destinations"] == {}


@pytest.mark.skipif(
    sys.platform == "win32",
    reason="Linux strace syscall egress audit is Linux-only",
)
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
    ragon_docs.write_text("#!/bin/sh\n", encoding="utf-8")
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
_REAL_STRACE = pytest.mark.skipif(
    sys.platform == "win32" or shutil.which("strace") is None,
    reason="needs Linux's strace",
)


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
    path = pathlib.Path(__file__).parent.parent / ".github" / "workflows" / "release-build.yml"
    steps = yaml.safe_load(path.read_text())["jobs"]["ragon"]["steps"]
    [step] = [s for s in steps if s.get("name") == "Egress audit of the local file index"]
    names = [s.get("name") for s in steps]
    return step, names


def test_the_release_build_runs_the_docs_egress_audit_on_the_built_ragon_docs():
    step, names = _release_step()
    run = step["run"]
    required = (
        "apt-get update",
        "strace",
        "bubblewrap",
        "bash scripts/ci/userns_profiles.sh bwrap",
        "systemd-run --user --scope",
        "bwrap --unshare-net",
        'execve\\("[^"]*/bwrap"',
        "audit egress --docs --ragon-docs-bin",
        "systemd-run (",
        "bwrap (",
    )
    for need in required:
        assert need in run
    assert names.index("Build ragon") < names.index(step["name"]) < names.index("Package")


def _write_host_stubs(stubs: pathlib.Path, built_bin: pathlib.Path, stub_workers: bool) -> None:
    stubs.mkdir(parents=True, exist_ok=True)
    plain = "#!/bin/sh\nexit 0\n"
    for name in ("apt-get", "loginctl"):
        (stubs / name).write_text(plain)
    (stubs / "sudo").write_text(
        "#!/bin/sh\n"
        'case "$1" in\n'
        "  apt-get|apparmor_parser|loginctl|systemctl) exit 0 ;;\n"
        "  tee) exec cat ;;\n"
        '  *) exec "$@" ;;\n'
        "esac\n"
    )
    (stubs / "python").write_text(
        "#!/bin/sh\n"
        'case "$*" in\n'
        f'  *CodexBrandedBuilder*) echo "{built_bin}/ragon" ;;\n'
        f'  *) exec "{sys.executable}" "$@" ;;\n'
        "esac\n"
    )
    if stub_workers:
        (stubs / "systemctl").write_text(plain)
        # Sandbox setup is exercised by test_ci_bubblewrap_permission.py.
        helper = stubs.parent / "scripts/ci/userns_profiles.sh"
        helper.parent.mkdir(parents=True)
        helper.write_text("exit 0\n")
        (stubs / "systemd-run").write_text(_SYSTEMD_RUN_PASSTHROUGH)
        (stubs / "bwrap").write_text(_BWRAP_PASSTHROUGH)
        if shutil.which("strace") is None:
            (stubs / "strace").write_text(
                '#!/bin/sh\nwhile [ "$1" != -o ]; do shift; done\n'
                'out="$2"; shift 2\n'
                f'printf \'1 execve("%s/bwrap", ["bwrap"], 0x0) = 0\\n\' "{stubs}" > "$out"\n'
                'exec "$@"\n'
            )
    for stub in stubs.iterdir():
        stub.chmod(0o755)


def _run_step(
    tmp_path: pathlib.Path,
    admin_exit: int,
    make_binary: bool,
    audit_output: str = _PASS_OUT,
):
    """Run the release step's script with host setup tools and ragon-admin stubbed."""
    step, _ = _release_step()
    stubs = tmp_path / "stubs"
    built = tmp_path / "built" / "bin"
    built.mkdir(parents=True, exist_ok=True)
    if make_binary:
        (built / "ragon-docs").write_text("#!/bin/sh\n")
        (built / "ragon-docs").chmod(0o755)
    _write_host_stubs(stubs, built, stub_workers=True)
    log = tmp_path / "calls.txt"
    out_file = tmp_path / "audit_stdout.txt"
    out_file.write_text(audit_output)
    ragon_admin = stubs / "ragon-admin"
    ragon_admin.write_text(
        f'#!/bin/sh\necho "$@" >> "{log}"\n'
        'case "$1 $2" in\n'
        f'  "audit egress") cat "{out_file}"; exit {admin_exit} ;;\n'
        "esac\n"
    )
    ragon_admin.chmod(0o755)
    env = {
        **os.environ,
        "PATH": f"{stubs}:{os.environ['PATH']}",
        "CODEX_HOME": str(tmp_path / "codex-home"),
    }
    result = subprocess.run(
        ["bash", "-c", step["run"]],
        cwd=tmp_path,
        env=env,
        capture_output=True,
        text=True,
        check=False,
    )
    calls = log.read_text() if log.exists() else ""
    return result.returncode, calls, str(built / "ragon-docs")


def test_the_release_step_hands_the_built_binary_to_the_audit_and_takes_its_verdict(tmp_path):
    code, calls, binary = _run_step(tmp_path / "ok", admin_exit=0, make_binary=True)
    assert code == 0 and f"audit egress --docs --ragon-docs-bin {binary}" in calls
    # The audit's failure (1: a socket was opened) or trace error (2) turns the step red.
    for sub, exit_code in (("red", 1), ("untraced", 2)):
        code, calls, _ = _run_step(tmp_path / sub, admin_exit=exit_code, make_binary=True)
        assert code == exit_code and "audit egress --docs" in calls
    # Missing traced worker scopes in `Processes started:` also turns the step red.
    unscoped_out = "Docs egress audit: pass\nProcesses started: ragon-docs (2)\n"
    code, _, _ = _run_step(
        tmp_path / "no-scopes", admin_exit=0, make_binary=True, audit_output=unscoped_out
    )
    assert code != 0


def test_the_release_step_is_red_when_the_built_ragon_docs_is_missing(tmp_path):
    code, calls, _ = _run_step(tmp_path / "nobin", admin_exit=0, make_binary=False)
    assert code != 0 and "audit egress" not in calls


def test_the_release_step_is_red_unless_the_binary_is_read_and_has_no_test_input(tmp_path):
    """A read error is no proof that the marker is absent (tracker #4124)."""
    step, _ = _release_step()
    assert 'RAGON_DOCS_TEST_MEM "$bin/ragon-docs"' in step["run"]
    built = tmp_path / "marked" / "built" / "bin" / "ragon-docs"
    built.parent.mkdir(parents=True)
    built.write_text("#!/bin/sh\n# RAGON_DOCS_TEST_MEM\n")
    built.chmod(0o755)
    code, calls, _ = _run_step(tmp_path / "marked", admin_exit=0, make_binary=False)
    assert code != 0 and "audit egress" not in calls
    # grep cannot read a folder, whoever runs it; `test -x` accepts one.
    (tmp_path / "unread" / "built" / "bin" / "ragon-docs").mkdir(parents=True)
    code, calls, _ = _run_step(tmp_path / "unread", admin_exit=0, make_binary=False)
    assert code != 0 and "audit egress" not in calls


def _execute_step_with_real_audit(
    case_dir: pathlib.Path, built_bin: pathlib.Path, stub_workers: bool
) -> subprocess.CompletedProcess[str]:
    step, _ = _release_step()
    stubs = case_dir / "stubs"
    _write_host_stubs(stubs, built_bin, stub_workers=stub_workers)
    repo_root = pathlib.Path(__file__).resolve().parent.parent
    ragon_admin = stubs / "ragon-admin"
    ragon_admin.write_text(
        "#!/bin/sh\n"
        'if [ "$1" = "docs" ] && [ "$2" = "setup" ]; then exit 0; fi\n'
        f'PYTHONPATH="{repo_root}${{PYTHONPATH:+:$PYTHONPATH}}" '
        f'exec "{sys.executable}" -c '
        '"from dreamference.cli import main; raise SystemExit(main())" "$@"\n'
    )
    ragon_admin.chmod(0o755)
    env = {
        **os.environ,
        "PATH": f"{stubs}:{os.environ['PATH']}",
        "CODEX_HOME": str(case_dir / "codex-home"),
    }
    return subprocess.run(
        ["bash", "-c", step["run"]],
        cwd=case_dir if stub_workers else repo_root,
        env=env,
        capture_output=True,
        text=True,
        check=False,
    )


@_REAL_STRACE
def test_the_release_step_runs_real_audit_and_turns_red_on_worker_egress_or_untraced_scope(
    tmp_path,
):
    connect_py = (
        f'"{sys.executable}" -c "import socket; s = socket.socket(); '
        "s.setblocking(False); s.connect_ex(('192.0.2.1', 443))\"\n"
    )
    for name, scoped, connect, expected_rc in (
        ("clean", True, False, 0),
        ("egress", True, True, 1),
        ("unscoped", False, False, 1),
    ):
        case_dir = tmp_path / name
        built_bin = case_dir / "built" / "bin"
        built_bin.mkdir(parents=True)
        worker_hook = connect_py if connect else ""
        index_cmd = (
            'systemd-run --user --scope --quiet -- bwrap --unshare-net -- "$0" worker'
            if scoped
            else 'echo "documents: ok"'
        )
        binary = built_bin / "ragon-docs"
        binary.write_text(
            "#!/bin/sh\n"
            'case "$1" in\n'
            f"  index) {index_cmd} ;;\n"
            f'  worker) {worker_hook}echo "documents: ok" ;;\n'
            '  search) echo "Petrels nest in burrows." ;;\n'
            "esac\n"
        )
        binary.chmod(0o755)
        result = _execute_step_with_real_audit(case_dir, built_bin, stub_workers=True)
        if name == "clean":
            assert result.returncode == expected_rc, result.stdout + result.stderr
            assert "Docs egress audit: pass" in result.stdout
        elif name == "egress":
            assert result.returncode == expected_rc, result.stdout + result.stderr
            assert "Docs egress audit: fail" in result.stdout
            assert TEST_NET_TARGET in result.stdout
        else:
            assert result.returncode != 0, result.stdout + result.stderr


def _built_artifact(variable: str) -> pathlib.Path:
    """The executable `variable` names; the step runs `ragon-docs` beside it, so it must be that file."""
    value = os.environ.get(variable, "").strip()
    path = pathlib.Path(value)
    if not (path.is_file() and os.access(path, os.X_OK)):
        pytest.fail(f"{variable} is missing or not executable: {value!r}")
    if path.name != "ragon-docs":
        pytest.fail(f"{variable} must name the ragon-docs the step runs: {value!r}")
    return path


def test_a_built_artifact_that_is_not_the_traced_ragon_docs_is_refused(tmp_path, monkeypatch):
    """Another executable beside ragon-docs would leave the traced program unchanged."""
    for name in ("ragon-docs", "ragon-docs-fault"):
        (tmp_path / name).write_text("#!/bin/sh\n")
        (tmp_path / name).chmod(0o755)
    monkeypatch.setenv("RAGON_DOCS_FAULT_BIN", str(tmp_path / "ragon-docs-fault"))
    with pytest.raises(pytest.fail.Exception, match="must name the ragon-docs"):
        _built_artifact("RAGON_DOCS_FAULT_BIN")
    monkeypatch.setenv("RAGON_DOCS_FAULT_BIN", str(tmp_path / "ragon-docs"))
    assert _built_artifact("RAGON_DOCS_FAULT_BIN") == tmp_path / "ragon-docs"


def test_built_ragon_docs_clean_and_fault_index_builds_in_release_step(tmp_path):
    """Run the release step against built clean and index-fault ragon-docs artifacts."""
    clean_env = os.environ.get("RAGON_DOCS_BUILT_BIN", "").strip()
    fault_env = os.environ.get("RAGON_DOCS_FAULT_BIN", "").strip()
    require = os.environ.get("RAGON_REQUIRE_BUILT_DOCS", "").strip() == "1"
    if not clean_env and not fault_env and not require:
        pytest.skip(
            "set RAGON_DOCS_BUILT_BIN and RAGON_DOCS_FAULT_BIN to verify built ragon-docs artifacts"
        )
    for tool in ("strace", "bwrap", "systemd-run"):
        if shutil.which(tool) is None:
            pytest.fail(f"required host tool {tool!r} is not installed")
    clean_bin = _built_artifact("RAGON_DOCS_BUILT_BIN")
    fault_bin = _built_artifact("RAGON_DOCS_FAULT_BIN")

    clean_res = _execute_step_with_real_audit(
        tmp_path / "clean-built", clean_bin.parent, stub_workers=False
    )
    assert clean_res.returncode == 0, clean_res.stdout + clean_res.stderr
    assert "Docs egress audit: pass" in clean_res.stdout
    assert "Network destinations: none" in clean_res.stdout
    assert "DNS queries: none" in clean_res.stdout
    assert "systemd-run (" in clean_res.stdout and "bwrap (" in clean_res.stdout

    fault_res = _execute_step_with_real_audit(
        tmp_path / "fault-built", fault_bin.parent, stub_workers=False
    )
    assert fault_res.returncode == 1, fault_res.stdout + fault_res.stderr
    assert "Docs egress audit: fail" in fault_res.stdout
    assert f"connected or sent to {TEST_NET_TARGET}" in fault_res.stdout
    assert f"Network destinations: {TEST_NET_TARGET}" in fault_res.stdout
