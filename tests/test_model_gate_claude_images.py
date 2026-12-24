"""Images on the Messages route (specs/DREAMFERENCE_RAGON_CLAUDE_API.md §4.2, row CA6)."""

import base64
import re
import sys
from pathlib import Path

import pytest

sys.path.insert(0, str(Path(__file__).parent / "fixtures"))
from test_model_gate_claude import NEW, OLD, Gate

DATA = "aGVsbG8="
# Pictures as the engine tells them: by their first bytes.
PICTURES = {
    "image/jpeg": b"\xff\xd8\xff\xe0 jpeg",
    "image/png": b"\x89PNG\r\n\x1a\n png",
    "image/gif": b"GIF89a\x01\0\x01\0\0\0\0,\0\0\0\0\x01\0\x01\0\0\x02\x02D\x01\0;",
    "image/webp": b"RIFF\x10\0\0\0WEBPVP8 ",
}
CALL = {"type": "tool_use", "id": "t1", "name": "look", "input": {}}


@pytest.fixture
def gate(tmp_path):
    running = Gate(tmp_path / "gate")
    yield running
    running.stop()


def image(media="image/png", **source):
    return {
        "type": "image",
        "source": {"type": "base64", "media_type": media, "data": DATA, **source},
    }


def seen(media="image/png"):
    return {"type": "image_url", "image_url": {"url": f"data:{media};base64,{DATA}"}}


def text(words):
    return {"type": "text", "text": words}


def user(*blocks):
    return {"role": "user", "content": list(blocks)}


@pytest.mark.parametrize("media", ["image/jpeg", "image/png", "image/gif", "image/webp"])
def test_an_image_in_a_turn_reaches_the_engine(gate, media):
    chat, compat = gate.sent(messages=[user(image(media))])
    assert chat["messages"] == [{"role": "user", "content": [seen(media)]}]
    assert compat == ""


@pytest.mark.xfail(
    strict=True, reason="bug #1389: GIF images are not accepted (PNG, JPEG and WebP are)"
)
def test_every_type_the_node_says_it_takes_is_answered(gate):
    gate.engine.server.reads_pictures = True
    said = gate.refused(messages=[user(image("image/tiff"))])
    named = re.findall(r"image/\w+", said)
    assert "image/png" in named
    refused = {}
    for media in named:
        data = base64.b64encode(PICTURES[media]).decode()
        status, _, body = gate.ask(messages=[user(image(media, data=data))])
        if status != 200:
            refused[media] = body["error"]["message"]
    assert refused == {}


def test_text_and_images_keep_their_order(gate):
    turn = user(text("a"), text("b"), image(), text("c"))
    chat, _ = gate.sent(NEW, messages=[turn])
    assert chat["messages"][0]["content"] == [text("a\n\nb"), seen(), text("c")]


@pytest.mark.parametrize(
    ("result", "content"),
    [
        ({"content": [image()]}, [seen()]),
        ({"content": [text("The screen:"), image()]}, [text("The screen:"), seen()]),
        ({"content": [image()], "is_error": True}, [text("Error: "), seen()]),
        ({"content": [text("no"), image()], "is_error": True}, [text("Error: no"), seen()]),
        ({"content": [text("a"), text("b")]}, "a\n\nb"),  # no image: a string, as before
        ({"content": [], "is_error": True}, "Error"),
    ],
)
def test_an_image_in_a_tool_result_reaches_the_engine(gate, result, content):
    turns = [
        user(text("look")),
        {"role": "assistant", "content": [CALL]},
        user({"type": "tool_result", "tool_use_id": "t1", **result}),
    ]
    chat, _ = gate.sent(messages=turns)
    assert chat["messages"][-1] == {"role": "tool", "tool_call_id": "t1", "content": content}


def test_an_image_inside_a_document_stays_in_its_place(gate):
    inner = {"type": "content", "content": [text("before"), image(), text("after")]}
    chat, compat = gate.sent(
        messages=[user({"type": "document", "source": inner}), user(text("?"))]
    )
    assert chat["messages"][0]["content"] == [
        text("<document>\nbefore"),
        seen(),
        text("after\n</document>\n\n?"),
    ]
    assert compat == "mapped=document"


@pytest.mark.parametrize(
    ("block", "said"),
    [
        (image("image/tiff"), "media_type: Input should be 'image/jpeg', 'image/png'"),
        (image(None), "media_type: Input should be"),
        (image(data=""), "data: Field required"),
        (image(data=7), "data: Field required"),
        ({"type": "image"}, "image.source: Field required"),
        (image(type="other"), "Input should be 'base64', 'url' or 'file'"),
        (
            {"type": "image", "source": {"type": "url", "url": "ftp://x/a.png"}},
            "Only http and https",
        ),
        ({"type": "image", "source": {"type": "file", "file_id": "f"}}, "not by file"),
    ],
)
def test_an_image_the_node_cannot_pass_on_is_refused(gate, block, said):
    assert said in gate.refused(messages=[user(block)])


def test_an_image_in_an_assistant_turn_is_refused(gate):
    turns = [user(text("a")), {"role": "assistant", "content": [image()]}, user(text("b"))]
    assert "image block is not supported" in gate.refused(messages=turns)


@pytest.mark.parametrize("vision", [False, None])
def test_an_engine_without_images_refuses_and_never_drops_one(gate, vision):
    gate.engine.server.vision = vision
    said = gate.refused(messages=[user(image())])
    assert said.startswith("The model this node serves on ") and "does not take images" in said
    assert gate.refused(messages=[user(image())], stream=True) == said
    gate.sent()  # a request without an image is served


@pytest.mark.parametrize("vision", [True, False, None])
def test_the_model_list_says_whether_images_are_seen(gate, vision):
    gate.engine.server.vision = vision
    _, _, body = gate.call("GET", "/v1/models", headers=OLD)
    assert body["data"][0]["capabilities"]["image_input"] == {"supported": vision is True}


def test_the_engines_own_refusal_of_an_image_is_an_invalid_request(gate):
    sentence = "the image's base64 payload is malformed"
    gate.engine.queue({"error": {"message": sentence, "code": "invalid_image"}}, 400)
    status, _, body = gate.ask(messages=[user(image())])
    assert (status, body["error"]) == (
        400,
        {"type": "invalid_request_error", "message": sentence},
    )


def test_transformations_are_named(gate):
    block = {**image(), "transformations": {"oversized_image": "downsize"}}
    assert gate.sent(messages=[user(block)])[1] == "ignored=transformations"
