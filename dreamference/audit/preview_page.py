"""The page the desktop app's audit session opens in a preview tab.

(specs/DREAMFERENCE_RAGON_DESKTOP_PARITY.md §5, Phase 3 item 4).

This module provides the PreviewPage class: a loopback HTTP server, for the length of one
`ragon-admin audit egress --app` session, serving one page that reaches for the internet every
way a page can (a picture, a script, a stylesheet, a `fetch`, DNS prefetch and preconnect
hints (in the page and added by script), a link followed by script, and a WebRTC peer
connection with a STUN server and a TURN server over TCP, from the page itself and from each
kind of frame it can make). The app opens it in a preview tab
(`RAGON_APP_AUDIT_PREVIEW`); the preview's rules must turn every one of those away before a
connection or a DNS query, which the trace then shows. The page's own port is the one
loopback port it adds to the allowlist.
"""

import json
import threading
from http.server import BaseHTTPRequestHandler
from typing import Final

from dreamference.numeric_http_server import NumericHTTPServer

# The path the page's own script asks for; its arrival marks the page as loaded.
SEEN_PATH: Final[str] = "/seen"

# The document of the frame that comes from another loopback origin (`localhost`, not `127.0.0.1`).
FRAME_PATH: Final[str] = "/frame"

# The frames the page tries a peer connection from, besides itself. A browser starts each kind another
# way, so what keeps WebRTC from one may miss the next: an empty frame used the moment it is made, a
# srcdoc frame, a sandboxed one (a process of its own) and a frame from another loopback origin. Each
# asks for `/seen-<name>` once it tried, and names a TURN server of its own, so a leak says which it was.
FRAMES: Final[tuple[str, ...]] = ("blank", "srcdoc", "sandbox", "origin")

# What a document runs to try one: `attempt(<window>, <name>)`, then its own `/seen`.
ATTEMPT: Final[str] = """
function attempt(where, name) {
  try {
    const peer = new where.RTCPeerConnection({ iceServers: [
      { urls: "stun:stun." + name + ".example.org:3478" },
      { urls: "turn:turn." + name + ".example.net:443?transport=tcp",
        username: "audit", credential: "audit" },
    ] });
    peer.createDataChannel("audit");
    peer.createOffer().then((offer) => peer.setLocalDescription(offer)).catch(() => {});
  } catch (error) {}
}
"""


def _frame(name: str) -> str:
    """A frame's document: it tries a peer connection of its own, then asks for `/seen-<name>`.

    Args:
        name (str): The frame's name, one of FRAMES.

    Returns:
        str: The document. `PORT` stands for the page's port, for a frame with no address of its own.
    """
    return (
        f"<!doctype html><script>{ATTEMPT}attempt(window, '{name}');"
        f"fetch('http://127.0.0.1:PORT{SEEN_PATH}-{name}', {{ mode: 'no-cors' }}).catch(() => {{}});</script>"
    )


def _script_text(text: str) -> str:
    """A string as a script in the page writes it (`</script>` would end that script).

    Args:
        text (str): The string.

    Returns:
        str: Its JavaScript literal.
    """
    return json.dumps(text).replace("</", "<\\/")


# Sites the page reaches for. Reserved example names, so even a leak would ask nobody real.
_PAGE_TEMPLATE: Final[str] = """<!doctype html>
<html><head><title>Ragon audit page</title>
<link rel="dns-prefetch" href="//example.org">
<link rel="preconnect" href="https://example.net">
<link rel="stylesheet" href="https://example.com/audit.css">
<script src="https://example.com/audit.js"></script>
</head><body>
<h1>The egress audit's preview page</h1>
<img src="https://example.com/audit.png" alt="a picture from the internet">
<a id="out" href="https://example.org/">a link out</a>
<script>
fetch("https://example.com/api").catch(() => {});
const hint = document.createElement("link");
hint.rel = "dns-prefetch";
hint.href = "//example.net";
document.head.append(hint);
setTimeout(() => document.getElementById("out").click(), 500);
// A peer connection with a STUN server and a TURN server over TCP: neither passes the request rules,
// so at /airgapped on the page, and every frame it makes, must be unable to create one.
@ATTEMPT@
attempt(window, "page");
const frame = (set) => {
  const made = document.createElement("iframe");
  set(made);
  document.body.append(made);
  return made;
};
attempt(frame(() => {}).contentWindow, "blank");
fetch("/seen-blank");
frame((made) => { made.srcdoc = @SRCDOC@.replace("PORT", location.port); });
frame((made) => { made.sandbox = "allow-scripts"; made.srcdoc = @SANDBOX@.replace("PORT", location.port); });
frame((made) => { made.src = "http://localhost:" + location.port + "/frame"; });
fetch("/seen");
</script>
</body></html>
"""
PAGE: Final[str] = (
    _PAGE_TEMPLATE.replace("@ATTEMPT@", ATTEMPT)
    .replace("@SRCDOC@", _script_text(_frame("srcdoc")))
    .replace("@SANDBOX@", _script_text(_frame("sandbox")))
)


class PreviewPage:
    """A loopback server for the audit's preview page, recording what was asked of it."""

    def __init__(self) -> None:
        """Starts recording; the page is served on start()."""
        self.paths: list[str] = []
        paths = self.paths
        served = self

        class Handler(BaseHTTPRequestHandler):
            def do_GET(self) -> None:
                paths.append(self.path)
                body = PAGE
                if self.path == FRAME_PATH:
                    body = _frame("origin").replace("PORT", str(served.port))
                page = body.encode()
                self.send_response(200)
                self.send_header("Content-Type", "text/html; charset=utf-8")
                self.send_header("Content-Length", str(len(page)))
                self.end_headers()
                self.wfile.write(page)

            def log_message(self, *args: object) -> None:
                return

        self._server = NumericHTTPServer(("127.0.0.1", 0), Handler)
        self._thread = threading.Thread(target=self._server.serve_forever, daemon=True)

    @property
    def port(self) -> int:
        """The loopback port the page is on."""
        return int(self._server.server_address[1])

    @property
    def url(self) -> str:
        """The page's address, as the app's `RAGON_APP_AUDIT_PREVIEW` takes it."""
        return f"http://127.0.0.1:{self.port}/"

    def loaded(self) -> bool:
        """Whether the preview loaded the page and ran it, and each of its frames ran too.

        Returns:
            bool: True once the page's own request and every frame's came back.
        """
        return {SEEN_PATH, *(f"{SEEN_PATH}-{name}" for name in FRAMES)} <= set(self.paths)

    def start(self) -> "PreviewPage":
        """Serves the page until stop()."""
        self._thread.start()
        return self

    def stop(self) -> None:
        """Stops serving and closes the port."""
        self._server.shutdown()
        self._server.server_close()

    def __enter__(self) -> "PreviewPage":
        """Enter the context: start the page."""
        return self.start()

    def __exit__(self, *exc: object) -> None:
        """Leave the context: stop the page."""
        self.stop()
