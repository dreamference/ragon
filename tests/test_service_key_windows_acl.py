"""Windows ACL helpers of the service key module, and the key write without fchmod."""

from __future__ import annotations

import os
from pathlib import Path

import pytest

from dreamference.node import move_primary, service_key
from dreamference.node.move_primary import MovePrimary

USER = "S-1-5-21-1-2-3-1001"
OTHER = "S-1-5-21-1-2-3-1002"


def _sddl(*aces: str) -> str:
    return "D:P" + "".join(f"({ace})" for ace in aces)


def test_an_sddl_with_only_the_owner_system_and_admins_is_private():
    sddl = _sddl("A;;FA;;;SY", "A;;FA;;;BA", f"A;;FA;;;{USER}")
    assert service_key._sddl_allows_only_owner(sddl, USER) is True


def test_an_allow_ace_for_another_user_or_everyone_makes_it_not_private():
    assert not service_key._sddl_allows_only_owner(_sddl(f"A;;FA;;;{OTHER}"), USER)
    assert not service_key._sddl_allows_only_owner(_sddl("A;;FR;;;WD"), USER)
    assert not service_key._sddl_allows_only_owner(_sddl("XA;;FR;;;BU"), USER)


def test_the_built_in_administrator_is_named_by_its_alias():
    sddl = _sddl("A;;FA;;;SY", "A;;FA;;;BA", "A;;FA;;;LA")
    assert service_key._sddl_allows_only_owner(sddl, "S-1-5-21-1-2-3-500") is True
    assert not service_key._sddl_allows_only_owner(sddl, USER)


def test_a_deny_ace_for_another_principal_does_not_count_as_access():
    sddl = _sddl("D;;FA;;;WD", f"A;;FA;;;{USER}")
    assert service_key._sddl_allows_only_owner(sddl, USER) is True


def test_a_null_dacl_is_never_private():
    assert not service_key._sddl_allows_only_owner("D:NO_ACCESS_CONTROL", USER)


def test_the_trustee_match_ignores_case_but_a_malformed_ace_is_skipped():
    sddl = _sddl(f"A;;FA;;;{USER.lower()}", "A;FA;WD")
    assert service_key._sddl_allows_only_owner(sddl, USER) is True


def test_an_app_container_capability_with_traverse_only_rights_is_allowed():
    cap = "S-1-15-3-1024-1"
    assert service_key._sddl_allows_only_owner(_sddl(f"A;;0x100020;;;{cap}"), USER)
    assert not service_key._sddl_allows_only_owner(_sddl(f"A;;FA;;;{cap}"), USER)


def test_windows_privacy_is_decided_by_the_acl_not_by_the_mode(monkeypatch, tmp_path):
    target = tmp_path / "key"
    target.write_text("x")
    target.chmod(0o666)
    monkeypatch.setattr(service_key.os, "name", "nt")
    monkeypatch.setattr(service_key, "_windows_is_private", lambda path: True)
    assert service_key.is_private_path(target) is True
    monkeypatch.setattr(service_key, "_windows_is_private", lambda path: False)
    assert service_key.is_private_path(target) is False


def test_a_failing_windows_api_means_not_private(monkeypatch, tmp_path):
    def broken():
        raise OSError("no advapi32")

    monkeypatch.setattr(service_key, "_win_dlls", broken)
    assert service_key._windows_is_private(tmp_path) is False


def test_a_missing_path_is_not_private(tmp_path):
    assert service_key.is_private_path(tmp_path / "absent") is False


def test_set_windows_acl_is_a_noop_on_posix(tmp_path):
    target = tmp_path / "k"
    target.write_text("x")
    before = target.stat().st_mode
    service_key.set_windows_acl(target)
    assert target.stat().st_mode == before


@pytest.mark.skipif(os.name == "nt", reason="POSIX modes")
def test_the_primary_file_write_works_without_fchmod_and_keeps_no_staging(monkeypatch, tmp_path):
    monkeypatch.delattr(os, "fchmod", raising=False)
    target = tmp_path / "sub" / "key"
    MovePrimary.write(target, b"secret", 0o600)
    assert target.read_bytes() == b"secret"
    assert [p.name for p in target.parent.iterdir()] == ["key"]


@pytest.mark.skipif(os.name == "nt", reason="POSIX modes")
def test_the_primary_file_write_sets_the_mode_and_cleans_up_on_failure(monkeypatch, tmp_path):
    target = tmp_path / "key"
    MovePrimary.write(target, b"a", 0o600)
    assert target.stat().st_mode & 0o777 == 0o600

    def boom(self, other):
        raise OSError("disk full")

    monkeypatch.setattr(Path, "replace", boom)
    with pytest.raises(OSError, match="disk full"):
        MovePrimary.write(target, b"b", 0o600)
    assert [p.name for p in tmp_path.iterdir()] == ["key"]
    assert target.read_bytes() == b"a"


def test_the_primary_file_write_sets_the_windows_acl_although_fchmod_exists(monkeypatch, tmp_path):
    """Python 3.13 has `os.fchmod` on Windows too, where it sets no access list."""
    listed = []
    monkeypatch.setattr(os, "fchmod", lambda fd, mode: None, raising=False)
    monkeypatch.setattr(
        move_primary,
        "set_windows_acl",
        lambda path, *, private=True: listed.append((path.parent, path.stat().st_size, private)),
    )
    MovePrimary.write(tmp_path / "secret", b"secret", 0o600)
    MovePrimary.write(tmp_path / "public", b"public", 0o644)
    # Once, for the private file, on its staging name, before any secret byte.
    assert listed == [(tmp_path, 0, True)]
