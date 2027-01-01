"""Conformance T3 (spec §10.2): the config keys of Appendix B §9 and §1-§8 behave as in Codex.

A table over `config.toml` keys and `-c` overrides: both binaries accept the same keys and values,
refuse the same wrong ones with the same message, and report the same stage and default for the
features Appendix B names. The launcher's forced values (spec §3.3) are the only listed differences.
Needs RAGON_CONFORM_CODEX and RAGON_CONFORM_RAGON (tests/remote_conform.py).
"""

import pytest
from remote_conform import binary, optional_binary, run

pytestmark = pytest.mark.installed_binary

# Appendix B §9: [features] daemon_auto_start (stable, default true), tui_app_server (removed).
FEATURES = ["daemon_auto_start", "tui_app_server"]
EXPECTED_FEATURES = {
    "daemon_auto_start": ["stable", "true"],
    "tui_app_server": ["removed", "true"],
}

# Keys and values that Appendix B §9 lists; each is accepted by `features list` (loaded, not used).
ACCEPTED = [
    ["-c", "features.daemon_auto_start=false"],
    ["-c", "features.daemon_auto_start=true"],
    ["-c", "analytics.enabled=false"],
    ["-c", "analytics.enabled=true"],
    ["-c", "cloud.skills.enabled=false"],
    ["-c", "openai_base_url=http://127.0.0.1:9/v1"],
]
# Wrong types, refused by both with the same message.
REFUSED = [
    ["-c", "features.daemon_auto_start=maybe"],
    ["-c", "analytics.enabled=7"],
]


def feature_rows(path, home):
    code, text = run(path, ["features", "list"], home)
    assert code == 0, text
    rows = {}
    for line in text.splitlines():
        parts = line.split()
        if len(parts) >= 3 and parts[0] in FEATURES:
            rows[parts[0]] = parts[1:]
    return rows


def test_t3_the_named_features_have_codexs_stage_and_default(tmp_path):
    ragon = binary("ragon")
    codex = optional_binary("codex")
    for sub in ("a", "b"):
        (tmp_path / sub).mkdir()
    expected = feature_rows(codex, tmp_path / "a") if codex else EXPECTED_FEATURES
    got = feature_rows(ragon, tmp_path / "b")
    # An older Codex than the pinned tag may lack a row; the pinned pair on the box has every one.
    assert expected, "Codex lists none of the features this table names"
    assert {k: v for k, v in got.items() if k in expected} == expected


@pytest.mark.parametrize("override", ACCEPTED, ids=lambda o: o[1])
def test_t3_both_accept_the_listed_keys(tmp_path, override):
    ragon = binary("ragon")
    codex = optional_binary("codex")
    for sub in ("a", "b"):
        (tmp_path / sub).mkdir()
    got = run(ragon, [*override, "features", "list"], tmp_path / "b")
    assert got[0] == 0, got
    rows = [
        line.split() for line in got[1].splitlines() if line.split()[:1] == ["daemon_auto_start"]
    ]
    want_enabled = "false" if override[1] == "features.daemon_auto_start=false" else "true"
    assert rows == [["daemon_auto_start", "stable", want_enabled]], rows
    if codex is not None:
        want = run(codex, [*override, "features", "list"], tmp_path / "a")
        assert want[0] == 0, want
        feature = [
            line for line in want[1].splitlines() if line.split()[:1] == ["daemon_auto_start"]
        ]
        if feature:  # a Codex older than the pinned tag has no such row
            assert [
                line for line in got[1].splitlines() if line.split()[:1] == ["daemon_auto_start"]
            ] == feature


@pytest.mark.parametrize("override", REFUSED, ids=lambda o: o[1])
def test_t3_both_refuse_the_same_wrong_values(tmp_path, override):
    ragon = binary("ragon")
    codex = optional_binary("codex")
    for sub in ("a", "b"):
        (tmp_path / sub).mkdir()
    got = run(ragon, [*override, "features", "list"], tmp_path / "b")
    assert got[0] != 0, got
    assert "expected a boolean" in got[1], got
    # The one difference (codex-patches/0069): ragon names the switch, codex only the value it got.
    switch = override[1] == "features.daemon_auto_start=maybe"
    if switch:
        wanted = "invalid type for `features.daemon_auto_start`, expected a boolean"
        assert wanted in got[1], got
    if codex is not None:
        want = run(codex, [*override, "features", "list"], tmp_path / "a")
        if switch:
            assert want[0] == got[0], (want, got)
            assert 'invalid type: string "maybe", expected a boolean' in want[1], want
        else:
            assert got == want
