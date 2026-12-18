"""Unit tests for the writer-side log redactor."""

import pytest

from dreamference.config.log_redactor import ADDR, SECRET, LogRedactor


@pytest.fixture
def redactor() -> LogRedactor:
    return LogRedactor(
        home="/srv/node-a/", host="node-a.example.invalid", user="svc-node", salt=b"k"
    )


@pytest.mark.parametrize(
    ("key", "expected"),
    [
        ("api_token", True),
        ("db-password", True),
        ("Secret", True),
        ("token_count", False),
        ("name", False),
    ],
)
def test_secret_like_checks_last_segment(key: str, expected: bool) -> None:
    assert LogRedactor.secret_like(key) is expected


def test_pseudonym_is_stable_and_keyed() -> None:
    first = LogRedactor(salt=b"a").pseudonym("user", "x")
    assert first == LogRedactor(salt=b"a").pseudonym("user", "x")
    assert first != LogRedactor(salt=b"b").pseudonym("user", "x")
    assert first != LogRedactor(salt=b"a").pseudonym("host", "x")
    assert first.startswith("p-")
    assert len(first) == 14


def test_for_machine_survives_lookup_failures(monkeypatch: pytest.MonkeyPatch) -> None:
    def boom() -> str:
        raise OSError("no entry")

    monkeypatch.setattr("getpass.getuser", boom)
    monkeypatch.setattr("socket.gethostname", boom)
    built = LogRedactor.for_machine(salt=b"s")
    assert built.user == ""
    assert built.host == ""
    assert built.salt == b"s"


@pytest.mark.parametrize(
    ("text", "expected"),
    [
        ("Authorization: Basic abc", SECRET),
        ("got Bearer abcdefgh12345 ok", f"got {SECRET} ok"),
        ("run --api-key=abc --verbose", f"run --api-key={SECRET} --verbose"),
        ("run --password hunter2 x", f"run --password {SECRET} x"),
        ("user=bob password=hunter2", f"user=bob password={SECRET}"),
        ('{"auth": "zzz", "name": "n"}', f'{{"auth": "{SECRET}", "name": "n"}}'),
        ("mail a.b@example.invalid now", "mail [email] now"),
        ("-----BEGIN KEY-----\nabc\n-----END KEY-----", "[key]"),
    ],
)
def test_redact_secret_shapes(redactor: LogRedactor, text: str, expected: str) -> None:
    assert redactor.redact(text) == expected


def test_redact_token_shape_needs_keyword(redactor: LogRedactor) -> None:
    token = "ghp_" + "a" * 24
    assert redactor.redact(f"saw {token}.") == f"saw {SECRET}."
    assert redactor.counts["token"] == 1
    assert redactor.redact("plain text") == "plain text"


def test_redact_url_drops_userinfo_query_and_fragment(redactor: LogRedactor) -> None:
    out = redactor.redact("see https://u:p@node-b.example.invalid:8443/a/b?q=1#f.")
    assert out == "see https://node-b.example.invalid:8443/a/b."
    assert redactor.redact("http://[::1]:80/x") == "http://[::1]:80/x"


def test_redact_url_with_bad_port_falls_back(redactor: LogRedactor) -> None:
    assert redactor.redact("http://u@node-b.example.invalid:99999/p?q=1") == (
        "node-b.example.invalid:99999/p"
    )


def test_redact_own_names(redactor: LogRedactor) -> None:
    text = "/srv/node-a/f on NODE-A.example.invalid and node-a by svc-node (/srv/node-a2)"
    out = redactor.redact(text)
    assert out == "~/f on [host] and [host] by [user] (/srv/node-a2)"
    assert redactor.counts["home"] == 1
    assert redactor.counts["host"] == 2
    assert redactor.counts["user"] == 1


def test_redact_other_homes(redactor: LogRedactor) -> None:
    assert redactor.redact("/home/zed/x /Users/zed/y C:\\Users\\zed\\z") == "~/x ~/y ~\\z"


def test_short_names_are_left_alone() -> None:
    assert LogRedactor(host="ab", user="cd").redact("ab cd") == "ab cd"


def test_addresses_by_level(redactor: LogRedactor) -> None:
    text = "peer 192.0.2.7 and 2001:db8::1 and 127.0.0.1 and ::1 v1.2.3.4x 999.1.1.1"
    assert (
        redactor.redact(text) == f"peer {ADDR} and {ADDR} and 127.0.0.1 and ::1 v1.2.3.4x 999.1.1.1"
    )
    assert redactor.redact("peer 192.0.2.7", level="debug") == "peer 192.0.2.7"
    assert redactor.redact("peer 192.0.2.7", level="trace") == "peer 192.0.2.7"
    assert redactor.counts["addr"] == 1


def test_counts_only_when_changed(redactor: LogRedactor) -> None:
    redactor.redact("nothing here")
    assert not redactor.counts
