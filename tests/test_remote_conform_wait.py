"""The wait in `app_server` never blocks the loop that serves the mock model (T12 t4, t6, t9).

The app-server probes the mock's port before it listens; the mock runs on the test's own loop, so a
blocking wait starves the probe and the server never comes up. A stand-in server that does exactly
that probe stands for the real one, so this runs without a Codex or Ragon binary.
"""

import asyncio
import sys

from remote_conform import MockModel, app_server

STAND_IN = """
import socket, sys
from pathlib import Path
port, ready = int(sys.argv[1]), Path(sys.argv[3])
with socket.create_connection(("127.0.0.1", port), timeout=2) as probe:
    probe.sendall(b"GET /v1/models HTTP/1.1\\r\\nHost: x\\r\\n\\r\\n")
    probe.settimeout(2)
    if not probe.recv(1):
        sys.exit(1)
ready.write_text("up")
"""


def test_the_wait_lets_the_mock_model_answer_the_servers_probe(tmp_path):
    script = tmp_path / "stand_in.py"
    script.write_text(STAND_IN, encoding="utf-8")
    ready = tmp_path / "ready"

    async def run():
        model = await MockModel().start()
        try:
            async with app_server(
                str(model.port), tmp_path, str(ready),
                wait_for=ready.exists, timeout=10, prefix=(sys.executable, str(script)),
            ):  # fmt: skip
                return ready.exists()
        finally:
            await model.stop()

    assert asyncio.run(run())
