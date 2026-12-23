"""The lines Admin gives for trusting the primary's authority work as written (FrontDoor OP21).

A server holds a certificate from such an authority; each line that needs no administrator is run
in a folder with the downloaded `ragon-ca.pem`, as a person would run it.
"""

import functools
import http.server
import importlib.util
import json
import os
import shutil
import ssl
import subprocess
import sys
import threading
import urllib.request
from pathlib import Path

import pytest

from dreamference.vllm_server.model_gate_tls import CA_CERT, SERVER_CERT, SERVER_KEY, ModelGateTls

ROOT = Path(__file__).resolve().parents[1]
LINES = {
    entry["id"]: entry["line"]
    for entry in json.loads(
        (ROOT / "desktop/ui/src/admin/pages/nodes/authority/trust-lines.json").read_text(
            encoding="utf-8"
        )
    )
}
pytestmark = pytest.mark.skipif(
    os.name == "nt" or not shutil.which("openssl"), reason="needs a POSIX shell and openssl"
)


@pytest.fixture
def primary(tmp_path):
    """An HTTPS server with a certificate from a node's authority, and the folder with the download."""
    tls = tmp_path / "tls"
    ModelGateTls.ensure(tls, ["localhost"])
    download = tmp_path / "download"
    download.mkdir()
    shutil.copy(tls / CA_CERT, download / "ragon-ca.pem")
    site = tmp_path / "site"
    (site / "ragon/v1").mkdir(parents=True)
    (site / "ragon/v1/info").write_text("ready", encoding="utf-8")
    (site / "ragon/v1/ca.pem").write_text("the authority", encoding="utf-8")
    repository = site / "repository.git"
    subprocess.run(["git", "init", "-q", "--bare", str(repository)], check=True)
    subprocess.run(["git", "--git-dir", str(repository), "update-server-info"], check=True)
    handler = functools.partial(http.server.SimpleHTTPRequestHandler, directory=str(site))
    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), handler)
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    context.load_cert_chain(tls / SERVER_CERT, tls / SERVER_KEY)
    server.socket = context.wrap_socket(server.socket, server_side=True)
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    yield f"https://localhost:{server.server_address[1]}", download
    server.shutdown()
    server.server_close()


def shell(line, program, folder):
    """Runs `line`, then `program`, in one shell that knows no other certificate setting."""
    keep = ("PATH", "SYSTEMROOT", "LANG")
    env = {name: os.environ[name] for name in keep if name in os.environ}
    env.update(
        HOME=str(folder),
        GIT_CONFIG_NOSYSTEM="1",
        no_proxy="*",
        PYTHONPATH=os.pathsep.join(sys.path),
    )
    script = f"{line}\n{program}" if line else program
    return subprocess.run(
        ["sh", "-c", script], cwd=folder, env=env, capture_output=True, text=True, timeout=60
    )


def check(line, program, folder):
    """The program fails on its own and succeeds after the line."""
    assert shell("", program, folder).returncode != 0, "it trusted the server without the line"
    after = shell(line, program, folder)
    assert after.returncode == 0, after.stderr
    return after.stdout


@pytest.mark.skipif(not shutil.which("curl"), reason="needs curl")
def test_curl(primary):
    address, folder = primary
    assert shell("", f"curl -fsS {address}/ragon/v1/ca.pem", folder).returncode != 0
    # The web page's address: the model port may be closed, or have no gate at all.
    ran = shell("", LINES["curl"].replace("{web}", address), folder)
    assert (ran.returncode, ran.stdout) == (0, "the authority"), ran.stderr


@pytest.mark.parametrize(
    "line, module, call",
    [
        ("requests", "requests", "import requests; requests.get('{url}').raise_for_status()"),
        ("openai", "httpx", "import httpx; httpx.get('{url}').raise_for_status()"),
        (
            "openai",
            "openai",
            "import openai; openai.OpenAI(api_key='x', base_url='{base}', max_retries=0)"
            ".get('/ragon/v1/info', cast_to=str)",
        ),
    ],
)
def test_python(primary, line, module, call):
    if importlib.util.find_spec(module) is None:
        pytest.skip(f"{module} is not installed")
    address, folder = primary
    call = call.format(url=f"{address}/ragon/v1/info", base=address)
    check(LINES[line], f'"{sys.executable}" -c "{call}"', folder)


@pytest.mark.skipif(not shutil.which("node"), reason="needs Node")
def test_node(primary):
    address, folder = primary
    program = f"node -e \"fetch('{address}/ragon/v1/info').then(r=>r.text()).then(t=>process.stdout.write(t))\""
    assert check(LINES["node"], program, folder) == "ready"


@pytest.mark.skipif(not shutil.which("git"), reason="needs git")
def test_git(primary):
    address, folder = primary
    program = f"git ls-remote {address}/repository.git"
    check(LINES["git"].replace("{web}", address), program, folder)


def test_the_authority_passes_the_strict_checks_of_newer_pythons(primary):
    """Python 3.13 sets `VERIFY_X509_STRICT` by default; requests and the OpenAI client inherit it."""
    address, folder = primary
    context = ssl.create_default_context(cafile=folder / "ragon-ca.pem")
    context.verify_flags |= ssl.VERIFY_X509_STRICT
    with urllib.request.urlopen(f"{address}/ragon/v1/info", context=context, timeout=30) as reply:
        assert reply.read() == b"ready"


def test_the_system_store_lines_name_the_download():
    for name in ("linux", "macos", "windows"):
        assert "ragon-ca.pem" in LINES[name]
