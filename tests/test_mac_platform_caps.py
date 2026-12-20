"""Tests for the platform-entry caps of the model registry (SIDECARS M1, C3)."""

import pytest

from dreamference.chat.mac_cap_error import CapError
from dreamference.chat.mac_platform_caps import (
    DEFAULT_CAPS,
    GIB,
    MAX_CAP_BYTES,
    PlatformCaps,
)


def test_none_and_missing_caps_give_defaults() -> None:
    assert PlatformCaps.parse(None).limits == DEFAULT_CAPS
    assert PlatformCaps.parse({"platform": "darwin"}).limits == DEFAULT_CAPS
    assert PlatformCaps.parse({"sidecar_memory_bytes": None}).limits == DEFAULT_CAPS


def test_override_replaces_one_cap_and_total_sums() -> None:
    caps = PlatformCaps.parse({"sidecar_memory_bytes": {"images": GIB}})
    assert caps.limits["images"] == GIB
    assert caps.limits["searxng"] == DEFAULT_CAPS["searxng"]
    assert caps.total == sum(caps.limits.values())
    assert PlatformCaps.parse({"sidecar_memory_bytes": {"speech": MAX_CAP_BYTES}}).limits[
        "speech"
    ] == MAX_CAP_BYTES


def test_parse_does_not_mutate_defaults() -> None:
    before = dict(DEFAULT_CAPS)
    PlatformCaps.parse({"sidecar_memory_bytes": {"images": 5}})
    assert DEFAULT_CAPS == before


@pytest.mark.parametrize(
    "entry",
    [
        [],
        "darwin",
        {"platform": "linux"},
        {"sidecar_memory_bytes": []},
        {"sidecar_memory_bytes": {"mail": GIB}},
        {"sidecar_memory_bytes": {"images": 0}},
        {"sidecar_memory_bytes": {"images": -1}},
        {"sidecar_memory_bytes": {"images": MAX_CAP_BYTES + 1}},
        {"sidecar_memory_bytes": {"images": True}},
        {"sidecar_memory_bytes": {"images": 1.5}},
        {"sidecar_memory_bytes": {"images": "100"}},
    ],
)
def test_bad_entries_are_refused(entry: object) -> None:
    with pytest.raises(CapError):
        PlatformCaps.parse(entry)
