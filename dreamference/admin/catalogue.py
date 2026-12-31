"""The Admin mode action catalogue, checked on the runner's side.

`admin_actions.json` beside this module is a byte copy of `policy.json`'s `adminActions` section
(test T2 holds the two equal). The same checks run in `ragon-rs/web/src/policy.rs` and
`desktop/electron/src/policy.ts`; `ragon-rs/web/vectors/admin.json` holds the cases all three must
agree on. A refusal names the message, the action and the field, never what a field held.
"""

from __future__ import annotations

import json
import re
from collections.abc import Callable, Mapping, Sequence
from functools import cache
from pathlib import Path
from typing import Any, Final

CATALOGUE_PATH: Final[Path] = Path(__file__).with_name("admin_actions.json")

RISKS: Final[tuple[str, ...]] = ("read", "change", "risky", "danger")
ROOTS: Final[tuple[str, ...]] = ("none", "helper", "manual")
LIST_MAX: Final[int] = 64
TEXT_MAX: Final[int] = 256
SECRET_MAX: Final[int] = 1024
PICK_MAX: Final[int] = 256
SETTINGS_MAX: Final[int] = 64
DURATION_MAX_S: Final[int] = 30 * 86400
MODEL_MAX: Final[int] = 200
HOSTNAME_MAX: Final[int] = 253
TCP_PORT_MAX: Final[int] = 65535
PORT_RANGE: Final[tuple[int, int]] = (1024, TCP_PORT_MAX)

_READ: Final[str] = "read"
_DANGER: Final[str] = "danger"
_FLEET_KIND: Final[str] = "action:fleet"
_MINT_ACTIONS_FIELD: Final[tuple[str, str]] = ("admin.key.mint", "actions")
# A saved group's or person's fields that an edit may clear, each with the value that says so (also in
# policy.rs and policy.ts). Every other optional field is left out, never empty.
_CLEARS: Final[dict[tuple[str, str], object]] = {
    ("node.group.set", "members"): [],
    ("node.group.set", "sessions"): None,
    ("node.group.set", "tokensPerDay"): None,
    ("node.user.limits", "sessions"): None,
    ("node.user.limits", "tokensPerDay"): None,
}
_SAFE_KIND: Final[str] = "action:safe"
_UPLOAD_FIELDS: Final[frozenset[str]] = frozenset({"name", "type", "size", "data"})
_UPLOAD_PARTS: Final[int] = 3
_NOT_IN_LISTS: Final[frozenset[str]] = frozenset({"inputs", "settings", "bool"})
_DOTS: Final[frozenset[str]] = frozenset({".", ".."})
_FLAGS: Final[tuple[str, ...]] = ("long", "network", "cuts")
_NOT_ONE: Final[str] = "not one of its values"
_BOOL: Final[str] = "bool"
_TYPE: Final[str] = "type"
_BACKSLASH: Final[str] = "\\"
_SEPARATORS: Final[frozenset[str]] = frozenset({"/", _BACKSLASH})

_CONTROL: Final[re.Pattern[str]] = re.compile("[\u0000-\u001f\u007f-\u009f]")
_UUID: Final[re.Pattern[str]] = re.compile(
    r"[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}"
)
_PATTERNS: Final[dict[str, re.Pattern[str]]] = {
    "name": re.compile(r"[a-z0-9][a-z0-9-]{0,62}"),
    "username": re.compile(r"[A-Za-z0-9._-]{1,32}"),
    "nodeId": _UUID,
    "uuid": _UUID,
    "jobId": re.compile(r"[0-9a-f]{16}"),
    "hash": re.compile(r"[0-9a-f]{64}"),
    "phone": re.compile(r"\+[0-9]{6,15}"),
    "memory": re.compile(r"[1-9][0-9]{0,3}G"),
    "sweInstance": re.compile(r"[A-Za-z0-9_.-]{1,100}__[A-Za-z0-9_.-]{1,100}-[0-9]{1,7}"),
    "id": re.compile(r"[A-Za-z0-9._-]{1,128}"),
}
_DURATION: Final[re.Pattern[str]] = re.compile(r"([1-9][0-9]{0,5})([smhd])")
_UNIT_S: Final[dict[str, int]] = {"s": 1, "m": 60, "h": 3600, "d": 86400}
_TIME: Final[re.Pattern[str]] = re.compile(r"([01][0-9]|2[0-3]):[0-5][0-9]")
_TIME_RANGE: Final[re.Pattern[str]] = re.compile(r"([^-]*)-([^-]*)")
_DATE: Final[re.Pattern[str]] = re.compile(r"([0-9]{4})-([0-9]{2})-([0-9]{2})")
_LABEL: Final[re.Pattern[str]] = re.compile(r"[A-Za-z0-9]([A-Za-z0-9-]{0,61}[A-Za-z0-9])?")
_PART: Final[re.Pattern[str]] = re.compile(r"[A-Za-z0-9._-]{1,100}")
_REPO: Final[re.Pattern[str]] = re.compile(r"([^/]*)/([^/]*)")
_MODEL: Final[re.Pattern[str]] = re.compile(r"(?:([^/]*)/)?([^/]*)")
_HOST_PORT: Final[re.Pattern[str]] = re.compile(r"([^:]*)(?::([0-9]{1,9}))?")
_SHARD: Final[re.Pattern[str]] = re.compile(r"([1-9][0-9]?)/([1-9][0-9]?)")
_INT: Final[re.Pattern[str]] = re.compile(r"int:(-?[0-9]+)\.\.(-?[0-9]+)")
_BASE64: Final[re.Pattern[str]] = re.compile(r"[A-Za-z0-9+/]*={0,2}")
_FIELD_NAME: Final[re.Pattern[str]] = re.compile(r"[A-Za-z][A-Za-z0-9]{0,63}")
_DIGITS: Final[re.Pattern[str]] = re.compile(r"[0-9]{1,9}")
_PLAIN_KINDS: Final[frozenset[str]] = frozenset(
    {
        "bool", "port", "duration", "model", "text", "secret", "time", "timeRange", "date",
        "hostname", "hostPort", "repo", "shard", "action", _FLEET_KIND, _SAFE_KIND, "inputs",
        "settings", *_PATTERNS,
    }
)  # fmt: skip

Section = Mapping[str, Any]
Lists = Mapping[str, Sequence[str]]
Kind = str | list[str]
# The catalogue and the picker lists a check has at hand.
Context = tuple[Section, Lists]


class AdminRefusalError(ValueError):
    """A message or an action's inputs the catalogue refuses; the text never holds a field's value."""


@cache
def load_catalogue() -> dict[str, Any]:
    """The wheel's copy of the catalogue, checked once.

    Returns:
        The `adminActions` section.
    """
    section: dict[str, Any] = json.loads(CATALOGUE_PATH.read_text(encoding="utf-8"))
    check_catalogue(section)
    return section


def _field(spec: object) -> tuple[Kind, bool]:
    """A field's kind (or its allowed values) and whether it may be absent."""
    if isinstance(spec, list):
        return spec, False
    if not isinstance(spec, str) or not spec:
        raise ValueError("a field must be a kind or a list of values")
    return (spec[:-1], True) if spec.endswith("?") else (spec, False)


def _seconds(value: str) -> int | None:
    """The seconds of a duration such as `90m`, or None when out of form."""
    match = _DURATION.fullmatch(value)
    return int(match.group(1)) * _UNIT_S[match.group(2)] if match else None


# The catalogue's checks of the kinds with a prefix: each says whether the kind is in form, and
# `list:`, `int:` and `pick:` raise a reason of their own.


def _list_kind(kind: str, section: Section) -> bool:
    inner = kind.removeprefix("list:")
    if inner.startswith("list:") or inner in _NOT_IN_LISTS:
        raise ValueError(f"`{kind}`: a list cannot hold that kind")
    _check_kind(inner, section)
    return True


def _int_kind(kind: str, section: Section) -> bool:
    match = _INT.fullmatch(kind)
    if match and int(match.group(1)) > int(match.group(2)):
        raise ValueError(f"`{kind}`: an empty range")
    return bool(match)


def _duration_kind(kind: str, section: Section) -> bool:
    return _seconds(kind.removeprefix("duration:")) is not None


def _text_kind(kind: str, section: Section) -> bool:
    longest = kind.removeprefix("text:")
    return bool(_DIGITS.fullmatch(longest)) and int(longest) > 0


def _one_kind(kind: str, section: Section) -> bool:
    return all(kind.removeprefix("one:").split("|"))


def _upload_kind(kind: str, section: Section) -> bool:
    parts = kind.split(":")
    return len(parts) == _UPLOAD_PARTS and bool(parts[1]) and bool(_DIGITS.fullmatch(parts[2]))


def _pick_kind(kind: str, section: Section) -> bool:
    source = kind.removeprefix("pick:")
    action = section["actions"].get(source)
    if source in section["pickLists"] or (action is not None and action["risk"] == _READ):
        return True
    raise ValueError(f"`{kind}` names neither a picker list nor a read action")


_KIND_CHECKS: Final[dict[str, Callable[[str, Section], bool]]] = {
    "list": _list_kind,
    "int": _int_kind,
    "duration": _duration_kind,
    "text": _text_kind,
    "one": _one_kind,
    "upload": _upload_kind,
    "pick": _pick_kind,
}


def _check_kind(kind: str, section: Section) -> None:
    """Raises ValueError when `kind` is not one the catalogue defines or names an unknown list."""
    if kind in _PLAIN_KINDS:
        return
    head, colon, _ = kind.partition(":")
    check = _KIND_CHECKS.get(head)
    if not colon or check is None or not check(kind, section):
        raise ValueError(f"`{kind}` is not a field kind")


def _check_fields(fields: Mapping[str, object], section: Section) -> None:
    for spec in fields.values():
        kind, _ = _field(spec)
        if isinstance(kind, str):
            _check_kind(kind, section)


def _check_action(name: str, action: Mapping[str, Any], section: Section) -> None:
    if action.get("risk") not in RISKS or action.get("root") not in ROOTS:
        raise ValueError(f"`{name}`: a risk or root the catalogue does not define")
    inputs = action["inputs"]
    _check_fields(inputs, section)
    groups = [*action.get("oneOf", []), *action.get("atMostOne", [])]
    rules = action.get("when", [])
    named = [field for group in groups for field in group] + [rule["field"] for rule in rules]
    if action.get("inherit") is not None:
        named.append(action["inherit"])
    if any(field not in inputs for field in named):
        raise ValueError(f"`{name}`: a rule names a field the action does not take")
    if any(rule.get("risk", _READ) not in RISKS for rule in rules):
        raise ValueError(f"`{name}`: a rule raises to an unknown risk")


def check_catalogue(section: Section) -> None:
    """Raises ValueError when the catalogue is malformed, as policy.rs and policy.ts do at parse time.

    Args:
        section: The `adminActions` section.
    """
    for key in ("actions", "pickLists", "messages", "noPage"):
        if not isinstance(section.get(key), dict):
            raise ValueError("adminActions must carry actions, pickLists, messages and noPage")
    for fields in section["messages"].values():
        _check_fields(fields, section)
    for name, action in section["actions"].items():
        _check_action(name, action, section)


def _is_text(value: object, longest: int, shortest: int = 1) -> bool:
    return (
        isinstance(value, str) and shortest <= len(value) <= longest and not _CONTROL.search(value)
    )


def _is_plain_name(value: object, longest: int) -> bool:
    """Text with no path separator that is not `.` or `..`: a file name or a picker value."""
    return (
        isinstance(value, str)
        and _is_text(value, longest)
        and not _SEPARATORS & set(value)
        and value not in _DOTS
    )


def _is_date(value: str) -> bool:
    match = _DATE.fullmatch(value)
    if not match:
        return False
    year, month, day = (int(part) for part in match.groups())
    leap = year % 4 == 0 and (year % 100 != 0 or year % 400 == 0)
    days = [31, 29 if leap else 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31]
    return 1 <= month <= len(days) and 1 <= day <= days[month - 1]


def _is_hostname(value: str) -> bool:
    labels = value.split(".")
    return 0 < len(value) <= HOSTNAME_MAX and all(_LABEL.fullmatch(label) for label in labels)


def _is_path_part(value: str | None) -> bool:
    """A part of a model or repo name; an absent owner part counts as in form."""
    return value is None or (bool(_PART.fullmatch(value)) and value not in _DOTS)


def _is_model(value: str) -> bool:
    match = _MODEL.fullmatch(value)
    return (
        match is not None
        and len(value) <= MODEL_MAX
        and all(_is_path_part(part) for part in match.groups())
    )


def _is_repo(value: str) -> bool:
    match = _REPO.fullmatch(value)
    return match is not None and all(_is_path_part(part) for part in match.groups())


def _is_time(value: str) -> bool:
    return _TIME.fullmatch(value) is not None


def _is_time_range(value: str) -> bool:
    match = _TIME_RANGE.fullmatch(value)
    return match is not None and all(_is_time(part) for part in match.groups())


def _is_host_port(value: str) -> bool:
    match = _HOST_PORT.fullmatch(value)
    if match is None or not _is_hostname(match.group(1)):
        return False
    port = match.group(2)
    return port is None or 1 <= int(port) <= TCP_PORT_MAX


def _is_shard(value: str) -> bool:
    match = _SHARD.fullmatch(value)
    return match is not None and 1 <= int(match.group(1)) <= int(match.group(2)) <= LIST_MAX


def _matcher(pattern: re.Pattern[str]) -> Callable[[str], bool]:
    return lambda value: pattern.fullmatch(value) is not None


_SHAPES: Final[dict[str, Callable[[str], bool]]] = {
    "model": _is_model,
    "time": _is_time,
    "timeRange": _is_time_range,
    "date": _is_date,
    "hostname": _is_hostname,
    "hostPort": _is_host_port,
    "repo": _is_repo,
    "shard": _is_shard,
    **{kind: _matcher(pattern) for kind, pattern in _PATTERNS.items()},
}


# The checks of a string value: each says why the value is not of its kind, or None when it is.


def _secret_why(kind: str, value: str, context: Context) -> str | None:
    if 1 <= len(value) <= SECRET_MAX:
        return None
    return f"not a secret of 1 to {SECRET_MAX} characters"


def _text_why(kind: str, value: str, context: Context) -> str | None:
    longest = int(kind.removeprefix("text:")) if kind.startswith("text:") else TEXT_MAX
    if value.startswith("-"):
        return "text that starts with -"
    return None if _is_text(value, longest) else f"not text of 1 to {longest} characters"


def _duration_why(kind: str, value: str, context: Context) -> str | None:
    seconds = _seconds(value)
    cap = kind.removeprefix("duration:")
    limit = _seconds(cap) if cap != kind else DURATION_MAX_S
    if seconds is None:
        return "not a duration: out of form"
    if limit is None or seconds > limit:
        return "not a duration: longer than allowed"
    return None


def _one_why(kind: str, value: str, context: Context) -> str | None:
    return None if value in kind.removeprefix("one:").split("|") else _NOT_ONE


def _stays_inside(value: str) -> bool:
    """Text whose slashes only join names, as in `owner/model`: no backslash, no `.` or `..` part."""
    return (
        _is_text(value, PICK_MAX) and _BACKSLASH not in value and not _DOTS & set(value.split("/"))
    )


def _pick_why(kind: str, value: str, context: Context) -> str | None:
    known = context[1].get(kind.removeprefix("pick:"))
    if known is not None and value in known and _stays_inside(value):
        return None
    if not _is_plain_name(value, PICK_MAX):
        return "not a value a list returns"
    return "not in its list" if known is not None and value not in known else None


def _key_may_hold(action: Mapping[str, Any]) -> bool:
    """Whether an admin API key may carry the action: no `noKey`, no `when` rule, no `inherit`.

    A `when` rule or `inherit` can raise the class to danger, which a key never holds. A rule with
    `keyRefused` stands in no key's way: the call that it raises is refused to every key instead.
    """
    if action["risk"] == _DANGER or action.get("noKey"):
        return False
    free = all(rule.get("keyRefused") for rule in action.get("when", []))
    return free and action.get("inherit") is None


def _action_why(kind: str, value: str, context: Context) -> str | None:
    action = context[0]["actions"].get(value)
    if action is None:
        return "not an action of the catalogue"
    if kind == _FLEET_KIND and not action.get("fleet"):
        return "not an action that runs on a fleet"
    if kind == _SAFE_KIND and not _key_may_hold(action):
        return "an action no admin API key may hold"
    return None


_STRING_CHECKS: Final[dict[str, Callable[[str, str, Context], str | None]]] = {
    "secret": _secret_why,
    "text": _text_why,
    "duration": _duration_why,
    "one": _one_why,
    "pick": _pick_why,
    "action": _action_why,
}


# The checks of any value, with the same signature: the kind, the value, its sibling fields (the
# `inputs` kind reads `action` from them) and the context.
ValueCheck = Callable[[str, object, Mapping[str, object], Context], str | None]


def _string_why(
    kind: str, value: object, siblings: Mapping[str, object], context: Context
) -> str | None:
    if not isinstance(value, str):
        return "not a string"
    check = _STRING_CHECKS.get(kind.partition(":")[0])
    if check is not None:
        return check(kind, value, context)
    return None if _SHAPES[kind](value) else f"not a {kind}"


def _list_why(
    kind: str, value: object, siblings: Mapping[str, object], context: Context
) -> str | None:
    if not isinstance(value, list) or not 1 <= len(value) <= LIST_MAX:
        return f"not a list of 1 to {LIST_MAX} values"
    if len({json.dumps(item, sort_keys=True) for item in value}) != len(value):
        return "a list with a value twice"
    inner = kind.removeprefix("list:")
    for item in value:
        why = _why(inner, item, siblings, context)
        if why:
            return f"a list item is {why}"
    return None


def _bool_why(
    kind: str, value: object, siblings: Mapping[str, object], context: Context
) -> str | None:
    return None if isinstance(value, bool) else "not true or false"


def _int_why(
    kind: str, value: object, siblings: Mapping[str, object], context: Context
) -> str | None:
    match = _INT.fullmatch(kind)
    low, high = (int(match.group(1)), int(match.group(2))) if match else PORT_RANGE
    ok = isinstance(value, int) and not isinstance(value, bool) and low <= value <= high
    return None if ok else f"not a whole number in {low}..{high}"


def _inputs_why(
    kind: str, value: object, siblings: Mapping[str, object], context: Context
) -> str | None:
    name = siblings.get("action")
    if not isinstance(name, str) or name not in context[0]["actions"]:
        return "inputs of an unknown action"
    try:
        _vet_inputs(name, value, context)
    except AdminRefusalError as refusal:
        return f"[{refusal}]"
    return None


def _settings_why(
    kind: str, value: object, siblings: Mapping[str, object], context: Context
) -> str | None:
    if not isinstance(value, dict) or len(value) > SETTINGS_MAX:
        return f"not an object of at most {SETTINGS_MAX} settings"
    fields = context[0].get("settingsFields", {}).get(siblings.get("section"), {})
    for key, item in value.items():
        if not _FIELD_NAME.fullmatch(key):
            return "a setting with a name out of form"
        if key not in fields:
            return "a setting the section does not list"
        why = _why(fields[key], item, siblings, context)
        if why:
            return f"a setting that is {why}"
    return None


def _upload_why(
    kind: str, value: object, siblings: Mapping[str, object], context: Context
) -> str | None:
    _, wanted, most = kind.split(":")
    if not isinstance(value, dict) or set(value) != _UPLOAD_FIELDS:
        return "not an upload of name, type, size and data"
    if not _is_plain_name(value["name"], TEXT_MAX) or value["type"] != wanted:
        return f"not a {wanted} upload with a plain file name"
    size, data = value["size"], value["data"]
    if not isinstance(size, int) or isinstance(size, bool) or not 0 <= size <= int(most):
        return f"an upload over {most} bytes"
    if not isinstance(data, str) or len(data) % 4 or not _BASE64.fullmatch(data):
        return "an upload whose data is not base64"
    padding = len(data) - len(data.rstrip("="))
    if len(data) // 4 * 3 - padding == size:
        return None
    return "an upload whose data does not match its size"


_VALUE_CHECKS: Final[dict[str, ValueCheck]] = {
    "list": _list_why,
    "bool": _bool_why,
    "port": _int_why,
    "int": _int_why,
    "inputs": _inputs_why,
    "settings": _settings_why,
    "upload": _upload_why,
}


def _why(kind: Kind, value: object, siblings: Mapping[str, object], context: Context) -> str | None:
    """Why `value` is not of `kind`, or None when it is."""
    if isinstance(kind, list):
        return None if isinstance(value, str) and value in kind else _NOT_ONE
    check = _VALUE_CHECKS.get(kind.partition(":")[0], _string_why)
    return check(kind, value, siblings, context)


def _vet_fields(
    owner: str, specs: Mapping[str, object], given: Mapping[str, object], context: Context
) -> None:
    """Checks `given` against `specs`: no unknown field, every required one present, each of its kind."""
    for key in given:
        if key not in specs:
            label = f"`{key}`" if _FIELD_NAME.fullmatch(key) else "a field"
            raise AdminRefusalError(f"`{owner}` carries {label}, which the catalogue does not name")
    for key, spec in specs.items():
        kind, optional = _field(spec)
        if key not in given:
            if optional or kind == _BOOL:
                continue
            raise AdminRefusalError(f"`{owner}`: `{key}` is missing")
        if (owner, key) in _CLEARS and given[key] == _CLEARS[owner, key]:
            continue
        if (owner, key) == _MINT_ACTIONS_FIELD and given.get("scope") is None:
            kind = "list:action:safe"
        why = _why(kind, given[key], given, context)
        if why:
            raise AdminRefusalError(f"`{owner}`: `{key}` is {why}")


def _present(inputs: Mapping[str, object], field: str) -> bool:
    """A field counts as given when present, and a bool only when true."""
    return field in inputs and inputs[field] is not False


def _vet_groups(name: str, action: Mapping[str, Any], inputs: Mapping[str, object]) -> None:
    """Checks an action's `oneOf` and `atMostOne` groups."""
    one_of = action.get("oneOf", [])
    given = sum(1 for group in one_of if any(_present(inputs, field) for field in group))
    if one_of and given != 1:
        choices = " or ".join("`" + "`+`".join(group) + "`" for group in one_of)
        raise AdminRefusalError(f"`{name}`: needs exactly one of {choices}")
    for group in action.get("atMostOne", []):
        if sum(1 for field in group if _present(inputs, field)) > 1:
            fields = ", ".join(f"`{field}`" for field in group)
            raise AdminRefusalError(f"`{name}`: takes at most one of {fields}")


def _vet_inputs(name: str, inputs: object, context: Context) -> None:
    """Checks an action's inputs, the field kinds and then the one-of rules."""
    if not isinstance(inputs, dict):
        raise AdminRefusalError(f"`{name}`: the inputs are not an object")
    action = context[0]["actions"][name]
    _vet_fields(name, action["inputs"], inputs, context)
    _vet_groups(name, action, inputs)


def vet_admin_message(
    message: object, lists: Lists | None = None, section: Section | None = None
) -> object:
    """Checks one Admin mode message against the catalogue.

    Args:
        message: The message, with its `type`.
        lists: The picker lists known so far; a `pick:` value is checked against its list when the
            list is here, and only for its form otherwise.
        section: The catalogue; the wheel's copy when absent.

    Returns:
        The message unchanged.

    Raises:
        AdminRefusalError: The message is refused; the text names the field, never its value.
    """
    section = section or load_catalogue()
    if not isinstance(message, dict) or not isinstance(message.get("type"), str):
        raise AdminRefusalError("an admin message must name its type")
    specs = section["messages"].get(message["type"])
    if specs is None:
        raise AdminRefusalError("not an admin message the catalogue names")
    body = {key: value for key, value in message.items() if key != _TYPE}
    _vet_fields(message["type"], specs, body, (section, lists or {}))
    return message


def vet_action_inputs(
    action: str, inputs: object, lists: Lists | None = None, section: Section | None = None
) -> None:
    """Checks one action's inputs, as the runner does again before it runs the action.

    Args:
        action: The action's name.
        inputs: Its inputs.
        lists: The picker lists, as for `vet_admin_message`.
        section: The catalogue; the wheel's copy when absent.

    Raises:
        AdminRefusalError: The action is unknown or its inputs are refused.
    """
    section = section or load_catalogue()
    if action not in section["actions"]:
        raise AdminRefusalError("not an action of the catalogue")
    _vet_inputs(action, inputs, (section, lists or {}))


def _raise_to(result: dict[str, Any], risk: str, flags: Mapping[str, Any]) -> None:
    """Raises `result` to `risk` and ORs in the flags `flags` sets; nothing is ever lowered."""
    result["risk"] = max(result["risk"], risk, key=RISKS.index)
    for flag in _FLAGS:
        result[flag] = result[flag] or bool(flags.get(flag))


def _raise_root(result: dict[str, Any], root: str) -> None:
    """Raises `result`'s root to `root` (none, helper, manual); nothing is ever lowered."""
    result["root"] = max(result["root"], root, key=ROOTS.index)


def _same(left: object, right: object) -> bool:
    """JSON equality that keeps true apart from 1."""
    return type(left) is type(right) and left == right


def forced_power(action: object, inputs: object) -> bool:
    """Whether this is a reboot or shutdown the admin forced (RQ-30.2).

    It ends every job with the machine, so a node's change lock (§5.2) does not hold it.
    """
    return (
        action in ("node.reboot", "node.shutdown")
        and isinstance(inputs, Mapping)
        and inputs.get("force") is True
    )


def effective(
    action: str, inputs: Mapping[str, Any], section: Section | None = None
) -> dict[str, Any]:
    """The risk, root, long, network and cuts of an action for these inputs, after its `when` rules.

    `fleet.run` takes the highest of its own and of the action it runs. The inputs are assumed
    checked.

    Args:
        action: The action's name.
        inputs: Its checked inputs.
        section: The catalogue; the wheel's copy when absent.

    Returns:
        `{"risk", "root", "long", "network", "cuts"}`.
    """
    section = section or load_catalogue()
    entry = section["actions"][action]
    result = {
        "risk": entry["risk"],
        "root": entry["root"],
        **{flag: bool(entry.get(flag)) for flag in _FLAGS},
    }
    inherit = entry.get("inherit")
    if inherit is not None:
        inner = effective(inputs[inherit], inputs.get("inputs", {}), section)
        _raise_to(result, inner["risk"], inner)
        _raise_root(result, inner["root"])
    for rule in entry.get("when", []):
        field = rule["field"]
        if rule.get("present"):
            hit = _present(inputs, field)
        else:
            hit = field in inputs and _same(inputs[field], rule["equals"])
        if hit:
            _raise_to(result, rule.get("risk", _READ), rule)
    return result
