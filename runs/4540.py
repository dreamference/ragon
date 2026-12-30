"""Run the Windows half-check pair or the Mac packaged vision controls."""

import base64
import hashlib
import json
import os
import platform
import re
import shutil
import socket
import struct
import subprocess
import sys
import tempfile
import time
import zlib
from http.client import HTTPConnection
from pathlib import Path

from native_candidate import Blocked, candidate, need, run


def digest(path):
    """Hash a staged artifact without loading it into memory."""
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def match_seal(kit, review, pin):
    """Bind the Windows kit to the candidate engine and the review's seal."""
    if review.get("engine") != pin or review.get("verdict") != "ACCEPT":
        raise Blocked("stage a reviewed Windows pair kit for the candidate engine")
    if review.get("seal") != digest(kit / "SHA256SUMS"):
        raise ValueError("the Windows kit differs from its reviewed seal")
    seal = json.loads((kit / "box" / "seal.json").read_text(encoding="utf-8"))
    if seal.get("engine_commit") != pin:
        raise ValueError("the reviewed Windows kit uses a different engine")


def windows(pin, work):
    """Use the sealed pair driver's checks on each real AMD half."""
    kit = Path(need("RAGON_4540_WINDOWS_KIT")).resolve()
    review = Path(need("RAGON_4540_WINDOWS_REVIEW"))
    kit_env = Path(need("RAGON_4540_WINDOWS_ENV")).resolve()
    bash = shutil.which("bash")
    if (
        not bash
        or not review.is_file()
        or not kit_env.is_file()
        or not (kit / "run-half.sh").is_file()
    ):
        raise Blocked("stage the reviewed Windows pair kit, review and planner placement")
    match_seal(kit, json.loads(review.read_text(encoding="utf-8")), pin)
    if subprocess.run(
        [bash, "-c", "sha256sum --quiet --strict -c SHA256SUMS"],
        cwd=kit,
        capture_output=True,
        timeout=120,
        check=False,
    ).returncode:
        raise ValueError("the Windows kit failed its manifest check")
    for half in ("front", "back"):
        with (work / f"{half}.log").open("wb") as log:
            checked = subprocess.run(
                [bash, (kit / "run-half.sh").as_posix(), half],
                cwd=kit,
                env=os.environ | {"KIT_ENV": kit_env.as_posix(), "OUT": work.as_posix()},
                stdout=log,
                stderr=subprocess.STDOUT,
                timeout=10800,
                check=False,
            )
        if checked.returncode == 75:
            raise Blocked("the Windows pair driver reported a held lane")
        if checked.returncode:
            raise ValueError(f"{half} Windows AMD half failed its sealed checks")
        print(f"PASS Windows AMD {half} half")


def png(colour):
    """Create the 256-pixel colour control used as model input."""
    width = 256
    scanline = b"\0" + bytes(colour) * width

    def chunk(kind, data):
        return (
            struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))
        )

    image = (
        b"\x89PNG\r\n\x1a\n"
        + chunk(b"IHDR", struct.pack(">IIBBBBB", width, width, 8, 2, 0, 0, 0))
        + chunk(b"IDAT", zlib.compress(scanline * width))
        + chunk(b"IEND", b"")
    )
    return "data:image/png;base64," + base64.b64encode(image).decode("ascii")


def request(port, route, payload=None):
    """Read the real engine response over its fixture-only socket."""
    connection = HTTPConnection("127.0.0.1", port, timeout=90)
    try:
        if payload is None:
            connection.request("GET", route)
        else:
            connection.request(
                "POST", route, json.dumps(payload), {"Content-Type": "application/json"}
            )
        with connection.getresponse() as response:
            return response.status, json.load(response)
    finally:
        connection.close()


def image_request(port, colour):
    """Submit a current-turn image with the same prompt in all three cases."""
    return request(
        port,
        "/v1/chat/completions",
        {
            "messages": [
                {
                    "role": "user",
                    "content": [
                        {"type": "image_url", "image_url": {"url": png(colour)}},
                        {
                            "type": "text",
                            "text": "What colour is this image? Answer with one word.",
                        },
                    ],
                }
            ],
            "temperature": 0,
            "max_tokens": 24,
            "chat_template_kwargs": {"enable_thinking": False},
        },
    )


def check_vision(label, status, response):
    """Require distinct positive, blank and vision-off outcomes."""
    if label == "disabled":
        error = response.get("error", {}).get("message", "").lower()
        if status != 400 or not re.search(r"image|vision", error):
            raise ValueError("vision off must explicitly refuse current-turn images")
    else:
        if status != 200:
            raise ValueError(f"vision on refused the {label} image")
        answer = response["choices"][0]["message"]["content"].strip().rstrip(".").lower()
        if answer != {"known": "red", "blank": "white"}[label]:
            raise ValueError(f"the {label} image received the wrong colour")


def vision(binary, model, work, mode):
    """Own and stop one foreground packaged engine for each vision mode."""
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        port = sock.getsockname()[1]
    command = [
        str(binary),
        "--model",
        str(model),
        "--host",
        "127.0.0.1",
        "--port",
        str(port),
        "--vision",
        mode,
        "--sessions",
        "1",
    ]
    with (work / f"{mode}.log").open("wb") as log:
        proc = subprocess.Popen(command, cwd=work, stdout=log, stderr=subprocess.STDOUT)
        try:
            until = time.monotonic() + 300
            while proc.poll() is None and time.monotonic() < until:
                try:
                    status, info = request(port, "/model_info")
                except OSError:
                    time.sleep(0.5)
                    continue
                if status == 200 and info.get("has_image_understanding") is (mode == "on"):
                    break
                time.sleep(0.5)
            else:
                raise ValueError(f"the packaged engine did not get ready with vision {mode}")
            cases = (
                [("known", (220, 30, 30)), ("blank", (255, 255, 255))]
                if mode == "on"
                else [("disabled", (220, 30, 30))]
            )
            for label, colour in cases:
                check_vision(label, *image_request(port, colour))
                print(f"PASS Mac vision {label} control")
        finally:
            proc.terminate()
            try:
                proc.wait(25)
            except subprocess.TimeoutExpired:
                proc.kill()
                proc.wait()
                raise ValueError("the packaged engine did not stop cleanly")


def mac(root, work):
    """Run only when the packaged Metal engine can exercise #4689."""
    binary = Path(need("RAGON_4540_MAC_ENGINE")).resolve()
    model = Path(need("RAGON_4540_MAC_MODEL")).resolve()
    if not binary.is_file() or not model.is_dir():
        raise Blocked("stage a matching Mac engine and vision model")
    pin = json.loads((root / ".github" / "release-engine-macos.json").read_text(encoding="utf-8"))
    if digest(binary) != pin["ragon_serve_sha256"]:
        raise ValueError("the Mac engine differs from the packaged candidate")
    usage = subprocess.run([str(binary), "--help"], capture_output=True, timeout=30, check=False)
    if b"--vision" not in usage.stdout + usage.stderr:
        raise Blocked("the packaged Metal engine still lacks #4689")
    for mode in ("on", "off"):
        vision(binary, model, work, mode)


def check(target):
    """Confirm a booking and choose its native runner."""
    if platform.system() != {"windows": "Windows", "mac": "Darwin"}[target]:
        raise Blocked(f"book the native {target} platform")
    if need("RUN_PLATFORM") != target:
        raise ValueError("RUN_PLATFORM does not match the native wrapper")
    need("RAGON_NATIVE_BOOKING")
    root, _, pin = candidate()
    with tempfile.TemporaryDirectory(prefix="ragon-4540-") as directory:
        if target == "windows":
            windows(pin, Path(directory))
        else:
            mac(root, Path(directory))


if __name__ == "__main__":
    target = sys.argv[1]
    raise SystemExit(
        run(4540, "model" if target == "mac" else "two-nodes,model", lambda: check(target))
    )
