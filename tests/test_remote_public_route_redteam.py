"""Red-team regression tests of the public route (hostile names, config shape, PROXY v2 reader)."""

import struct

import pytest

from dreamference.remote.remote_public_route import RemotePublicRoute as R
from dreamference.remote.remote_public_route_error import PublicRouteError
from tests.remote_haproxy_standin import StandInHaproxy

HOSTILE = [
    "pub.example.org\n",
    "pub.example.org\nserver evil 1.2.3.4:1",
    "pub.example.org ",
    " pub.example.org",
    "Pub.example.org",
    "pub..example.org",
    ".pub.example.org",
    "pub.example.org.",
    "-a.example.org",
    "a-.example.org",
    "pub.example.org:443",
    "*.example.org",
    "1.2.3.4",
    "a.1",
    "a.١٢",
    "pub.example.org\x00",
    "p\u0443b.example.org",
    "pub_x.example.org",
    "a" * 64 + ".example.org",
    ("a." * 130) + "org",
    "pub.example.org#",
    "pub.example.org\r\nbackend x",
    "pub.example.org\u2028x",
    "\uff50ub.example.org",
    "pub.example.org\t",
    "pub.exa mple.org",
    "pub.example.org/",
    "localhost",
    "",
    None,
    5,
    b"pub.example.org",
]


@pytest.mark.parametrize("name", HOSTILE)
def test_rt_route_hostile_names_are_refused(name):
    with pytest.raises(PublicRouteError):
        R.server_name(name)


def test_rt_route_config_only_contains_the_two_names_and_exact_matches():
    cfg = R.haproxy_config("box.example.org", "pub.example.org")
    sni = [ln for ln in cfg.splitlines() if "req.ssl_sni" in ln]
    assert len(sni) == 2
    assert all("-i " in ln and " -m " not in ln for ln in sni)  # exact, never end/sub/reg
    assert cfg.count("pub.example.org") == 1 and cfg.count("box.example.org") == 1


def test_rt_route_names_never_equal_after_case_or_tld_tricks():
    for pub in ["BOX.example.org", "box.example.org."]:
        with pytest.raises(PublicRouteError):
            R.names("box.example.org", pub)


def test_rt_route_haproxy_limits_connections_per_source():
    """Both box listeners track ONE shared table and reject past the cap (PW-46: one allowance per source)."""
    cfg = R.haproxy_config("box.example.org", "pub.example.org")
    table = "stick-table type ipv6 size 100k expire 30s store conn_cur,conn_rate(10s)"
    assert cfg.count("stick-table") == 1, cfg  # never a table per frontend
    frontends = cfg.split("\nfrontend ")[1:]
    assert len(frontends) == 2
    for text in frontends:
        head = text.split("\nbackend ")[0]
        assert "stick-table" not in head, head
        assert "tcp-request connection track-sc0 src table per_source" in head, head
        assert "tcp-request connection reject if { sc0_conn_cur ge 50 }" in head, head
        # PW-46: also at most 100 new connections per 10 seconds from one source
        assert "tcp-request connection reject if { sc0_conn_rate gt 100 }" in head, head
    assert f"backend per_source\n    {table}\n" in cfg
    parsed = StandInHaproxy(cfg)
    fronts = list(parsed.frontends.values())
    assert [f.max_per_source for f in fronts] == [50, 50]
    assert [f.max_rate_per_source for f in fronts] == [100, 100]
    assert all(f.tracks_src for f in fronts)
    # both reference the same table, and that table counts connections and their rate
    assert {f.table_name for f in fronts} == {"per_source"}
    held = parsed.table_of(fronts[0])
    assert held is parsed.table_of(fronts[1])
    assert held is not None and "conn_cur" in held.table_store and "conn_rate(10s)" in held.table_store
    assert not held.server and not held.proxy_v2  # the table backend forwards nothing


def _hdr(src="203.0.113.9", extra=b""):
    h = R.proxy_v2((src, 5555), ("198.51.100.1", 443))
    if extra:
        h = h[:14] + struct.pack("!H", 12 + len(extra)) + h[16:] + extra
    return h


@pytest.mark.parametrize(
    "peer", ["10.0.0.1", "192.168.1.5", "::2", "0.0.0.0", "::ffff:10.0.0.1", "127.0.0.1x", ""]
)
def test_rt_proxy_header_from_a_non_loopback_peer_is_refused(peer):
    with pytest.raises(PublicRouteError):
        R.read_proxy_v2(_hdr(), peer)


@pytest.mark.parametrize("cut", range(28))
def test_rt_proxy_header_truncated_anywhere_is_refused(cut):
    with pytest.raises(PublicRouteError):
        R.read_proxy_v2(_hdr()[:cut], "127.0.0.1")


def test_rt_proxy_header_with_extension_or_bad_length_or_bad_address_is_refused():
    for bad in [
        _hdr(extra=b"\xe0\x00\x01x"),
        _hdr(src="0.0.0.0"),
        _hdr(src="224.0.0.1"),
        _hdr(src="255.255.255.255"),
    ]:
        with pytest.raises(PublicRouteError):
            R.read_proxy_v2(bad, "127.0.0.1")
    good = _hdr()
    for pos, val in [(12, 0x20), (12, 0x11), (13, 0x12), (13, 0x31), (13, 0x00), (0, 0x00)]:
        b = bytearray(good)
        b[pos] = val
        with pytest.raises(PublicRouteError):
            R.read_proxy_v2(bytes(b), "127.0.0.1")


def test_rt_proxy_header_leaves_smuggled_bytes_after_it_intact_and_never_before():
    head, rest = R.read_proxy_v2(_hdr() + b"\x16\x03\x01tls", "::1")
    assert head.source == "203.0.113.9" and rest == b"\x16\x03\x01tls"
    # a header hidden after other bytes is not found
    with pytest.raises(PublicRouteError):
        R.read_proxy_v2(b"X" + _hdr(), "127.0.0.1")
