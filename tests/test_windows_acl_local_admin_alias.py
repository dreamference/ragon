"""The standalone scripts' private-file checks accept the alias `LA` for the built-in Administrator.

Windows writes the owner of a file made by the account whose SID ends in -500 as `LA`; the node's
own check (`service_key`) accepts it for that account only, and these three copies must agree
(tracker #2745). The decision on an SDDL text is a pure function, so it runs on every system.
"""

from __future__ import annotations

import importlib.util
import sys
from collections.abc import Callable
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parent.parent
ADMIN = "S-1-5-21-1-2-3-500"
PLAIN = "S-1-5-21-1-2-3-1001"
PRIVATE_LA = "D:PAI(A;;FA;;;LA)(A;;FA;;;SY)(A;;FA;;;BA)"
PRIVATE_USER = f"D:PAI(A;;FA;;;{PLAIN})(A;;FA;;;SY)"
SHARED_LA = "D:PAI(A;;FA;;;LA)(A;;FR;;;WD)"


def _load(name: str, path: Path):
    spec = importlib.util.spec_from_file_location(name, path)
    assert spec is not None and spec.loader is not None
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def _checks() -> dict[str, Callable[[str, str], bool]]:
    sys.path.insert(0, str(ROOT / "scripts" / "messenger_live"))
    try:
        from mlive import pairing
    finally:
        sys.path.remove(str(ROOT / "scripts" / "messenger_live"))
    discord = _load("auth_e2e_discord_acl", ROOT / "scripts" / "auth_e2e_discord.py")
    team = _load("as_team_acl", ROOT / "scripts" / "as_team.py")
    return {
        "pairing": pairing._sddl_allows_only_owner,
        "discord": discord._sddl_allows_only_owner,
        "as_team": team.AppCredentials._sddl_allows_only_owner,
    }


@pytest.mark.parametrize("which", ["pairing", "discord", "as_team"])
def test_the_built_in_administrator_alias_is_accepted_for_that_account_only(which):
    check = _checks()[which]
    assert check(PRIVATE_LA, ADMIN)  # the file of the built-in Administrator, owner written LA
    assert not check(PRIVATE_LA, PLAIN)  # any other account does not own `LA`
    assert not check(SHARED_LA, ADMIN)  # and a world entry beside it is still refused
    assert check(PRIVATE_USER, PLAIN)  # the ordinary case is unchanged


@pytest.mark.parametrize("which", ["pairing", "discord", "as_team"])
def test_an_empty_or_open_access_list_is_never_private(which):
    check = _checks()[which]
    assert not check("", PLAIN)  # nothing read: not proof of a private file
    assert not check("D:NO_ACCESS_CONTROL", PLAIN)  # a null DACL is open to all


@pytest.mark.parametrize("which", ["pairing", "discord", "as_team"])
def test_the_owner_sid_matches_whatever_its_letter_case(which):
    check = _checks()[which]
    assert check(f"D:PAI(A;;FA;;;{PLAIN.lower()})(A;;FA;;;SY)", PLAIN)
    assert check(f"D:PAI(A;;FA;;;{PLAIN})(A;;FA;;;SY)", PLAIN.lower())
