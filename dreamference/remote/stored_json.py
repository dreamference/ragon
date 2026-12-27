"""JSON for remote state updates: preserve number tokens while callers update ordinary mappings."""

import json
import math
from decimal import Decimal
from typing import Final, NoReturn

from dreamference.remote.stored_float import StoredFloat

_NEGATIVE_ZERO: Final[str] = "-0"
# The member name serde_json reserves for number text; the listener refuses a file that writes it.
_RESERVED_MEMBER: Final[str] = "$serde_json::private::Number"


class _NegativeZero(int):
    """JSON's -0 is an integer zero with a distinct on-disk spelling."""


def _integer(token: str) -> int | Decimal:
    if token == _NEGATIVE_ZERO:
        return _NegativeZero(0)
    try:
        return int(token)
    except ValueError:
        # The JSON scanner already validated this integer. Decimal stores the digits directly,
        # without an unbounded conversion between decimal text and a binary Python integer.
        return Decimal(token)


def _invalid(token: str) -> NoReturn:
    raise ValueError(f"Invalid JSON number: {token}")


def loads(text: str, *, finite: bool = False, legacy_constants: bool = False) -> object:
    """Decode JSON with the original numeric types and, for a listener opening, its range limit."""

    def integer(token: str) -> int | Decimal:
        if finite and not math.isfinite(float(token)):
            raise ValueError("JSON integer exceeds the listener's number range")
        return _integer(token)

    def fraction(token: str) -> StoredFloat:
        number = StoredFloat(token)
        if finite and not math.isfinite(number):
            raise ValueError("JSON number exceeds the listener's number range")
        return number

    def members(pairs: list[tuple[str, object]]) -> dict[str, object]:
        if finite and any(key == _RESERVED_MEMBER for key, _ in pairs):
            raise ValueError("JSON member name is reserved by the listener")
        return dict(pairs)

    # Old remote.json writers could emit Infinity, -Infinity or NaN. Keep those existing
    # tokens on that path only; a nonstandard constant has always invalidated a listener switch.
    constant = StoredFloat if legacy_constants else _invalid
    return json.loads(
        text,
        parse_int=integer,
        parse_float=fraction,
        parse_constant=constant,
        object_pairs_hook=members,
    )


def _key(key: object, ascii_only: bool) -> str:
    if not isinstance(key, str):
        if key is not None and not isinstance(key, (int, float)):
            raise TypeError("Unsupported JSON object key")
        key = json.dumps(key, allow_nan=False)
    return json.dumps(key, ensure_ascii=ascii_only)


def dumps(value: object, *, pretty: bool = False) -> str:
    """Encode stored numbers verbatim and use the standard JSON encoder for keys and other scalars."""

    def encode(item: object, level: int) -> str:
        if isinstance(item, StoredFloat):
            return item.token
        if isinstance(item, Decimal) and item.is_finite():
            return str(item)
        if isinstance(item, _NegativeZero):
            return _NEGATIVE_ZERO
        if isinstance(item, dict):
            colon = ": " if pretty else ":"
            parts = [_key(k, pretty) + colon + encode(item[k], level + 1) for k in sorted(item)]
            left, right = "{", "}"
        elif isinstance(item, (list, tuple)):
            parts = [encode(child, level + 1) for child in item]
            left, right = "[", "]"
        else:
            return json.dumps(item, ensure_ascii=pretty, allow_nan=False)
        if parts and pretty:
            prefix = "\n" + "  " * (level + 1)
            return left + prefix + ("," + prefix).join(parts) + "\n" + "  " * level + right
        return left + ",".join(parts) + right

    return encode(value, 0)
