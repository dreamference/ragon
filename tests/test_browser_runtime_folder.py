"""The browser tests never reach the app-server of the user who runs them (tracker #1238).

The first test of every browser suite is run with a stand-in `ragon` that notes the runtime folder
it was given and answers each request with an empty page; a stand-in `node` ends the test there. The
caller's own folder, where a running Ragon keeps its app-server's socket, must never be the one noted.
"""

import json
import os
import re
import subprocess
import sys
from pathlib import Path

import pytest

TESTS = Path(__file__).resolve().parent
RAGON = """#!{python}
import json, os, sys
from http.server import BaseHTTPRequestHandler, HTTPServer
if sys.argv[1:3] != ["web", "serve"]:
    sys.exit(1)
with open({log!r}, "a") as log:
    test = os.environ["PYTEST_CURRENT_TEST"].split("::")[0]
    print(json.dumps([test, os.environ.get("XDG_RUNTIME_DIR")]), file=log)
class Page(BaseHTTPRequestHandler):
    def do_GET(self):
        self.send_response(200)
        self.end_headers()
    def log_message(self, *args):
        pass
HTTPServer(("127.0.0.1", int(sys.argv[sys.argv.index("--port") + 1])), Page).serve_forever()
"""


def _script(path: Path, text: str) -> Path:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text)
    path.chmod(0o755)
    return path


@pytest.mark.skipif(os.name == "nt", reason="the stand-ins are scripts with a shebang")
def test_no_browser_test_serves_its_page_in_the_callers_runtime_folder(tmp_path):
    first = {}
    for path in sorted(TESTS.glob("test_*.py")):
        source = path.read_text(encoding="utf-8")
        # Not the sign-ins against a real Keycloak and a real Forgejo: they need that container
        # before they serve a page. tests/conftest.py gives them the private folder by their name.
        needs_container = re.search(r"\b(keycloak|forge)_container\b", source)
        # A suite that only sets the name on another module (in quotes) never serves a page itself.
        if re.search(r'(?<!")\bPLAYWRIGHT_DIR\b', source) and not needs_container:
            first[f"tests/{path.name}"] = re.search(r"^def (test_\w+)", source, re.MULTILINE)[1]
    callers = tmp_path / "callers-runtime"
    callers.mkdir()
    (tmp_path / "pw" / "node_modules" / "playwright").mkdir(parents=True)
    node = _script(tmp_path / "bin" / "node", "#!/bin/sh\nexit 1\n")
    log = tmp_path / "served.jsonl"
    ragon = _script(tmp_path / "ragon", RAGON.format(python=sys.executable, log=str(log)))
    env = dict(
        os.environ,
        XDG_RUNTIME_DIR=str(callers),
        PATH=f"{node.parent}{os.pathsep}{os.environ['PATH']}",
        RAGON_E2E_RAGON=str(ragon),
        RAGON_E2E_PLAYWRIGHT_DIR=str(tmp_path / "pw"),
        RAGON_E2E_REQUIRE="1",
    )
    done = subprocess.run(
        [
            sys.executable,
            "-m",
            "pytest",
            "-q",
            "--tb=line",
            "-rs",
            "-p",
            "no:cacheprovider",
            *(f"{suite}::{test}" for suite, test in first.items()),
        ],
        cwd=TESTS.parent,
        env=env,
        capture_output=True,
        text=True,
        timeout=600,
        check=False,
    )
    served = [json.loads(line) for line in log.read_text().splitlines()]
    # A suite may leave this system out by its own marker (some need Linux's systemctl and sudo). A
    # missing browser is no skip here: RAGON_E2E_REQUIRE makes it a failure, and the suite is silent.
    skipped = set(re.findall(r"^SKIPPED \[\d+\] (tests/\w+\.py):", done.stdout, re.MULTILINE))
    assert not (skipped and sys.platform == "linux"), done.stdout[-3000:]
    # The developer page's node needs the codex submodule, which most checkouts leave out.
    silent = set(first) - {suite for suite, _ in served} - skipped
    assert silent <= {"tests/test_admin_developer_browser.py"}, done.stdout[-3000:]
    assert [entry for entry in served if entry[1] == str(callers)] == []
