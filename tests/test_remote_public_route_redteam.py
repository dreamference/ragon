"""Attacks on the public route: names that try to add configuration, and PROXY headers that lie."""

import struct

import pytest

from dreamference.remote.remote_public_route import RemotePublicRoute as Route
from dreamference.remote.remote_public_route_error import PublicRouteError

CONTROL, PUBLIC = "box.example.org", "pub.example.org"
SECRET = "ab" * 32
HOSTILE = [
    "pub.example.org\n",
    "pub.example.org\r\nbackend x",
    "pub.example.org\nserver evil 192.0.2.4:1",
    "pub.example.org ",
    " pub.example.org",
    "pub.example.org\t",
    "pub.exa mple.org",
    "pub.example.org#",
    "pub.example.org/",
    "pub.example.org:443",
    "pub.example.org\x00",
    "pub.example.org\u2028x",
    "Pub.example.org",
    "pub..example.org",
    ".pub.example.org",
    "pub.example.org.",
    "-a.example.org",
    "a-.example.org",
    "pub_x.example.org",
    "*.example.org",
    "p\u0443b.example.org",  # a Cyrillic letter
    "\uff50ub.example.org",  # a full-width letter
    "192.0.2.4",
    "a.1",
    "a.\u0661\u0662",  # Arabic digits
    "a" * 64 + ".example.org",
    "a." * 130 + "org",
    "localhost",
    "",
    None,
    5,
    b"pub.example.org",
]


def header(source="203.0.113.9", secret=SECRET, extra=b""):
    """A header the box could send, with more bytes counted into its length."""
    raw = Route.proxy_v2((source, 5555), ("198.51.100.1", 443), secret)
    length = struct.unpack("!H", raw[14:16])[0] + len(extra)
    return raw[:14] + struct.pack("!H", length) + raw[16:] + extra


@pytest.mark.parametrize("name", HOSTILE)
def test_a_hostile_name_is_refused_wherever_it_is_given(name):
    for control, public in ((CONTROL, name), (name, PUBLIC)):
        with pytest.raises(PublicRouteError):
            Route.haproxy_config(control, public)


def test_the_configuration_matches_the_two_names_whole_and_nothing_else():
    config = Route.haproxy_config(CONTROL, PUBLIC)
    rules = [line for line in config.splitlines() if "req.ssl_sni" in line]
    assert len(rules) == 2
    assert all(" -i " in line and " -m " not in line for line in rules)
    assert config.count(PUBLIC) == config.count(CONTROL) == 1


@pytest.mark.parametrize("public", ["BOX.example.org", "box.example.org.", CONTROL])
def test_no_spelling_of_the_boxs_own_name_passes_as_the_public_name(public):
    with pytest.raises(PublicRouteError):
        Route.names(CONTROL, public)


@pytest.mark.parametrize(
    "peer",
    ["10.0.0.1", "192.168.1.5", "::2", "0.0.0.0", "::ffff:10.0.0.1", "127.0.0.1x", ""],
)
def test_a_true_header_from_another_machine_is_refused(peer):
    with pytest.raises(PublicRouteError):
        Route.read_proxy_v2(header(), peer, SECRET)


@pytest.mark.parametrize("secret", [None, SECRET])
def test_a_header_cut_anywhere_is_refused(secret):
    whole = header(secret=secret)
    assert Route.read_proxy_v2(whole, "127.0.0.1", secret)[1] == b""
    for cut in range(len(whole)):
        with pytest.raises(PublicRouteError):
            Route.read_proxy_v2(whole[:cut], "127.0.0.1", secret)


@pytest.mark.parametrize("source", ["0.0.0.0", "224.0.0.1", "255.255.255.255"])
def test_a_client_address_that_is_no_single_machine_is_refused(source):
    with pytest.raises(PublicRouteError):
        Route.read_proxy_v2(header(source), "127.0.0.1", SECRET)


@pytest.mark.parametrize(
    ("secret", "sent", "extra"),
    [
        (None, None, b"\xe0\x00\x01x"),
        (SECRET, SECRET, b"\xe0\x00\x01x"),
        (SECRET, None, b""),
        (SECRET, "cd" * 32, b""),
    ],
    ids=["extension", "second-extension", "no-secret", "wrong-secret"],
)
def test_a_header_with_anything_but_the_one_secret_is_refused(secret, sent, extra):
    with pytest.raises(PublicRouteError):
        Route.read_proxy_v2(header(secret=sent, extra=extra), "127.0.0.1", secret)


@pytest.mark.parametrize(
    ("position", "value"),
    [(0, 0x00), (12, 0x20), (12, 0x11), (13, 0x12), (13, 0x31), (13, 0x00), (13, 0x21)],
)
def test_a_header_with_another_mark_command_or_family_is_refused(position, value):
    raw = bytearray(header())
    raw[position] = value
    with pytest.raises(PublicRouteError):
        Route.read_proxy_v2(bytes(raw), "127.0.0.1", SECRET)


def test_the_bytes_after_a_header_are_kept_and_a_header_after_bytes_is_not_found():
    found, rest = Route.read_proxy_v2(header() + b"\x16\x03\x01tls", "::1", SECRET)
    assert found.source == "203.0.113.9" and rest == b"\x16\x03\x01tls"
    with pytest.raises(PublicRouteError):
        Route.read_proxy_v2(b"X" + header(), "127.0.0.1", SECRET)
