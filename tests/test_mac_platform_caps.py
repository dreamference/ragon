"""PlatformCaps.parse: defaults, overrides and every refusal of a registry platform entry."""

import pytest

from dreamference.chat.mac_cap_error import CapError
from dreamference.chat.mac_platform_caps import (
    DEFAULT_CAPS,
    GIB,
    IMAGES,
    MAX_CAP_BYTES,
    SEARXNG,
    SIDECAR_NAMES,
    SPEECH,
    PlatformCaps,
)


@pytest.mark.parametrize("entry", [None, {}, {"platform": "darwin"}, {"sidecar_memory_bytes": None}])
def test_missing_caps_give_the_defaults(entry: object) -> None:
    caps = PlatformCaps.parse(entry)
    assert caps.limits == DEFAULT_CAPS
    assert set(caps.limits) == set(SIDECAR_NAMES)


def test_defaults_are_a_copy_not_the_shared_table() -> None:
    caps = PlatformCaps.parse(None)
    caps.limits[IMAGES] = 1
    assert DEFAULT_CAPS[IMAGES] == 2 * GIB


def test_override_replaces_only_the_named_sidecar() -> None:
    caps = PlatformCaps.parse({"platform": "darwin", "sidecar_memory_bytes": {IMAGES: 3 * GIB}})
    assert caps.limits[IMAGES] == 3 * GIB
    assert caps.limits[SEARXNG] == DEFAULT_CAPS[SEARXNG]
    assert caps.limits[SPEECH] == DEFAULT_CAPS[SPEECH]
    assert caps.total == sum(caps.limits.values())


def test_the_upper_bound_is_inclusive() -> None:
    caps = PlatformCaps.parse({"sidecar_memory_bytes": {SPEECH: MAX_CAP_BYTES}})
    assert caps.limits[SPEECH] == MAX_CAP_BYTES


@pytest.mark.parametrize("value", [0, -1, MAX_CAP_BYTES + 1, True, False, 1.5, "1024", None])
def test_a_bad_cap_value_is_refused(value: object) -> None:
    with pytest.raises(CapError, match="must be an integer"):
        PlatformCaps.parse({"sidecar_memory_bytes": {SEARXNG: value}})


@pytest.mark.parametrize(
    ("entry", "message"),
    [
        ("darwin", "not an object"),
        ([], "not an object"),
        ({"platform": "linux"}, "'linux'"),
        ({"sidecar_memory_bytes": [1]}, "sidecar_memory_bytes is not an object"),
        ({"sidecar_memory_bytes": {"video": 1}}, "unknown sidecar"),
    ],
)
def test_a_bad_entry_is_refused(entry: object, message: str) -> None:
    with pytest.raises(CapError, match=message):
        PlatformCaps.parse(entry)


def test_cap_error_is_a_value_error() -> None:
    assert issubclass(CapError, ValueError)
