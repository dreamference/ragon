"""The accounts source reader (enterprise auth spec section 6.1).

Covers the address spelling rules and every branch of `AccountsSource.of`.
"""

from dreamference.accounts.accounts_source import (
    CLIENT_ADDRESS_HEADER,
    LOCAL_HEADER,
    LOCAL_SOURCE,
    NODE_KEY_HEADER,
    RELAY_HEADER,
    SOURCE_HEADER,
    UNKNOWN_SOURCE,
    AccountsSource,
)


def member(key):
    """Whether a node key belongs to the one pinned member."""
    return key == "key-a"


def test_address_spellings():
    assert AccountsSource.address("  192.168.1.7 ") == "192.168.1.7"
    assert AccountsSource.address("fe80::1%eth0") == "fe80::1"
    assert AccountsSource.address("::ffff:10.0.0.2") == "10.0.0.2"
    assert AccountsSource.address("garbage") == UNKNOWN_SOURCE
    assert AccountsSource.address("") == UNKNOWN_SOURCE


def test_is_loopback():
    assert AccountsSource.is_loopback("127.0.0.1")
    assert AccountsSource.is_loopback("::1")
    assert not AccountsSource.is_loopback("10.0.0.2")
    assert not AccountsSource.is_loopback(UNKNOWN_SOURCE)


def test_of_local_header_wins():
    headers = {LOCAL_HEADER: " 1 ", SOURCE_HEADER: "10.0.0.2"}
    assert AccountsSource.of(headers, member) == LOCAL_SOURCE


def test_of_named_source():
    assert AccountsSource.of({SOURCE_HEADER: "10.0.0.2"}) == "10.0.0.2"
    assert AccountsSource.of({RELAY_HEADER: "192.168.1.9"}) == "192.168.1.9"
    assert AccountsSource.of({SOURCE_HEADER: "not-an-ip"}) == UNKNOWN_SOURCE
    assert AccountsSource.of({}) == LOCAL_SOURCE


def test_of_named_loopback_counts_local():
    assert AccountsSource.of({SOURCE_HEADER: "127.0.0.1"}) == LOCAL_SOURCE
    assert AccountsSource.of({RELAY_HEADER: "::1"}) == LOCAL_SOURCE


def test_of_named_prefers_source_over_relay():
    headers = {SOURCE_HEADER: "10.1.1.1", RELAY_HEADER: "10.2.2.2"}
    assert AccountsSource.of(headers) == "10.1.1.1"


def test_of_forwarding_needs_all_three():
    base = {CLIENT_ADDRESS_HEADER: "10.9.9.9", NODE_KEY_HEADER: "key-a"}
    assert AccountsSource.of({**base, SOURCE_HEADER: "10.1.1.1"}, None) == "10.1.1.1"
    assert AccountsSource.of({**base, SOURCE_HEADER: "10.1.1.1"}, member) == "10.9.9.9"
    assert AccountsSource.of({**base, SOURCE_HEADER: "10.1.1.1"}) == "10.1.1.1"


def test_of_unknown_member():
    base = {CLIENT_ADDRESS_HEADER: "10.9.9.9", NODE_KEY_HEADER: "key-b"}
    assert AccountsSource.of({**base, SOURCE_HEADER: "10.1.1.1"}, member) == "10.1.1.1"


def test_of_forwarding_variants():
    base = {CLIENT_ADDRESS_HEADER: "10.9.9.9", NODE_KEY_HEADER: "key-a"}
    assert AccountsSource.of(base, member) == "10.9.9.9"
    assert AccountsSource.of({**base, SOURCE_HEADER: "10.1.1.1"}, member) == "10.9.9.9"
    assert AccountsSource.of({**base, RELAY_HEADER: "10.1.1.1"}, member) == "10.9.9.9"
    assert AccountsSource.of({**base, LOCAL_HEADER: "1"}, member) == LOCAL_SOURCE


def test_of_forwarded_loopback_kept_local():
    headers = {
        SOURCE_HEADER: "10.1.1.1",
        CLIENT_ADDRESS_HEADER: "127.0.0.1",
        NODE_KEY_HEADER: "key-a",
    }
    assert AccountsSource.of(headers, member) == "10.1.1.1/127.0.0.1"


def test_of_forwarded_bogus_client_keeps_source():
    headers = {
        SOURCE_HEADER: "10.1.1.1",
        CLIENT_ADDRESS_HEADER: "not-an-ip",
        NODE_KEY_HEADER: "key-a",
    }
    assert AccountsSource.of(headers, member) == "10.1.1.1"


def test_constants_and_unknown_not_loopback():
    assert LOCAL_SOURCE == "local"
    assert UNKNOWN_SOURCE == "unknown"
    assert SOURCE_HEADER == "x-ragon-source"
    assert RELAY_HEADER == "x-ragon-peer"
    assert LOCAL_HEADER == "x-ragon-local"
    assert CLIENT_ADDRESS_HEADER == "x-ragon-client-address"
    assert NODE_KEY_HEADER == "x-ragon-node-key"
    assert not AccountsSource.is_loopback(UNKNOWN_SOURCE)
