"""Cloud task rules (spec 7.5, RS-1): the text byte budget and the repo URL check."""

import pytest

from dreamference.remote.cloud_task_rules import bounded_text, repo_url_ok

BUDGET = 4


def test_bounded_text_counts_bytes_on_an_ascii_boundary():
    assert bounded_text("abcd", BUDGET) is True
    assert bounded_text("abcde", BUDGET) is False


def test_bounded_text_rejects_multi_byte_text_above_the_byte_budget():
    value = "é" * BUDGET  # 4 chars, 8 bytes: the char count fits, the byte budget does not
    assert len(value) <= BUDGET
    assert bounded_text(value, BUDGET) is False
    assert bounded_text(value, len(value.encode())) is True


def test_bounded_text_rejects_a_lone_surrogate():
    surrogate = "\ud800"
    with pytest.raises(UnicodeEncodeError):
        surrogate.encode()
    assert bounded_text(surrogate, BUDGET) is False


@pytest.mark.parametrize(
    "url",
    [
        "https://git.example.com/org/repo.git",
        "ssh://git@example.com:2222/org/repo.git",
        "git://git.example.com/org/repo.git",
        "git@example.com:org/repo.git",
    ],
)
def test_repo_url_ok_accepts_remote_urls(url):
    assert repo_url_ok(url) is True


@pytest.mark.parametrize(
    "url",
    [
        None,
        1,
        "",
        "a" * 513,
        "-uevil",
        "https://git.example.com/org/../repo.git",
        "../repo",
        "https://git.example.com/org/repo.git ",
        "https://git.example.com/org/repo\n.git",
        "https://git.example.com/org/repo\x01.git",
        "file:///srv/repo",
        "/srv/repo",
    ],
)
def test_repo_url_ok_rejects_urls_that_are_not_remotes(url):
    assert repo_url_ok(url) is False


def test_repo_url_ok_rejects_a_scp_style_url_over_512_chars():
    url = "git@example.com:org/repo.git/" + "a" * 500
    assert len(url) > 512
    assert repo_url_ok(url) is False
