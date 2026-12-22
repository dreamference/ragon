"""scripts/mac_sidecars_health.py: the native-install evidence for the Mac engine tarball.

The daemons start only on a Mac with a produced tarball (RAGON_MAC_ENGINE_TARBALL, and
RAGON_MAC_SIGLIP_DIR for image search); elsewhere the script refuses and the test checks that.
"""

import importlib.util
import os
import sys
from pathlib import Path

import pytest

SCRIPT = Path(__file__).resolve().parent.parent / "scripts" / "mac_sidecars_health.py"
spec = importlib.util.spec_from_file_location("mac_sidecars_health", SCRIPT)
health = importlib.util.module_from_spec(spec)
spec.loader.exec_module(health)


@pytest.mark.skipif(sys.platform == "darwin", reason="refusal is for other platforms")
def test_it_refuses_off_a_mac(tmp_path, capsys):
    assert health.main([str(tmp_path / "e.tar.gz")]) == 2
    assert "Mac" in capsys.readouterr().err


def test_the_ports_are_the_daemons():
    from dreamference.chat import mac_sidecars, searxng_macos

    from dreamference.chat import image_search_service

    assert health.PORTS["searxng"][0][0] == searxng_macos.PORT
    served = [port for port, _ in health.PORTS["images"]]
    assert served == [mac_sidecars.IMAGES_PORT, image_search_service.SERVICE_PORT]


@pytest.mark.skipif(
    sys.platform != "darwin" or not os.environ.get("RAGON_MAC_ENGINE_TARBALL"),
    reason="needs a Mac and a produced engine tarball",
)
def test_the_produced_tarballs_daemons_answer_their_health_checks(capfd):
    siglip = os.environ.get("RAGON_MAC_SIGLIP_DIR")
    args = [os.environ["RAGON_MAC_ENGINE_TARBALL"]] + (["--siglip-dir", siglip] if siglip else [])
    assert health.main(args) == 0
    out = capfd.readouterr().out
    assert "searxng: ok" in out and "speech: ok" in out
    assert ("images: ok" in out) if siglip else ("images: skipped" in out)


def test_a_port_already_served_is_reported_not_accepted():
    import socket

    with socket.socket() as srv:
        srv.bind(("127.0.0.1", 0))
        srv.listen()
        port = srv.getsockname()[1]
        assert health.port_in_use(port)
    assert not health.port_in_use(port)


def test_probe_refuses_a_busy_port_and_starts_nothing(tmp_path, capsys):
    import http.server
    import plistlib
    import socket
    import threading

    class Ok(http.server.BaseHTTPRequestHandler):
        def do_GET(self):
            self.send_response(200)
            self.end_headers()
            self.wfile.write(b"ok")

        def log_message(self, *args):
            pass

    server = http.server.HTTPServer(("127.0.0.1", 0), Ok)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    with socket.socket() as spare:
        spare.bind(("127.0.0.1", 0))
        free = spare.getsockname()[1]
    marker = tmp_path / "started"
    plist = plistlib.dumps(
        {"ProgramArguments": [sys.executable, "-c", f"open({str(marker)!r}, 'w')"]}
    )
    (tmp_path / "log").mkdir()
    ports = {"speech": ((free, "/health"), (server.server_port, "/health"))}
    try:
        failures = health.probe({"speech": plist}, tmp_path, True, ports)
    finally:
        server.shutdown()
    assert failures == 1
    assert not marker.exists()
    assert "already in use" in capsys.readouterr().out
