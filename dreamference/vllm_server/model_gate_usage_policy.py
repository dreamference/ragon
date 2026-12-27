"""Read the gate's version two usage settings and ordered budgets. Stdlib only."""

import json
import os
import re
import stat
from pathlib import Path
from zoneinfo import ZoneInfo, ZoneInfoNotFoundError

MAX_FILE_BYTES = 8 * 1024 * 1024
MAX_WEIGHT = 100
VERSION = 2
DEFAULT_SCOPE = "default"
GROUP_SCOPE = "groups"
BUDGET_FILE = "usage-budgets.json"


def empty_periods() -> dict[str, int | None]:
    """An unset limit for each calendar period."""
    return {"day": None, "month": None}


def _number(value: object) -> bool:
    return type(value) is int and value >= 0


def _budget(value: dict) -> bool:
    return set(value) == {"day", "month"} and all(v is None or _number(v) for v in value.values())


def _name(value: str) -> bool:
    return isinstance(value, str) and re.fullmatch(r"[A-Za-z0-9._-]{1,32}", value) is not None


def default_settings(zone: str) -> dict:
    """The cluster settings at first start."""
    return {
        "default": empty_periods(),
        "zone": zone,
        "weights": {"new": 1, "cached": 0.1, "written": 5},
        "slowLaneShare": 0,
        "groupSelection": "first",
        "stopOnPersonalLimit": True,
        "cloudComparator": "same-model",
        "groupOnlyReports": False,
        "viewerUsageCsv": True,
    }


def _valid_settings(settings: dict) -> bool:
    ZoneInfo(settings["zone"])
    weights = settings["weights"]
    return (
        set(settings) == set(default_settings("UTC"))
        and _budget(settings["default"])
        and set(weights) == {"new", "cached", "written"}
        and all(
            type(w) in (float, int) and 0 <= w <= MAX_WEIGHT and round(w, 2) == w
            for w in weights.values()
        )
        and type(settings["slowLaneShare"]) in (int, float)
        and 0 <= settings["slowLaneShare"] <= 1
        and settings["groupSelection"] in {"first", "last"}
        and isinstance(settings["cloudComparator"], str)
        and bool(settings["cloudComparator"])
        and all(
            isinstance(settings[k], bool)
            for k in ("stopOnPersonalLimit", "groupOnlyReports", "viewerUsageCsv")
        )
    )


def validate(doc: dict) -> None:
    """Refuse an invalid snapshot before any budgets or settings are used."""
    try:
        groups = doc["groups"]
        users = doc["users"]
        suggestions = doc["suggestions"]
        names = {group["name"] for group in groups}
        valid = (
            set(doc) == {"version", "settings", "groups", "users", "suggestions"}
            and type(doc["version"]) is int
            and doc["version"] == VERSION
            and _valid_settings(doc["settings"])
            and isinstance(groups, list)
            and len(names) == len(groups)
            and all(_name(name) for name in names)
            and all(
                set(g) == {"name", "members", "shared", "eachMember", "action"}
                and isinstance(g["members"], list)
                and all(_name(m) for m in g["members"])
                and _budget(g["shared"])
                and _budget(g["eachMember"])
                and g["action"] in {"slow", "stop"}
                for g in groups
            )
            and all(_name(name) and _budget(value) for name, value in users.items())
            and set(suggestions) == {"default", "groups", "users"}
            and (suggestions["default"] is None or _number(suggestions["default"]))
            and suggestions["groups"].keys() <= names
            and all(
                _name(name) and _number(v)
                for scope in ("groups", "users")
                for name, v in suggestions[scope].items()
            )
        )
    except (AttributeError, KeyError, TypeError, ValueError, ZoneInfoNotFoundError) as error:
        raise ValueError("Invalid usage budget file.") from error
    if not valid:
        raise ValueError("Invalid usage budget file.")


def read_policy(directory: Path) -> dict:
    """Load one atomic snapshot from the gate directory, refusing damaged or oversized data."""
    path = directory / BUDGET_FILE
    expected = path.lstat()
    if not stat.S_ISREG(expected.st_mode):
        raise ValueError("Invalid usage budget file.")
    flags = os.O_RDONLY | getattr(os, "O_NOFOLLOW", 0) | getattr(os, "O_NONBLOCK", 0)
    with os.fdopen(os.open(path, flags), "rb") as stream:
        if not stat.S_ISREG(os.fstat(stream.fileno()).st_mode):
            raise ValueError("Invalid usage budget file.")
        raw = stream.read(MAX_FILE_BYTES + 1)
    if len(raw) > MAX_FILE_BYTES:
        raise ValueError("Usage budget file is too large.")
    try:
        document = json.loads(raw)
    except RecursionError as error:
        raise ValueError("Invalid usage budget file.") from error
    validate(document)
    return document
