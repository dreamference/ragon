"""Disk-backed stand-in for release, tag and Actions reads and release writes."""

import json
import socket
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import parse_qs, urlsplit

REPO = "example/product"
ACTOR = "release-bot"
HEAD = "a" * 40
OTHER = "b" * 40
PRIVATE = "fixture-private-response"
CREDENTIAL = "fixture-private-credential"
STATES = {"in_progress", "queued", "waiting", "pending", "requested"}
WORKFLOWS = {"release.yml", "release-promote.yml", "resign-sources.yml"}

# This is the transport boundary only. The child still executes the real CLI.
LOOPBACK = """
import http.client, os, runpy, socket, sys
allowed = ("127.0.0.1", int(os.environ["FIXTURE_PORT"]))
original_connect = socket.socket.connect
def connect(sock, address):
    if address != allowed:
        raise OSError("external transport disabled")
    return original_connect(sock, address)
socket.socket.connect = connect
original_resolve = socket.getaddrinfo
def resolve(host, port, *args, **kwargs):
    if (host, port) != allowed:
        raise OSError("external name lookup disabled")
    return original_resolve(host, port, *args, **kwargs)
socket.getaddrinfo = resolve
class Transport(http.client.HTTPConnection):
    def __init__(self, host, port=None, *, timeout=None, context=None, **kwargs):
        if host != "api.github.com" or port not in (443, None):
            raise OSError("external transport disabled")
        super().__init__(*allowed, timeout=timeout)
http.client.HTTPSConnection = Transport
os.environ.setdefault("RIGHTS_DRAFT_SIDE_EFFECTS", "none")
script = sys.argv.pop(1)
sys.path.insert(0, os.path.dirname(script))
runpy.run_path(script, run_name="__main__")
"""


class Host:
    def __init__(self, path):
        self.path = path
        self.lock = threading.Lock()
        self.created = threading.Event()
        self.resume = threading.Event()
        self.update(
            releases=[],
            tags={},
            calls=[],
            effects=[],
            completed=[],
            next_id=1,
            push=True,
            page_size=100,
            fault="",
            busy=False,
            switch=None,
        )

    def update(self, **fields):
        with self.lock:
            state = self.load() if self.path.exists() else {}
            self.store(state | fields)

    def load(self):
        return json.loads(self.path.read_text())

    def store(self, state):
        self.path.write_text(json.dumps(state))

    def server(self):
        server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        server.fixture = self
        return server

    def held_response(self, code):
        self.created.set()
        return code if self.resume.wait(8) else 503

    def dispatch(self, state, method, route, query, body):
        """Apply writes first so a transport error can hide a committed effect."""
        releases = state["releases"]
        answer = {"message": PRIVATE}
        if method == "POST" and route == "/releases":
            item = dict(body, id=state["next_id"], author={"login": ACTOR}, assets=[])
            state["next_id"] += 1
            releases.insert(0, item)
            if not body.get("draft"):
                state["tags"][body["tag_name"]] = body["target_commitish"]
                state["effects"].extend(["tag", "release-event", "notification", "publication"])
            fault = state["fault"]
            if fault == "busy-after-create":
                state["busy"] = True
            status = 0 if fault == "drop-create" else 201
            paused = fault == "pause-create" and item["id"] == 1
            return status, item, "", paused
        item_id = route.split("/")[2] if route.startswith("/releases/") else ""
        item = next((row for row in releases if str(row["id"]) == item_id), None)
        if method == "DELETE" and item and route == f"/releases/{item_id}":
            releases.remove(item)
            return (0 if state["fault"] == "drop-delete" else 204), None, "", False
        if method != "GET":
            return 400, answer, "", False
        code, answer, link = self.read(state, route, query, item)
        return code, answer, link, False

    @staticmethod
    def read(state, route, query, item):
        answer = {"message": PRIVATE}
        if route.startswith("/releases"):
            return Host.release_read(state, route, query, item)
        if route.startswith("/actions/"):
            return Host.actions_read(state, route, query)
        if route.startswith("/git/ref/tags/"):
            sha = state["tags"].get(route.removeprefix("/git/ref/tags/"))
            if sha:
                return 200, {"object": {"sha": sha, "type": "commit"}}, ""
        if route == f"/commits/{HEAD}":
            return 200, {"sha": HEAD}, ""
        if route == "":
            return 200, {"full_name": REPO, "permissions": {"push": state["push"]}}, ""
        return 404, answer, ""

    @staticmethod
    def release_read(state, route, query, item):
        if route == "/releases":
            if state["fault"] == "list-unavailable":
                return 503, {"message": PRIVATE}, ""
            releases = state["releases"]
            page = int(query.get("page", ["1"])[0])
            size = state["page_size"]
            link = ""
            if len(releases) > page * size:
                link = (
                    f"<https://api.github.com/repos/{REPO}/releases"
                    f'?per_page=100&page={page + 1}>; rel="next"'
                )
            return 200, releases[(page - 1) * size : page * size], link
        if item and route.endswith("/assets"):
            return 200, item["assets"], ""
        if item and route == f"/releases/{item['id']}":
            if state["switch"] == item["id"]:
                item["draft"] = False
                state["switch"] = None
            return 200, item, ""
        return 404, {"message": PRIVATE}, ""

    @staticmethod
    def actions_read(state, route, query):
        if route.startswith("/actions/workflows/"):
            active = state["busy"] and query.get("status") == ["queued"]
            return (
                200,
                {"total_count": int(active), "workflow_runs": [{"id": 99}] if active else []},
                "",
            )
        if route.startswith("/actions/runs/"):
            run = int(route.rsplit("/", 1)[-1])
            status = "completed" if run in state["completed"] else "in_progress"
            return 200, {"id": run, "status": status}, ""
        return 404, {"message": PRIVATE}, ""


class Handler(BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def do_GET(self):
        self.respond()

    do_POST = do_DELETE = do_PATCH = do_PUT = do_GET  # noqa: N815 - HTTP handler hooks

    def respond(self):
        host = self.server.fixture
        url = urlsplit(self.path)
        prefix = f"/repos/{REPO}"
        if not url.path.startswith(prefix + "/") and url.path != prefix:
            self.send_error(404)
            return
        route = url.path.removeprefix(prefix)
        query = parse_qs(url.query)
        length = int(self.headers.get("Content-Length", "0"))
        body = json.loads(self.rfile.read(length)) if length else None
        if self.headers.get("Authorization") != "Bearer " + CREDENTIAL:
            self.send_error(401)
            return
        with host.lock:
            state = host.load()
            state["calls"].append([self.command, route, query, body])
            code, answer, link, pause = host.dispatch(state, self.command, route, query, body)
            host.store(state)
        if pause:
            code = host.held_response(code)
        self.send_answer(code, answer, link)

    def send_answer(self, code, answer, link):
        if code == 0:
            self.connection.shutdown(socket.SHUT_RDWR)
            return
        self.send_response(code)
        if link:
            self.send_header("Link", link)
        self.end_headers()
        if answer is not None:
            self.wfile.write(json.dumps(answer).encode())
