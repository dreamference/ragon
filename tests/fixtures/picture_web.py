"""A web server with pictures for the gate's tests: public names that lead to this machine."""

import base64
import ssl
import subprocess
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

from dreamference.vllm_server.model_gate_claude_images import ModelGateClaudeImages as Images

PUBLIC = "93.184.215.14"
PNG = base64.b64decode(
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR4nGP4z8DwHwAFAAH/iZk9HQAAAABJRU5ErkJggg=="
)


class PictureWeb:
    """The web server. `pages` is what it has: a path's status, headers and body.

    A body that is a list goes out piece by piece as it is, a number in it being a pause.
    """

    def __init__(self):
        self.pages = {"/a.png": (200, {}, PNG)}
        self.names = {}  # a host's addresses, where they are not the public one
        self.seen = []  # the host and path of every request
        self.dialed = []  # the address, port and TLS name of every connection
        self.asked = []  # every name looked up
        self.gone = threading.Event()  # a client left before the end of its picture
        self.stopping = threading.Event()
        web = self

        class Handler(BaseHTTPRequestHandler):
            def log_message(self, message_format, *args):
                return

            def do_GET(self):
                web.seen.append((self.headers["Host"], self.path))
                status, headers, body = web.pages.get(self.path, (404, {}, b"no page"))
                self.send_response(status)
                for name, value in headers.items():
                    self.send_header(name, value)
                self.end_headers()
                try:
                    for part in body if isinstance(body, list) else [body]:
                        if isinstance(part, bytes):
                            self.wfile.write(part)
                        else:
                            web.stopping.wait(part)
                except OSError:
                    web.gone.set()

        self.server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.server.daemon_threads = True
        self.port = self.server.server_address[1]

    def start(self, monkeypatch):
        """Serves, and leads the gate here: only the name server and the last step are replaced."""
        dial = Images.dial

        async def resolve(cls, host, port):
            self.asked.append(host)
            return self.names.get(host, [PUBLIC])

        async def here(cls, address, port, name):
            self.dialed.append((address, port, name))
            return await dial("127.0.0.1", self.port, name)

        monkeypatch.setattr(Images, "resolve", classmethod(resolve))
        monkeypatch.setattr(Images, "dial", classmethod(here))
        threading.Thread(target=self.server.serve_forever, daemon=True).start()
        return self

    def certify(self, folder, name):
        """Serves over TLS with a certificate for `name`; its authority's file."""
        key, certificate = folder / "web.key", folder / "web.pem"
        # LibreSSL 2.8.3 refuses the curve as a `-pkeyopt`, so the key has a step of its own.
        curve = "openssl ecparam -name prime256v1 -param_enc named_curve -genkey -noout"
        subprocess.run([*curve.split(), "-out", key], check=True, capture_output=True)
        made = "openssl req -x509 -new -sha256 -days 2"
        config = folder / "web.cnf"
        config.write_text(
            "[req]\ndistinguished_name = name\nx509_extensions = leaf\n[name]\n[leaf]\n"
            f"subjectAltName = DNS:{name}\n",
            encoding="utf-8",
        )
        named = ["-subj", f"/CN={name}", "-config", config]
        subprocess.run(
            [*made.split(), "-key", key, "-out", certificate, *named],
            check=True,
            capture_output=True,
        )
        context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        context.load_cert_chain(certificate, key)
        self.server.socket = context.wrap_socket(self.server.socket, server_side=True)
        return certificate

    def stop(self):
        self.stopping.set()
        self.server.shutdown()
        self.server.server_close()


async def level_off(target, bearer=None):
    """`ModelGateAuth.fetch` for a gate without an accounts service: the air gap is off."""
    return 200, {"level": "off"}
