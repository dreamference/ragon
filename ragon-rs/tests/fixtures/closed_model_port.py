"""Run one case of a test of a closed model port (tracker #2047) in a private home.

Beside the test runs a primary: its model port, closed unless the case opens it, whose certificate
is from the machine's own authority, and its door, which shows one of the cluster's authority, and
for the name `localhost` and its VPN name the model port's. Usage: closed_model_port.py CASE COMMAND...

The test changes the door while it runs by making a file in its home: `door-off`, and nothing
answers there any more; `intercepted`, and every name is shown the certificate of a stranger, whom
this computer's system store trusts, before the same answers.
"""

import http.client
import os
import socket
import ssl
import subprocess
import sys
import tempfile
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

INFO = b'{"node_id":"fixture-id","primary_id":"fixture-id","node_name":"fixture","accounts":true}'
MODELS = b'{"data":[{"id":"stub","max_model_len":4096}]}'
VPN = "ragon-fixture-id.netbird.selfhosted"
PUBLIC = {"/ragon/v1/info", "/ragon/v1/ca.pem", "/ragon/v1/machine-ca.pem", "/v1/models", "/health", "/metrics",
          "/ragon-gate"}


def openssl(*args):
    subprocess.run(["openssl", *args], check=True, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE)


def authority(name):
    openssl("req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "1", "-subj", f"/CN={name}",
            "-keyout", f"{name}.key", "-out", f"{name}.pem",
            "-addext", "basicConstraints=critical,CA:TRUE")


def certificate(signer, name, *hosts):
    openssl("req", "-new", "-newkey", "rsa:2048", "-nodes", "-subj", f"/CN={name}",
            "-keyout", f"{name}.key", "-out", f"{name}.csr")
    names = ",".join(f"DNS:{host}" for host in hosts)
    Path("extensions").write_text(f"subjectAltName={names}\nbasicConstraints=CA:FALSE\n")
    openssl("x509", "-req", "-in", f"{name}.csr", "-CA", f"{signer}.pem", "-CAkey", f"{signer}.key",
            "-CAcreateserial", "-days", "1", "-extfile", "extensions", "-out", f"{name}.pem")


def context(name):
    tls = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    tls.load_cert_chain(f"{name}.pem", f"{name}.key")
    return tls


def serve(tls, answers, asked, closes=False):
    """Serves `answers` over `tls`; what it does not know is no route here.

    With `closes` it hangs up on everybody while the file `door-off` is there.
    """

    class Side(BaseHTTPRequestHandler):
        timeout = 10

        def do_GET(self):
            asked.append((self.path, self.headers["Authorization"], True))
            status, body = answers.get(self.path, (404, b"{}"))
            self.send_response(status)
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

        def log_message(self, *args):
            pass

    class Server(ThreadingHTTPServer):
        def finish_request(self, request, client_address):
            if closes and Path("door-off").exists():
                return
            # A request that is not TLS ends here without an answer, on record.
            if request.recv(1, socket.MSG_PEEK) not in (b"\x16", b""):
                with request.makefile("rb") as sent:
                    path = sent.readline().split()[1].decode()
                    asked.append((path, http.client.parse_headers(sent)["Authorization"], False))
                return
            try:
                request = tls.wrap_socket(request, server_side=True)
            except (ssl.SSLError, OSError):
                return
            super().finish_request(request, client_address)

        def handle_error(self, *args):
            pass

    server = Server(("127.0.0.1", 0), Side)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    return server.server_port


def fixture(case, command, directory):
    shim = Path(__file__).with_suffix(".c")
    subprocess.run(["cc", "-shared", "-fPIC", shim, "-ldl", "-o", "network.so"], check=True)
    for name in ("machine", "cluster", "stranger"):
        authority(name)
    certificate("machine", "model", "fixture.local", "localhost", VPN)
    # With the machine's id, as the cluster's authority names it; another member has another id.
    member = "another-id" if case == "found-other-id" else "fixture-id"
    certificate("cluster", "door", "fixture.local", "ragon.local", f"{member}.node.ragon.internal")
    # Another machine that says it is this one: all it cannot have is the model port's key.
    certificate("stranger", "claimed", "fixture.local", "localhost")

    def answers(ca):
        return {
            "/ragon/v1/info": (200, INFO),
            "/ragon/v1/ca.pem": (200, Path(ca).read_bytes()),
            "/v1/models": (200, MODELS),
            "/health": (200, b"{}"),
            "/ragon-gate": (200, b'{"gate":"ragon","state":"%s"}' % (b"closed" if case == "benchmark" else b"open")),
        }

    at_door, at_port = [], []
    behind = {
        "stopped": dict.fromkeys(PUBLIC - {"/ragon/v1/ca.pem"}, (503, b'{"error":{"code":"model_down"}}')),
        "another-server": {},
        "impostor": answers("stranger.pem"),
        "both-impostor": answers("stranger.pem"),
    }.get(case, answers("cluster.pem"))
    if case == "pool":
        # What ragon-serve itself says, through the door (tracker #2483).
        behind["/health"] = (200, b"ok")
        behind["/metrics"] = (200, b"ragon:sessions 5\n")
    if case not in ("impostor", "both-impostor", "stopped", "another-server"):
        given = "stranger.pem" if case == "found-forged" else "machine.pem"
        behind["/ragon/v1/machine-ca.pem"] = (200, Path(given).read_bytes())
    if case in ("impostor", "both-impostor"):
        door = context("claimed")
    else:
        door = context("door")
        proof, stranger = context("model"), context("claimed")

        def shown(connection, name, _context):
            if Path("intercepted").exists():
                connection.context = stranger
            elif name in ("localhost", VPN):
                connection.context = proof

        door.sni_callback = shown
    Path("no-store").mkdir()
    # Held and never listening: a connection to it is refused, and nothing else can get it.
    with socket.socket() as closed, socket.socket() as no_door:
        for held in (closed, no_door):
            held.bind(("127.0.0.1", 0))
        door_port = no_door.getsockname()[1] if case == "no-door" else serve(door, behind, at_door, closes=True)
        is_open = case in ("open-again", "door-off", "both-open", "both-impostor", "found-open")
        port = serve(context("model"), answers("machine.pem"), at_port) if is_open else closed.getsockname()[1]
        own = {name: os.environ[name] for name in ("RAGON_TEST_CASE_FILE",) if name in os.environ}
        env = dict(own, HOME=directory, CODEX_HOME=directory, PATH=os.defpath,
                   LD_PRELOAD=str(Path("network.so").resolve()), RAGON_TEST_DOOR_CASE=case,
                   RAGON_TEST_DOOR_PORT=str(door_port), RAGON_TEST_MODEL_PORT=str(port),
                   SSL_CERT_FILE=str(Path("stranger.pem").resolve()), SSL_CERT_DIR=str(Path("no-store").resolve()))
        subprocess.run(command, env=env, check=True, timeout=120)
    # Nothing but public documents is asked here and never with a key; nor without TLS, but for the
    # list of models at an open model port, which the search asks for before it knows of a gate.
    for port, asked in (("door", at_door), ("model port", at_port)):
        for path, key, tls in asked:
            assert path in PUBLIC and key is None, (port, path, "with a key" if key else "")
            assert tls or (port, path) == ("model port", "/v1/models"), (port, path, "without TLS")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as folder:
        os.chdir(folder)
        fixture(sys.argv[1], sys.argv[2:], folder)
