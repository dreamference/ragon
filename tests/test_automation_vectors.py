"""Tests for Phase 0 scheduled-automation vectors and upstream-shaped TOML fixtures.

Covers ``specs/DREAMFERENCE_RAGON_AUTOMATIONS.md`` §0.5 step 2, §1.2 rows 22-28, §3.1,
§4.8, §6.1 and §6.3:
- ``ragon-rs/vectors/automations/rrule_vectors.json`` schema, coverage and hand-derived UTC schedules;
- 450-day equivalence between §4.8's Night Shift migration RRULEs and ``NightShiftRecurring.due``;
- ``ragon-rs/vectors/automations/`` upstream-shaped ``automation.toml``, ``heartbeat_automation.toml``
  and ``keys.json`` (settled keys, unverified markers with issue numbers, UTF-8 without BOM,
  and byte-preserving round-trip structure).
"""

from __future__ import annotations

import calendar
import json
import re
import tomllib
from dataclasses import dataclass
from datetime import UTC, date, datetime, timedelta
from pathlib import Path
from typing import Any, Final
from zoneinfo import ZoneInfo

import pytest

from dreamference.night_shift.night_shift_recurring import NightShiftRecurring

REPO: Final[Path] = Path(__file__).resolve().parent.parent
FIXTURE_DIR: Final[Path] = REPO / "ragon-rs" / "vectors" / "automations"
RRULE_VECTORS: Final[Path] = FIXTURE_DIR / "rrule_vectors.json"
CRON_FIXTURE: Final[Path] = FIXTURE_DIR / "automation.toml"
HEARTBEAT_FIXTURE: Final[Path] = FIXTURE_DIR / "heartbeat_automation.toml"
KEYS_FILE: Final[Path] = FIXTURE_DIR / "keys.json"

UTC_ISO_RE: Final[re.Pattern[str]] = re.compile(r"^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}Z$")
AUTOMATION_ID_RE: Final[re.Pattern[str]] = re.compile(r"^[A-Za-z0-9_-]{1,128}$")
ISSUE_REF_RE: Final[re.Pattern[str]] = re.compile(r"#[0-9]{4,6}")

VALID_FREQS: Final[set[str]] = {"MINUTELY", "HOURLY", "DAILY", "WEEKLY", "MONTHLY", "YEARLY"}
WEEKDAY_MAP: Final[dict[str, int]] = {
    "MO": 0,
    "TU": 1,
    "WE": 2,
    "TH": 3,
    "FR": 4,
    "SA": 5,
    "SU": 6,
}
KNOWN_RRULE_PARTS: Final[set[str]] = {
    "FREQ",
    "INTERVAL",
    "COUNT",
    "UNTIL",
    "BYSECOND",
    "BYMINUTE",
    "BYHOUR",
    "BYDAY",
    "BYMONTHDAY",
    "BYMONTH",
    "BYSETPOS",
    "WKST",
}
ROW_24_KEYS: Final[set[str]] = {
    "version",
    "id",
    "kind",
    "name",
    "prompt",
    "status",
    "rrule",
    "cwds",
    "model",
    "reasoning_effort",
    "created_at",
    "updated_at",
}


@dataclass(frozen=True)
class ParsedRule:
    freq: str
    interval: int
    count: int | None
    until_utc: datetime | None
    wkst: int
    byday: list[int] | None
    byhours: list[int]
    byminutes: list[int]
    has_byhour: bool
    has_byminute: bool
    bymonths: list[int] | None
    bymonthdays: list[int] | None
    bysetpos: list[int] | None
    tz: ZoneInfo
    anchor_local: datetime
    anchor_utc: datetime
    floor_applied: bool
    second_rounded: bool


class Collector:
    def __init__(
        self,
        anchor_utc: datetime,
        after_utc: datetime,
        limit: int,
        count: int | None,
        until_utc: datetime | None,
    ) -> None:
        self.anchor_utc = anchor_utc
        self.after_utc = after_utc
        self.limit = limit
        self.count = count
        self.until_utc = until_utc
        self.emitted_total = 0
        self.last_utc: datetime | None = None
        self.results: list[str] = []

    def accept(self, occ_utc: datetime) -> bool:
        if occ_utc < self.anchor_utc:
            return True
        if self.until_utc is not None and occ_utc > self.until_utc:
            return False
        if self.last_utc is not None and occ_utc <= self.last_utc:
            return True  # two wall times of one spring-forward gap are the same instant
        self.last_utc = occ_utc
        self.emitted_total += 1
        if occ_utc > self.after_utc:
            self.results.append(_format_utc(occ_utc))
            if len(self.results) >= self.limit:
                return False
        return self.count is None or self.emitted_total < self.count


def _parse_utc(ts: str) -> datetime:
    assert UTC_ISO_RE.fullmatch(ts), f"not canonical UTC ISO-8601: {ts}"
    return datetime.strptime(ts, "%Y-%m-%dT%H:%M:%SZ").replace(tzinfo=UTC)


def _format_utc(dt: datetime) -> str:
    return dt.astimezone(UTC).strftime("%Y-%m-%dT%H:%M:%SZ")


def _resolve_wall_time(
    day: date, hour: int, minute: int, tz: ZoneInfo, second: int = 0
) -> datetime:
    """Resolve local wall time per RFC 5545 §3.3.5 using PEP 495 ``fold=0`` (pre-transition offset)."""
    return datetime(
        day.year, day.month, day.day, hour, minute, second, fold=0, tzinfo=tz
    ).astimezone(UTC)


def _parse_ical_dt(raw: str, tz: ZoneInfo) -> datetime:
    if raw.endswith("Z"):
        return datetime.strptime(raw, "%Y%m%dT%H%M%SZ").replace(tzinfo=UTC)
    naive = datetime.strptime(raw, "%Y%m%dT%H%M%S")
    return _resolve_wall_time(naive.date(), naive.hour, naive.minute, tz, naive.second)


def _parse_dtstart_line(line: str, default_tz: ZoneInfo) -> tuple[datetime, datetime, ZoneInfo]:
    head, sep, val = line.partition(":")
    if not sep or not val:
        raise ValueError(f"malformed DTSTART in {line}")
    tz = default_tz
    for param in head.split(";")[1:]:
        pkey, _, pval = param.partition("=")
        if pkey == "TZID" and pval:
            tz = ZoneInfo(pval)
    dt_utc = _parse_ical_dt(val, tz)
    return dt_utc.astimezone(tz), dt_utc, tz


def _split_schedule_lines(
    raw: str, tz: ZoneInfo
) -> tuple[str, datetime | None, datetime | None, ZoneInfo]:
    lines = [line.strip() for line in raw.strip().splitlines() if line.strip()]
    if not lines:
        raise ValueError("empty RRULE")
    dtstart_local: datetime | None = None
    dtstart_utc: datetime | None = None
    rrule_line = ""
    for line in lines:
        if line.startswith("DTSTART"):
            dtstart_local, dtstart_utc, tz = _parse_dtstart_line(line, tz)
        elif not rrule_line:
            rrule_line = line
        else:
            raise ValueError(f"unexpected extra line in schedule: {line}")
    body = rrule_line.removeprefix("RRULE:")
    if not body:
        raise ValueError("missing FREQ in empty RRULE")
    return body, dtstart_local, dtstart_utc, tz


def _parse_parts_dict(body: str) -> dict[str, str]:
    parts: dict[str, str] = {}
    for item in body.split(";"):
        if "=" not in item:
            raise ValueError(f"malformed RRULE part {item}")
        key, val = item.split("=", 1)
        if key not in KNOWN_RRULE_PARTS:
            raise ValueError(f"unknown RRULE part {key}")
        if key in parts:
            raise ValueError(f"duplicate RRULE part {key}")
        parts[key] = val
    return parts


def _parse_byday(parts: dict[str, str]) -> list[int] | None:
    if "BYDAY" not in parts:
        return None
    days: list[int] = []
    for token in parts["BYDAY"].split(","):
        if token not in WEEKDAY_MAP:
            raise ValueError(f"invalid BYDAY weekday {token}")
        days.append(WEEKDAY_MAP[token])
    return days


def _parse_second_flag(parts: dict[str, str]) -> bool:
    if "BYSECOND" not in parts:
        return False
    secs = [int(x) for x in parts["BYSECOND"].split(",")]
    if any(s < 0 or s > 59 for s in secs):
        raise ValueError("BYSECOND out of range")
    return any(s != 0 for s in secs)


def _parse_int_set(raw: str, lo: int, hi: int, name: str, forbid_zero: bool = False) -> list[int]:
    vals = sorted({int(x) for x in raw.split(",")})
    if any(v < lo or v > hi or (forbid_zero and v == 0) for v in vals):
        raise ValueError(f"{name} out of range: {raw}")
    return vals


def _build_parsed_rule(case: dict[str, Any]) -> ParsedRule:
    tz = ZoneInfo(str(case["timezone"]))
    created_utc = _parse_utc(str(case["created_at"]))
    body, dtstart_local, dtstart_utc, tz = _split_schedule_lines(str(case["rrule"]), tz)
    parts = _parse_parts_dict(body)

    freq = parts.get("FREQ", "")
    if freq not in VALID_FREQS:
        raise ValueError(f"invalid or missing FREQ={freq!r}")

    interval = int(parts.get("INTERVAL", "1"))
    if interval < 1:
        raise ValueError(f"INTERVAL must be >= 1, got {interval}")

    count = int(parts["COUNT"]) if "COUNT" in parts else None
    if count is not None and count < 1:
        raise ValueError(f"COUNT must be >= 1, got {count}")

    wkst = WEEKDAY_MAP.get(parts.get("WKST", "MO"), -1)
    if wkst < 0:
        raise ValueError(f"invalid WKST={parts.get('WKST')}")

    floor_minutes = case.get("floor_minutes")
    floor_applied = (
        freq == "MINUTELY" and isinstance(floor_minutes, int) and interval < floor_minutes
    )
    if floor_applied and isinstance(floor_minutes, int):
        interval = floor_minutes

    anchor_local = dtstart_local if dtstart_local is not None else created_utc.astimezone(tz)
    anchor_utc = dtstart_utc if dtstart_utc is not None else created_utc
    byhours = (
        _parse_int_set(parts["BYHOUR"], 0, 23, "BYHOUR")
        if "BYHOUR" in parts
        else [anchor_local.hour]
    )
    byminutes = (
        _parse_int_set(parts["BYMINUTE"], 0, 59, "BYMINUTE")
        if "BYMINUTE" in parts
        else [anchor_local.minute]
    )
    return ParsedRule(
        freq=freq,
        interval=interval,
        count=count,
        until_utc=_parse_ical_dt(parts["UNTIL"], tz) if "UNTIL" in parts else None,
        wkst=wkst,
        byday=_parse_byday(parts),
        byhours=byhours,
        byminutes=byminutes,
        has_byhour="BYHOUR" in parts,
        has_byminute="BYMINUTE" in parts,
        bymonths=_parse_int_set(parts["BYMONTH"], 1, 12, "BYMONTH") if "BYMONTH" in parts else None,
        bymonthdays=_parse_int_set(parts["BYMONTHDAY"], -31, 31, "BYMONTHDAY", forbid_zero=True)
        if "BYMONTHDAY" in parts
        else None,
        bysetpos=_parse_int_set(parts["BYSETPOS"], -366, 366, "BYSETPOS", forbid_zero=True)
        if "BYSETPOS" in parts
        else None,
        tz=tz,
        anchor_local=anchor_local,
        anchor_utc=anchor_utc,
        floor_applied=floor_applied,
        second_rounded=_parse_second_flag(parts),
    )


def _day_times(day: date, rule: ParsedRule) -> list[datetime]:
    if rule.bymonths is not None and day.month not in rule.bymonths:
        return []
    if rule.byday is not None and day.weekday() not in rule.byday:
        return []
    return [
        _resolve_wall_time(day, hh, mm, rule.tz) for hh in rule.byhours for mm in rule.byminutes
    ]


def _eval_minutely(rule: ParsedRule, col: Collector) -> None:
    # A rule with filters steps through the minutes of the wall clock, as the scheduler does, so a
    # repeated hour runs once (#5764); a rule without them runs every so many elapsed minutes.
    step = timedelta(minutes=rule.interval)
    filtered = rule.bymonths or rule.byday or rule.has_byhour or rule.has_byminute
    if filtered:
        slot = rule.anchor_local.replace(second=0, microsecond=0, tzinfo=None)
    else:
        slot = rule.anchor_utc.replace(second=0, microsecond=0)
    for _ in range(200_000):
        loc = slot
        cur = _resolve_wall_time(slot.date(), slot.hour, slot.minute, rule.tz) if filtered else slot
        ok = (
            (rule.bymonths is None or loc.month in rule.bymonths)
            and (not rule.has_byhour or loc.hour in rule.byhours)
            and (not rule.has_byminute or loc.minute in rule.byminutes)
            and (rule.byday is None or loc.weekday() in rule.byday)
        )
        if ok and not col.accept(cur):
            return
        slot += step


def _hour_expanded_minutes(loc: datetime, rule: ParsedRule) -> list[datetime]:
    if rule.bymonths is not None and loc.month not in rule.bymonths:
        return []
    if rule.byday is not None and loc.weekday() not in rule.byday:
        return []
    if rule.has_byhour and loc.hour not in rule.byhours:
        return []
    return [_resolve_wall_time(loc.date(), loc.hour, mm, rule.tz) for mm in rule.byminutes]


def _eval_hourly(rule: ParsedRule, col: Collector) -> None:
    # Hours of the wall clock, so the fall-back hour runs once (§6.1) and half-hour zones stay on
    # their own hours.
    step = timedelta(hours=rule.interval)
    hour_cur = rule.anchor_local.replace(minute=0, second=0, microsecond=0, tzinfo=None)
    for _ in range(50_000):
        for occ in _hour_expanded_minutes(hour_cur, rule):
            if not col.accept(occ):
                return
        hour_cur += step


def _eval_daily(rule: ParsedRule, col: Collector) -> None:
    cur_day = rule.anchor_local.date()
    for _ in range(10_000):
        for occ in _day_times(cur_day, rule):
            if not col.accept(occ):
                return
        cur_day += timedelta(days=rule.interval)


def _week_times(week_start: date, offsets: list[int], rule: ParsedRule) -> list[datetime]:
    return [occ for off in offsets for occ in _day_times(week_start + timedelta(days=off), rule)]


def _eval_weekly(rule: ParsedRule, col: Collector) -> None:
    targets = sorted(set(rule.byday)) if rule.byday is not None else [rule.anchor_local.weekday()]
    week_start = rule.anchor_local.date() - timedelta(
        days=(rule.anchor_local.weekday() - rule.wkst) % 7
    )
    offsets = sorted((d - rule.wkst) % 7 for d in targets)
    for _ in range(5_000):
        for occ in _week_times(week_start, offsets, rule):
            if not col.accept(occ):
                return
        week_start += timedelta(days=7 * rule.interval)


def _apply_bysetpos(cands: list[datetime], bysetpos: list[int] | None) -> list[datetime]:
    if bysetpos is None or not cands:
        return cands
    indices = [p - 1 if p > 0 else len(cands) + p for p in bysetpos]
    return sorted({cands[i] for i in indices if 0 <= i < len(cands)})


def _month_days_times(year: int, month: int, rule: ParsedRule) -> list[datetime]:
    days_in_m = calendar.monthrange(year, month)[1]
    if rule.bymonthdays is not None:
        raw_days = [d if d > 0 else days_in_m + 1 + d for d in rule.bymonthdays]
        valid_days = sorted({d for d in raw_days if 1 <= d <= days_in_m})
    elif rule.byday is not None:
        valid_days = list(range(1, days_in_m + 1))
    else:
        valid_days = [rule.anchor_local.day] if rule.anchor_local.day <= days_in_m else []
    return [occ for d_num in valid_days for occ in _day_times(date(year, month, d_num), rule)]


def _eval_monthly(rule: ParsedRule, col: Collector) -> None:
    year, month = rule.anchor_local.year, rule.anchor_local.month
    for _ in range(1_200):
        for cand in _apply_bysetpos(_month_days_times(year, month, rule), rule.bysetpos):
            if not col.accept(cand):
                return
        total_m = (year * 12 + (month - 1)) + rule.interval
        year, month_zero = divmod(total_m, 12)
        month = month_zero + 1


def _eval_yearly(rule: ParsedRule, col: Collector) -> None:
    if rule.bymonths is not None:
        months = rule.bymonths
    elif rule.bymonthdays is not None or rule.byday is not None:
        months = list(range(1, 13))
    else:
        months = [rule.anchor_local.month]
    year = rule.anchor_local.year
    for _ in range(200):
        raw = [cand for m in months for cand in _month_days_times(year, m, rule)]
        for cand in _apply_bysetpos(raw, rule.bysetpos):
            if not col.accept(cand):
                return
        year += rule.interval


def _parse_and_eval_vector(case: dict[str, Any]) -> tuple[list[str], bool, bool]:
    rule = _build_parsed_rule(case)
    col = Collector(
        anchor_utc=rule.anchor_utc,
        after_utc=_parse_utc(str(case["after"])),
        limit=int(case["limit"]),
        count=rule.count,
        until_utc=rule.until_utc,
    )
    if rule.freq == "MINUTELY":
        _eval_minutely(rule, col)
    elif rule.freq == "HOURLY":
        _eval_hourly(rule, col)
    elif rule.freq == "DAILY":
        _eval_daily(rule, col)
    elif rule.freq == "WEEKLY":
        _eval_weekly(rule, col)
    elif rule.freq == "MONTHLY":
        _eval_monthly(rule, col)
    elif rule.freq == "YEARLY":
        _eval_yearly(rule, col)
    return col.results, rule.floor_applied, rule.second_rounded


def test_rrule_vectors_schema_and_spec_coverage() -> None:
    payload = json.loads(RRULE_VECTORS.read_text(encoding="utf-8"))
    assert payload["version"] == 1
    vectors = payload["vectors"]
    invalid = payload["invalid"]
    assert len(vectors) >= 20
    assert len(invalid) >= 4

    names = [v["name"] for v in vectors] + [v["name"] for v in invalid]
    assert len(names) == len(set(names)), "duplicate vector name"

    required_fields = {
        "name",
        "comment",
        "kind",
        "rrule",
        "timezone",
        "created_at",
        "after",
        "limit",
        "floor_minutes",
        "floor_applied",
        "second_rounded",
        "expected_utc",
    }
    for vec in vectors:
        assert set(vec) == required_fields, vec["name"]
        assert vec["kind"] in {"cron", "heartbeat", "night"}
        ZoneInfo(vec["timezone"])
        after_dt = _parse_utc(vec["after"])
        _parse_utc(vec["created_at"])
        exp = [_parse_utc(ts) for ts in vec["expected_utc"]]
        assert 1 <= len(exp) <= vec["limit"], vec["name"]
        assert all(dt > after_dt for dt in exp), vec["name"]
        assert exp == sorted(exp) and len(exp) == len(set(exp)), vec["name"]

    rrules = [v["rrule"] for v in vectors]
    assert any(r.startswith("RRULE:") for r in rrules)
    assert any(not r.startswith("RRULE:") and not r.startswith("DTSTART") for r in rrules)
    assert any(r == "FREQ=DAILY;BYHOUR=9;BYMINUTE=0" for r in rrules)
    assert any("FREQ=WEEKLY;BYDAY=MO,WE,FR" in r for r in rrules)
    assert any("FREQ=MONTHLY;BYMONTHDAY=1;BYHOUR=9;BYMINUTE=0" in r for r in rrules)
    assert any("BYMONTHDAY=-1" in r for r in rrules)
    assert any("BYSETPOS=-1" in r for r in rrules)
    assert any("FREQ=HOURLY;INTERVAL=2" in r for r in rrules)
    assert any("FREQ=MINUTELY;INTERVAL=15" in r for r in rrules)
    assert any(v["floor_applied"] is True for v in vectors)
    assert any("BYSECOND=0" in r for r in rrules)
    assert any(v["second_rounded"] is True for v in vectors)
    assert any("COUNT=" in r for r in rrules)
    assert any("UNTIL=" in r for r in rrules)

    invalid_rules = [v["rrule"] for v in invalid]
    assert any("BYDAY=MON" in r for r in invalid_rules)
    assert any("FREQ" not in r for r in invalid_rules)
    assert any("BYFOO=" in r for r in invalid_rules)
    assert any("INTERVAL=0" in r for r in invalid_rules)


def test_every_valid_vector_matches_hand_evaluated_rfc5545_schedule() -> None:
    payload = json.loads(RRULE_VECTORS.read_text(encoding="utf-8"))
    for vec in payload["vectors"]:
        got, floor_applied, second_rounded = _parse_and_eval_vector(vec)
        assert got == vec["expected_utc"], vec["name"]
        assert floor_applied is vec["floor_applied"], vec["name"]
        assert second_rounded is vec["second_rounded"], vec["name"]


def test_every_invalid_vector_is_refused_naming_the_rule_part() -> None:
    payload = json.loads(RRULE_VECTORS.read_text(encoding="utf-8"))
    for bad in payload["invalid"]:
        with pytest.raises(ValueError, match=re.escape(bad["error_mentions"])):
            _parse_and_eval_vector({**bad, "limit": 1, "floor_minutes": None})


@pytest.mark.parametrize(
    ("template", "rrule"),
    [
        ({"cadence": "daily"}, "RRULE:FREQ=DAILY;BYHOUR=22;BYMINUTE=0"),
        (
            {"cadence": "weekly", "weekday": "mon"},
            "RRULE:FREQ=WEEKLY;BYDAY=MO;BYHOUR=22;BYMINUTE=0",
        ),
        (
            {"cadence": "days", "days": ["mon", "wed", "fri"]},
            "RRULE:FREQ=WEEKLY;BYDAY=MO,WE,FR;BYHOUR=22;BYMINUTE=0",
        ),
        ({"cadence": "every", "every": 3}, "RRULE:FREQ=DAILY;INTERVAL=3;BYHOUR=22;BYMINUTE=0"),
        (
            {"cadence": "monthly", "day": 15},
            "RRULE:FREQ=MONTHLY;BYMONTHDAY=15;BYHOUR=22;BYMINUTE=0",
        ),
        (
            {"cadence": "monthly", "day": 29},
            "RRULE:FREQ=MONTHLY;BYMONTHDAY=28,29;BYSETPOS=-1;BYHOUR=22;BYMINUTE=0",
        ),
        (
            {"cadence": "monthly", "day": 30},
            "RRULE:FREQ=MONTHLY;BYMONTHDAY=28,29,30;BYSETPOS=-1;BYHOUR=22;BYMINUTE=0",
        ),
        (
            {"cadence": "monthly", "day": 31},
            "RRULE:FREQ=MONTHLY;BYMONTHDAY=28,29,30,31;BYSETPOS=-1;BYHOUR=22;BYMINUTE=0",
        ),
    ],
)
def test_night_shift_cadence_rrules_agree_with_night_shift_recurring_over_450_days(
    template: dict[str, Any], rrule: str
) -> None:
    """§4.8 and §6.3: every cadence RRULE agrees with NightShiftRecurring.due for >= 400 days."""
    start = date(2027, 1, 1)  # spans non-leap Feb 2027 and leap Feb 2028 (450 days)
    state = dict(template)
    recurring_dates: list[str] = []
    for offset in range(450):
        day = start + timedelta(days=offset)
        if NightShiftRecurring.due(state, day):
            recurring_dates.append(f"{day.isoformat()}T22:00:00Z")
            state["last_queued"] = day.isoformat()

    got, _, _ = _parse_and_eval_vector(
        {
            "rrule": rrule,
            "timezone": "UTC",
            "created_at": "2027-01-01T00:00:00Z",
            "after": "2027-01-01T00:00:00Z",
            "limit": len(recurring_dates),
            "floor_minutes": None,
        }
    )
    assert got == recurring_dates


def test_upstream_shaped_fixtures_and_key_manifest() -> None:
    for path in (CRON_FIXTURE, HEARTBEAT_FIXTURE, KEYS_FILE, RRULE_VECTORS):
        assert not path.read_bytes().startswith(b"\xef\xbb\xbf"), f"BOM forbidden: {path}"

    cron_text = CRON_FIXTURE.read_text(encoding="utf-8")
    cron = tomllib.loads(cron_text)
    assert set(cron) >= ROW_24_KEYS
    assert cron["version"] == 1
    assert AUTOMATION_ID_RE.fullmatch(cron["id"])
    assert cron["kind"] == "cron"
    assert cron["status"] in {"ACTIVE", "PAUSED"}
    assert cron["execution_environment"] in {"local", "worktree"}
    assert cron["cwds"] and all(str(p).startswith("/x") for p in cron["cwds"])
    assert isinstance(cron["created_at"], int) and cron["created_at"] > 1_700_000_000_000
    assert isinstance(cron["updated_at"], int) and cron["updated_at"] >= cron["created_at"]

    unknown_cron_keys = set(cron) - (ROW_24_KEYS | {"execution_environment"})
    assert len(unknown_cron_keys) == 2, "§6.3 requires two unknown keys in automation.toml"
    assert any(line.startswith("#") for line in cron_text.splitlines())
    assert "unverified" in cron_text.lower()
    assert ISSUE_REF_RE.search(cron_text)

    edited = cron_text.replace(
        'name = "Nightly dependency audit"', 'name = "Weekly dependency audit"', 1
    ).replace('status = "ACTIVE"', 'status = "PAUSED"', 1)
    reparsed = tomllib.loads(edited)
    assert reparsed["name"] == "Weekly dependency audit"
    assert reparsed["status"] == "PAUSED"
    for key in set(cron) - {"name", "status"}:
        assert reparsed[key] == cron[key]

    hb_text = HEARTBEAT_FIXTURE.read_text(encoding="utf-8")
    hb = tomllib.loads(hb_text)
    assert hb["kind"] == "heartbeat"
    assert AUTOMATION_ID_RE.fullmatch(hb["id"])
    assert isinstance(hb["target_thread_id"], str) and hb["target_thread_id"]
    assert "destination" not in hb, "unverified on-disk key must not be guessed"
    known_hb_keys = (ROW_24_KEYS - {"cwds"}) | {"target_thread_id"}
    assert len(set(hb) - known_hb_keys) == 2, "heartbeat fixture keeps two unknown keys"
    assert "unverified" in hb_text.lower() and "#33371" in hb_text

    manifest = json.loads(KEYS_FILE.read_text(encoding="utf-8"))
    assert manifest["version"] == 1
    by_key = {entry["key"]: entry for entry in manifest["keys"]}
    expected_manifest_keys = ROW_24_KEYS | {
        "execution_environment",
        "target_thread_id",
        "destination",
    }
    assert set(by_key) >= expected_manifest_keys
    assert by_key["execution_environment"]["status"] == "settled_from_issues"
    assert by_key["destination"]["status"] == "unverified"
    for entry in manifest["keys"]:
        assert entry["issues"] and all(ISSUE_REF_RE.fullmatch(i) for i in entry["issues"])
    open_ids = {item["id"]: item for item in manifest["open_behaviours"]}
    assert set(open_ids) == {"Q10", "Q14"}
    for item in open_ids.values():
        assert item["issues"] and all(ISSUE_REF_RE.fullmatch(i) for i in item["issues"])
