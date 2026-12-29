"""The two published Admin API examples send only what the published OpenAPI describes.

Both run against stand-ins, without a node: this checks the requests, not a server's answers.
"""

import importlib.util
import io
import json
import os
import re
import shutil
import subprocess
import sys
import urllib.request
import uuid
from pathlib import Path

import pytest

REFERENCE = Path(__file__).resolve().parents[1] / "docs" / "reference"
SPEC = json.loads((REFERENCE / "admin-rest-v1.openapi.json").read_text(encoding="utf-8"))
BASE = SPEC["servers"][0]["url"]
NODE = "node-1"
FIVE = {
    ("GET", "/nodes/{nodeId}/server"),
    ("GET", "/nodes/{nodeId}/experiments"),
    ("GET", "/nodes/{nodeId}/backups/status"),
    ("POST", "/nodes/{nodeId}/backups:now"),
    ("GET", "/nodes/{nodeId}/operations/{id}"),
}


def described(method, path, headers, body):
    """Return the OpenAPI path this request matches, after checking the request against it."""
    assert path.startswith(BASE + "/")
    path = path[len(BASE) :]
    for template, methods in SPEC["paths"].items():
        pattern = "".join(
            "[^/]+" if part.startswith("{") else re.escape(part)
            for part in re.split(r"(\{[^}]+\})", template)
        )
        if method.lower() in methods and re.fullmatch(pattern, path):
            break
    else:
        pytest.fail(f"no published operation for {method} {path}")
    operation = methods[method.lower()]
    assert {"adminBearer": []} in operation["security"]
    sent = {name.lower(): value for name, value in headers.items()}
    assert sent["authorization"] == "Bearer test-key"
    if body is None:
        assert "requestBody" not in operation
    else:
        schema = operation["requestBody"]["content"]["application/json"]["schema"]
        assert sent["content-type"] == "application/json"
        assert set(json.loads(body)) <= set(schema["properties"])
        assert set(schema.get("required", [])) <= set(json.loads(body))
        uuid.UUID(sent["idempotency-key"])
    return method, template


def test_python_example_sends_the_five_published_requests(monkeypatch, capsys):
    spec = importlib.util.spec_from_file_location("admin_client", REFERENCE / "admin-client.py")
    client = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(client)
    sent = []

    class Opener:
        def open(self, request, timeout):
            sent.append(request)
            return io.BytesIO(b"{}")

    monkeypatch.setattr(urllib.request, "build_opener", lambda *handlers: Opener())
    monkeypatch.setenv("RAGON_ADMIN_URL", "https://node.invalid")
    monkeypatch.setenv("RAGON_ADMIN_KEY", "test-key")
    for command in (
        ["server"],
        ["experiments"],
        ["backups"],
        ["start-backup", "--request-id", str(uuid.uuid4())],
        ["operation", "--operation", "job-1"],
    ):
        monkeypatch.setattr(sys, "argv", ["admin-client.py", *command, "--node", NODE])
        assert client.main() == 0
    capsys.readouterr()
    assert {
        described(
            r.get_method(),
            r.full_url.removeprefix("https://node.invalid"),
            dict(r.header_items()),
            r.data,
        )
        for r in sent
    } == FIVE


def test_python_example_refuses_plain_http(monkeypatch, capsys):
    monkeypatch.setenv("RAGON_ADMIN_URL", "http://node.invalid")
    monkeypatch.setenv("RAGON_ADMIN_KEY", "test-key")
    result = subprocess.run(
        [sys.executable, "-I", str(REFERENCE / "admin-client.py"), "server", "--node", NODE],
        capture_output=True,
        text=True,
        timeout=60,
        check=False,
        env={"RAGON_ADMIN_URL": "http://node.invalid", "RAGON_ADMIN_KEY": "test-key"},
    )
    assert result.returncode == 2
    assert "HTTPS" in result.stderr
    assert "test-key" not in result.stdout + result.stderr


# A page with just the elements the example script touches; every button is pressed once.
PAGE_STAND_IN = """
const elements = new Map();
const element = id => {
  if (!elements.has(id)) elements.set(id, {value: "", textContent: "", disabled: true});
  return elements.get(id);
};
const buttons = CALLS.map(call => ({
  dataset: {call}, listeners: [], addEventListener(_, run) { this.listeners.push(run); },
}));
const form = {disabled: true, querySelectorAll: () => buttons};
globalThis.document = {getElementById: element, querySelector: () => form};
globalThis.location = {protocol: "https:", origin: "https://node.invalid"};
// A browser has `crypto` on an HTTPS page; Node below 19 gives a module no such global.
if (!globalThis.crypto) globalThis.crypto = (await import("node:crypto")).webcrypto;
const sent = [];
globalThis.fetch = async (path, options) => {
  if (path.endsWith("/openapi.json")) {
    return {ok: true, json: async () => ({info: {title: "Ragon Admin REST API"}})};
  }
  sent.push({method: options.method || "GET", path, headers: options.headers,
             body: options.body || null});
  return {ok: true, json: async () => ({id: "job-1"})};
};
"""
PRESS = """
element("key").value = "test-key";
element("node").value = "node-1";
for (const button of buttons) for (const run of button.listeners) await run();
console.log(JSON.stringify(sent));
"""


@pytest.mark.skipif(shutil.which("node") is None, reason="needs Node")
def test_page_example_sends_the_five_published_requests():
    node = os.path.realpath(shutil.which("node"))  # a link under ~/.local/bin is refused
    page = (REFERENCE / "admin-client.html").read_text(encoding="utf-8")
    script = re.search(r'<script type="module">(.*)</script>', page, re.DOTALL).group(1)
    calls = re.findall(r'data-call="([^"]+)"', page)
    source = f"const CALLS = {json.dumps(calls)};" + PAGE_STAND_IN + script + PRESS
    result = subprocess.run(
        [node, "--input-type=module"],
        input=source,
        capture_output=True,
        text=True,
        timeout=60,
        check=False,
    )
    assert result.returncode == 0, result.stderr
    sent = json.loads(result.stdout)
    assert {described(r["method"], r["path"], r["headers"], r["body"]) for r in sent} == FIVE
    # The operation ID the backup answered is what the last button then asks for.
    assert sent[-1]["path"].endswith("/operations/job-1")
