"""The macOS image-search daemon: the SigLIP embedder (9100) and the search service (8768).

One LaunchDaemon (`ai.dreamference.ragon.images`) runs this module, so `ragon-admin images status`
finding it running means both ports answer. Both bind loopback. The service's shared secret is
made once in `<model-dir>/secret` (mode 0600), the file the node's web server reads.
"""

import os
import secrets
import socket
import sys
import threading
import time
from pathlib import Path
from typing import Final

from dreamference.chat import image_search_service, siglip_onnx_server
from dreamference.chat.searxng_macos import LOOPBACK
from dreamference.chat.searxng_macos import PORT as SEARXNG_PORT

SECRET_FILE: Final[str] = "secret"
DATA_SUBDIR: Final[str] = "data"
EMBEDDER_WAIT_S: Final[float] = 120.0
POLL_S: Final[float] = 0.1


def embedder_listening(port: int) -> bool:
    """Whether something accepts connections on the embedder's loopback port."""
    try:
        with socket.create_connection((LOOPBACK, port), timeout=0.2):
            return True
    except OSError:
        return False


def wait_for_embedder(thread: threading.Thread, port: int, limit: float = EMBEDDER_WAIT_S) -> None:
    """Blocks until the embedder answers on its port or its thread ends (a refusal or a crash)."""
    deadline = time.monotonic() + limit
    while thread.is_alive() and time.monotonic() < deadline:
        if embedder_listening(port):
            return
        thread.join(timeout=POLL_S)


def ensure_secret(folder: Path) -> str:
    """The service's secret, made on first start and kept private to its owner."""
    path = folder / SECRET_FILE
    if path.is_file() and path.read_text().strip():
        return path.read_text().strip()
    value = secrets.token_urlsafe(32)
    descriptor = os.open(path, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
    with os.fdopen(descriptor, "w") as handle:
        handle.write(value)
    return value


def main(argv: list[str]) -> int:
    """Starts the embedder in a thread, then serves the search service in the foreground.

    Args:
        argv: `--model-dir DIR` (the SigLIP files, the secret and the image data live there).

    Returns:
        The exit status: the embedder's own refusal or failure, else it never returns.
    """
    options = dict(zip(argv[::2], argv[1::2], strict=False))
    folder = Path(options.get("--model-dir", ""))
    if not folder.is_absolute() or not folder.is_dir():
        sys.stderr.write("--model-dir must be an absolute, existing folder\n")
        return 2
    secret = ensure_secret(folder)
    (folder / DATA_SUBDIR).mkdir(exist_ok=True)
    status: list[int] = []

    def embedder() -> None:
        try:
            status.append(siglip_onnx_server.main(["--model-dir", str(folder)]))
        except (
            OSError,
            RuntimeError,
            ValueError,
        ) as error:  # a model that fails to load must stop the daemon, not hide
            sys.stderr.write(f"the embedder failed: {error}\n")
            status.append(1)

    thread = threading.Thread(target=embedder, daemon=True)
    thread.start()
    wait_for_embedder(thread, siglip_onnx_server.DEFAULT_PORT)
    if status and status[0] != 0:
        return status[0]
    os.environ.setdefault(
        image_search_service.SIGLIP_URL_ENV, f"http://{LOOPBACK}:{siglip_onnx_server.DEFAULT_PORT}"
    )
    os.environ.setdefault(image_search_service.SEARXNG_URL_ENV, f"http://{LOOPBACK}:{SEARXNG_PORT}")
    os.environ.setdefault(image_search_service.DATA_DIR_ENV, str(folder / DATA_SUBDIR))
    image_search_service.serve(secret=secret, host=LOOPBACK)
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
