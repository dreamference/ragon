#!/usr/bin/env python3
"""Recorded engine endpoints for an unmodified SearXNG release-check node.

The records are hand-written against the SearXNG engine parsers. Mwmbl's
search API supplies general results, Brave's embedded news data supplies news,
Mastodon's v2 hashtag API supplies social results, and Imgur's card HTML
supplies picture results. The Imgur card form also appears in the conformance
search capture. Titles, links and image identifiers are synthetic.
"""

import argparse
import json
import os
import socket
import ssl
import subprocess
import sys
import tempfile
import threading
from collections.abc import Iterator
from contextlib import contextmanager
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from ipaddress import IPv4Address
from pathlib import Path
from urllib.parse import parse_qs, urlsplit

ENGINE_PORT = 18889
BIND = str(IPv4Address(socket.INADDR_LOOPBACK))
MWMBL = "mwmbl"
BRAVE_NEWS = "brave.news"
MASTODON = "mastodon hashtags"
RENDER = "settings"
# The stock image sets these for every program in it, and they override `outgoing.verify`.
CERTIFICATE_OVERRIDES = {"SSL_CERT_FILE", "SSL_CERT_DIR"}
GENERAL = {
    "conformance": "Recorded conformance guide",
    "lisbon": "Recorded city guide",
    "ragon": "Recorded node guide",
}
NEWS = "Recorded city bulletin"
SOCIAL = "recorded-city"
IMAGES = {"lisbon": "Recorded city image", "a red bicycle": "Recorded bicycle image"}
URL = "https://example.invalid"
JSON = "application/json"
HTML = "text/html; charset=utf-8"
# The stock plugins that are on, except the tracker remover: it fetches its rules from three outside
# hosts when it starts, also with `active: false`. This list replaces the stock one in SearXNG.
PLUGINS = (
    "calculator",
    "hash_plugin",
    "self_info",
    "unit_converter",
    "ahmia_filter",
    "hostnames",
    "time_zone",
)
ROUTES = {
    "/api/v1/search/": (MWMBL, "s", GENERAL),
    "/news": (BRAVE_NEWS, "q", {"lisbon": NEWS}),
    "/api/v2/search": (MASTODON, "q", {"lisbon": SOCIAL}),
    "/search/score/all": ("imgur", "q", IMAGES),
}


def fixture(path: str, origin: str) -> tuple[str, bytes]:
    """Look up one recorded upstream request, raising with its name on a miss."""
    dest = urlsplit(path)
    args = parse_qs(dest.query, keep_blank_values=True)
    engine, key, questions = ROUTES.get(dest.path, ("unknown engine", "q", {}))
    values = args.get(key, [])
    query = values[0] if values else ""
    if len(values) != 1 or query not in questions:
        raise KeyError(f"{engine}: {query or dest.path}")
    title = questions[query]
    if engine == MWMBL:
        data = [{"url": URL + "/guide", "title": [{"value": title}], "extract": [{"value": title}]}]
    elif engine == BRAVE_NEWS:
        result = {"url": URL + "/bulletin", "title": title, "description": title}
        data = [{}, {"data": {"response": {"news": {"results": [result]}}}}]
        return HTML, (
            "<script>const payload = { data: " + json.dumps(data) + " };</script>"
        ).encode()
    elif engine == MASTODON:
        data = {"hashtags": [{"url": URL + "/tags/city", "name": title, "history": []}]}
    else:
        return HTML, (
            '<div class="cards"><div class="post"><a href="/gallery/sample">'
            f'<img alt="{title}" src="{origin}/fixture/sampleb.jpg"></a></div></div>'
        ).encode()
    return JSON, json.dumps(data).encode()


class EngineHandler(BaseHTTPRequestHandler):
    """Serve only the local observations, with an explicit error on a miss."""

    def do_GET(self) -> None:
        """Return the recorded bytes or name the missing request."""
        try:
            content_type, body = fixture(self.path, f"http://{BIND}:{self.server.server_port}")
        except KeyError as why:
            message = f"unrecorded search: {why.args[0][:200]!r}"
            sys.stderr.write(message + "\n")
            self.send_error(404, explain=message)
            return
        self.send_response(200)
        self.send_header("Content-Type", content_type)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, _format, *_args) -> None:
        """Suppress access logs since they contain the raw request target."""


@contextmanager
def serve(port: int = ENGINE_PORT, tls: ssl.SSLContext | None = None) -> Iterator[str]:
    """Bind the engine recordings on IPv4 loopback for the lifetime of the node."""
    with ThreadingHTTPServer((BIND, port), EngineHandler) as server:
        if tls is not None:
            server.socket = tls.wrap_socket(server.socket, server_side=True)
        thread = threading.Thread(target=server.serve_forever)
        thread.start()
        try:
            scheme = "https" if tls is not None else "http"
            yield f"{scheme}://{BIND}:{server.server_port}"
        finally:
            server.shutdown()
            thread.join()


def settings(origin: str, certificate: Path) -> str:
    """Select the real engine parsers and point every enabled engine at loopback."""
    plugins = "".join(f"  searx.plugins.{name}.SXNGPlugin:\n    active: true\n" for name in PLUGINS)
    return f"""use_default_settings:
  engines:
    keep_only: [mwmbl, brave.news, mastodon hashtags, imgur]
plugins:
{plugins}\
server:
  secret_key: "recorded-search-fixtures-only"
  limiter: false
outgoing:
  verify: {json.dumps(str(certificate))}
  networks:
    brave:
      enable_http3: false
search:
  formats: [html, json]
  autocomplete: ""
engines:
  - name: mwmbl
    disabled: false
    api_url: "{origin}/api/v1"
  - name: brave.news
    disabled: false
    base_url: "{origin}/"
    enable_http3: false
    time_range_support: true
  - name: mastodon hashtags
    disabled: false
    base_url: "{origin}"
  - name: imgur
    disabled: false
    base_url: "{origin}"
"""


def create_certificate(directory: Path) -> tuple[ssl.SSLContext, Path]:
    """Create a short-lived certificate for this node's loopback engines."""
    cert, key = directory / "loopback.pem", directory / "key.pem"
    subprocess.run(
        [
            "openssl",
            "req",
            "-x509",
            "-newkey",
            "ec",
            "-pkeyopt",
            "ec_paramgen_curve:prime256v1",
            "-nodes",
            "-days",
            "1",
            "-subj",
            "/CN=recorded-search",
            "-addext",
            f"subjectAltName=IP:{BIND}",
            "-out",
            str(cert),
            "-keyout",
            str(key),
        ],
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
        check=True,
    )
    tls = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    tls.load_cert_chain(cert, key)
    return tls, cert


def main() -> int:
    """Write the selected SearXNG settings or run the real node with its recordings."""
    parser = argparse.ArgumentParser(description=__doc__, allow_abbrev=False)
    commands = parser.add_subparsers(dest="action", required=True)
    render = commands.add_parser(RENDER, allow_abbrev=False)
    render.add_argument("--output", type=Path, required=True)
    run = commands.add_parser("node", allow_abbrev=False)
    run.add_argument("--settings", type=Path, required=True)
    run.add_argument("--engine-port", type=int, default=ENGINE_PORT)
    run.add_argument("command", nargs=argparse.REMAINDER)
    args = parser.parse_args()
    if args.action == RENDER:
        args.output.write_text(
            settings(f"https://{BIND}:{ENGINE_PORT}", args.output.with_name("loopback.pem"))
        )
        return 0
    program = args.command[1:] if args.command[:1] == ["--"] else args.command
    if not program:
        parser.error("node needs a SearXNG command")
    with tempfile.TemporaryDirectory(prefix="recorded-search-") as directory:
        tls, cert = create_certificate(Path(directory))
        with serve(args.engine_port, tls) as origin:
            args.settings.write_text(settings(origin, cert))
            env = {k: v for k, v in os.environ.items() if k not in CERTIFICATE_OVERRIDES}
            env["SEARXNG_SETTINGS_PATH"] = str(args.settings)
            return subprocess.run(program, env=env, check=False).returncode


if __name__ == "__main__":
    sys.exit(main())
