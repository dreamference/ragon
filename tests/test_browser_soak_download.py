"""Exercise the Chromium soak's real download against a transient HTTP failure."""

import shutil
import subprocess
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from threading import Event, Thread

import pytest

_DOWNLOAD = Path(__file__).resolve().parents[1] / "runs" / "2574-chromium.bash"


@pytest.mark.skipif(
    not shutil.which("curl") or not shutil.which("bash"), reason="requires curl and bash"
)
def test_chromium_download_retries_a_transient_timeout(tmp_path: Path) -> None:
    """Retry a timed-out partial download and replace it with a complete archive."""
    requests: list[str] = []
    archive = b"chromium archive contents"
    second_request = Event()

    class Handler(BaseHTTPRequestHandler):
        def do_GET(self) -> None:
            requests.append(self.path)
            first_request = len(requests) == 1
            self.send_response(200)
            self.send_header("Content-Length", str(len(archive)))
            self.end_headers()
            if first_request:
                self.wfile.write(archive[:5])
                self.wfile.flush()
                second_request.wait(15)
                return
            second_request.set()
            self.wfile.write(archive)

    output = tmp_path / "chromium.zip"
    with ThreadingHTTPServer(("localhost", 0), Handler) as server:
        thread = Thread(target=server.serve_forever)
        thread.start()
        try:
            result = subprocess.run(
                [
                    "bash",
                    "-c",
                    'source "$1" && download_chromium "$2" "$3" 1',
                    "bash",
                    str(_DOWNLOAD),
                    f"http://localhost:{server.server_port}/chrome.zip",
                    str(output),
                ],
                capture_output=True,
                text=True,
                timeout=15,
                check=False,
            )
        finally:
            second_request.set()
            server.shutdown()
            thread.join()

    assert requests == ["/chrome.zip", "/chrome.zip"], result.stderr
    assert result.returncode == 0, result.stderr
    assert output.read_bytes() == archive


def test_macos_soak_uses_the_retrying_chromium_download() -> None:
    script = (_DOWNLOAD.parent / "2574.sh").read_text(encoding="utf-8")
    assert 'source "$RUN_REPO/runs/2574-chromium.bash" || exit 1' in script
    assert 'download_chromium "$chrome_url" "$chrome_zip" 600 || exit 1' in script
