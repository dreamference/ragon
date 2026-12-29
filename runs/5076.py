"""The cases of runs/5076.sh and runs/5076.ps1: a client holds one sign-in, for one primary.

Usage: 5076.py RAGON EVIDENCE_DIR [CASE...]

Stand-in primaries run on loopback over TLS, each under an authority of its own, and record every
request whole. Each case has its own throwaway home and its own stand-ins, so the cases run side by
side. Only the standard library is used: a clean guest has nothing else, not even openssl.

A case prints `ok` or `FAIL` with its first failing check. The cases named `harness: ...` hold on
every build: when one of them fails, the machine or this file is at fault and not the product.
"""

import base64
import hashlib
import json
import os
import re
import secrets
import socket
import ssl
import struct
import subprocess
import sys
import tempfile
import threading
import time
from concurrent.futures import ThreadPoolExecutor
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

WINDOWS = os.name == "nt"
# What the command line and the files are called.
PRIMARY_FLAG = "--primary"
REPLACE_FLAG = "--replace"
FINGERPRINT_FLAG = "--fingerprint"
FINGERPRINT_ENV = "RAGON_CLUSTER_FINGERPRINT"
KEY_ENV = "RAGON_API_KEY"
CREDENTIAL_FILE = "auth.json"
RECORD_FILE = "primary.json"
LIMIT_S = 40


# A certificate authority in the standard library: ECDSA over P-256, in DER.
P = 2**256 - 2**224 + 2**192 + 2**96 - 1
N = 0xFFFFFFFF00000000FFFFFFFFFFFFFFFFBCE6FAADA7179E84F3B9CAC2FC632551
G = (
    0x6B17D1F2E12C4247F8BCE6E563A440F277037D812DEB33A0F4A13945D898C296,
    0x4FE342E2FE1A7F9B8EE7EB4A7C0F9E162BCE33576B315ECECBB6406837BF51F5,
)


def add(a, b):
    if a is None or b is None:
        return a or b
    if a[0] == b[0] and (a[1] + b[1]) % P == 0:
        return None
    if a == b:
        slope = (3 * a[0] * a[0] - 3) * pow(2 * a[1], -1, P)
    else:
        slope = (b[1] - a[1]) * pow(b[0] - a[0], -1, P)
    x = (slope * slope - a[0] - b[0]) % P
    return x, (slope * (a[0] - x) - a[1]) % P


def times(k, point):
    total = None
    while k:
        if k & 1:
            total = add(total, point)
        point, k = add(point, point), k >> 1
    return total


def der(tag, *parts):
    body = b"".join(parts)
    size = len(body)
    if size < 128:
        return bytes([tag, size]) + body
    length = size.to_bytes((size.bit_length() + 7) // 8, "big")
    return bytes([tag, 128 | len(length)]) + length + body


def number(value):
    return der(2, value.to_bytes(value.bit_length() // 8 + 1, "big"))


def oid(text):
    first, second, *rest = map(int, text.split("."))
    out = bytes([first * 40 + second])
    for part in rest:
        piece = [part & 127]
        while part := part >> 7:
            piece.append(128 | part & 127)
        out += bytes(reversed(piece))
    return der(6, out)


def pem(kind, data):
    text = base64.encodebytes(data).decode().replace("\n", "")
    lines = "\n".join(text[i : i + 64] for i in range(0, len(text), 64))
    return f"-----BEGIN {kind}-----\n{lines}\n-----END {kind}-----\n"


class Key:
    def __init__(self):
        self.secret = secrets.randbelow(N - 1) + 1
        x, y = times(self.secret, G)
        self.point = b"\4" + x.to_bytes(32, "big") + y.to_bytes(32, "big")
        self.info = der(
            0x30,
            der(0x30, oid("1.2.840.10045.2.1"), oid("1.2.840.10045.3.1.7")),
            der(3, b"\0", self.point),
        )

    def sign(self, data):
        digest = int.from_bytes(hashlib.sha256(data).digest(), "big")
        while True:
            k = secrets.randbelow(N - 1) + 1
            r = times(k, G)[0] % N
            s = pow(k, -1, N) * (digest + r * self.secret) % N
            if r and s:
                return der(0x30, number(r), number(s))

    def pem(self):
        curve = der(0xA0, oid("1.2.840.10045.3.1.7"))
        inner = der(0x30, number(1), der(4, self.secret.to_bytes(32, "big")), curve)
        return pem("EC PRIVATE KEY", inner)


def name_of(text):
    return der(0x30, der(0x31, der(0x30, oid("2.5.4.3"), der(12, text.encode()))))


def certificate(subject, key, issuer, issuer_key, *extensions):
    ecdsa_sha256 = der(0x30, oid("1.2.840.10045.4.3.2"))

    def moment(offset):
        return der(0x17, time.strftime("%y%m%d%H%M%SZ", time.gmtime(time.time() + offset)).encode())

    body = der(
        0x30,
        der(0xA0, number(2)),
        number(secrets.randbits(120) | 1 << 119),
        ecdsa_sha256,
        name_of(issuer),
        der(0x30, moment(-86400), moment(5 * 86400)),
        name_of(subject),
        key.info,
        der(0xA3, der(0x30, *extensions)),
    )
    return der(0x30, body, ecdsa_sha256, der(3, b"\0", issuer_key.sign(body)))


def extension(number_, value, critical=False):
    flag = der(1, b"\xff") if critical else b""
    return der(0x30, oid(number_), flag, der(4, value))


class Authority:
    """An authority, and a server's TLS side under it."""

    def __init__(self, folder, name, *hosts):
        key, leaf = Key(), Key()
        is_ca = extension("2.5.29.19", der(0x30, der(1, b"\xff")), critical=True)
        signs = extension("2.5.29.15", der(3, b"\1\6"), critical=True)
        root = certificate(name, key, name, key, is_ca, signs)
        names = [der(0x82, host.encode()) for host in hosts] + [der(0x87, bytes([127, 0, 0, 1]))]
        server = certificate(
            hosts[0],
            leaf,
            name,
            key,
            extension("2.5.29.19", der(0x30)),
            extension("2.5.29.17", der(0x30, *names)),
            extension("2.5.29.37", der(0x30, oid("1.3.6.1.5.5.7.3.1"))),
        )
        self.pem = pem("CERTIFICATE", root)
        digest = hashlib.sha256(root).hexdigest().upper()
        self.fingerprint = "-".join(digest[i : i + 4] for i in range(0, 20, 4))
        file = Path(folder, f"server-{secrets.token_hex(4)}.pem")
        file.write_text(leaf.pem() + pem("CERTIFICATE", server))
        self.tls = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        self.tls.load_cert_chain(file)
        file.unlink()


def encoded(value):
    return base64.urlsafe_b64encode(json.dumps(value).encode()).decode().rstrip("=")


class Gate:
    """A stand-in primary. Its secrets are its own, so each can be searched for in any record."""

    def __init__(  # noqa: PLR0913 - one for each way a primary can differ
        self,
        folder,
        primary,
        host="localhost",
        tls=True,
        node=None,
        follows=None,
        on="",
        claim=None,
        accounts=True,
        authority=None,
    ):
        self.folder, self.primary, self.host = folder, primary, host
        self.node, self.follows = node or primary, follows
        mark = secrets.token_hex(6)
        self.password = f"password-{primary}-{mark}"
        self.access, self.refresh = f"access-{primary}-{mark}", f"refresh-{primary}-{mark}"
        self.key = f"sk-ragon-{primary}{mark}"
        account = {
            "chatgpt_plan_type": "user",
            "chatgpt_account_id": f"uid-{primary}",
            "chatgpt_user_id": f"uid-{primary}",
        }
        claims = {
            "sub": f"uid-{primary}",
            "preferred_username": "ann",
            "email": "ann@example.com",
            "exp": int(time.time()) + 86400,
            "https://ragon.dev/auth": {"org": claim or primary},
            "https://api.openai.com/auth": account,
        }
        self.signature = f"signature{mark}"
        self.id_token = f"{encoded({'alg': 'none'})}.{encoded(claims)}.{self.signature}"
        self.seen, self.lock = [], threading.Lock()
        # A stale session is refused until it is renewed.
        self.stale, self.unread = False, []
        # Whether the port answers without TLS too, and what came in that way.
        self.either, self.open = False, []
        self.authority = authority or Authority(folder, f"Authority of {primary}", "localhost")
        self.tls, self.accounts = tls, accounts
        gate = self

        class Side(BaseHTTPRequestHandler):
            protocol_version = "HTTP/1.1"
            timeout = 15

            def reply(self, status, body, kind="application/json"):
                data = body if isinstance(body, bytes) else json.dumps(body).encode()
                self.send_response(status)
                self.send_header("Content-Type", kind)
                self.send_header("Content-Length", str(len(data)))
                self.send_header("Connection", "close")
                self.end_headers()
                self.close_connection = True
                if self.command != "HEAD":
                    self.wfile.write(data)

            def take(self):
                body = self.rfile.read(int(self.headers.get("Content-Length") or 0))
                if self.headers.get("Transfer-Encoding") or self.headers.get("Content-Encoding"):
                    gate.unread.append(f"{self.command} {self.path}")
                with gate.lock:
                    gate.seen.append((f"{self.command} {self.path}", str(self.headers), body))
                    if not isinstance(self.connection, ssl.SSLSocket):
                        gate.open.append(gate.seen[-1])
                gate.answer(self, self.path.split("?")[0], body)

            do_GET = do_POST = do_DELETE = do_PUT = do_PATCH = do_HEAD = take

            def log_message(self, *args):
                pass

        class Server(ThreadingHTTPServer):
            daemon_threads = True

            def finish_request(self, request, client_address):
                if gate.tls:
                    request.settimeout(15)
                    try:
                        # 0x16 opens a TLS greeting; no request without TLS starts with it.
                        if gate.either and request.recv(1, socket.MSG_PEEK) != b"\x16":
                            return super().finish_request(request, client_address)
                        request = gate.authority.tls.wrap_socket(request, server_side=True)
                    except (ssl.SSLError, OSError):
                        return
                super().finish_request(request, client_address)

            def handle_error(self, *args):
                pass

        self.kind, self.on = (Server, Side), on or "127.0.0.1"
        self.serve(0)
        self.address = f"{'https' if tls else 'http'}://{host}:{self.server.server_port}"

    def serve(self, port):
        server, side = self.kind
        self.server = server((self.on, port), side)
        threading.Thread(target=self.server.serve_forever, daemon=True).start()

    def answer(self, side, path, body):
        tokens = {
            "id_token": self.id_token,
            "access_token": self.access,
            "refresh_token": self.refresh,
            "expires_in": 3600,
            "token_type": "Bearer",
        }
        given = side.headers.get("Authorization") or ""
        session = given == f"Bearer {self.access}"
        known = (session and not self.stale) or given == f"Bearer {self.key}"
        if path == "/ragon/v1/info":
            info = {
                "node_id": self.node,
                "node_name": f"box-{self.node}",
                "primary_id": self.primary,
                "primary_name": f"cluster-{self.primary}",
                "accounts": self.accounts,
            }
            # Always said: a machine that names another primary and leaves it out reads as a follower.
            side.reply(200, info | {"follows": self.follows})
        elif path in ("/ragon/v1/ca.pem", "/ragon/v1/machine-ca.pem") and self.tls:
            side.reply(200, self.authority.pem.encode(), "application/x-pem-file")
        elif path == "/ragon/v1/setup":
            side.reply(200, {"setup": False, "local": True, "password_login": True})
        elif path == "/oauth/token":
            right = self.password.encode() in body or self.refresh.encode() in body
            if self.stale and right:
                self.stale, self.access = False, f"{self.access}-renewed"
                tokens["access_token"] = self.access
            side.reply(*((200, tokens) if right else (401, {"error": "invalid_grant"})))
        elif path == "/oauth/revoke":
            side.reply(200, {})
        elif path in ("/health", "/ragon-gate"):
            side.reply(200, {"gate": "ragon", "state": "open"})
        elif path == "/v1/models":
            side.reply(200, {"object": "list", "data": [{"id": "stub", "max_model_len": 65536}]})
        elif (session and self.stale) or (path.startswith("/ragon/v1/users/me") and not known):
            side.reply(401, {"error": "invalid_token"})
        elif path == "/ragon/v1/users/me/sessions":
            side.reply(200, {"sessions": []})
        elif path == "/ragon/v1/users/me":
            side.reply(200, {"username": "ann", "role": "user"})
        elif path == "/v1/responses" and side.command == "POST":
            message = {
                "type": "message",
                "role": "assistant",
                "id": "m",
                "content": [{"type": "output_text", "text": "stand-in answer"}],
            }
            usage = {
                "input_tokens": 1,
                "input_tokens_details": None,
                "output_tokens": 1,
                "output_tokens_details": None,
                "total_tokens": 2,
            }
            events = [
                {"type": "response.created", "response": {"id": "r"}},
                {"type": "response.output_item.done", "item": message},
                {"type": "response.completed", "response": {"id": "r", "usage": usage}},
            ]
            stream = "".join(f"event: {e['type']}\ndata: {json.dumps(e)}\n\n" for e in events)
            side.reply(200, stream.encode(), "text/event-stream")
        else:
            side.reply(404, {})

    def change_authority(self):
        """Another machine takes the address: the same id, and an authority of its own."""
        before = self.authority
        self.authority = Authority(self.folder, f"Authority of {self.primary}", "localhost")
        return before

    def account_secrets(self):
        return [self.access, self.refresh, self.signature]

    def requests(self):
        with self.lock:
            return list(self.seen)

    def received(self, *values, among=None):
        """Which of `values` came in, in a request line, a header or a body, plain or as base64."""
        check(not self.unread, f"a body in a form that is not searched: {self.unread[:1]}")
        whole = "\n".join(
            f"{line}\n{head}\n{body.decode('utf-8', 'replace')}"
            for line, head, body in (self.requests() if among is None else among)
        )
        for word in re.findall(r"[A-Za-z0-9+/_-]{24,}", whole):
            for shift in range(4):
                part = word[shift:]
                part = part[: len(part) - (len(part) % 4 == 1)].replace("-", "+").replace("_", "/")
                part += "=" * (-len(part) % 4)
                whole += "\n" + base64.b64decode(part).decode("latin-1")
        return [value for value in values if value in whole]

    def asked(self, start):
        return [line for line, _, _ in self.requests() if line.startswith(start)]


class Announcer:
    """Announces a cluster as the local network would. Its packets never leave this machine."""

    group, service = ("224.0.0.251", 5353), "_ragon-node._tcp.local"

    def __init__(self, gate, name):
        with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as probe:
            # No packet is sent: this only says which address the machine has.
            probe.connect(("192.0.2.1", 9))
            self.here = probe.getsockname()[0]
        port, instance, host = gate.server.server_port, f"{name}.{self.service}", f"{name}.local"
        texts = [
            "proto=1",
            f"node={gate.node}",
            "version=0.9.12",
            "state=ready",
            "main=1",
            "auth=primary",
        ]
        records = [
            (self.service, 12, 1, self.name(instance)),
            (instance, 33, 0x8001, struct.pack(">HHH", 0, 0, port) + self.name(host)),
            (instance, 16, 0x8001, b"".join(bytes([len(t)]) + t.encode() for t in texts)),
            (host, 1, 0x8001, socket.inet_aton(self.here)),
        ]
        self.packet = struct.pack(">6H", 0, 0x8400, 0, len(records), 0, 0) + b"".join(
            self.name(owner) + struct.pack(">HHIH", kind, group, 120, len(data)) + data
            for owner, kind, group, data in records
        )
        self.over = threading.Event()
        threading.Thread(target=self.announce, daemon=True).start()

    @staticmethod
    def name(text):
        return b"".join(bytes([len(part)]) + part.encode() for part in text.split(".")) + b"\0"

    def announce(self):
        with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as out:
            out.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
            if hasattr(socket, "SO_REUSEPORT"):
                out.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEPORT, 1)
            out.bind(("", self.group[1]))
            out.setsockopt(socket.IPPROTO_IP, socket.IP_MULTICAST_TTL, 0)
            out.setsockopt(socket.IPPROTO_IP, socket.IP_MULTICAST_LOOP, 1)
            out.setsockopt(socket.IPPROTO_IP, socket.IP_MULTICAST_IF, socket.inet_aton(self.here))
            while not self.over.wait(0.3):
                out.sendto(self.packet, self.group)


class Failed(Exception):
    pass


def check(condition, text):
    if not condition:
        raise Failed(text)


class Client:
    """The installed `ragon` in a throwaway home of its own."""

    def __init__(self, ragon, folder, log):
        self.ragon, self.log = ragon, log
        self.home = Path(folder, "home")
        self.codex = self.home / ".ragon"
        self.codex.mkdir(parents=True, mode=0o700)
        drop = ("RAGON", "CODEX", "DREAMFERENCE", "OPENAI", "RUN_", "SSL_CERT", "XDG_")
        self.base = {k: v for k, v in os.environ.items() if not k.upper().startswith(drop)}
        self.base |= {
            "HOME": str(self.home),
            "USERPROFILE": str(self.home),
            "APPDATA": str(self.home / "AppData" / "Roaming"),
            "LOCALAPPDATA": str(self.home / "AppData" / "Local"),
            "CODEX_HOME": str(self.codex),
            "NO_COLOR": "1",
            "TERM": "xterm",
        }

    def environment(self, gate, extra):
        return self.base | {"DREAMFERENCE_VLLM_HOST": gate.address} | extra

    def note(self, gate, args, code, out):
        self.log.append(f"$ ragon {' '.join(args)}   [{gate.address}] -> {code}\n{out[-1500:]}")

    def run(self, gate, *args, typed="", limit=LIMIT_S, **extra):
        """Exit code (None when it had to be ended) and output, with no terminal."""
        command = [self.ragon, *args]
        with tempfile.TemporaryFile() as out:
            ran = subprocess.Popen(
                command,
                stdin=subprocess.PIPE,
                stdout=out,
                stderr=subprocess.STDOUT,
                env=self.environment(gate, extra),
                cwd=self.home,
            )
            try:
                ran.communicate(typed.encode(), timeout=limit)
            except subprocess.TimeoutExpired:
                ran.kill()
                ran.wait()
                ran.returncode = None
            out.seek(0)
            text = out.read().decode("utf-8", "replace")
        self.note(gate, args, ran.returncode, text)
        check("panicked at" not in text, f"`ragon {args[0]}` crashed")
        return ran.returncode, text

    def at_terminal(self, gate, answers, *args, limit=LIMIT_S):
        """Runs at a terminal and answers each time it waits: `answers(what is shown) -> text`."""
        import pty
        import select

        pid, terminal = pty.fork()
        if pid == 0:
            os.chdir(self.home)
            os.execve(self.ragon, [self.ragon, *args], self.environment(gate, {}))
        shown, new, end = "", "", time.monotonic() + limit
        code = None
        while time.monotonic() < end:
            if select.select([terminal], [], [], 1.0)[0]:
                try:
                    data = os.read(terminal, 65536)
                except OSError:
                    data = b""
                if not data:
                    code = os.waitstatus_to_exitcode(os.waitpid(pid, 0)[1])
                    break
                new += data.decode("utf-8", "replace")
            elif new.strip():
                # It has been quiet for a second with something on the screen: it waits.
                reply = answers(new)
                shown, new = shown + new, ""
                os.write(terminal, (reply + "\n").encode())
        else:
            os.kill(pid, 9)
            os.waitpid(pid, 0)
        os.close(terminal)
        shown += new
        self.note(gate, args, code, shown)
        return code, shown

    def login(self, gate, *flags, password=None, old_build=False):
        command = ["login", "--username", "ann", "--password-stdin", *flags]
        code, out = self.run(gate, *command, typed=(password or gate.password) + "\n")
        check(old_build or "unknown argument" not in out, f"this build does not know {flags[:1]}")
        return code, out

    def sign_in(self, gate, *flags):
        """Signs in as a set-up step. A build without the flags signs in without them."""
        code, out = self.login(
            gate, FINGERPRINT_FLAG, gate.authority.fingerprint, *flags, old_build=True
        )
        if code and "unknown argument" in out:
            code, out = self.login(gate)
        check(code == 0, f"set-up: the sign-in at {gate.primary} ended with {code}")
        check(gate.access in self.files(), f"set-up: no sign-in of {gate.primary} is stored")

    def store_key(self, gate, *flags):
        command = ["login", "--with-api-key"]
        given = [FINGERPRINT_FLAG, gate.authority.fingerprint, *flags]
        code, out = self.run(gate, *command, *given, typed=gate.key + "\n")
        if code and re.search("unknown argument|unexpected argument", out):
            code, out = self.run(gate, *command, typed=gate.key + "\n")
        return code

    def file(self, name):
        path = self.codex / name
        return path.read_bytes() if path.is_file() else None

    def store(self):
        return self.file(CREDENTIAL_FILE), self.file(RECORD_FILE)

    def files(self):
        """The text of the credential file and of the record beside it."""
        return "\n".join((data or b"").decode("utf-8", "replace") for data in self.store())

    def credential(self):
        return json.loads(self.file(CREDENTIAL_FILE) or b"{}")


def none_of(client_or_gate, values, text):
    found = client_or_gate.received(*values)
    check(not found, f"{text}: {len(found)} of {len(values)} credentials arrived")


def is_plain(credential, gate):
    """One account in the form upstream writes it."""
    check(not {"version", "entries", "active", "unowned"} & set(credential), "not the plain file")
    tokens = credential.get("tokens") or {}
    check(tokens.get("access_token") == gate.access, f"the account of {gate.primary} is not stored")
    check(not credential.get("OPENAI_API_KEY"), "a key is stored beside the account")


def is_private(path):
    if WINDOWS:
        shown = subprocess.run(["icacls", path], capture_output=True, text=True, check=True).stdout
        everyone = r"Everyone|\\Users:|Authenticated Users|INTERACTIVE"
        check(not re.search(everyone, shown), f"others can read {path.name}")
    else:
        check(path.stat().st_mode & 0o077 == 0, f"others can read {path.name}")


class Cases:
    def __init__(self, ragon, folder, log):
        self.folder, self.log = folder, log
        self.client = Client(ragon, folder, log)

    def gate(self, primary, **more):
        return Gate(self.folder, primary, **more)

    def harness_certificates(self):
        """harness: a stand-in proves its authority, and only its own"""
        import urllib.request

        one, two = self.gate("alpha"), self.gate("beta", host="127.0.0.1")
        for gate in (one, two):
            own = ssl.create_default_context(cadata=gate.authority.pem)
            with urllib.request.urlopen(f"{gate.address}/ragon/v1/info", context=own) as reply:
                check(json.load(reply)["primary_id"] == gate.primary, "another info document")
        try:
            other = ssl.create_default_context(cadata=two.authority.pem)
            urllib.request.urlopen(f"{one.address}/ragon/v1/info", context=other).close()
        except OSError:
            pass
        else:
            raise Failed("the authority of another stand-in was accepted")
        # The search of a record finds what is there, so that "nothing arrived" says something.
        basic = base64.b64encode(f"x:{one.key}".encode()).decode()
        ask = urllib.request.Request(
            f"{one.address}/health",
            headers={"Authorization": f"Basic {basic}", "X-Other": one.access},
        )
        own = ssl.create_default_context(cadata=one.authority.pem)
        urllib.request.urlopen(ask, context=own).close()
        check(one.received(one.key, one.access) == [one.key, one.access], "the search is blind")

    def harness_sign_in(self):
        """harness: ragon signs in at a stand-in over TLS and uses the session there"""
        gate = self.gate("alpha")
        self.client.sign_in(gate)
        code, _ = self.client.run(gate, "sessions")
        check(code == 0 and gate.received(gate.access), "the session was not used at its primary")

    def harness_run(self):
        """harness: an unattended run gets its answer from a stand-in"""
        gate = self.gate("alpha")
        self.client.sign_in(gate)
        self.exec(gate)

    def exec(self, gate, expected=True, **extra):
        command = ["exec", "--skip-git-repo-check", "say hello"]
        # A refusal may wait for the primary first; what is checked then is what was sent.
        code, out = self.client.run(gate, *command, limit=LIMIT_S if expected else 20, **extra)
        if expected:
            check(code == 0 and "stand-in answer" in out, f"the run ended with {code}, no answer")
        return code

    def fresh_sign_in(self):
        """a first sign-in needs the fingerprint and stores one plain, private sign-in"""
        client, gate = self.client, self.gate("alpha")
        for flags, what in (
            ([], "no fingerprint"),
            ([FINGERPRINT_FLAG, "0000-" * 4 + "0000"], "a wrong one"),
        ):
            code, _ = client.login(gate, *flags)
            check(gate.requests(), "the stand-in was never asked")
            check(code != 0, f"signed in with {what}")
            none_of(gate, [gate.password], f"with {what}")
            check(client.file(CREDENTIAL_FILE) is None, f"a sign-in is stored after {what}")
        code, _ = client.login(gate, FINGERPRINT_FLAG, gate.authority.fingerprint)
        check(code == 0, f"the sign-in with the right fingerprint ended with {code}")
        is_plain(client.credential(), gate)
        record = (client.file(RECORD_FILE) or b"").decode()
        check(gate.primary in record, "the record does not name the primary")
        stored = [gate.password, *gate.account_secrets()]
        check(not [value for value in stored if value in record], "the record holds a secret")
        is_private(client.codex / CREDENTIAL_FILE)
        is_private(client.codex / RECORD_FILE)
        code, out = client.run(gate, "login", "status")
        check(code == 0 and "ann" in out, "status does not show the sign-in")

    def confirmed_at_terminal(self):
        """at a terminal the fingerprint is shown and confirmed once"""
        client, gate = self.client, self.gate("alpha")
        command = ["login", "--username", "ann"]
        code, shown = client.at_terminal(gate, lambda _: "n", *command)
        check(gate.authority.fingerprint in shown, "the fingerprint is not shown")
        check(code != 0 and client.file(CREDENTIAL_FILE) is None, "a no signs in")

        def yes(new):
            return gate.password if "assword" in new else "y"

        code, shown = client.at_terminal(gate, yes, *command)
        check(code == 0, f"the confirmed sign-in ended with {code}")
        check(shown.count(gate.authority.fingerprint) == 1, "the fingerprint is not shown once")
        is_plain(client.credential(), gate)
        code, shown = client.at_terminal(gate, yes, "login", "status")
        check(code == 0 and "[y/" not in shown, "a confirmed primary is asked about again")

    def replace(self):
        """another primary replaces the sign-in only with --replace, and only when it succeeds"""
        client, old, new = self.client, self.gate("alpha"), self.gate("beta", host="127.0.0.1")
        client.sign_in(old)
        before, trust = client.store(), [FINGERPRINT_FLAG, new.authority.fingerprint]
        code, _ = client.login(new, *trust)
        check(new.requests(), "the new primary was never asked")
        check(code != 0, "replaced without the flag")
        check(client.store() == before, "a refused replace changed the stored sign-in")
        none_of(new, [new.password], "without the flag")
        code, _ = client.login(new, *trust, REPLACE_FLAG, password="wrong")
        check(code != 0, "signed in with a wrong password")
        check(client.store() == before, "a failed sign-in took the old one away")
        code, _ = client.login(new, *trust, REPLACE_FLAG)
        check(code == 0, f"the replace ended with {code}")
        is_plain(client.credential(), new)
        left = [value for value in old.account_secrets() if value in client.files()]
        check(not left, "something of the old sign-in is still stored")
        check(
            new.primary in (client.file(RECORD_FILE) or b"").decode(), "the record is the old one"
        )
        code, _ = client.run(new, "sessions")
        check(code == 0 and new.received(new.access), "the new session is not used")
        count = len(old.requests())
        client.run(old, "sessions")
        check(len(old.requests()) > count, "the old primary was never asked again")
        none_of(old, new.account_secrets(), "at the old primary")
        none_of(new, old.account_secrets(), "at the new primary")

    def replace_by_name(self):
        """`login --primary` names the primary to sign in at"""
        client, old, new = self.client, self.gate("alpha"), self.gate("beta", host="127.0.0.1")
        client.sign_in(old)
        trust = [FINGERPRINT_FLAG, new.authority.fingerprint, REPLACE_FLAG]
        # The environment still names the old one: the flag decides.
        command = [
            "login",
            PRIMARY_FLAG,
            new.address,
            "--username",
            "ann",
            "--password-stdin",
            *trust,
        ]
        code, _ = client.run(old, *command, typed=new.password + "\n")
        check(code == 0, f"the sign-in at a named primary ended with {code}")
        is_plain(client.credential(), new)
        none_of(old, [new.password, *new.account_secrets()], "at the old primary")

    def replace_at_terminal(self):
        """at a terminal a replace says what it replaces, and a no keeps it"""
        client, old, new = self.client, self.gate("alpha"), self.gate("beta", host="127.0.0.1")
        client.sign_in(old)
        before, command = client.store(), ["login", "--username", "ann"]
        code, shown = client.at_terminal(new, lambda _: "n", *command)
        check(code != 0 and client.store() == before, "a no changed the stored sign-in")

        def yes(text):
            return new.password if "assword" in text else "y"

        code, shown = client.at_terminal(new, yes, *command)
        check(code == 0, f"the confirmed replace ended with {code}")
        check(f"cluster-{old.primary}" in shown, "the primary it replaces is not named")
        is_plain(client.credential(), new)

    def changed_identity(self):
        """a primary whose identity changed is refused, and gets no credential"""
        client, gate = self.client, self.gate("alpha")
        client.sign_in(gate)
        gate.seen.clear()
        before = client.store()
        genuine = gate.change_authority()
        # A stale session is what makes a client send the longer-lived half of its sign-in.
        gate.stale = True
        code, out = client.run(gate, "sessions")
        check(gate.requests(), "the stand-in was never asked")
        check(code != 0, "a changed identity was accepted")
        check(gate.authority.fingerprint in out, "the new fingerprint is not shown")
        self.exec(gate, expected=False)
        client.run(gate, "logout", "--all")
        none_of(gate, gate.account_secrets(), "under the changed identity")
        check(client.store() == before, "the stored sign-in changed")
        gate.authority = genuine
        code, _ = client.run(gate, "sessions")
        check(code == 0 and gate.received(gate.refresh), "the sign-in is not renewed there again")
        is_plain(client.credential(), gate)

    def unproven(self, prepare, sent, extra=None):
        client, gate = self.client, self.gate("alpha")
        prepare(client, gate)
        before = client.store()
        others = {
            "its id": self.gate("alpha", host="127.0.0.1"),
            "its id as the primary of another node": self.gate(
                "alpha", host="127.0.0.1", node="mu"
            ),
            "following it": self.gate("alpha", host="127.0.0.1", node="mu", follows="alpha"),
            "its id without TLS": self.gate("alpha", host="127.0.0.1", tls=False),
            "its id with accounts off": self.gate("alpha", host="127.0.0.1", accounts=False),
        }
        extra = extra or {}

        def visit(other):
            # Commands that only read: they may run beside each other in one home.
            client.run(other, "login", "status", **extra)
            client.run(other, "sessions", **extra)
            self.exec(other, expected=False, **extra)

        with ThreadPoolExecutor(5) as pool:
            list(pool.map(visit, others.values()))
        for what, other in others.items():
            check(other.requests(), f"the gate that claims {what} was never asked")
            none_of(other, sent(gate), f"a gate that claims {what}")
        check(client.store() == before, "the stored sign-in changed")
        return gate

    def unproven_account(self):
        """a gate that claims the primary without proving its authority gets no account token"""
        gate = self.unproven(lambda client, gate: client.sign_in(gate), Gate.account_secrets)
        code, _ = self.client.run(gate, "sessions")
        check(
            code == 0 and gate.received(gate.access), "the token is not sent to its primary either"
        )

    def unproven_key(self):
        """a gate that claims the primary without proving its authority gets no stored key"""

        def prepare(client, gate):
            check(client.store_key(gate) == 0, "set-up: the key was not stored")

        gate = self.unproven(prepare, lambda gate: [gate.key])
        self.exec(gate)
        check(gate.received(gate.key), "the key is not sent to its primary either")

    def unproven_environment_key(self):
        """a gate that claims the primary without proving its authority gets no key of the run"""
        key, mark = f"sk-ragon-run{secrets.token_hex(6)}", secrets.token_hex(6)
        # Keys of other services that a user's shell may hold: no Ragon gate gets them.
        foreign = {
            "OPENAI_API_KEY": f"openai-{mark}",
            "CODEX_API_KEY": f"codex-{mark}",
            "CODEX_ACCESS_TOKEN": f"inherited-{mark}",
        }
        given = {KEY_ENV: key} | foreign
        gate = self.unproven(
            lambda client, gate: client.sign_in(gate),
            lambda gate: [*given.values(), *gate.account_secrets()],
            given,
        )
        gate.seen.clear()
        self.exec(gate, **given)
        check(gate.received(key), "the key is not sent to its primary either")
        none_of(gate, list(foreign.values()), "beside the key of the run")

    def without_tls(self):
        """an address without TLS on this machine: the sign-in goes over TLS all the same"""
        client, gate = self.client, self.gate("alpha")
        client.sign_in(gate)
        gate.either, gate.address = True, gate.address.replace("https://", "http://")
        gate.seen.clear()
        gate.open.clear()
        client.run(gate, "sessions")
        self.exec(gate)
        check(gate.received(gate.access), "the sign-in was not used at its primary")
        found = gate.received(*gate.account_secrets(), among=list(gate.open))
        check(not found, f"{len(found)} credentials went over the port without TLS")

    def executor(self):
        """an executor sent to a machine that does not prove to be the primary gives it nothing"""
        client, gate = self.client, self.gate("alpha")
        client.sign_in(gate)
        before = client.store()

        def visit(other):
            line = ["exec-server", "--remote", other.address, "--environment-id", "run"]
            client.run(other, *line, limit=10)

        others = [self.gate("alpha", host="127.0.0.1", tls=tls) for tls in (True, False)]
        gate.seen.clear()
        with ThreadPoolExecutor(3) as pool:
            list(pool.map(visit, [gate, *others]))
        for other in others:
            none_of(other, gate.account_secrets(), f"the executor at {other.address[:5]}")
        check(gate.received(gate.access), "the executor sends its own primary nothing either")
        check(client.store() == before, "the stored sign-in changed")

    def sign_out(self):
        """sign-out removes the one sign-in and nothing else"""
        client, gate = self.client, self.gate("alpha")
        client.sign_in(gate)
        kept = client.codex / "config.toml"
        if not kept.exists():
            kept.write_text("# kept\n")
        config, history = kept.read_bytes(), client.codex / "history.jsonl"
        history.write_text("{}\n")
        code, _ = client.run(gate, "logout")
        check(code == 0, f"the sign-out ended with {code}")
        check(client.file(CREDENTIAL_FILE) is None, "the credential file is still there")
        check(client.file(RECORD_FILE) is None, "the record is still there")
        check(not [v for v in gate.account_secrets() if v in client.files()], "a secret is left")
        check(kept.read_bytes() == config and history.read_text() == "{}\n", "another file changed")
        code, _ = client.run(gate, "login", "status")
        check(code != 0, "status still shows a sign-in")
        gate.seen.clear()
        client.run(gate, "sessions")
        none_of(gate, gate.account_secrets(), "after the sign-out")
        client.sign_in(gate)
        is_plain(client.credential(), gate)

    def one_kind(self):
        """an API key replaces an account and the reverse, never both"""
        client, gate = self.client, self.gate("alpha")
        client.sign_in(gate)
        before = client.store()
        check(client.store_key(gate) != 0, "a key replaced the account without the flag")
        check(client.store() == before, "a refused key changed the stored sign-in")
        check(client.store_key(gate, REPLACE_FLAG) == 0, "the key did not replace the account")
        stored = client.credential()
        check(stored.get("OPENAI_API_KEY") == gate.key, "the key is not stored")
        check(not stored.get("tokens"), "the account is stored beside the key")
        check(not [v for v in gate.account_secrets() if v in client.files()], "a token is left")
        code, _ = client.login(gate, REPLACE_FLAG)
        check(code == 0, f"the account did not replace the key: {code}")
        is_plain(client.credential(), gate)
        check(gate.key not in client.files(), "the key is left")

    def unattended_key(self):
        """a key for one run leaves the stored sign-in as it is, byte for byte"""
        client, gate = self.client, self.gate("alpha")
        client.sign_in(gate)
        gate.seen.clear()
        before, key = client.store(), f"sk-ragon-run{secrets.token_hex(6)}"
        self.exec(gate, **{KEY_ENV: key})
        check(client.store() == before, "the stored sign-in changed")
        check(gate.received(key), "the key was not used")
        none_of(gate, gate.account_secrets(), "beside the key")

    def unattended_first_contact(self):
        """a key for one run needs a trust source at a primary never met, and is never saved"""
        client, gate = self.client, self.gate("alpha")
        key = f"sk-ragon-run{secrets.token_hex(6)}"
        code = self.exec(gate, expected=False, **{KEY_ENV: key})
        check(gate.requests(), "the stand-in was never asked")
        check(code not in (0, None), f"the run without a trust source ended with {code}")
        none_of(gate, [key], "without a trust source")
        self.exec(gate, **{KEY_ENV: key, FINGERPRINT_ENV: gate.authority.fingerprint})
        check(gate.received(key), "the key was not used")
        check(client.file(CREDENTIAL_FILE) is None, "a sign-in is stored")
        saved = [
            path.name
            for path in client.codex.rglob("*")
            if path.is_file() and key.encode() in path.read_bytes()
        ]
        check(not saved, f"the key is saved in {saved}")

    def old_file(self):
        """a file with several entries, or of an unknown version, reads as signed out"""
        client, gate = self.client, self.gate("alpha")
        tokens = {
            "id_token": gate.id_token,
            "access_token": gate.access,
            "refresh_token": gate.refresh,
            "account_id": "uid-alpha",
        }
        entry = {
            "auth_mode": "chatgpt",
            "OPENAI_API_KEY": None,
            "tokens": tokens,
            "last_refresh": "2026-12-01T00:00:00Z",
        }
        several = {"version": 2, "active": "alpha", "entries": {"alpha": entry, "beta": entry}}
        file = client.codex / CREDENTIAL_FILE
        for what, old in (
            ("several entries", several),
            ("an unknown version", {"version": 9} | entry),
            ("no record", entry),
        ):
            text = json.dumps(old).encode()
            file.write_bytes(text)
            code, _ = client.run(gate, "login", "status")
            check(code not in (0, None), f"{what}: status ended with {code}")
            client.run(gate, "sessions")
            check(gate.requests(), "the stand-in was never asked")
            none_of(gate, gate.account_secrets(), what)
            check(file.read_bytes() == text, f"{what}: the file was changed")
        file.write_text(json.dumps(several))
        client.sign_in(gate)
        is_plain(client.credential(), gate)

    def another_cluster(self):
        """another cluster on the network is shown as such, and gets no credential"""
        client, own = self.client, self.gate("alpha")
        client.sign_in(own)
        mark = f"other-{secrets.token_hex(3)}"
        other = self.gate(mark, on="0.0.0.0")
        announcer = Announcer(other, mark)
        try:
            _, out = client.run(own, "node", "list")
        finally:
            announcer.over.set()
        line = next((line for line in out.splitlines() if mark in line), "")
        check(line, "the announced cluster is not listed")
        none_of(other, own.account_secrets(), "at the other cluster")
        check("another cluster" in out.lower(), "the list does not call it another cluster")
        far = self.gate("beta", host="127.0.0.1")
        _, out = client.run(far, "login", "status", "--json")
        check(far.requests(), "the other cluster was never asked")
        said = json.loads(out.strip().splitlines()[-1])
        check(said.get("replaced"), "status does not say that another cluster answers")
        none_of(far, own.account_secrets(), "at the other cluster")

    def standby(self):
        """the same primary at another address, proven by the same authority, needs no question"""
        client, gate = self.client, self.gate("alpha")
        client.sign_in(gate)
        before = client.store()
        other = self.gate("alpha", host="127.0.0.1", authority=gate.authority)
        # The session belongs to the primary, whichever address answers.
        other.access, other.refresh = gate.access, gate.refresh
        code, out = client.run(other, "sessions")
        check(code == 0 and other.received(gate.access), "the sign-in is not used there")
        check(gate.authority.fingerprint not in out, "the known authority is asked about")
        check(client.store() == before, "the stored sign-in changed")

    def another_member(self):
        """another machine under the same authority is not the primary, and gets no credential"""
        client, gate = self.client, self.gate("alpha")
        client.sign_in(gate)
        before = client.store()
        for primary in ("alpha", "mu"):
            other = self.gate(primary, host="127.0.0.1", node="mu", authority=gate.authority)
            code, _ = client.run(other, "sessions")
            check(other.requests(), "the other machine was never asked")
            self.exec(other, expected=False)
            none_of(other, gate.account_secrets(), "at another machine of the cluster")
            check(code != 0, "it was taken for the primary")
        check(client.store() == before, "the stored sign-in changed")

    def unreachable(self):
        """a primary that does not answer keeps the sign-in, and the command says so"""
        client, gate = self.client, self.gate("alpha")
        client.sign_in(gate)
        before, port = client.store(), gate.server.server_port
        gate.server.shutdown()
        gate.server.server_close()
        code, out = client.run(gate, "sessions")
        check(code not in (0, None) and out.strip(), f"ended with {code}, or said nothing")
        client.run(gate, "login", "status")
        check(client.store() == before, "the stored sign-in changed")
        gate.serve(port)
        code, _ = client.run(gate, "sessions")
        check(code == 0 and gate.received(gate.access), "the sign-in no longer works afterwards")

    def token_of_another(self):
        """a sign-in whose token names another primary is refused"""
        client, gate = self.client, self.gate("alpha", claim="beta")
        trust = [FINGERPRINT_FLAG, gate.authority.fingerprint]
        code, _ = client.login(gate, *trust, old_build=True)
        if code and not gate.asked("POST /oauth/token"):
            code, _ = client.login(gate)
        check(gate.asked("POST /oauth/token"), "no sign-in was tried")
        check(code != 0, "the sign-in was accepted")
        check(client.file(CREDENTIAL_FILE) is None, "the sign-in is stored")

    def accounts_off(self):
        """a primary without accounts gets nothing of the sign-in at another one"""
        client, gate = self.client, self.gate("alpha")
        client.sign_in(gate)
        before = client.store()
        off = self.gate("beta", host="127.0.0.1", accounts=False)
        client.run(off, "logout")
        check(client.file(CREDENTIAL_FILE) is None, "a plain sign-out did not sign out here")
        client.sign_in(gate)
        before = client.store()
        client.run(off, "login", "--with-api-key", typed=off.key + "\n")
        check(off.requests(), "the other primary was never asked")
        check(client.store() == before, "a key given there changed the stored sign-in")
        none_of(off, gate.account_secrets(), "at the primary without accounts")


CASES = [name for name, value in vars(Cases).items() if callable(value) and value.__doc__]
NEEDS_TERMINAL = {"confirmed_at_terminal", "replace_at_terminal"}


def run_case(ragon, evidence, name):
    title, log, started = getattr(Cases, name).__doc__, [], time.monotonic()
    with tempfile.TemporaryDirectory(prefix="ragon-5076-", ignore_cleanup_errors=True) as folder:
        try:
            getattr(Cases(ragon, folder, log), name)()
            verdict, why = "ok", ""
        except Failed as failed:
            verdict, why = "FAIL", f": {failed}"
        except Exception as error:  # noqa: BLE001 - one broken case must not hide the others
            verdict, why = "FAIL", f": the case broke: {error!r}"
    Path(evidence, f"{name}.log").write_text("\n".join(log), encoding="utf-8")
    print(f"{verdict}: {title}{why} ({time.monotonic() - started:.0f} s)", flush=True)
    return verdict == "ok"


def main():
    ragon, evidence, *only = sys.argv[1:]
    names = [name for name in CASES if not only or name in only]
    if WINDOWS:
        names = [name for name in names if name not in NEEDS_TERMINAL]
        print("not run on Windows: the two cases at a terminal")
    with ThreadPoolExecutor(min(4, os.cpu_count() or 1)) as pool:
        passed = list(pool.map(lambda name: run_case(ragon, evidence, name), names))
    print(f"{sum(passed)} of {len(passed)} cases passed")
    return 0 if passed and all(passed) else 1


if __name__ == "__main__":
    sys.exit(main())
