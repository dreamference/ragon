"""Tests for the cloud task rules: the id/branch regexes, the git prefix and the text/URL checks."""

from dreamference.remote.cloud_task_rules import (
    BRANCH_RE,
    GIT_SAFE,
    ID_RE,
    bounded_text,
    repo_url_ok,
)


def test_id_re_accepts_valid_ids():
    assert ID_RE.fullmatch("a")
    assert ID_RE.fullmatch("abc-DEF_123")
    assert ID_RE.fullmatch("-" * 64)  # a 64-char id of valid characters


def test_id_re_rejects_invalid_ids():
    assert not ID_RE.fullmatch("")
    assert not ID_RE.fullmatch("abc" * 22)  # 66 chars
    assert not ID_RE.fullmatch("has space")
    assert not ID_RE.fullmatch("a/b")
    assert not ID_RE.fullmatch("caf\u00e9")


def test_branch_re_accepts_valid_branches():
    assert BRANCH_RE.fullmatch("main")
    assert BRANCH_RE.fullmatch("feature/x.y-1/2")
    assert BRANCH_RE.fullmatch("a" + "b" * 199)  # 200 chars


def test_branch_re_rejects_invalid_branches():
    assert not BRANCH_RE.fullmatch("")
    assert not BRANCH_RE.fullmatch("-main")
    assert not BRANCH_RE.fullmatch(".main")
    assert not BRANCH_RE.fullmatch("/main")
    assert not BRANCH_RE.fullmatch("a" * 201)
    assert not BRANCH_RE.fullmatch("has space")


def test_git_safe_is_a_disabling_git_invocation():
    assert GIT_SAFE[0] == "git"
    assert "core.fsmonitor=false" in GIT_SAFE
    assert "core.hooksPath=/dev/null" in GIT_SAFE
    assert "protocol.allow=never" in GIT_SAFE
    assert "protocol.https.allow=always" in GIT_SAFE
    assert "protocol.ssh.allow=always" in GIT_SAFE
    assert "protocol.git.allow=always" in GIT_SAFE
    assert len(GIT_SAFE) % 2 == 1  # one command plus -c key=value pairs


def test_bounded_text_ascii_boundary():
    assert bounded_text("abc", 3)
    assert bounded_text("abc", 2) is False
    assert bounded_text("", 0)
    assert bounded_text("", 5)


def test_bounded_text_multibyte_within_char_limit_exceeds_bytes():
    # Three 3-byte characters: len(value) == limit, but encoded bytes exceed it.
    assert bounded_text("\u00e9\u00e9\u00e9", 3) is False
    # One 2-byte character fits in two bytes, two do not.
    assert bounded_text("\u00e9", 2)
    assert bounded_text("\u00e9\u00e9", 2) is False
    # A four-byte character over a two-char limit.
    assert bounded_text("\U0001f600\U0001f600", 2) is False


def test_bounded_text_lone_surrogate():
    assert bounded_text("ok\ud800bad", 16) is False


def test_repo_url_ok_accepts_valid_urls():
    assert repo_url_ok("https://example.com/org/repo.git")
    assert repo_url_ok("https://user:pass@example.com/org/repo")
    assert repo_url_ok("ssh://git@example.com:22/org/repo.git")
    assert repo_url_ok("git://example.com/org/repo.git")
    assert repo_url_ok("git@example.com:org/repo.git")


def test_repo_url_ok_rejects_bad_urls():
    assert repo_url_ok(None) is False
    assert repo_url_ok(123) is False
    assert repo_url_ok("") is False
    assert repo_url_ok("x" * 513) is False
    assert repo_url_ok("-https://example.com/org/repo.git") is False
    assert repo_url_ok("https://example.com/../org/repo.git") is False
    assert repo_url_ok("https://example.com/org/repo .git") is False
    assert repo_url_ok("https://example.com/org/repo\n.git") is False
    assert repo_url_ok("file:///home/example/repo") is False
    assert repo_url_ok("/home/example/repo") is False
    assert repo_url_ok("example.com/org/repo.git") is False
