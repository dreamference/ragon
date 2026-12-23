"""PlatformCaps.parse: defaults, overrides and every refusal of a bad registry entry."""

import pytest

from dreamference.chat import mac_platform_caps as caps
from dreamference.chat.mac_cap_error import CapError


def test_none_and_missing_caps_give_the_defaults():
    assert caps.PlatformCaps.parse(None).limits == caps.DEFAULT_CAPS
    assert caps.PlatformCaps.parse({"platform": "darwin"}).limits == caps.DEFAULT_CAPS
    assert caps.PlatformCaps.parse({"sidecar_memory_bytes": None}).limits == caps.DEFAULT_CAPS


def test_default_dict_is_not_shared_between_results():
    first = caps.PlatformCaps.parse({"sidecar_memory_bytes": {"images": 1}})
    assert first.limits["images"] == 1
    assert caps.DEFAULT_CAPS["images"] == 2 * caps.GIB
    assert caps.PlatformCaps.parse(None).limits["images"] == 2 * caps.GIB


def test_partial_override_keeps_other_defaults_and_total_sums():
    parsed = caps.PlatformCaps.parse({"sidecar_memory_bytes": {"speech": caps.GIB}})
    assert parsed.limits["speech"] == caps.GIB
    assert parsed.limits["images"] == caps.DEFAULT_CAPS["images"]
    assert parsed.total == sum(parsed.limits.values())


def test_the_upper_bound_is_inclusive():
    parsed = caps.PlatformCaps.parse({"sidecar_memory_bytes": {"images": caps.MAX_CAP_BYTES}})
    assert parsed.limits["images"] == caps.MAX_CAP_BYTES


@pytest.mark.parametrize(
    "entry",
    [
        [],
        "darwin",
        {"platform": "linux"},
        {"sidecar_memory_bytes": []},
        {"sidecar_memory_bytes": {"gpu": 1}},
        {"sidecar_memory_bytes": {"images": 0}},
        {"sidecar_memory_bytes": {"images": -1}},
        {"sidecar_memory_bytes": {"images": caps.MAX_CAP_BYTES + 1}},
        {"sidecar_memory_bytes": {"images": True}},
        {"sidecar_memory_bytes": {"images": 1.5}},
        {"sidecar_memory_bytes": {"images": "1024"}},
    ],
)
def test_bad_entries_are_refused(entry):
    with pytest.raises(CapError):
        caps.PlatformCaps.parse(entry)
