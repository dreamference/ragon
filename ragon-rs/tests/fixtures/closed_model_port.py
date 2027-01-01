"""Run one case of a test of a closed model port (tracker #2047) in a private home.

Beside the test runs a primary: its model port, closed unless the case opens it, whose certificate
is from the machine's own authority, and its door, which shows one of the cluster's authority, and
for the name `localhost` and its VPN name the model port's. Usage: closed_model_port.py CASE COMMAND...

The test changes the door while it runs by making a file in its home: `door-off`, and nothing
answers there any more; `intercepted`, and every name is shown the certificate of a stranger, whom
this computer's system store trusts, before the same answers; `former`, and a former primary of the
same cluster, with the certificate it still holds, answers as the primary at every name and port;
`another`, and another primary of the same cluster, `another-id` in its certificate and an authority
of its own at the model port, answers under the id written in that file, without its authority while
`no-ca` is there. Until the file `trusted` is there it counts as a former primary.

In the case `secondary` another machine runs too, `secondary.local`, under an authority of its own. It
is the only one that may be asked with a key.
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
SECONDARY = b'{"node_id":"secondary-id","primary_id":"fixture-id","node_name":"secondary","accounts":true}'
MODELS = b'{"data":[{"id":"stub","max_model_len":4096}]}'
VPN = "ragon-fixture-id.netbird.selfhosted"
PRIMARY = "ragon-primary"
PUBLIC = {"/ragon/v1/info", "/ragon/v1/ca.pem", "/ragon/v1/machine-ca.pem", "/v1/models", "/health", "/metrics",
          "/ragon-gate"}


def openssl(*args):
    subprocess.run(["openssl", *args], check=True, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE)


def authority(name):
    openssl("req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "1", "-subj", f"/CN={name}",
            "-keyout", f"{name}.key", "-out", f"{name}.pem",
            "-addext", "basicConstraints=critical,CA:TRUE")


def certificate(signer, name, *hosts, role=None):
    subject = f"/O={role}/CN={name}" if role else f"/CN={name}"
    openssl("req", "-new", "-newkey", "rsa:2048", "-nodes", "-subj", subject,
            "-keyout", f"{name}.key", "-out", f"{name}.csr")
    names = ",".join(f"DNS:{host}" for host in hosts)
    Path("extensions").write_text(f"subjectAltName={names}\nbasicConstraints=CA:FALSE\n")
    openssl("x509", "-req", "-in", f"{name}.csr", "-CA", f"{signer}.pem", "-CAkey", f"{signer}.key",
            "-CAcreateserial", "-days", "1", "-extfile", "extensions", "-out", f"{name}.pem")


def context(name):
    tls = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    tls.load_cert_chain(f"{name}.pem", f"{name}.key")
    return tls


def serve(tls, answers, asked, asked_of_former, closes=False, others=None):
    """Serves `answers` over `tls`; what it does not know is no route here.

    With `closes` it hangs up on everybody while the file `door-off` is there. `asked_of_former` gets
    what it was asked over TLS while the file `former` is there, or `another` before `trusted`; `others`
    are the answers of that other primary.
    """

    class Side(BaseHTTPRequestHandler):
        timeout = 10

        def do_GET(self):
            another = Path("another").exists()
            if Path("former").exists() or another and not Path("trusted").exists():
                asked_of_former.append((self.command, self.path, self.headers["Authorization"]))
            else:
                asked.append((self.path, self.headers["Authorization"], True))
            status, body = (others if another else answers).get(self.path, (404, b"{}"))
            if another and self.path == "/ragon/v1/info":
                body = INFO.replace(b"fixture-id", Path("another").read_bytes())
            if another and self.path == "/ragon/v1/ca.pem" and Path("no-ca").exists():
                status, body = 404, b"{}"
            self.send_response(status)
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

        def do_POST(self):
            self.rfile.read(int(self.headers["Content-Length"] or 0))
            self.do_GET()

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
    for name in ("machine", "cluster", "stranger", "secondary", "another-machine"):
        authority(name)
    certificate("machine", "model", "fixture.local", "localhost", VPN)
    # With the machine's id, as the cluster's authority names it; another member has another id.
    member = "another-id" if case == "found-other-id" else "fixture-id"
    certificate("cluster", "door", "fixture.local", "ragon.local", f"{member}.node.ragon.internal",
                role=PRIMARY if case == "former" else None)
    certificate("cluster", "former-door", "fixture.local", "ragon.local", "another-id.node.ragon.internal", role=PRIMARY)
    certificate("another-machine", "another-model", "fixture.local", "localhost")
    # Another machine that says it is this one: all it cannot have is the model port's key.
    certificate("stranger", "claimed", "fixture.local", "localhost")
    certificate("secondary", "gate", "secondary.local")

    def answers(ca):
        return {
            "/ragon/v1/info": (200, INFO),
            "/ragon/v1/ca.pem": (200, Path(ca).read_bytes()),
            "/v1/models": (200, MODELS),
            "/health": (200, b"{}"),
            "/ragon-gate": (200, b'{"gate":"ragon","state":"%s"}' % (b"closed" if case == "benchmark" else b"open")),
        }

    at_door, at_port, asked_of_former = [], [], []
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
        proof, stranger, former = context("model"), context("claimed"), context("former-door")
        other_proof = context("another-model")

        def shown(connection, name, _context):
            if Path("intercepted").exists():
                connection.context = stranger
            elif name in ("localhost", VPN):
                connection.context = other_proof if Path("another").exists() else proof
            elif Path("former").exists() or Path("another").exists():
                connection.context = former

        door.sni_callback = shown
    others = dict(answers("cluster.pem"))
    others["/ragon/v1/machine-ca.pem"] = (200, Path("another-machine.pem").read_bytes())
    model = context("model")
    if case == "another":
        def shown_at_port(connection, _name, _context):
            if Path("another").exists():
                connection.context = other_proof

        model.sni_callback = shown_at_port
    Path("no-store").mkdir()
    # Held and never listening: a connection to it is refused, and nothing else can get it.
    with socket.socket() as closed, socket.socket() as no_door:
        for held in (closed, no_door):
            held.bind(("127.0.0.1", 0))
        door_port = no_door.getsockname()[1] if case == "no-door" else serve(door, behind, at_door, asked_of_former, closes=True, others=others)
        is_open = case in ("open-again", "door-off", "both-open", "both-impostor", "found-open", "former", "another")
        # A primary may show the cluster's certificate at its model port too.
        shows = (door, answers("cluster.pem")) if case == "former" else (model, answers("machine.pem"))
        port = serve(*shows, at_port, asked_of_former, others=answers("another-machine.pem")) if is_open else closed.getsockname()[1]
        if case == "secondary":
            users = {"/ragon/v1/info": (200, SECONDARY), "/ragon/v1/users": (200, b'[{"username":"someone"}]')}
            os.environ["RAGON_TEST_GATE_PORT"] = str(serve(context("gate"), answers("secondary.pem") | users, [], []))
        own = {name: os.environ[name] for name in ("RAGON_TEST_CASE_FILE", "RAGON_TEST_GATE_PORT") if name in os.environ}
        env = dict(own, HOME=directory, CODEX_HOME=directory, PATH=os.defpath,
                   LD_PRELOAD=str(Path("network.so").resolve()), RAGON_TEST_DOOR_CASE=case,
                   RAGON_TEST_DOOR_PORT=str(door_port), RAGON_TEST_MODEL_PORT=str(port),
                   SSL_CERT_FILE=str(Path("stranger.pem").resolve()), SSL_CERT_DIR=str(Path("no-store").resolve()))
        # The replacement matrix repeatedly writes and syncs trust state on disk.
        timeout = 900 if case == "another" else 120
        subprocess.run(command, env=env, check=True, timeout=timeout)
    # Nothing but public documents is asked here and never with a key; nor without TLS, but for the
    # list of models at an open model port, which the search asks for before it knows of a gate.
    # What the former primary may be asked is who it is and its authority, before it proved anything.
    for method, path, key in asked_of_former:
        assert method == "GET" and path in ("/ragon/v1/info", "/ragon/v1/ca.pem", "/ragon/v1/machine-ca.pem") and key is None, ("former primary", method, path)
    for port, asked in (("door", at_door), ("model port", at_port)):
        for path, key, tls in asked:
            if case == "former" and tls:
                continue
            assert path in PUBLIC and key is None, (port, path, "with a key" if key else "")
            assert tls or (port, path) == ("model port", "/v1/models"), (port, path, "without TLS")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as folder:
        os.chdir(folder)
        fixture(sys.argv[1], sys.argv[2:], folder)
