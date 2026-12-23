"""Branch tests for `dreamference/config/log_level_spec.py` (LOGGING §4.2)."""

from dreamference.config.log_level_spec import LogLevelSpec


def test_default_level_resolution():
    spec = LogLevelSpec.parse("info,engine=debug,gate=trace")
    assert spec.default == "info"
    assert spec.overrides == {"engine": "debug", "gate": "trace"}
    assert spec.warnings == ()


def test_single_default_and_blank_specs():
    assert LogLevelSpec.parse("off").default == "off"
    empty = LogLevelSpec.parse("   ")
    assert (empty.default, empty.overrides, empty.warnings) == (None, {}, ())


def test_override_without_default():
    spec = LogLevelSpec.parse("web=trace")
    assert (spec.default, spec.overrides, spec.warnings) == (None, {"web": "trace"}, ())


def test_later_override_wins():
    spec = LogLevelSpec.parse("web=trace,web=debug")
    assert spec.overrides == {"web": "debug"}


def test_levels_are_case_sensitive():
    """The grammar (§4.2) names lower-case levels; upper case is an unknown part."""
    spec = LogLevelSpec.parse("INFO")
    assert spec.default is None
    assert spec.warnings == ("ignored log level part 'INFO'",)


def test_default_word_only_applies_at_head():
    spec = LogLevelSpec.parse("engine=debug,info")
    assert (spec.default, spec.overrides) == (None, {"engine": "debug"})
    assert spec.warnings == ("ignored log level part 'info'",)


def test_unknown_level_and_empty_component_warn():
    spec = LogLevelSpec.parse("info,=x,engine = bogus")
    assert spec.overrides == {}
    assert spec.warnings == (
        "ignored log level part '=x'",
        "ignored log level part 'engine = bogus'",
    )


def test_assignment_inside_a_level_name_is_an_override():
    spec = LogLevelSpec.parse("info=debug")
    assert (spec.default, spec.overrides, spec.warnings) == (None, {"info": "debug"}, ())


def test_is_set_tiers():
    assert LogLevelSpec.is_set(" x ") is True
    assert LogLevelSpec.is_set("   ") is False
    assert LogLevelSpec.is_set(None) is False
    assert LogLevelSpec.is_set(1) is False
