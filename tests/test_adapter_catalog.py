"""Unit tests for dreamference.hardware.adapter_catalog."""

import re

import pytest

from dreamference.hardware import AdapterCatalog as ExportedAdapterCatalog
from dreamference.hardware.adapter_catalog import (
    ADAPTER_CATALOG,
    COMMIT,
    DREAMFERENCE_HF_ORG,
    REPO,
    AdapterCatalog,
)

SAMPLE_COMMIT = "0123456789abcdef" * 2 + "01234567"


def test_public_constants_and_default_empty_catalog():
    assert DREAMFERENCE_HF_ORG == "dreamference"
    assert ADAPTER_CATALOG == {}
    assert AdapterCatalog.entries is ADAPTER_CATALOG
    assert ExportedAdapterCatalog is AdapterCatalog
    assert isinstance(REPO, re.Pattern)
    assert isinstance(COMMIT, re.Pattern)
    assert AdapterCatalog.find("rust") is None
    assert AdapterCatalog.find("rust", "1.0.0") is None
    assert AdapterCatalog.available() == []


def test_find_returns_newest_or_requested_version_without_mutating_entry(monkeypatch):
    v1 = {"version": "1.0.0", "display_name": "Rust v1", "repo": "dreamference/ragon-rust"}
    v2 = {"version": "2.0.0", "display_name": "Rust v2", "name": "stale-name"}
    monkeypatch.setattr(AdapterCatalog, "entries", {"rust": [v1, v2], "empty": []})

    assert AdapterCatalog.find("rust") == {
        "version": "2.0.0",
        "display_name": "Rust v2",
        "name": "rust",
    }
    assert v2["name"] == "stale-name"
    assert AdapterCatalog.find("rust", "1.0.0") == {**v1, "name": "rust"}
    assert "name" not in v1
    assert AdapterCatalog.find("rust", "9.9.9") is None
    assert AdapterCatalog.find("unknown") is None
    assert AdapterCatalog.find("empty") is None


def test_find_handles_duplicate_versions_and_unversioned_entries(monkeypatch):
    entries = {
        "dup": [{"version": "1.0", "commit": "a" * 40}, {"version": "1.0", "commit": "b" * 40}],
        "unversioned": [{"display_name": "No version"}],
    }
    monkeypatch.setattr(AdapterCatalog, "entries", entries)

    assert AdapterCatalog.find("dup", "1.0") == {
        "version": "1.0",
        "commit": "b" * 40,
        "name": "dup",
    }
    assert AdapterCatalog.find("unversioned") == {
        "display_name": "No version",
        "name": "unversioned",
    }
    assert AdapterCatalog.find("unversioned", "1.0") is None


def test_available_sorts_by_name_picks_newest_and_skips_empty_lists(monkeypatch):
    entries = {
        "zeta": [{"version": "0.1"}, {"version": "0.2"}],
        "empty": [],
        "alpha": [{"version": "1.0"}],
    }
    monkeypatch.setattr(AdapterCatalog, "entries", entries)

    assert AdapterCatalog.available() == [
        {"name": "alpha", "version": "1.0"},
        {"name": "zeta", "version": "0.2"},
    ]


@pytest.mark.parametrize(
    "repo",
    ["dreamference/ragon-rust", "a/b", "Org_1.2-3/Repo-9_8.7", f"{'a' * 96}/{'9' * 96}"],
)
def test_parse_repo_accepts_valid_repo_and_commit_boundaries(repo):
    assert AdapterCatalog.parse_repo(f"{repo}@{SAMPLE_COMMIT}") == (repo, SAMPLE_COMMIT)


@pytest.mark.parametrize(
    "bad_spec",
    [
        "",
        "dreamference/ragon-rust",
        f"dreamference@{SAMPLE_COMMIT}",
        f"a/b/c@{SAMPLE_COMMIT}",
        f"/repo@{SAMPLE_COMMIT}",
        f"org/@{SAMPLE_COMMIT}",
        f".org/repo@{SAMPLE_COMMIT}",
        f"org/-repo@{SAMPLE_COMMIT}",
        f"_org/repo@{SAMPLE_COMMIT}",
        f"{'a' * 97}/repo@{SAMPLE_COMMIT}",
        f"org/{'r' * 97}@{SAMPLE_COMMIT}",
    ],
)
def test_parse_repo_rejects_malformed_repo_or_missing_separator(bad_spec):
    with pytest.raises(ValueError, match=r"is not <org>/<repo>@<commit>"):
        AdapterCatalog.parse_repo(bad_spec)


@pytest.mark.parametrize(
    "bad_commit",
    ["", "main", "v1.0.0", "a" * 39, "a" * 41, "A" * 40, "g" * 40, f"{SAMPLE_COMMIT}@extra"],
)
def test_parse_repo_rejects_non_commit_revisions(bad_commit):
    with pytest.raises(ValueError, match="full 40-character commit, never a branch or a tag"):
        AdapterCatalog.parse_repo(f"dreamference/ragon-rust@{bad_commit}")
