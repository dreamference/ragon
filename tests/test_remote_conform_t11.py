"""Conformance T11 (spec §10.2): a vendor request reaches the primary as Codex would send it, the vendor sees nothing.

Each row of the table below is one vendor request of §3.1 / Appendix C that a client can start
without a model turn. For every row:

- parity: an unmodified `codex` whose `chatgpt_base_url` names a fake primary and `ragon` launched
  against that fake primary (`DREAMFERENCE_VLLM_HOST`, the launcher writes `chatgpt_base_url`)
  send the same method, path, query and headers (the bearer and the user agent are normalized);
- no vendor: the same `ragon` run, with every outbound connection forced through a recording proxy
  standing for the fake vendor host (`HTTPS_PROXY`; only loopback is exempt), makes none.

Codex starts most plugin-catalogue requests in the background: their order, their number and
whether they still name the program instead of the client as `originator` differ between two runs of
the same binary. Those rows (`background`) compare the distinct requests once the primary is quiet,
and bound how often `ragon` sends one of them (`MOST_SEEN`), so a burst fails.

A row Ragon does not re-point yet carries `gap` and is a strict `xfail`: the release check does not
accept an expected failure, and a gap that closed fails until its mark is removed. Needs `RAGON_CONFORM_CODEX` and
`RAGON_CONFORM_RAGON` (tests/remote_conform.py); skipped without them.
"""

import base64
import collections
import contextlib
import dataclasses
import hashlib
import http.client
import http.server
import json
import os
import socket
import ssl
import subprocess
import sys
import threading
import time

import pytest
from remote_conform import binary, environment, optional_binary

from dreamference.vllm_server.model_gate_tls import CA_CERT, SERVER_CERT, SERVER_KEY, ModelGateTls

pytestmark = pytest.mark.installed_binary

SKIP_HEADERS = {
    "authorization",
    "user-agent",
    "host",
    "accept-encoding",
    "content-length",
    "connection",
}


#: A client opens about 8 connections at once; the listen queue of 5 that `http.server` takes is too
#: short, and macOS resets what does not fit (#2504).
QUEUE = 128


#: The primary the client is signed in to.
PRIMARY = "fixture-primary"


class StandInServer(http.server.ThreadingHTTPServer):
    request_queue_size = QUEUE
    daemon_threads = True
    tls = None

    def finish_request(self, request, client_address):
        if self.tls:
            request.settimeout(15)
            try:
                request = self.tls.wrap_socket(request, server_side=True)
            except OSError:
                return  # a client that only looks at the certificate leaves here
        super().finish_request(request, client_address)


class FakePrimary:
    """Records every request and serves launcher lookups and the GLOBAL plugin catalogue.

    With a `folder` it proves itself over TLS by an authority made there, as `ragon` asks of the one
    primary it is signed in to; without one it is the plain server an unmodified `codex` is pointed at.
    """

    def __init__(self, folder=None):
        self.seen = []
        self.ca = None
        outer = self
        info = {
            "node_id": PRIMARY,
            "node_name": PRIMARY,
            "primary_id": PRIMARY,
            "primary_name": PRIMARY,
            "accounts": True,
            "follows": None,
        }

        class Handler(http.server.BaseHTTPRequestHandler):
            def handle_any(self):
                size = int(self.headers.get("content-length") or 0)
                body = self.rfile.read(size) if size else b""
                outer.seen.append(
                    (self.command, self.path, {k.lower(): v for k, v in self.headers.items()}, body)
                )
                if self.path.startswith("/v1/models"):
                    answer, code = (
                        {
                            "object": "list",
                            "data": [{"id": "mock", "object": "model", "max_model_len": 32768}],
                        },
                        200,
                    )
                elif outer.ca and self.path == "/ragon/v1/info":
                    answer, code = info, 200
                elif self.path in (
                    "/backend-api/ps/plugins/list?scope=GLOBAL&limit=200",
                    "/backend-api/ps/plugins/installed?scope=GLOBAL",
                ):
                    # A 404 can cancel the other GLOBAL request before it reaches the primary.
                    answer, code = {"plugins": [], "pagination": {"next_page_token": None}}, 200
                else:
                    answer, code = {}, 404
                payload = json.dumps(answer).encode()
                if outer.ca and self.path == "/ragon/v1/ca.pem":
                    payload, code = outer.ca.read_bytes(), 200
                self.send_response(code)
                self.send_header("content-type", "application/json")
                self.send_header("content-length", str(len(payload)))
                self.end_headers()
                self.wfile.write(payload)

            def log_message(self, *args):
                pass

        for verb in ("GET", "POST", "PUT", "DELETE", "PATCH"):
            setattr(Handler, f"do_{verb}", Handler.handle_any)
        self.server = StandInServer(("127.0.0.1", 0), Handler)
        self.url = f"http://127.0.0.1:{self.server.server_address[1]}"
        if folder:
            files = ModelGateTls.ensure(folder, ["localhost"])
            self.ca = files / CA_CERT
            self.server.tls = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
            self.server.tls.load_cert_chain(files / SERVER_CERT, files / SERVER_KEY)
            self.url = f"https://localhost:{self.server.server_address[1]}"
        threading.Thread(target=self.server.serve_forever, daemon=True).start()

    def requests(self):
        """What a client sent, minus the launcher's own model and node lookups."""
        return [
            r
            for r in self.seen
            if not r[1].startswith(
                ("/v1/models", "/model_info", "/get_model_info", "/ragon/", "/metrics")
            )
        ]

    def wait_quiet(self, quiet_s=1.0, limit_s=15.0):
        """Returns when no request has come for `quiet_s`; fails when they never stop."""
        deadline = time.monotonic() + limit_s
        count = -1
        while count != len(self.seen):
            assert time.monotonic() < deadline, "the client never stopped sending requests"
            count = len(self.seen)
            time.sleep(quiet_s)

    def wait_for(self, path_ends, method="GET", limit_s=15.0):
        """Returns when a request for `path_ends` has come; fails when none does within `limit_s`."""
        deadline = time.monotonic() + limit_s
        while not any(r[0] == method and r[1].split("?")[0].endswith(path_ends) for r in self.seen):
            assert time.monotonic() < deadline, f"no {method} request ending {path_ends} came"
            time.sleep(0.05)

    def close(self):
        self.server.shutdown()


class VendorProxy:
    """The fake vendor host: a proxy that records the first line of every connection and serves nothing."""

    def __init__(self):
        self.lines = []
        self.sock = socket.socket()
        self.sock.bind(("127.0.0.1", 0))
        self.sock.listen(QUEUE)
        self.port = self.sock.getsockname()[1]
        threading.Thread(target=self.loop, daemon=True).start()

    def loop(self):
        while True:
            try:
                conn, _ = self.sock.accept()
            except OSError:
                return
            with contextlib.suppress(OSError):
                self.lines.append(conn.recv(2000).split(b"\r\n")[0].decode("latin-1"))
            conn.close()

    def close(self):
        self.sock.close()


def sign_in(home, primary):
    """An `auth.json` of a signed-in account; the tokens are made up and only parsed.

    A primary that proves itself gets the record beside it, which says whose sign-in it is.
    """

    def part(data):
        return base64.urlsafe_b64encode(json.dumps(data).encode()).rstrip(b"=").decode()

    claims = {
        "sub": "acct1",
        "exp": int(time.time()) + 86400,
        "email": "t@example.test",
        "https://ragon.dev/auth": {"org": PRIMARY},
        "https://api.openai.com/auth": {
            "chatgpt_plan_type": "plus",
            "chatgpt_account_id": "acct1",
            "chatgpt_user_id": "u1",
        },
    }
    token = f"{part({'alg': 'none'})}.{part(claims)}.sig"
    stamp = time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime())
    body = {
        "auth_mode": "chatgpt",
        "OPENAI_API_KEY": None,
        "tokens": {
            "id_token": token,
            "access_token": token,
            "refresh_token": "r",
            "account_id": "acct1",
        },
        "last_refresh": stamp,
    }
    (home / "codex" / "auth.json").write_text(json.dumps(body))
    if primary.ca:
        authority = ssl.PEM_cert_to_DER_cert(primary.ca.read_text())
        record = {
            "primary_id": PRIMARY,
            "primary_name": PRIMARY,
            "authority_sha256": hashlib.sha256(authority).hexdigest(),
            "kind": "account",
        }
        (home / "codex" / "primary.json").write_text(json.dumps(record))


def env_for(home, primary, proxy, launcher):
    env = environment(home)
    env.update(
        {
            "HTTPS_PROXY": f"http://127.0.0.1:{proxy.port}",
            "HTTP_PROXY": f"http://127.0.0.1:{proxy.port}",
            "NO_PROXY": "127.0.0.1,localhost",
        }
    )
    if launcher:
        env["DREAMFERENCE_VLLM_HOST"] = primary.url
    return env


def drive_cli(path, args, env, primary):
    subprocess.run(
        [path, *args],
        env=env,
        stdin=subprocess.DEVNULL,
        capture_output=True,
        timeout=30,
        check=False,
    )


def drive_rpc(method, params, awaits=None):
    """A driver that starts `app-server` on stdio, initializes, sends one request and waits for its answer.

    The server is stopped only when the request the row looks for (`awaits`, a path ending) and its
    background requests have reached the primary too: the answer can come before the vendor request
    is sent (#2504).
    """

    def drive(path, args, env, primary):
        proc = subprocess.Popen(
            [path, "app-server"],
            env=env,
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.DEVNULL,
            text=True,
        )
        frames = [
            {
                "id": 1,
                "method": "initialize",
                "params": {"clientInfo": {"name": "conform", "version": "1"}, "capabilities": {}},
            },
            {"method": "initialized"},
            {"id": 2, "method": method, "params": params},
        ]
        try:
            for frame in frames:
                proc.stdin.write(json.dumps(frame) + "\n")
                proc.stdin.flush()
            deadline = time.time() + 20
            while time.time() < deadline:
                line = proc.stdout.readline()
                if not line or json.loads(line).get("id") == 2:
                    break
            if awaits:
                primary.wait_for(awaits)
            primary.wait_quiet()
        finally:
            proc.kill()
            proc.wait()

    return drive


@dataclasses.dataclass
class Row:
    ident: str
    what: str
    drive: object
    path_ends: str
    method: str = "GET"
    args: tuple = ()
    background: bool = False
    gap: str | None = None


ROWS = [
    Row("V10", "codex apply TASK_ID", drive_cli, "/wham/tasks/abc123", args=("apply", "abc123")),
    Row(
        "C6",
        "rate limits (wham/usage)",
        drive_rpc("account/rateLimits/read", None, awaits="/wham/usage"),
        "/wham/usage",
    ),
    Row(
        "V18a",
        "plugin catalogue: installed",
        drive_rpc("plugin/list", {}),
        "/ps/plugins/installed",
        background=True,
    ),
    Row(
        "V18b",
        "plugin catalogue: featured",
        drive_rpc("plugin/list", {}),
        "/plugins/featured",
        background=True,
    ),
    Row(
        "V18c",
        "plugin catalogue: list",
        drive_rpc("plugin/list", {}),
        "/ps/plugins/list",
        background=True,
    ),
    Row(
        "V18d",
        "plugin catalogue: suggested",
        drive_rpc("plugin/list", {}),
        "/ps/plugins/suggested/codex",
        background=True,
    ),
]


def normalized(requests):
    return [
        (method, path, {k: v for k, v in sorted(headers.items()) if k not in SKIP_HEADERS}, body)
        for method, path, headers, body in requests
    ]


# The most often each request came in one of 64 measured runs, 32 of unmodified Codex and 32 of ragon.
# ragon's numbers were these in all 32, Codex's these or lower. A burst can end before the primary is
# quiet and is then lost among the distinct requests, so each request may come once more than this (a
# refresh that falls into the run) and no more.
MOST_SEEN = {
    "/plugins/featured?platform=codex": 1,
    "/ps/plugins/installed?scope=GLOBAL": 1,
    "/ps/plugins/installed?limit=200": 4,
    "/ps/plugins/installed?limit=200&includeDownloadUrls=true": 2,
    "/ps/plugins/list?scope=GLOBAL&limit=200": 2,
    "/ps/plugins/suggested/codex?scope=GLOBAL": 2,
}
REPEAT_MARGIN = 1

# The program's own name, sent until the client's `initialize` is through, and the client's name after.
# Which of the two a background request carries depends on that race: two runs of unmodified Codex
# differ, so the rows do not compare it. Any other value, or none, is a fault.
ORIGINATORS = ("codex_cli_rs", "conform")


def one_name(requests):
    """The requests with either of the two `originator` names made equal; any other one fails."""
    strange = [(r[1], r[2].get("originator")) for r in requests]
    strange = [s for s in strange if s[1] not in ORIGINATORS]
    assert not strange, f"originator is none of {ORIGINATORS}: {strange}"
    return [(m, p, {**h, "originator": "<either name>"}, b) for m, p, h, b in requests]


def distinct(requests):
    """Each different request once, in a fixed order."""
    found = [r for i, r in enumerate(requests) if r not in requests[:i]]
    return sorted(found, key=lambda r: r[:2])


def run_row(row, kind, tmp_path):
    """The requests `kind` (`codex` or `ragon`) sends for `row` to the fake primary, and what the fake vendor saw."""
    path = binary(kind)
    primary = FakePrimary(tmp_path / "primary-tls" if kind == "ragon" else None)
    proxy = VendorProxy()
    home = tmp_path / kind
    (home / "codex").mkdir(parents=True)
    try:
        sign_in(home, primary)
        if kind == "ragon":
            # The launcher writes the node's addresses into config.toml on a command that needs the model.
            drive_cli(path, ["debug", "models"], env_for(home, primary, proxy, True), primary)
        else:
            (home / "codex" / "config.toml").write_text(
                f'chatgpt_base_url = "{primary.url}/backend-api/"\n'
            )
        primary.seen.clear()
        row.drive(path, list(row.args), env_for(home, primary, proxy, kind == "ragon"), primary)
        time.sleep(0.3)
        return normalized(primary.requests()), list(proxy.lines)
    finally:
        primary.close()
        proxy.close()


def mark(row, parity=False):
    """Only the parity test is `xfail` for a gap: a closed row already passes "the vendor sees nothing"."""
    return pytest.param(
        row,
        id=row.ident,
        marks=[pytest.mark.xfail(reason=row.gap, strict=True)] if row.gap and parity else [],
    )


@pytest.mark.parametrize("row", [mark(r, parity=True) for r in ROWS])
def test_t11_the_primary_gets_the_request_codex_would_send_the_vendor(tmp_path, row):
    got, _ = run_row(row, "ragon", tmp_path)
    have = [r for r in got if r[0] == row.method and r[1].split("?")[0].endswith(row.path_ends)]
    assert have, (row.what, [r[:2] for r in got])
    if optional_binary("codex") is not None:
        expected, _ = run_row(row, "codex", tmp_path)
        want = [
            r for r in expected if r[0] == row.method and r[1].split("?")[0].endswith(row.path_ends)
        ]
        assert want, (row.what, "codex sent no such request", [r[:2] for r in expected])
        if row.background:
            have, want = one_name(have), one_name(want)
            sent = collections.Counter(r[1].removeprefix("/backend-api") for r in have)
            burst = {r: n for r, n in sent.items() if n > MOST_SEEN.get(r, 1) + REPEAT_MARGIN}
            assert not burst, (row.what, "sent more often than measured", burst)
            have, want = distinct(have), distinct(want)
        assert have == want, (row.what, [r[:2] for r in got])


@pytest.mark.parametrize("row", [mark(r) for r in ROWS])
def test_t11_the_vendor_host_sees_nothing(tmp_path, row):
    _, vendor = run_row(row, "ragon", tmp_path)
    assert vendor == [], (row.what, vendor)


LATE_SERVER = """#!{python}
import json, os, sys, time, urllib.request
for line in sys.stdin:
    frame = json.loads(line)
    if frame.get("id") == 2:
        print(json.dumps({{"id": 2, "result": {{}}}}), flush=True)
        time.sleep(2.5)
        try:
            urllib.request.urlopen(os.environ["FAKE_PRIMARY_URL"] + "/backend-api/wham/usage", timeout=5)
        except Exception:
            pass
        break
"""


def stand_in_server(folder, platform):
    """The stand-in `app-server` as a program `platform` can start: Windows starts no `#!` file (#2746).

    There `proc.kill()` ends only the `.cmd`'s shell; the script leaves by itself after its request.
    """
    if platform == "win32":
        script = folder / "late_app_server.py"
        script.write_text(LATE_SERVER.format(python=sys.executable))
        launcher = folder / "late-app-server.cmd"
        launcher.write_text(f'@"{sys.executable}" "{script}" %*\n')
        return launcher
    server = folder / "late-app-server"
    server.write_text(LATE_SERVER.format(python=sys.executable))
    server.chmod(0o755)
    return server


@pytest.mark.parametrize(
    "path",
    [
        "/backend-api/ps/plugins/list?scope=GLOBAL&limit=200",
        "/backend-api/ps/plugins/installed?scope=GLOBAL",
    ],
)
def test_t11_primary_serves_the_global_plugin_catalogue(path):
    primary = FakePrimary()
    try:
        connection = http.client.HTTPConnection(*primary.server.server_address, timeout=5)
        with contextlib.closing(connection) as client:
            client.request("GET", path)
            response = client.getresponse()
            assert response.status == 200
            assert json.load(response)["plugins"] == []
    finally:
        primary.close()


def test_t11_the_stand_in_app_server_is_a_file_windows_can_start(tmp_path):
    """Bug #2746: Windows starts no `#!` file (WinError 193); it gets a `.cmd` that names Python."""
    launcher = stand_in_server(tmp_path, "win32")
    assert launcher.suffix == ".cmd"
    script = tmp_path / "late_app_server.py"
    assert launcher.read_text() == f'@"{sys.executable}" "{script}" %*\n'
    assert compile(script.read_text(), str(script), "exec")


def test_t11_the_rpc_row_waits_for_its_own_request_when_the_answer_comes_first(tmp_path):
    """Bug #2504: the answer came first and the request later; the row killed the server unseen."""
    server = stand_in_server(tmp_path, sys.platform)
    row = next(r for r in ROWS if r.ident == "C6")
    primary = FakePrimary()
    try:
        env = {**os.environ, "FAKE_PRIMARY_URL": primary.url}
        row.drive(str(server), [], env, primary)
        assert [r[1] for r in primary.requests()] == ["/backend-api/wham/usage"]
    finally:
        primary.close()


@pytest.mark.parametrize("server", [FakePrimary, VendorProxy])
def test_t11_a_stand_in_server_queues_a_burst_of_connections(server):
    """Bug #2504: a client opens about 8 at once; macOS resets what the listen queue cannot hold."""
    stand_in = server()
    if server is FakePrimary:
        stand_in.server.shutdown()  # nothing accepts, so every connection has to wait in the queue
        address = stand_in.server.server_address
    else:
        address = ("127.0.0.1", stand_in.port)  # it waits for the first connection's bytes
    clients = []
    try:
        for _ in range(32):
            clients.append(socket.create_connection(address, timeout=5))
    finally:
        for client in clients:
            client.close()
        if server is FakePrimary:
            stand_in.server.server_close()
        else:
            stand_in.close()
