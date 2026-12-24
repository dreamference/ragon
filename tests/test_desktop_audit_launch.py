"""The workflows' launches of the packaged desktop app (`RAGON_APP_AUDIT`) need a model server that answers.

`ragon app-server` answers the app only once its model server does, so a launch pointed at nothing
ends the short audit session without a handshake and exits 1. Each shell step is run here as written,
against a stand-in app that asks that server and fails as the real one does.
"""

import importlib.util
import os
import shutil
import subprocess
import sys
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

import pytest
import yaml

ROOT = Path(__file__).resolve().parents[1]
WORKFLOWS = ROOT / ".github" / "workflows"

# The bundled ragon, running long enough to be seen (`APP` in the workflows, `app` in the QA run).
STARTS_RAGON = '"${APP:-$app}/Contents/Resources/ragon" &\nsleep 2\n'
RAGON = "sleep 4\n"
# What the packaged app's exit status says: 0 only if `ragon app-server` could reach its model server.
ASKS_THE_SERVER = STARTS_RAGON + (
    'url="${DREAMFERENCE_VLLM_HOST:-http://127.0.0.1:9}/v1/models"\n'
    'curl -sf --noproxy "*" -m 5 "$url" >/dev/null || exit 1\n'
)
# A build that is broken whatever its server does.
BROKEN = "exit 1\n"
# A build that says all is well and never started its ragon.
NEVER_STARTS_RAGON = "sleep 2\nexit 0\n"


def step_run(workflow: str, name: str) -> str:
    jobs = yaml.safe_load((WORKFLOWS / workflow).read_text())["jobs"]
    runs = [
        step["run"]
        for job in jobs.values()
        for step in job.get("steps", [])
        if step.get("name") == name
    ]
    assert len(runs) == 1, f"{workflow}: {len(runs)} steps named {name!r}"
    return runs[0]


def program(path: Path, body: str) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text("#!/usr/bin/env bash\n" + body)
    path.chmod(0o755)


def run_step(tmp_path: Path, workflow: str, name: str, app: str) -> subprocess.CompletedProcess:
    checkout = tmp_path / "checkout"
    (checkout / "scripts").mkdir(parents=True, exist_ok=True)
    shutil.copy(ROOT / "scripts" / "audit_model_server.py", checkout / "scripts")
    shutil.copytree(ROOT / "scripts" / "macos", checkout / "scripts" / "macos")
    program(checkout / "desktop" / "electron" / "out" / "make" / "deb" / "arm64" / "ragon.deb", "")
    stubs = tmp_path / "stubs"
    program(stubs / "sudo", "exit 0\n")
    program(stubs / "xvfb-run", 'shift\nexec "$@"\n')
    program(stubs / "timeout", 'shift\nexec "$@"\n')
    program(stubs / "ragon-app", app)
    program(tmp_path / "Ragon.app" / "Contents" / "MacOS" / "Ragon", app)
    program(tmp_path / "Ragon.app" / "Contents" / "Resources" / "ragon", RAGON)
    env = {
        "BUNDLED": "true",
        "PATH": f"{stubs}{os.pathsep}{Path(sys.executable).parent}{os.pathsep}{os.environ['PATH']}",
        "HOME": str(tmp_path),
        "TMPDIR": str(tmp_path),
        "APP": str(tmp_path / "Ragon.app"),
    }
    return subprocess.run(
        ["bash", "-e", "-c", step_run(workflow, name)],
        cwd=checkout,
        env=env,
        capture_output=True,
        text=True,
        timeout=120,
    )


LAUNCHES = [
    ("mac-preview.yml", "Start the app"),
    ("release-build.yml", "Installed app starts, mounts its window and reaches ragon"),
]


@pytest.mark.skipif(sys.platform == "win32", reason="the steps are bash")
@pytest.mark.parametrize("workflow,name", LAUNCHES)
def test_the_step_gives_the_app_a_model_server_that_answers(tmp_path, workflow, name):
    done = run_step(tmp_path, workflow, name, ASKS_THE_SERVER)
    assert done.returncode == 0, done.stdout + done.stderr


@pytest.mark.skipif(sys.platform == "win32", reason="the steps are bash")
@pytest.mark.parametrize("workflow,name", LAUNCHES)
def test_the_step_still_fails_when_the_app_does(tmp_path, workflow, name):
    done = run_step(tmp_path, workflow, name, BROKEN)
    assert done.returncode != 0, done.stdout + done.stderr


@pytest.mark.skipif(sys.platform == "win32", reason="the step is bash")
def test_the_mac_step_fails_when_no_bundled_ragon_ran(tmp_path):
    """Row #259: an app that quits with 0 and never started its ragon used to be a warning."""
    done = run_step(tmp_path, "mac-preview.yml", "Start the app", NEVER_STARTS_RAGON)
    assert done.returncode != 0, done.stdout + done.stderr
    assert "::error::no bundled ragon process was seen" in done.stdout


THROWN = "audit: thrown before the first render"


@pytest.mark.skipif(sys.platform == "win32", reason="the step is bash")
@pytest.mark.parametrize(
    "app,passes",
    [
        (f'echo "Uncaught Error: {THROWN}"\nexit 1\n', True),
        (f'echo "Uncaught Error: {THROWN}"\n' + STARTS_RAGON, False),
        ("echo 'another fault'\nexit 1\n", False),
    ],
    ids=["fails for the throw", "passes its session", "fails for another reason"],
)
def test_the_broken_build_must_fail_its_session_for_its_throw(tmp_path, app, passes):
    """The step as written; `npm run package` is a stand-in that packages only a page that throws."""
    name = "A build that throws before its first render fails the session"
    boot = tmp_path / "checkout" / "desktop" / "ui" / "src" / "boot.tsx"
    boot.parent.mkdir(parents=True)
    source = (ROOT / "desktop" / "ui" / "src" / "boot.tsx").read_text()
    boot.write_text(source)
    program(tmp_path / "packaged", app)
    program(
        tmp_path / "stubs" / "npm",
        '[[ "$*" == "run package" && "$PWD" == */desktop/electron ]] || exit 9\n'
        f"awk '/{THROWN}/ {{ t = NR }} /createRoot\\(root\\)/ {{ r = NR }} END {{ exit !(t && t <= r) }}' "
        "../ui/src/boot.tsx || exit 8\n"
        '[[ ! -e "$APP" ]] || exit 7\n'
        'mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"\n'
        f'cp "{tmp_path}/packaged" "$APP/Contents/MacOS/Ragon"\n'
        f'printf "#!/usr/bin/env bash\\nsleep 4\\n" > "$APP/Contents/Resources/ragon"\n'
        'chmod +x "$APP/Contents/Resources/ragon"\n',
    )
    done = run_step(tmp_path, "mac-preview.yml", name, "exit 0\n")
    assert (done.returncode == 0) is passes, done.stdout + done.stderr
    assert boot.read_text() == source


def test_the_windows_launch_has_the_stand_in_too():
    run = step_run("windows.yml", "Install, start and quit, uninstall")
    server, host, launch = (
        run.index(part)
        for part in (
            "scripts\\audit_model_server.py",
            '$env:DREAMFERENCE_VLLM_HOST = "http://127.0.0.1:$(',
            "Start-Process -FilePath $app ",
        )
    )
    assert server < host < launch
    assert "finally {" in run[launch:] and "Stop-Process -Id $model.Id" in run[launch:]


class Node(BaseHTTPRequestHandler):
    """The node's model server as the QA run finds it: 200, or 403 while a benchmark holds it."""

    status = 200

    def do_GET(self):
        self.send_response(self.status)
        self.send_header("Content-Length", "0")
        self.end_headers()

    def log_message(self, *args):
        pass


def desktop_qa():
    spec = importlib.util.spec_from_file_location(
        "run_desktop_qa", ROOT / "scripts" / "qa" / "run_desktop_qa.py"
    )
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def run_first_window(tmp_path: Path, status: int, app: str) -> tuple[str, str, int]:
    """Check 5 of the Mac QA run, as sent to the Mac, beside a node answering `status`."""
    sent = desktop_qa().script_input("macos").decode()
    preamble = sent[: sent.index("QA_STAND_IN_END\n#!")] + "QA_STAND_IN_END\n"
    check = sent[sent.index("# 5. The app") : sent.index("# 6. Uninstall")]
    stubs = tmp_path / "stubs"
    program(stubs / "stat", "id -un\n")
    program(stubs / "memory_pressure", "exit 0\n")
    program(
        tmp_path / "Ragon.app" / "Contents" / "MacOS" / "Ragon",
        'echo "$DREAMFERENCE_VLLM_HOST" > "$WORK/asked"\n' + app,
    )
    program(tmp_path / "Ragon.app" / "Contents" / "Resources" / "ragon", RAGON)
    node = ThreadingHTTPServer(("127.0.0.1", 0), type("N", (Node,), {"status": status}))
    threading.Thread(target=node.serve_forever, daemon=True).start()
    harness = (
        'set -uo pipefail\nstarted() { echo 0; }\nsince() { echo 0; }\nresult() { echo "$2|$3"; }\n'
        + preamble
        + check
    )
    env = {
        "PATH": f"{stubs}{os.pathsep}{Path(sys.executable).parent}{os.pathsep}{os.environ['PATH']}",
        "HOME": str(tmp_path),
        "WORK": str(tmp_path),
        "NEW_HOME": str(tmp_path / "home"),
        "LAN": "127.0.0.1",
        "MODEL_PORT": str(node.server_address[1]),
        "app": str(tmp_path / "Ragon.app"),
    }
    try:
        done = subprocess.run(
            ["bash", "-s"], input=harness, env=env, capture_output=True, text=True, timeout=120
        )
    finally:
        node.shutdown()
        node.server_close()
    assert done.returncode == 0, done.stdout + done.stderr
    asked = (tmp_path / "asked").read_text().strip()
    return done.stdout.strip().splitlines()[-1], asked, node.server_address[1]


@pytest.mark.skipif(sys.platform == "win32", reason="the check is bash")
@pytest.mark.parametrize("status", [403, 503])
def test_the_mac_qa_first_window_runs_while_the_node_does_not_answer(tmp_path, status):
    verdict, asked, node_port = run_first_window(tmp_path, status, ASKS_THE_SERVER)
    assert verdict.startswith("pass|") and f"HTTP {status}" in verdict, verdict
    assert asked != f"http://127.0.0.1:{node_port}"


@pytest.mark.skipif(sys.platform == "win32", reason="the check is bash")
def test_the_mac_qa_first_window_still_fails_a_broken_app_while_the_node_is_closed(tmp_path):
    verdict, _, _ = run_first_window(tmp_path, 403, BROKEN)
    assert verdict.startswith("fail|"), verdict


@pytest.mark.skipif(sys.platform == "win32", reason="the check is bash")
def test_the_mac_qa_first_window_fails_when_no_bundled_ragon_ran(tmp_path):
    verdict, _, _ = run_first_window(tmp_path, 403, NEVER_STARTS_RAGON)
    assert verdict.startswith("fail|") and "no bundled ragon ran" in verdict, verdict


@pytest.mark.skipif(sys.platform == "win32", reason="the check is bash")
def test_the_mac_qa_first_window_fails_without_a_launch_when_the_stand_in_never_starts(
    tmp_path, monkeypatch
):
    stand_in = tmp_path / "never_starts.py"
    stand_in.write_text("raise SystemExit(1)\n")
    program(tmp_path / "stubs" / "sleep", "exit 0\n")
    module = desktop_qa()
    monkeypatch.setattr(module, "STAND_IN", stand_in)
    monkeypatch.setitem(globals(), "desktop_qa", lambda: module)
    (tmp_path / "asked").write_text("not launched")
    verdict, asked, _ = run_first_window(tmp_path, 403, "exit 0\n")
    assert verdict.startswith("fail|the stand-in model server did not start"), verdict
    assert asked == "not launched"


@pytest.mark.skipif(sys.platform == "win32", reason="the check is bash")
def test_the_mac_qa_first_window_uses_the_node_that_answers(tmp_path):
    verdict, asked, node_port = run_first_window(tmp_path, 200, ASKS_THE_SERVER)
    assert verdict.startswith("pass|"), verdict
    assert asked == f"http://127.0.0.1:{node_port}"


@pytest.mark.parametrize(
    "path", ["scripts/audit_model_server.py", "tests/test_desktop_audit_launch.py"]
)
def test_the_new_files_have_their_own_owner_line(path):
    owners = (ROOT / ".github" / "apps" / "CODEOWNERS").read_text().splitlines()
    assert [line for line in owners if line.split()[:1] == [f"/{path}"]]


def test_the_stand_in_server_never_waits_for_a_name_lookup(monkeypatch):
    """`HTTPServer` looks up its host name when it binds, which can outlast the launch step's wait."""
    spec = importlib.util.spec_from_file_location(
        "audit_model_server", ROOT / "scripts" / "audit_model_server.py"
    )
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)

    def lookup(*args):
        raise AssertionError("a name lookup")

    monkeypatch.setattr("socket.getfqdn", lookup)
    monkeypatch.setattr("socket.gethostbyaddr", lookup)
    server = module.Server(("127.0.0.1", 0), module.Handler)
    server.server_close()
    assert server.server_port > 0
