"""Images given by URL on the Messages route: the node fetches them (RAGON_CLAUDE_API CL-21, CA6).

The gate, its accounts service with the air-gap level, and the web server are real; the names are
public ones that lead to this machine (`fixtures/picture_web.py`).
"""

import base64
import http.client
import json
import ssl
import sys
import time
from pathlib import Path

import pytest

sys.path.insert(0, str(Path(__file__).parent / "fixtures"))
from picture_web import PNG, PUBLIC, PictureWeb, level_off
from test_model_gate_claude import ASK, OLD, Gate
from test_model_gate_claude_access import Node

from dreamference.vllm_server import model_gate_claude
from dreamference.vllm_server import model_gate_claude_images as images
from dreamference.vllm_server.model_gate_service import ModelGateService

Images = images.ModelGateClaudeImages
URL = "http://pictures.example/a.png"
CALL = {"type": "tool_use", "id": "t1", "name": "look", "input": {}}


@pytest.fixture
def node(tmp_path, monkeypatch):
    """A gate whose air gap is off, without an accounts service."""
    running = Gate(tmp_path / "gate")
    running.service.auth.fetch = level_off
    monkeypatch.setattr(
        ModelGateService, "log", classmethod(lambda cls, line: running.lines.append(line))
    )
    yield running
    running.stop()


@pytest.fixture
def levelled(monkeypatch):
    """A gate with an accounts service, which tells its level."""
    running = Node(monkeypatch)
    yield running
    running.close()


@pytest.fixture
def web(monkeypatch):
    running = PictureWeb().start(monkeypatch)
    yield running
    running.stop()


def image(url=URL):
    return {"type": "image", "source": {"type": "url", "url": url}}


def seen(data=PNG, media="image/png"):
    url = f"data:{media};base64,{base64.b64encode(data).decode()}"
    return {"type": "image_url", "image_url": {"url": url}}


def user(*blocks):
    return {"role": "user", "content": list(blocks)}


def content(node, *blocks):
    """The first turn as the engine got it."""
    return node.sent(messages=[user(*blocks)])[0]["messages"][0]["content"]


def refused(node, url=URL):
    return node.refused(messages=[user(image(url))])


# -- what the engine gets --------------------------------------------------------------------------


def test_an_image_by_url_reaches_the_engine_as_data(node, web):
    assert content(node, {"type": "text", "text": "a"}, image()) == [
        {"type": "text", "text": "a"},
        seen(),
    ]
    assert web.seen == [("pictures.example", "/a.png")]
    assert web.dialed == [(PUBLIC, 80, None)]  # the address that was checked


def test_in_a_tool_result_and_in_a_document_too(node, web):
    document = {"type": "document", "source": {"type": "content", "content": [image()]}}
    turns = [
        user(document),
        {"role": "assistant", "content": [CALL]},
        user({"type": "tool_result", "tool_use_id": "t1", "content": [image()]}),
    ]
    chat, _ = node.sent(messages=turns)
    assert seen() in chat["messages"][0]["content"]
    assert chat["messages"][-1] == {"role": "tool", "tool_call_id": "t1", "content": [seen()]}
    assert len(web.seen) == 1  # the same URL is fetched once


@pytest.mark.parametrize("route", ["messages", "stream", "count_tokens"])
@pytest.mark.parametrize("source", ["data", "url"])
def test_a_gif_in_a_fetched_page_sent_back_is_left_out_and_named(node, web, source, route):
    """A 400 would come again at every later turn: the client sends its history back as it is."""
    raw = b"GIF89a gif"
    web.pages["/a.png"] = (200, {"Content-Type": "image/gif"}, raw)
    picture = image()
    if source == "data":
        data = base64.b64encode(raw).decode()
        picture["source"] = {"type": "base64", "media_type": "image/gif", "data": data}
    page = {"type": "web_fetch_result", "url": "https://example.com/"}
    page["content"] = {"type": "document", "source": {"type": "content", "content": [picture]}}
    call = {"type": "server_tool_use", "id": "s1", "name": "web_fetch"}
    call["input"] = {"url": page["url"]}
    fetched = {"type": "web_fetch_tool_result", "tool_use_id": "s1", "content": page}
    turns = [user({"type": "text", "text": "look"}), {"role": "assistant", "content": [call]}]
    turns[1]["content"].append(fetched)
    turns.append(user({"type": "text", "text": "and?"}))
    path, asked = "/v1/messages", {**ASK, "messages": turns}
    if route == "count_tokens":
        path = f"{path}/count_tokens"
        del asked["max_tokens"]
    asked |= {"stream": True} if route == "stream" else {}
    client = http.client.HTTPConnection("127.0.0.1", node.port, timeout=20)
    client.request("POST", path, json.dumps(asked), OLD)
    answer = client.getresponse()
    answer.read()
    client.close()
    assert answer.status == 200
    engine = node.engine
    (got,) = engine.counted if route == "count_tokens" else engine.generated
    assert "[This document could not be read on this node.]" in str(got)
    assert "image" not in str(got)
    assert web.seen == []
    assert answer.getheader("ragon-compat") == "ignored=document"


def test_a_stream_and_a_token_count_never_pass_the_url_on(node, web):
    turns = [user(image())]
    client = http.client.HTTPConnection("127.0.0.1", node.port, timeout=20)
    client.request(
        "POST", "/v1/messages", json.dumps({**ASK, "messages": turns, "stream": True}), OLD
    )
    assert b"message_stop" in client.getresponse().read()
    client.close()
    assert node.engine.generated[-1]["messages"][0]["content"] == [seen()]
    asked = {"model": ASK["model"], "messages": turns}
    assert node.call("POST", "/v1/messages/count_tokens", asked, OLD)[0] == 200
    assert node.engine.counted[-1]["messages"][0]["content"] == [seen()]


@pytest.mark.parametrize(
    ("data", "media"),
    [
        (b"\xff\xd8\xff\xe0 jpeg", "image/jpeg"),
        (b"RIFF\x10\0\0\0WEBPVP8 ", "image/webp"),
    ],
)
def test_the_type_is_read_from_the_image_and_not_from_its_server(node, web, data, media):
    web.pages["/a.png"] = (200, {"Content-Type": "text/html"}, data)
    assert content(node, image()) == [seen(data, media)]


@pytest.mark.parametrize(
    ("headers", "body"),
    [
        ({"Content-Length": str(len(PNG))}, PNG),
        (
            {"Transfer-Encoding": "chunked"},
            b"5;x=y\r\n%b\r\n%x\r\n%b\r\n0\r\n\r\n" % (PNG[:5], len(PNG) - 5, PNG[5:]),
        ),
    ],
)
def test_a_body_is_read_as_its_server_delimits_it(node, web, headers, body):
    web.pages["/a.png"] = (200, headers, body)
    assert content(node, image()) == [seen()]


def test_a_url_is_asked_for_as_it_is_written(node, web):
    web.pages["/%C3%A9%20b.png?k=1&s=%2F"] = (200, {}, PNG)
    url = "http://PICTURES.example:8080/\u00e9 b.png?k=1&s=%2F#part"
    assert content(node, image(url)) == [seen()]
    assert web.seen == [("pictures.example:8080", "/%C3%A9%20b.png?k=1&s=%2F")]
    assert web.dialed == [(PUBLIC, 8080, None)]


def test_https_checks_the_certificate_for_the_name(node, web, monkeypatch, tmp_path):
    certificate = web.certify(tmp_path, "pictures.example")
    trusted = ssl.create_default_context(cafile=certificate)
    monkeypatch.setattr(Images, "trusted", classmethod(lambda cls: trusted))
    assert content(node, image("https://pictures.example/a.png")) == [seen()]
    assert web.dialed == [(PUBLIC, 443, "pictures.example")]
    assert "did not give a usable answer" in refused(node, "https://other.example/a.png")
    assert len(web.seen) == 1
    monkeypatch.undo()
    assert Images.trusted().verify_mode == ssl.CERT_REQUIRED
    assert Images.trusted().check_hostname is True


def test_the_next_address_is_tried_when_one_does_not_answer(node, web, monkeypatch):
    web.names["pictures.example"] = ["8.8.8.8", PUBLIC]
    here = Images.dial

    async def dial(cls, address, port, name):
        if address == "8.8.8.8":
            raise ConnectionRefusedError
        return await here(address, port, name)

    monkeypatch.setattr(Images, "dial", classmethod(dial))
    assert content(node, image()) == [seen()]


# -- the air gap -----------------------------------------------------------------------------------


@pytest.mark.parametrize("level", ["on", "", None])
def test_with_the_air_gap_on_nothing_is_fetched(levelled, web, level):
    """For a client on this machine too; a level that cannot be told counts as on."""
    levelled.level = level
    said = refused(levelled)
    assert said == (images.AIRGAPPED if level == "on" else images.UNKNOWN)
    assert "base64" in said
    assert web.asked == web.seen == []  # no name was looked up either
    data = {"type": "base64", "media_type": "image/png", "data": base64.b64encode(PNG).decode()}
    assert content(levelled, {"type": "image", "source": data}) == [seen()]


def test_without_the_accounts_service_nothing_is_fetched(levelled, web):
    levelled.stop_accounts()
    assert refused(levelled) == images.UNKNOWN
    assert web.asked == []


def test_the_level_is_asked_for_only_when_there_is_a_url(levelled, web):
    levelled.sent()
    assert levelled.asked == 0
    assert content(levelled, image()) == [seen()]
    assert levelled.asked == 1


# -- a request that is refused fetches nothing -----------------------------------------------------


def test_an_engine_without_images_refuses_first(node, web):
    node.engine.server.vision = False
    assert "does not take images" in refused(node)
    assert web.asked == []


def test_a_request_with_another_mistake_fetches_nothing(node, web):
    node.refused(messages=[user(image()), user({"type": "text", "text": ""})])
    node.refused(messages=[user(image())], temperature="hot")
    assert web.asked == []


@pytest.mark.parametrize(
    ("url", "said"),
    [
        (None, "source.url.url: Field required"),
        ("", "source.url.url: Field required"),
        ("file:///etc/passwd", "Only http and https"),
        ("data:image/png;base64,eA==", "Only http and https"),
        ("http://", "only http and https URLs are fetched"),
        ("http://a.example:99999/", "not a valid URL"),
        ("http://[::1/", "not a valid URL"),
        ("http://user:secret@a.example/", "a user name or a password"),
    ],
)
def test_a_url_that_is_none_is_refused(node, web, url, said):
    assert said in refused(node, url)
    assert web.asked == []


PORT_ZERO = pytest.mark.xfail(strict=True, reason="bug #910: port 0 becomes the scheme's port")


@PORT_ZERO
@pytest.mark.parametrize("scheme", ["http", "https"])
@pytest.mark.parametrize("port", ["0", "000"])
def test_port_zero_is_refused_and_never_replaced(node, web, scheme, port):
    url = f"{scheme}://zero.example:{port}/a.png"
    assert "it is not a valid URL" in refused(node, url)
    assert web.asked == []
    web.pages["/hop"] = (302, {"Location": url}, b"")
    assert "it is not a valid URL" in refused(node, "http://pictures.example/hop")
    assert web.asked == ["pictures.example"]


@pytest.mark.parametrize(("written", "port"), [("", 80), (":", 80), (":80", 80), (":1", 1)])
def test_only_a_url_without_a_port_gets_its_schemes(node, web, written, port):
    assert content(node, image(f"http://pictures.example{written}/a.png")) == [seen()]
    assert web.dialed == [(PUBLIC, port, None)]


# -- the node's own network ------------------------------------------------------------------------

INSIDE = [
    "127.0.0.1",
    "10.0.0.5",
    "172.16.0.1",
    "192.168.1.1",
    "169.254.169.254",
    "100.64.0.1",
    "0.0.0.0",
    "224.0.0.251",
    "255.255.255.255",
    "::1",
    "::",
    "fe80::1%eth0",
    "fd00::1",
    "fec0::1",
    "4000::1",
    "ff0e::1",
    "::ffff:127.0.0.1",
    "::ffff:10.0.0.5",
    "64:ff9b::7f00:1",
    "64:ff9b:1::1",
    "2002:7f00:1::",
    "2001:0:1::1",
]


@pytest.mark.parametrize("address", INSIDE)
def test_an_address_inside_is_never_asked(node, web, address):
    for addresses in ([address], [PUBLIC, address]):
        web.names["pictures.example"] = addresses
        assert "did not give a usable answer" in refused(node)
    web.pages["/hop"] = (302, {"Location": "http://inside.example/a.png"}, b"")
    web.names = {"inside.example": [address]}
    assert "did not give a usable answer" in refused(node, "http://pictures.example/hop")
    assert web.seen == [("pictures.example", "/hop")]
    assert web.dialed == [(PUBLIC, 80, None)]


@pytest.mark.parametrize(
    "address", [PUBLIC, "2606:4700::1111", "64:ff9b::808:808", "::ffff:8.8.8.8"]
)
def test_a_public_address_is_one(address):
    assert Images.is_public(address) is True


def test_a_public_address_of_the_local_network_is_not(node, monkeypatch):
    import ipaddress

    here = [ipaddress.ip_network("2606:4700::/64")]
    monkeypatch.setattr(images.ClaudeAccess, "networks", classmethod(lambda cls: here))
    assert Images.is_public("2606:4700::1111") is False
    assert Images.is_public("2606:4701::1111") is True


@pytest.mark.parametrize("host", ["127.0.0.1", "localhost", "2130706433", "127.1", "[::1]"])
def test_however_this_machine_is_written(node, host):
    """The system's own name lookup, and a server that listens there."""
    web = PictureWeb()
    try:
        assert "did not give a usable answer" in refused(node, f"http://{host}:{web.port}/a.png")
        web.server.socket.settimeout(0.05)
        with pytest.raises(TimeoutError):
            web.server.socket.accept()
    finally:
        web.server.server_close()


# -- redirects and limits --------------------------------------------------------------------------


def test_a_redirect_is_followed(node, web):
    web.pages["/hop"] = (302, {"Location": "/next"}, b"")
    web.pages["/next"] = (307, {"Location": "http://cdn.example/a.png"}, b"")
    assert content(node, image("http://pictures.example/hop")) == [seen()]
    assert web.asked == ["pictures.example", "pictures.example", "cdn.example"]


def test_a_redirect_to_a_malformed_address_is_refused(node, web):
    """The client gets the usual 400, for each place in which the address is found malformed."""
    for told in ("http://[::1/a.png", "//[/a.png", "http://pictures.example:port/a.png"):
        web.pages["/hop"] = (302, {"Location": told}, b"")
        assert "it is not a valid URL" in refused(node, "http://pictures.example/hop"), told
    assert {path for _, path in web.seen} == {"/hop"}


@pytest.mark.parametrize(
    ("sent", "asked"),
    [
        ("/café.png".encode(), "/caf%C3%A9.png"),
        ("/é b.png?k=é".encode(), "/%C3%A9%20b.png?k=%C3%A9"),
        (b"/\xe9.png", "/%E9.png"),  # not UTF-8: the bytes as they came
        (b"/%C3%A9.png", "/%C3%A9.png"),
    ],
)
def test_a_redirect_with_utf8_bytes_is_asked_for_at_those_bytes(node, web, sent, asked):
    web.pages["/hop"] = (302, {"Location": sent.decode("latin-1")}, b"")
    web.pages[asked] = (200, {}, PNG)
    assert content(node, image("http://pictures.example/hop")) == [seen()]
    assert [path for _, path in web.seen] == ["/hop", asked]


def test_a_redirect_to_a_host_in_utf8_bytes_is_followed(node, web):
    told = "http://bücher.example/a.png".encode().decode("latin-1")
    web.pages["/hop"] = (302, {"Location": told}, b"")
    assert content(node, image("http://pictures.example/hop")) == [seen()]
    assert web.asked == ["pictures.example", "xn--bcher-kva.example"]


@pytest.mark.parametrize(
    ("page", "said"),
    [
        ((302, {"Location": "http://[::1/a.png"}, b""), "not a valid URL"),
        ((302, {"Location": "/a.png"}, b""), "redirects too often"),
        ((302, {"Location": "ftp://x.example/a.png"}, b""), "only http and https"),
        ((302, {}, b""), "its server answered 302"),
        ((404, {}, PNG), "its server answered 404"),
        ((200, {}, b"<html>"), "not a JPEG, PNG or WebP"),
        ((200, {}, b""), "not a JPEG, PNG or WebP"),
        ((200, {"Content-Type": "image/gif"}, b"GIF89a gif"), "does not take GIF images"),
        ((200, {"Content-Type": "image/png"}, b"GIF87a"), "does not take GIF images"),
        ((200, {"Content-Length": str(images.IMAGE_LIMIT + 1)}, PNG), "larger than 5 MB"),
        ((200, {"Transfer-Encoding": "chunked"}, b"500001\r\n"), "larger than 5 MB"),
        ((200, {}, PNG + bytes(images.IMAGE_LIMIT)), "larger than 5 MB"),
        ((200, {"Content-Length": "1000"}, PNG), "a usable answer"),
        ((200, {"Content-Length": "-1"}, PNG), "a usable answer"),
        ((200, {"Transfer-Encoding": "chunked"}, b"-5\r\n" + PNG), "a usable answer"),
        ((200, {"X": "y" * images.HEAD_LIMIT}, PNG), "a usable answer"),
    ],
)
def test_what_is_no_image_within_the_limits_is_refused(node, web, page, said):
    web.pages["/a.png"] = page
    assert said in refused(node)
    assert len(web.seen) == (images.MOST_REDIRECTS + 1 if "often" in said else 1)


def test_an_image_of_the_whole_limit_is_taken(node, web):
    data = PNG + bytes(images.IMAGE_LIMIT - len(PNG))
    web.pages["/a.png"] = (200, {}, data)
    assert content(node, image()) == [seen(data)]


def test_the_whole_request_keeps_its_limit(node, web, monkeypatch):
    """Every place counts, also where one URL is in many: the engine is sent them all."""
    data = PNG + bytes(20_000)
    web.pages["/a.png"] = (200, {}, data)
    size = len(seen(data)["image_url"]["url"])
    monkeypatch.setattr(model_gate_claude, "BODY_LIMIT", 3 * size)
    assert content(node, *[image()] * 3) == [seen(data)] * 3
    before = len(node.engine.generated)
    web.seen.clear()
    late = image("http://pictures.example/late.png")
    status, _, body = node.ask(messages=[user(*[image()] * 4, late)])
    assert (status, body["error"]["type"]) == (413, "request_too_large")
    assert web.seen == [("pictures.example", "/a.png")]  # nothing more is fetched
    assert len(node.engine.generated) == before


def picture(size):
    return PNG + bytes(size - len(PNG))


def inline(data):
    source = {"type": "base64", "media_type": "image/png", "data": base64.b64encode(data).decode()}
    return {"type": "image", "source": source}


def length(*pictures):
    """What pictures count: as the engine is sent them."""
    return sum(len(seen(data)["image_url"]["url"]) for data in pictures)


def too_large(node, *blocks, route="messages"):
    """A request that is refused for its size before the engine sees any of it."""
    engine = node.engine
    before = len(engine.generated), len(engine.counted)
    status, body = answer(node, *blocks, route=route)
    assert (status, body["error"]["type"]) == (413, "request_too_large")
    assert (len(engine.generated), len(engine.counted)) == before


def answer(node, *blocks, route="messages"):
    """A route's status and its body, the events of a stream as bytes."""
    path, asked = "/v1/messages", {**ASK, "messages": [user(*blocks)]}
    if route == "count_tokens":
        path = f"{path}/count_tokens"
        del asked["max_tokens"]
    asked |= {"stream": True} if route == "stream" else {}
    client = http.client.HTTPConnection("127.0.0.1", node.port, timeout=20)
    client.request("POST", path, json.dumps(asked), OLD)
    got = client.getresponse()
    status, body = got.status, got.read()
    client.close()
    return status, body if status == 200 else json.loads(body)


ROUTES = ["messages", "stream", "count_tokens"]
TOGETHER = pytest.mark.xfail(strict=True, reason="bug #910: inline images are not counted")
UNBOUNDED = pytest.mark.xfail(strict=True, reason="bug #910: a fetch reads past the allowance")


@pytest.mark.parametrize("route", ROUTES)
@pytest.mark.parametrize("url_first", [False, True])
@pytest.mark.parametrize("over", [0, pytest.param(1, marks=TOGETHER)])
def test_inline_and_fetched_images_share_the_limit(node, web, monkeypatch, over, url_first, route):
    sent, fetched = picture(3000), picture(1500)
    web.pages["/a.png"] = (200, {}, fetched)
    monkeypatch.setattr(model_gate_claude, "BODY_LIMIT", length(sent, fetched) - over)
    blocks = [image(), inline(sent)] if url_first else [inline(sent), image()]
    if over:
        too_large(node, *blocks, route=route)
        return
    assert answer(node, *blocks, route=route)[0] == 200
    engine = node.engine
    (got,) = engine.counted if route == "count_tokens" else engine.generated
    shown = [seen(fetched), seen(sent)] if url_first else [seen(sent), seen(fetched)]
    assert got["messages"][0]["content"] == shown


@pytest.mark.parametrize("over", [0, 1])
def test_inline_images_alone_keep_the_limit_of_the_body_they_are_in(
    levelled, web, monkeypatch, over
):
    """The body is always longer than its images are for the engine."""
    blocks = [inline(picture(3000)), inline(picture(1500))]
    whole = len(json.dumps({**ASK, "messages": [user(*blocks)]}))
    assert whole > length(picture(3000), picture(1500))
    monkeypatch.setattr(model_gate_claude, "BODY_LIMIT", whole - over)
    if over:
        too_large(levelled, *blocks)
    else:
        assert answer(levelled, *blocks)[0] == 200
    assert levelled.asked == 0 and web.asked == []


@pytest.mark.parametrize("over", [0, 1])
def test_fetched_images_alone_keep_the_limit(node, web, monkeypatch, over):
    web.pages |= {"/a.png": (200, {}, picture(3000)), "/b.png": (200, {}, picture(1500))}
    monkeypatch.setattr(
        model_gate_claude, "BODY_LIMIT", length(picture(3000), picture(1500)) - over
    )
    blocks = [image(), image("http://pictures.example/b.png")]
    if over:
        too_large(node, *blocks)
    else:
        assert content(node, *blocks) == [seen(picture(3000)), seen(picture(1500))]


@UNBOUNDED
def test_with_the_allowance_used_up_no_other_image_is_asked_for(node, web, monkeypatch):
    web.pages["/a.png"] = (200, {}, picture(3000))
    monkeypatch.setattr(model_gate_claude, "BODY_LIMIT", length(picture(3000)))
    too_large(node, image(), image("http://late.example/b.png"))
    assert web.asked == ["pictures.example"]


@UNBOUNDED
@pytest.mark.parametrize("places", [1, 3])
@pytest.mark.parametrize(
    ("headers", "start"),
    [
        ({"Content-Length": "6000"}, PNG),
        ({"Transfer-Encoding": "chunked"}, b"1770\r\n" + PNG),
        ({}, picture(6000)),
    ],
    ids=["length", "chunked", "to-the-end"],
)
def test_a_download_ends_with_the_allowance(node, web, monkeypatch, headers, start, places):
    """The rest of the picture never comes: a gate that waits for it gives another answer.

    A picture in three places may have a third of the allowance.
    """
    monkeypatch.setattr(images, "FETCH_TIMEOUT_S", 2)
    web.pages["/a.png"] = (200, headers, [start, 30])
    sent = picture(3000)
    cap = length(sent) + length(picture(6000)) * places - 1
    monkeypatch.setattr(model_gate_claude, "BODY_LIMIT", cap)
    too_large(node, inline(sent), *[image()] * places)


def test_a_slow_server_is_given_up(node, web, monkeypatch):
    monkeypatch.setattr(images, "FETCH_TIMEOUT_S", 0.3)
    web.pages["/a.png"] = (200, {}, [PNG[:9], 30])
    started = time.monotonic()
    assert "took longer than" in refused(node)
    assert time.monotonic() - started < 5


def test_a_client_that_leaves_ends_the_download(node, web):
    web.pages["/a.png"] = (200, {}, [PNG[:9], *[0.05, b"x" * 65536] * 60])
    client = http.client.HTTPConnection("127.0.0.1", node.port, timeout=20)
    client.request("POST", "/v1/messages", json.dumps({**ASK, "messages": [user(image())]}), OLD)
    while not web.seen:
        time.sleep(0.01)
    client.close()
    assert web.gone.wait(2)  # the picture itself would take three seconds
    assert node.engine.generated == []


def test_a_refusal_does_not_repeat_what_may_be_a_secret(node, web):
    said = refused(node, "http://pictures.example/none?token=s3cret")
    assert "http://pictures.example/none could not be fetched" in said and "s3cret" not in said
    assert not [line for line in node.lines if "s3cret" in line]
