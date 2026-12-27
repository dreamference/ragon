"""The Mac node's Image-search daemon with its real embedder (tracker #849).

The process is the one that launchd starts: the command and the environment come from
`mac_sidecars.images_plist`, only the ports are free ones. In it run ONNX Runtime, the tokenizer,
the SigLIP backend, both listeners and the image store, none of them replaced. The model is a small
one, written here in ONNX's own format with the outputs of the shipped one (`last_hidden_state`
first, then `pooler_output`): a text's vector is the colour that it names, a picture's vector is its
mean colour. The one stand-in is SearXNG, which a build machine cannot ask.

The packages of the daemon are not in the development environment. `RAGON_MAC_SIDECARS_PYTHON` names
the Python that has them: job `image-daemon` of mac-engine.yml gives the one inside the packed
tarball. Without them the tests skip, and with `RAGON_RELEASE_GATE=1` they fail.
"""

from __future__ import annotations

import io
import json
import math
import os
import plistlib
import struct
import subprocess
import sys
import time
import urllib.request
from collections.abc import Iterator
from pathlib import Path
from typing import Any, Final, NamedTuple

import image_conformance as ic
import pytest

from dreamference.chat import image_search_service, mac_sidecars

pytestmark = pytest.mark.skipif(sys.platform == "win32", reason="the daemon of a Mac node")

PYTHON_ENV: Final[str] = "RAGON_MAC_SIDECARS_PYTHON"
PACKAGES: Final[str] = (
    "import dreamference.chat.siglip_onnx_server, numpy, onnxruntime, PIL, tokenizers"
)
SECRET: Final[str] = "mac-image-daemon"
START_S: Final[float] = 60.0
WORDS: Final[dict[str, tuple[float, float, float]]] = {
    "<unk>": (0, 0, 0),
    "<pad>": (0, 0, 0),
    "red": (1, -1, -1),
    "blue": (-1, -1, 1),
}
RED: Final[tuple[int, int, int]] = (255, 0, 0)
BLUE: Final[tuple[int, int, int]] = (0, 0, 255)
FLOAT, INT64 = 1, 7


# -- a model file, in ONNX's protobuf format ----------------------------------------------------


def _varint(value: int) -> bytes:
    out = bytearray()
    while value > 0x7F:
        out.append(value & 0x7F | 0x80)
        value >>= 7
    return bytes([*out, value])


def _field(number: int, value: int | str | bytes) -> bytes:
    if isinstance(value, int):
        return _varint(number << 3) + _varint(value)
    raw = value.encode() if isinstance(value, str) else value
    return _varint(number << 3 | 2) + _varint(len(raw)) + raw


def _node(op: str, inputs: list[str], output: str, **attributes: int | list[int]) -> bytes:
    body = b"".join(_field(1, name) for name in inputs) + _field(2, output) + _field(4, op)
    for name, value in attributes.items():
        if isinstance(value, int):
            attribute = _field(1, name) + _field(3, value) + _field(20, 2)
        else:
            attribute = _field(1, name) + b"".join(_field(8, i) for i in value) + _field(20, 7)
        body += _field(5, attribute)
    return _field(1, body)


def _value(name: str, kind: int, shape: list[int | str]) -> bytes:
    dims = b"".join(_field(1, _field(1 if isinstance(d, int) else 2, d)) for d in shape)
    return _field(1, name) + _field(2, _field(1, _field(1, kind) + _field(2, dims)))


def _model(nodes: list[bytes], given: bytes, outputs: list[bytes], tables: bytes = b"") -> bytes:
    graph = b"".join(nodes) + _field(2, "tower") + tables + _field(11, given)
    graph += b"".join(_field(12, output) for output in outputs)
    return _field(1, 8) + _field(7, graph) + _field(8, _field(1, "") + _field(2, 13))


def _write_model(folder: Path) -> None:
    """The three files of the model folder, under the shipped names."""
    table = struct.pack(f"<{3 * len(WORDS)}f", *(x for colour in WORDS.values() for x in colour))
    words = _field(1, len(WORDS)) + _field(1, 3) + _field(2, FLOAT) + _field(8, "words")
    text = _model(
        [
            _node("Gather", ["words", "input_ids"], "last_hidden_state"),
            _node("ReduceMean", ["last_hidden_state"], "pooler_output", axes=[1], keepdims=0),
        ],
        _value("input_ids", INT64, ["batch", 64]),
        [
            _value("last_hidden_state", FLOAT, ["batch", 64, 3]),
            _value("pooler_output", FLOAT, ["batch", 3]),
        ],
        _field(5, words + _field(9, table)),
    )
    # The sequence output is the opposite colour: whoever reads it instead of the pooled one ranks
    # the pictures the wrong way round.
    vision = _model(
        [
            _node("ReduceMean", ["pixel_values"], "rows", axes=[3], keepdims=0),
            _node("ReduceMean", ["rows"], "pooler_output", axes=[2], keepdims=0),
            _node("Transpose", ["rows"], "sequence", perm=[0, 2, 1]),
            _node("Neg", ["sequence"], "last_hidden_state"),
        ],
        _value("pixel_values", FLOAT, ["batch", 3, 224, 224]),
        [
            _value("last_hidden_state", FLOAT, ["batch", 224, 3]),
            _value("pooler_output", FLOAT, ["batch", 3]),
        ],
    )
    tokenizer = {
        "version": "1.0",
        "added_tokens": [],
        "pre_tokenizer": {"type": "Whitespace"},
        "model": {
            "type": "WordLevel",
            "vocab": {word: n for n, word in enumerate(WORDS)},
            "unk_token": "<unk>",
        },
    }
    (folder / "text_model.onnx").write_bytes(text)
    (folder / "vision_model.onnx").write_bytes(vision)
    (folder / "tokenizer.json").write_text(json.dumps(tokenizer), encoding="utf-8")


# -- the daemon ---------------------------------------------------------------------------------


class Daemon(NamedTuple):
    """The running daemon: its two addresses, its process and the SearXNG it asks."""

    embedder: str
    search: str
    process: subprocess.Popen
    upstreams: ic.Upstreams


def _picture(colour: tuple[int, int, int]) -> bytes:
    from PIL import Image

    buffer = io.BytesIO()
    Image.new("RGB", (40, 30), colour).save(buffer, "PNG")
    return buffer.getvalue()


def _python() -> str:
    python = os.environ.get(PYTHON_ENV) or sys.executable
    probe = subprocess.run([python, "-I", "-c", PACKAGES], capture_output=True, text=True)
    if probe.returncode:
        message = f"{python} cannot run the Image-search daemon: {probe.stderr.strip()[-300:]}"
        if os.environ.get("RAGON_RELEASE_GATE") == "1":
            pytest.fail(f"RAGON_RELEASE_GATE=1 but {message}")
        pytest.skip(message)
    return python


def _await_health(daemon: Daemon, log: Path) -> None:
    deadline = time.monotonic() + START_S
    waiting = [daemon.embedder, daemon.search]
    while waiting:
        if daemon.process.poll() is not None or time.monotonic() > deadline:
            pytest.fail(f"no /health at {waiting}: {log.read_text(errors='replace')[-2000:]}")
        try:
            with urllib.request.urlopen(f"{waiting[0]}/health", timeout=2) as answer:
                assert answer.status == 200
            waiting.pop(0)
        except OSError:
            time.sleep(0.1)


@pytest.fixture
def daemon(tmp_path: Path) -> Iterator[Daemon]:
    """The daemon as launchd starts it, on free ports, with nine pictures in its store."""
    python = _python()
    models = tmp_path / "images"
    models.mkdir()
    _write_model(models)
    store = mac_sidecars.images_store(str(models))
    (store / "data").mkdir(parents=True)
    (store / mac_sidecars.SECRET_NAME).write_text(SECRET, encoding="utf-8")
    upstreams = ic.Upstreams()
    results = []
    known = image_search_service.ImageStore(str(store / "data"))
    # The red one is the ninth: without the embedder only the first eight are looked at.
    for n in range(9):
        name = "red" if n == 8 else f"blue {n}"
        url = f"https://pictures.example/{n}.png"
        known.persist(url, _picture(RED if n == 8 else BLUE), name, None)
        results.append({"img_src": url, "title": name})
    upstreams.script({"searxng": {"results": results}})

    job = plistlib.loads(mac_sidecars.images_plist(python, str(models), str(tmp_path), 1 << 30))
    embedder, search = ic.free_port(), ic.free_port()
    argv = job["ProgramArguments"]
    argv[argv.index("--image-search-port") + 1] = str(search)
    environment = job["EnvironmentVariables"] | {
        image_search_service.SIGLIP_URL_ENV: f"http://127.0.0.1:{embedder}",
        image_search_service.SEARXNG_URL_ENV: upstreams.searxng_base,
    }
    log = tmp_path / "images.log"
    with log.open("wb") as output:
        process = subprocess.Popen(
            [*argv, "--port", str(embedder)], env=environment, stdout=output, stderr=output
        )
    running = Daemon(
        f"http://127.0.0.1:{embedder}", f"http://127.0.0.1:{search}", process, upstreams
    )
    try:
        _await_health(running, log)
        yield running
    finally:
        process.kill()
        process.wait(timeout=10)
        upstreams.close()


def _post(url: str, body: dict[str, Any], headers: dict[str, str] | None = None) -> dict[str, Any]:
    request = urllib.request.Request(
        url, json.dumps(body).encode(), {"Content-Type": "application/json"} | (headers or {})
    )
    with urllib.request.urlopen(request, timeout=30) as answer:
        return json.load(answer)


def test_the_real_embedder_gives_a_text_and_its_picture_the_same_direction(daemon):
    client = image_search_service.SiglipClient(daemon.embedder)
    red, blue = client.score("Red", [_picture(RED), _picture(BLUE)])
    assert red == pytest.approx(1.0, abs=1e-3)
    assert blue == pytest.approx(-1 / 3, abs=1e-3)
    rows = _post(f"{daemon.embedder}/embeddings", {"input": ["blue"], "modality": "text"})["data"]
    side = 1 / math.sqrt(3)
    assert rows[0]["embedding"] == pytest.approx([-side, -side, side], abs=1e-5)


def test_a_search_finds_the_picture_that_only_the_embedder_can_pick(daemon):
    headers = {image_search_service.AUTH_HEADER: SECRET}
    answer = _post(f"{daemon.search}/search", {"queries": ["red"], "count": 1}, headers)
    assert answer["response"].startswith("![red](/images/"), answer
    assert [asked["q"] for asked in daemon.upstreams.searxng_log] == ["red"]
