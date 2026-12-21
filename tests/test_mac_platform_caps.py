"""`PlatformCaps.parse`: the registry's per-platform memory caps, defaults and every refusal."""

import pytest

from dreamference.chat.mac_cap_error import CapError
from dreamference.chat.mac_platform_caps import (
    DEFAULT_CAPS,
    GIB,
    SIDECAR_NAMES,
    PlatformCaps,
)


def entry(caps: object) -> dict:
    return {"platform": "darwin", "sidecar_memory_bytes": caps}


def test_missing_entry_or_caps_gives_the_defaults() -> None:
    assert PlatformCaps.parse(None).limits == DEFAULT_CAPS
    assert PlatformCaps.parse({"platform": "darwin"}).limits == DEFAULT_CAPS
    assert PlatformCaps.parse({}).limits == DEFAULT_CAPS


def test_a_cap_overrides_only_its_sidecar_and_total_sums_all_three() -> None:
    caps = PlatformCaps.parse(entry({"images": 3 * GIB}))
    assert caps.limits["images"] == 3 * GIB
    assert caps.limits["searxng"] == DEFAULT_CAPS["searxng"]
    assert caps.total == sum(DEFAULT_CAPS.values()) - DEFAULT_CAPS["images"] + 3 * GIB


def test_the_upper_bound_is_inclusive() -> None:
    limit = 16 * 1024**3
    assert PlatformCaps.parse(entry({"speech": limit})).limits["speech"] == limit
    with pytest.raises(CapError):
        PlatformCaps.parse(entry({"speech": limit + 1}))


@pytest.mark.parametrize("bad", [0, -1, True, False, 1.5, "1024", None])
def test_a_cap_that_is_not_a_positive_integer_is_refused(bad: object) -> None:
    with pytest.raises(CapError, match="integer"):
        PlatformCaps.parse(entry({"searxng": bad}))


def test_wrong_shapes_and_platforms_are_refused() -> None:
    with pytest.raises(CapError, match="not an object"):
        PlatformCaps.parse(["darwin"])
    with pytest.raises(CapError, match="linux"):
        PlatformCaps.parse({"platform": "linux", "sidecar_memory_bytes": {}})
    with pytest.raises(CapError, match="sidecar_memory_bytes"):
        PlatformCaps.parse(entry([1, 2]))
    with pytest.raises(CapError, match="unknown sidecar"):
        PlatformCaps.parse(entry({"video": GIB}))


def test_defaults_are_a_copy_not_the_shared_table() -> None:
    caps = PlatformCaps.parse(None)
    caps.limits["images"] = 1
    assert DEFAULT_CAPS["images"] == 2 * GIB


def test_the_defaults_cover_every_sidecar_and_total_sums_them() -> None:
    caps = PlatformCaps.parse(None)
    assert set(caps.limits) == set(SIDECAR_NAMES)
    assert caps.total == sum(DEFAULT_CAPS.values())


def test_cap_error_is_a_value_error() -> None:
    assert issubclass(CapError, ValueError)
