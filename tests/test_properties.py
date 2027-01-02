"""Properties of parsers, normalisers and state readers on the ranked list (tracker #7362).

Each test states one invariant in its docstring; the rules are in
docs/dev/contracts-and-properties.md.
"""

import json
import sys
from pathlib import Path

import pytest
from hypothesis import example, given
from hypothesis import strategies as st

from dreamference.accounts.accounts_source import AccountsSource
from dreamference.config.airgapped_resolver import AirgappedResolver
from dreamference.config.config_file_storage_manager import ConfigFileStorageManager
from dreamference.hardware.model_matrix_registry import ModelMatrixRegistry
from dreamference.night_shift.background_quiet_hours import BackgroundQuietHours
from dreamference.node.cluster_door import ClusterDoor
from tests.property_settings import PROPERTY

sys.path.insert(0, str(Path(__file__).resolve().parent.parent / "scripts"))
import release_check_suites

MODEL_KEYS = st.sampled_from(sorted(ModelMatrixRegistry.MATRIX))
NAMES = st.from_regex(r"[a-z][a-z0-9-]{0,12}", fullmatch=True)


@PROPERTY
@given(key=MODEL_KEYS, adapter=st.none() | NAMES, preferred=st.none() | MODEL_KEYS | NAMES)
def test_a_served_id_resolves_to_an_entry_of_that_checkpoint(
    key: str, adapter: str | None, preferred: str | None
) -> None:
    """The key found for a served id serves its checkpoint, and is the preferred one if it can."""
    checkpoint = ModelMatrixRegistry.resolve_hf_repo(key)
    served = checkpoint if adapter is None else f"{checkpoint}+{adapter}"
    found = ModelMatrixRegistry.key_for_served_id(served, preferred)
    assert found is not None
    assert ModelMatrixRegistry.resolve_hf_repo(found) == checkpoint
    if preferred and ModelMatrixRegistry.resolve_hf_repo(preferred) == checkpoint:
        assert found == preferred


# Any JSON value, and answers shaped like the real one with any value for the level.
JSON_VALUES = st.recursive(
    st.none() | st.booleans() | st.integers() | st.text() | st.sampled_from(["on", "off"]),
    lambda inner: st.lists(inner, max_size=3) | st.dictionaries(st.text(), inner, max_size=3),
    max_leaves=8,
)
ANSWERS = st.fixed_dictionaries({"level": JSON_VALUES}) | JSON_VALUES


@PROPERTY
@given(
    stdout=st.none() | st.text() | ANSWERS.map(json.dumps),
    status=st.none() | st.sampled_from([0, 1, 2, -9]),
)
def test_the_air_gap_is_off_only_when_a_well_formed_answer_says_so(
    stdout: str | None, status: int | None
) -> None:
    """The level is `off` only for exit status 0 and a JSON object whose level is `off`."""
    try:
        answer = json.loads(stdout) if stdout is not None else None
    except ValueError:
        answer = None
    says_off = status == 0 and isinstance(answer, dict) and answer.get("level") == "off"
    assert AirgappedResolver.parse(stdout, status) == ("off" if says_off else "on")


KEYS = st.from_regex(r"[A-Za-z][A-Za-z0-9_-]{0,8}", fullmatch=True)
ANY_TEXT = st.text(st.characters(exclude_categories=["Cs"]), max_size=20)


def _written_exactly(text: str) -> bool:
    """Whether the TOML writer keeps this text: bug #7364 names what it does not."""
    return "\\x" not in text and all(char.isprintable() or ord(char) > 0xFF for char in text)


def _settings(text: st.SearchStrategy[str]) -> st.SearchStrategy[dict[str, object]]:
    """Settings as the file holds them: flat keys and one level of tables."""
    scalars = st.booleans() | st.integers(-(2**53), 2**53) | text
    values = scalars | st.lists(text, max_size=3)
    tables = st.dictionaries(KEYS, values, max_size=3)
    return st.dictionaries(KEYS, values | tables, max_size=5)


SETTINGS = _settings(ANY_TEXT.filter(_written_exactly))


def _save_twice(
    folder: Path, before: dict[str, object], data: dict[str, object], owned: set[str]
) -> None:
    """Saves `before`, then `data` over it, and compares the file with what it must hold."""
    path = folder / "dreamference.toml"
    ConfigFileStorageManager.save_config_dict(path, before)
    ConfigFileStorageManager.save_config_dict(path, data, owned)
    kept = {key: value for key, value in before.items() if key not in owned}
    assert ConfigFileStorageManager.parse_config_file(path) == {**kept, **data}


@PROPERTY
@given(before=SETTINGS, data=SETTINGS, owned=st.sets(KEYS, max_size=3))
def test_a_save_keeps_every_setting_it_does_not_own(
    tmp_path_factory: pytest.TempPathFactory,
    before: dict[str, object],
    data: dict[str, object],
    owned: set[str],
) -> None:
    """After a save the file holds the saved values and every other unowned setting unchanged."""
    _save_twice(tmp_path_factory.mktemp("save"), before, data, owned)


@pytest.mark.xfail(strict=True, reason="bug #7364: Reserved escape sequence used")
@PROPERTY
@example(text="C:\\xampp")
@example(text="C:\\x41")
@example(text="0\xa0")
@example(text="\x7f")
@given(text=ANY_TEXT)
def test_a_save_keeps_any_text_exactly(
    tmp_path_factory: pytest.TempPathFactory, text: str
) -> None:
    """Every text a setting can hold is read back as it was saved."""
    _save_twice(tmp_path_factory.mktemp("text"), {}, {"value": text}, set())


@PROPERTY
@given(
    missing=st.lists(NAMES, max_size=2),
    counts=st.tuples(st.integers(0, 3), st.integers(0, 3), st.integers(0, 3)),
    rc=st.integers(0, 5),
)
def test_a_release_suite_passes_only_when_every_test_ran_and_passed(
    missing: list[str], counts: tuple[int, int, int], rc: int
) -> None:
    """A suite passes only if armed, it ran tests, none skipped or failed, and pytest exited 0."""
    suite = release_check_suites.SUITES[0]
    tests, skipped, bad = counts
    passed = release_check_suites.verdict(suite, missing, counts, rc) is None
    assert passed == (not missing and tests > 0 and skipped == 0 and bad == 0 and rc == 0)


@st.composite
def spelled_addresses(draw: st.DrawFn) -> tuple[str, str]:
    """An IP address in one of the ways a socket or a header may write it, and its one spelling."""
    address = draw(st.ip_addresses())
    canonical = str(address)
    forms = [canonical, address.exploded, address.exploded.upper()]
    if address.version == 4:
        forms.append(f"::ffff:{canonical}")
    else:
        mapped = getattr(address, "ipv4_mapped", None)
        canonical = str(mapped or address)
        forms.append(f"{address.compressed.split('%')[0]}%eth0")
    return draw(st.sampled_from(forms)), canonical


@PROPERTY
@given(spelled=spelled_addresses(), port=st.integers(0, 65535))
def test_every_spelling_of_an_ip_address_is_counted_as_one_source(
    spelled: tuple[str, str], port: int
) -> None:
    """The sign-in limiter and the cluster door give one address one spelling, whatever came in."""
    text, canonical = spelled
    assert AccountsSource.address(text) == canonical
    assert AccountsSource.address(AccountsSource.address(text)) == canonical
    assert ClusterDoor.address((text, port)) == (canonical, port)


CLOCK = st.times().map(lambda at: f"{at:%H:%M}")
SPANS = st.tuples(CLOCK, CLOCK).map("-".join) | st.text(max_size=14)


@PROPERTY
@given(text=SPANS)
def test_quiet_hours_are_read_exactly_or_not_at_all(text: str) -> None:
    """A value is either refused or reads as two different times that write the same value."""
    span = BackgroundQuietHours.parse(text)
    if span is not None:
        assert span[0] != span[1]
        assert f"{span[0]:%H:%M}-{span[1]:%H:%M}" == text
