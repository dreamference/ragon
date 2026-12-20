"""The macOS image-search daemon: the SigLIP embedder (9100) and the search service (8768).

One LaunchDaemon (`ai.dreamference.ragon.images`) runs this module, so `ragon-admin images status`
finding it running means both ports answer. Both bind loopback. The service's shared secret is
made once in `<model-dir>/secret` (mode 0600), the file the node's web server reads.
"""

import os
import secrets
import sys
import threading
from pathlib import Path
from typing import Final

from dreamference.chat import image_search_service, siglip_onnx_server
from dreamference.chat.searxng_macos import LOOPBACK
from dreamference.chat.searxng_macos import PORT as SEARXNG_PORT

SECRET_FILE: Final[str] = "secret"
DATA_SUBDIR: Final[str] = "data"
EMBEDDER_WAIT_S: Final[float] = 120.0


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
    startup = threading.Event()
    status: list[int] = []

    def embedder() -> None:
        try:
            status.append(
                siglip_onnx_server.main(["--model-dir", str(folder)], on_ready=startup.set)
            )
        finally:  # any escaping error (a corrupt model's InvalidProtobuf) still reports a failure
            if not status:
                status.append(1)
            startup.set()

    thread = threading.Thread(target=embedder, daemon=True)
    thread.start()
    if not startup.wait(EMBEDDER_WAIT_S) or status:
        sys.stderr.write("the embedder did not start listening\n")
        return status[0] if status and status[0] else 1
    os.environ.setdefault(
        image_search_service.SIGLIP_URL_ENV, f"http://{LOOPBACK}:{siglip_onnx_server.DEFAULT_PORT}"
    )
    os.environ.setdefault(image_search_service.SEARXNG_URL_ENV, f"http://{LOOPBACK}:{SEARXNG_PORT}")
    os.environ.setdefault(image_search_service.DATA_DIR_ENV, str(folder / DATA_SUBDIR))
    image_search_service.serve(secret=secret, host=LOOPBACK)
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
