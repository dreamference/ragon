"""Typed log fields (LOGGING section 5.3): every constructor, every value kind."""

import dataclasses

from dreamference.config.log_field import NUMBER_TYPES, LogField


def _pair(fields):
    assert len(fields) == 2
    return fields


def test_number_types_is_frozen_tuple_of_strings():
    assert isinstance(NUMBER_TYPES, tuple)
    assert set(NUMBER_TYPES) == {"count", "bytes", "ms", "s", "ratio"}
    assert all(isinstance(name, str) for name in NUMBER_TYPES)


def test_constructors_make_one_field_with_the_right_type():
    cases = {
        "count": LogField.count,
        "bytes": LogField.bytes_,
        "ms": LogField.ms,
        "s": LogField.s,
        "ratio": LogField.ratio,
        "id": LogField.id_,
        "version": LogField.version,
        "path": LogField.path,
        "url": LogField.url,
        "addr": LogField.addr,
        "pseudo": LogField.pseudo,
        "size_of": LogField.size_of,
    }
    for kind, build in cases.items():
        (first, second) = _pair(build(a=42, b=None))
        assert [f.type for f in (first, second)] == [kind, kind]
        assert [(f.key, f.value) for f in (first, second)] == [("a", 42), ("b", None)]
        assert all(f.allowed == () for f in (first, second))


def test_enum_keeps_the_allowed_set():
    allowed = ("one", "two")
    (field,) = LogField.enum(allowed, v="one")
    assert field.type == "enum"
    assert field.allowed == allowed
    assert field.value == "one"


def test_error_from_an_exception_names_class_and_message():
    (field,) = LogField.error(ValueError("boom"))
    assert field.type == "error"
    assert field.key == "error"
    assert field.value == {"class": "ValueError", "message": "boom"}


def test_error_from_a_dict_uses_the_key_and_defaults():
    (field,) = LogField.error({"class": "X", "message": 7}, key="k")
    assert field.key == "k"
    assert field.value == {"class": "X", "message": "7"}
    (missing,) = LogField.error({})
    assert missing.value == {"class": "Error", "message": ""}


def test_values_survive_string_numeric_bool_none_and_special_chars():
    fields = LogField.ratio(text="a b\t\n\"q' \u00e9\u2603", num=3.5, flag=True, none=None)
    by_key = {field.key: field.value for field in fields}
    assert by_key == {"text": "a b\t\n\"q' \u00e9\u2603", "num": 3.5, "flag": True, "none": None}


def test_frozen_dataclass():
    assert dataclasses.is_dataclass(LogField)
    assert LogField.__dataclass_params__.frozen
    assert tuple(f.name for f in dataclasses.fields(LogField)) == (
        "type",
        "key",
        "value",
        "allowed",
    )
