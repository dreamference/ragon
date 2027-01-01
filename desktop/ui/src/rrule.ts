// RFC 5545 schedule parsing, presets, human summary and next-runs preview for the Scheduled form
// (`specs/DREAMFERENCE_RAGON_AUTOMATIONS.md` §§1.1, 3.3, 6.1). Tested against the shared vector
// file `ragon-rs/vectors/automations/rrule_vectors.json`.

export type RruleFreq = "MINUTELY" | "HOURLY" | "DAILY" | "WEEKLY" | "MONTHLY" | "YEARLY";
export type WeekdayCode = "MO" | "TU" | "WE" | "TH" | "FR" | "SA" | "SU";

export interface ByDaySpec {
  ordinal: number | null;
  day: WeekdayCode;
}

export interface ParsedRrule {
  freq: RruleFreq;
  interval: number;
  count: number | null;
  untilMs: number | null;
  bySecond: number[];
  byMinute: number[] | null;
  byHour: number[] | null;
  byDay: ByDaySpec[] | null;
  byMonthDay: number[] | null;
  byMonth: number[] | null;
  bySetPos: number[] | null;
  wkst: WeekdayCode;
  dtstart: {
    tzid: string | null;
    isUtc: boolean;
    local: LocalDateTime;
  } | null;
  secondRounded: boolean;
}

export interface LocalDateTime {
  year: number;
  month: number;
  day: number;
  hour: number;
  minute: number;
  second: number;
}

export interface RrulePreview {
  occurrencesMs: number[];
  occurrencesUtc: string[];
  floorApplied: boolean;
  secondRounded: boolean;
}

export type SchedulePreset = "hourly" | "daily" | "weekdays" | "weekly" | "monthly" | "custom";

export const WEEKDAY_CODES: readonly WeekdayCode[] = ["MO", "TU", "WE", "TH", "FR", "SA", "SU"];
export const WEEKDAY_LABELS: Record<WeekdayCode, string> = {
  MO: "Monday",
  TU: "Tuesday",
  WE: "Wednesday",
  TH: "Thursday",
  FR: "Friday",
  SA: "Saturday",
  SU: "Sunday",
};

const KNOWN_PARTS = new Set([
  "FREQ", "INTERVAL", "COUNT", "UNTIL", "BYSECOND", "BYMINUTE", "BYHOUR",
  "BYDAY", "BYMONTHDAY", "BYMONTH", "BYSETPOS", "WKST",
]);

const FREQS = new Set<string>(["MINUTELY", "HOURLY", "DAILY", "WEEKLY", "MONTHLY", "YEARLY"]);
const WEEKDAY_SET = new Set<string>(WEEKDAY_CODES);

/** The scheduler folds ASCII only, so a look-alike letter stays refused here too. */
function asciiUpper(raw: string): string {
  return raw.replace(/[a-z]+/g, (letters) => letters.toUpperCase());
}

function parseIntList(raw: string, key: string, min: number, max: number, disallowZero = false): number[] {
  const out: number[] = [];
  for (const piece of raw.split(",")) {
    if (!/^[+-]?[0-9]+$/.test(piece)) throw new Error(`invalid ${key} value \`${piece}\``);
    const n = Number(piece);
    if (!Number.isInteger(n) || n < min || n > max || (disallowZero && n === 0)) {
      throw new Error(`${key} value \`${piece}\` out of range`);
    }
    if (!out.includes(n)) out.push(n);
  }
  return out;
}

function parseCompactDateTime(raw: string, label: string): { local: LocalDateTime; isUtc: boolean } {
  const m = /^([0-9]{4})([0-9]{2})([0-9]{2})T([0-9]{2})([0-9]{2})([0-9]{2})(Z?)$/.exec(raw);
  if (!m) throw new Error(`invalid ${label} timestamp \`${raw}\``);
  const year = Number(m[1]);
  const month = Number(m[2]);
  const day = Number(m[3]);
  const hour = Number(m[4]);
  const minute = Number(m[5]);
  const second = Number(m[6]);
  if (month < 1 || month > 12 || day < 1 || day > daysInMonth(year, month) || hour > 23 || minute > 59 || second > 59) {
    throw new Error(`invalid ${label} calendar date \`${raw}\``);
  }
  return { local: { year, month, day, hour, minute, second }, isUtc: m[7] === "Z" };
}

export function parseRrule(raw: string): ParsedRrule {
  const trimmed = raw.trim();
  if (!trimmed) throw new Error("FREQ is required: empty RRULE");
  const lines = trimmed.split(/\r?\n/).map((l) => l.trim()).filter(Boolean);
  let dtstart: ParsedRrule["dtstart"] = null;
  let ruleBody: string | null = null;

  for (const line of lines) {
    if (line.startsWith("DTSTART")) {
      if (dtstart !== null) throw new Error("duplicate DTSTART line");
      const colon = line.indexOf(":");
      if (colon < 0) throw new Error(`malformed DTSTART \`${line}\``);
      const head = line.slice(0, colon);
      const val = line.slice(colon + 1);
      let tzid: string | null = null;
      if (head !== "DTSTART") {
        const tzMatch = /^DTSTART;TZID=([^;:]+)$/.exec(head);
        if (!tzMatch) throw new Error(`unsupported DTSTART parameters \`${head}\``);
        tzid = tzMatch[1];
      }
      const parsedDt = parseCompactDateTime(val, "DTSTART");
      dtstart = { tzid, isUtc: parsedDt.isUtc, local: parsedDt.local };
      continue;
    }
    if (ruleBody !== null) throw new Error("multiple RRULE lines are not supported");
    ruleBody = /^(RRULE|rrule):/.test(line) ? line.slice(6).trim() : line;
  }

  if (ruleBody === null || !ruleBody.trim()) throw new Error("missing FREQ in RRULE");

  let freq: RruleFreq | null = null;
  let interval = 1;
  let count: number | null = null;
  let untilRaw: string | null = null;
  let bySecond: number[] = [0];
  let byMinute: number[] | null = null;
  let byHour: number[] | null = null;
  let byDay: ByDaySpec[] | null = null;
  let byMonthDay: number[] | null = null;
  let byMonth: number[] | null = null;
  let bySetPos: number[] | null = null;
  let wkst: WeekdayCode = "MO";
  let secondRounded = false;
  const seenKeys = new Set<string>();

  for (const part of ruleBody.split(";")) {
    if (!part) throw new Error("empty RRULE part");
    const eq = part.indexOf("=");
    if (eq <= 0) throw new Error(`malformed RRULE part \`${part}\` (missing FREQ or =)`);
    // Keys, values and names are trimmed and upper-cased as the scheduler does; list numbers are not.
    const key = asciiUpper(part.slice(0, eq).trim());
    const val = part.slice(eq + 1).trim();
    if (!KNOWN_PARTS.has(key)) throw new Error(`unknown RRULE property \`${key}\``);
    if (seenKeys.has(key)) throw new Error(`duplicate RRULE property \`${key}\``);
    seenKeys.add(key);
    if (!val) throw new Error(`empty value for ${key}`);

    switch (key) {
      case "FREQ":
        if (!FREQS.has(asciiUpper(val))) throw new Error(`unsupported FREQ \`${val}\``);
        freq = asciiUpper(val) as RruleFreq;
        break;
      case "INTERVAL": {
        if (!/^[0-9]+$/.test(val) || Number(val) < 1) throw new Error(`INTERVAL must be >= 1 (got \`${val}\`)`);
        interval = Number(val);
        break;
      }
      case "COUNT": {
        if (!/^[0-9]+$/.test(val) || Number(val) < 1) throw new Error(`COUNT must be >= 1 (got \`${val}\`)`);
        count = Number(val);
        break;
      }
      case "UNTIL":
        untilRaw = asciiUpper(val);
        break;
      case "BYSECOND": {
        const secs = parseIntList(val, "BYSECOND", 0, 59);
        if (secs.some((s) => s !== 0)) secondRounded = true;
        bySecond = [0];
        break;
      }
      case "BYMINUTE":
        byMinute = parseIntList(val, "BYMINUTE", 0, 59).sort((a, b) => a - b);
        break;
      case "BYHOUR":
        byHour = parseIntList(val, "BYHOUR", 0, 23).sort((a, b) => a - b);
        break;
      case "BYDAY": {
        const list: ByDaySpec[] = [];
        for (const item of val.split(",")) {
          const m = /^([+-]?[1-9][0-9]?)?([A-Z]+)$/.exec(asciiUpper(item.trim()));
          if (!m || !WEEKDAY_SET.has(m[2])) {
            throw new Error(`invalid weekday \`${item}\` in BYDAY (use MO, TU, WE, TH, FR, SA, SU)`);
          }
          const ordinal = m[1] ? Number(m[1]) : null;
          if (ordinal !== null && (ordinal < -53 || ordinal > 53)) throw new Error(`BYDAY ordinal out of range in \`${item}\``);
          list.push({ ordinal, day: m[2] as WeekdayCode });
        }
        byDay = list;
        break;
      }
      case "BYMONTHDAY":
        byMonthDay = parseIntList(val, "BYMONTHDAY", -31, 31, true);
        break;
      case "BYMONTH":
        byMonth = parseIntList(val, "BYMONTH", 1, 12).sort((a, b) => a - b);
        break;
      case "BYSETPOS":
        bySetPos = parseIntList(val, "BYSETPOS", -366, 366, true);
        break;
      case "WKST":
        if (!WEEKDAY_SET.has(asciiUpper(val))) throw new Error(`invalid WKST \`${val}\``);
        wkst = asciiUpper(val) as WeekdayCode;
        break;
      default:
        throw new Error(`unsupported RRULE property \`${key}\``);
    }
  }

  if (!freq) throw new Error("missing FREQ in RRULE");
  if (count !== null && untilRaw !== null) throw new Error("COUNT and UNTIL cannot both be set");
  if (byDay?.some((d) => d.ordinal !== null) && freq !== "MONTHLY" && freq !== "YEARLY") {
    throw new Error("numeric BYDAY ordinals are only valid with MONTHLY or YEARLY");
  }
  if (freq === "WEEKLY" && byMonthDay !== null) throw new Error("BYMONTHDAY is not valid with FREQ=WEEKLY");

  let untilMs: number | null = null;
  if (untilRaw !== null) {
    if (/^[0-9]{8}$/.test(untilRaw)) {
      const y = Number(untilRaw.slice(0, 4));
      const mo = Number(untilRaw.slice(4, 6));
      const d = Number(untilRaw.slice(6, 8));
      if (mo < 1 || mo > 12 || d < 1 || d > daysInMonth(y, mo)) {
        throw new Error(`invalid UNTIL calendar date \`${untilRaw}\``);
      }
      untilMs = Date.UTC(y, mo - 1, d, 23, 59, 59, 0);
    } else {
      const parsedUntil = parseCompactDateTime(untilRaw, "UNTIL");
      if (!parsedUntil.isUtc && dtstart?.tzid) {
        untilMs = localToUtcMs(parsedUntil.local, dtstart.tzid);
      } else {
        untilMs = Date.UTC(
          parsedUntil.local.year,
          parsedUntil.local.month - 1,
          parsedUntil.local.day,
          parsedUntil.local.hour,
          parsedUntil.local.minute,
          parsedUntil.local.second,
        );
      }
    }
  }

  return {
    freq,
    interval,
    count,
    untilMs,
    bySecond,
    byMinute,
    byHour,
    byDay,
    byMonthDay,
    byMonth,
    bySetPos,
    wkst,
    dtstart,
    secondRounded,
  };
}

// -- Calendar & IANA Timezone Math ------------------------------------------------------------

export function isLeapYear(year: number): boolean {
  return (year % 4 === 0 && year % 100 !== 0) || year % 400 === 0;
}

export function daysInMonth(year: number, month: number): number {
  if (month === 2) return isLeapYear(year) ? 29 : 28;
  if (month === 4 || month === 6 || month === 9 || month === 11) return 30;
  return 31;
}

function dayEpochDays(year: number, month: number, day: number): number {
  return Math.floor(Date.UTC(year, month - 1, day) / 86_400_000);
}

function fromEpochDays(days: number): { year: number; month: number; day: number } {
  const dt = new Date(days * 86_400_000);
  return { year: dt.getUTCFullYear(), month: dt.getUTCMonth() + 1, day: dt.getUTCDate() };
}

/** Monday = 0 .. Sunday = 6. */
function weekdayIndex(year: number, month: number, day: number): number {
  const jsDay = new Date(Date.UTC(year, month - 1, day)).getUTCDay();
  return (jsDay + 6) % 7;
}

function weekdayCodeOf(year: number, month: number, day: number): WeekdayCode {
  return WEEKDAY_CODES[weekdayIndex(year, month, day)];
}

const formatterCache = new Map<string, Intl.DateTimeFormat>();

function getFormatter(timeZone: string): Intl.DateTimeFormat {
  let fmt = formatterCache.get(timeZone);
  if (!fmt) {
    fmt = new Intl.DateTimeFormat("en-US", {
      timeZone,
      hourCycle: "h23",
      year: "numeric",
      month: "2-digit",
      day: "2-digit",
      hour: "2-digit",
      minute: "2-digit",
      second: "2-digit",
    });
    formatterCache.set(timeZone, fmt);
  }
  return fmt;
}

export function utcToLocal(utcMs: number, timeZone: string): LocalDateTime {
  if (timeZone === "UTC" || timeZone === "Etc/UTC") {
    const d = new Date(utcMs);
    return {
      year: d.getUTCFullYear(),
      month: d.getUTCMonth() + 1,
      day: d.getUTCDate(),
      hour: d.getUTCHours(),
      minute: d.getUTCMinutes(),
      second: d.getUTCSeconds(),
    };
  }
  const parts = getFormatter(timeZone).formatToParts(new Date(utcMs));
  const map: Record<string, number> = {};
  for (const part of parts) {
    if (part.type !== "literal") map[part.type] = Number(part.value);
  }
  return {
    year: map.year,
    month: map.month,
    day: map.day,
    hour: map.hour === 24 ? 0 : map.hour,
    minute: map.minute,
    second: map.second,
  };
}

function localTupleMs(l: LocalDateTime): number {
  return Date.UTC(l.year, l.month - 1, l.day, l.hour, l.minute, l.second);
}

/**
 * Resolves a local wall-clock date-time in `timeZone` to UTC epoch ms following RFC 5545 §3.3.5:
 * - Ambiguous (DST fall-back): selects the FIRST occurrence (earlier UTC instant).
 * - Non-existent (DST spring-forward gap): shifts forward by the transition gap.
 */
export function localToUtcMs(target: LocalDateTime, timeZone: string): number {
  const nominal = localTupleMs({ ...target, second: 0 });
  if (timeZone === "UTC" || timeZone === "Etc/UTC") {
    return nominal + target.second * 1000;
  }

  // Probe offsets 3 hours before and 3 hours after the nominal UTC instant.
  const offsetAt = (utcMs: number): number => localTupleMs(utcToLocal(utcMs, timeZone)) - utcMs;
  const offBefore = offsetAt(nominal - 6 * 3600_000);
  const offAfter = offsetAt(nominal + 6 * 3600_000);

  const candidates = offBefore === offAfter ? [offBefore] : [offBefore, offAfter];
  // Try earlier UTC instant first (larger positive offset -> smaller `nominal - off`).
  const utcCandidates = [...new Set(candidates.map((off) => nominal - off))].sort((a, b) => a - b);

  for (const cand of utcCandidates) {
    const check = utcToLocal(cand, timeZone);
    if (
      check.year === target.year &&
      check.month === target.month &&
      check.day === target.day &&
      check.hour === target.hour &&
      check.minute === target.minute
    ) {
      return cand + target.second * 1000;
    }
  }

  // Spring-forward gap: `offAfter > offBefore`. Advance by the gap (`offAfter - offBefore`) and
  // evaluate in the post-transition offset `offAfter` (e.g. 02:30 -> 03:30 EDT = nominal - offBefore).
  return nominal - offBefore + target.second * 1000;
}

/**
 * `localToUtcMs` for many slots in order, each given with its wall-clock time as epoch ms. On a civil day
 * with one offset, from six hours before it to six hours after it, the offset is asked for once.
 */
function slotResolver(timeZone: string): (loc: LocalDateTime, civilMs: number) => number {
  const dayMs = 86_400_000;
  const offsetAt = (utcMs: number): number => localTupleMs(utcToLocal(utcMs, timeZone)) - utcMs;
  let knownDay: number | null = null;
  let offset: number | null = null;
  return (loc, civilMs) => {
    const day = Math.floor(civilMs / dayMs);
    if (day !== knownDay) {
      knownDay = day;
      const first = offsetAt(day * dayMs - 6 * 3600_000);
      offset = first === offsetAt((day + 1) * dayMs + 6 * 3600_000) ? first : null;
    }
    return offset === null ? localToUtcMs(loc, timeZone) : civilMs - offset;
  };
}

export function formatUtcIso(ms: number): string {
  return new Date(ms).toISOString().replace(/\.\d{3}Z$/, "Z");
}

function applySetPos<T>(items: T[], bySetPos: number[] | null): T[] {
  if (!bySetPos || bySetPos.length === 0) return items;
  const picked = new Set(bySetPos.map((pos) => (pos > 0 ? pos - 1 : items.length + pos)));
  return items.filter((_, idx) => picked.has(idx));
}

function expandTimesOnDay(
  year: number,
  month: number,
  day: number,
  hours: number[],
  minutes: number[],
  tz: string,
): number[] {
  const out: number[] = [];
  for (const h of hours) {
    for (const m of minutes) {
      out.push(localToUtcMs({ year, month, day, hour: h, minute: m, second: 0 }, tz));
    }
  }
  return out;
}

function matchingMonthDays(year: number, month: number, parsed: ParsedRrule, anchorDay: number): number[] {
  const dim = daysInMonth(year, month);
  // The BYDAY days of this month, a numbered one counted within it.
  const picked = new Set<number>();
  for (const spec of parsed.byDay ?? []) {
    const matchingForWeekday: number[] = [];
    for (let d = 1; d <= dim; d++) {
      if (weekdayCodeOf(year, month, d) === spec.day) matchingForWeekday.push(d);
    }
    if (spec.ordinal === null) {
      for (const d of matchingForWeekday) picked.add(d);
    } else {
      const idx = spec.ordinal > 0 ? spec.ordinal - 1 : matchingForWeekday.length + spec.ordinal;
      if (idx >= 0 && idx < matchingForWeekday.length) picked.add(matchingForWeekday[idx]);
    }
  }
  let days: number[];
  if (parsed.byMonthDay && parsed.byMonthDay.length > 0) {
    const set = new Set<number>();
    for (const md of parsed.byMonthDay) {
      const resolved = md > 0 ? md : dim + 1 + md;
      if (resolved >= 1 && resolved <= dim) set.add(resolved);
    }
    // BYDAY beside BYMONTHDAY narrows it (Friday the 13th): only days that match both.
    days = [...set].filter((d) => !parsed.byDay?.length || picked.has(d)).sort((a, b) => a - b);
  } else if (parsed.byDay && parsed.byDay.length > 0) {
    days = [...picked].sort((a, b) => a - b);
  } else {
    days = anchorDay <= dim ? [anchorDay] : [];
  }
  return days;
}

/** The BYMONTHDAY days of the months, as `month * 100 + day`. */
function inMonthsWithoutByDay(year: number, months: number[], parsed: ParsedRrule, anchorDay: number): Set<number> {
  const monthDays = { ...parsed, byDay: null };
  return new Set(
    months.flatMap((month) => matchingMonthDays(year, month, monthDays, anchorDay).map((day) => month * 100 + day)),
  );
}

/** The local dates of one year of a YEARLY rule, as the runner's `yearly_dates` expands them. */
function matchingYearDates(year: number, parsed: ParsedRrule, anchor: LocalDateTime): { month: number; day: number }[] {
  const inMonths = (months: number[]) =>
    months.flatMap((month) => matchingMonthDays(year, month, parsed, anchor.day).map((day) => ({ month, day })));
  if (parsed.byMonth) return inMonths(parsed.byMonth);
  const allMonths = Array.from({ length: 12 }, (_, idx) => idx + 1);
  if (!parsed.byDay?.length) return inMonths(parsed.byMonthDay?.length ? allMonths : [anchor.month]);
  // BYDAY without BYMONTH counts its weekdays, and the ordinals, over the whole year.
  const jan1 = dayEpochDays(year, 1, 1);
  const total = isLeapYear(year) ? 366 : 365;
  const picked = new Set<number>();
  for (const spec of parsed.byDay) {
    const first = (WEEKDAY_CODES.indexOf(spec.day) - weekdayIndex(year, 1, 1) + 7) % 7;
    const matching: number[] = [];
    for (let offset = first; offset < total; offset += 7) matching.push(offset);
    if (spec.ordinal === null) {
      for (const offset of matching) picked.add(offset);
    } else {
      const idx = spec.ordinal > 0 ? spec.ordinal - 1 : matching.length + spec.ordinal;
      if (idx >= 0 && idx < matching.length) picked.add(matching[idx]);
    }
  }
  const dates = [...picked].sort((a, b) => a - b).map((offset) => fromEpochDays(jan1 + offset));
  if (!parsed.byMonthDay?.length) return dates;
  const monthDays = inMonthsWithoutByDay(year, allMonths, parsed, anchor.day);
  return dates.filter((date) => monthDays.has(date.month * 100 + date.day));
}

/**
 * Computes the next `limit` UTC occurrences strictly after `afterMs` (`t > afterMs`), matching
 * `ragon_automations::next_occurrences` and `ragon-rs/vectors/automations/rrule_vectors.json`.
 */
export function previewRrule(options: {
  rrule: string;
  timezone: string;
  createdAtMs: number;
  afterMs: number;
  limit?: number;
  floorMinutes?: number | null;
}): RrulePreview {
  const limit = options.limit ?? 5;
  const parsed = parseRrule(options.rrule);
  // Validate IANA timezone upfront.
  getFormatter(options.timezone);
  if (parsed.dtstart?.tzid) getFormatter(parsed.dtstart.tzid);

  const effectiveTz = parsed.dtstart?.tzid ?? (parsed.dtstart?.isUtc ? "UTC" : options.timezone);

  let interval = parsed.interval;
  let floorApplied = false;
  if (
    parsed.freq === "MINUTELY" &&
    options.floorMinutes !== undefined &&
    options.floorMinutes !== null &&
    options.floorMinutes > 0 &&
    interval < options.floorMinutes
  ) {
    interval = options.floorMinutes;
    floorApplied = true;
  }

  let anchorMs: number;
  let anchorLocal: LocalDateTime;
  if (parsed.dtstart) {
    if (parsed.dtstart.isUtc) {
      anchorMs = localTupleMs(parsed.dtstart.local);
      anchorLocal = utcToLocal(anchorMs, effectiveTz);
    } else {
      anchorLocal = parsed.dtstart.local;
      anchorMs = localToUtcMs(anchorLocal, effectiveTz);
    }
  } else {
    anchorMs = options.createdAtMs;
    anchorLocal = utcToLocal(anchorMs, effectiveTz);
  }

  if (limit <= 0) {
    return { occurrencesMs: [], occurrencesUtc: [], floorApplied, secondRounded: parsed.secondRounded };
  }

  const defaultHours = parsed.byHour ?? [anchorLocal.hour];
  const defaultMinutes = parsed.byMinute ?? [anchorLocal.minute];

  const results: number[] = [];
  let totalCounted = 0;
  let lastEmitted = -Infinity;
  let lastSeen = -Infinity;
  let minGapMs = 0;

  const acceptPeriodCandidates = (periodInstants: number[]): boolean => {
    const inOrder = [...new Set(periodInstants)].sort((a, b) => a - b);
    const ordered = applySetPos(inOrder, parsed.bySetPos);
    for (const ts of ordered) {
      if (ts < anchorMs) continue;
      if (parsed.untilMs !== null && ts > parsed.untilMs) return true;
      // Two local times of one spring-forward gap can fall on the same instant.
      if (ts <= lastSeen) continue;
      lastSeen = ts;
      if (ts - lastEmitted < minGapMs) continue;
      lastEmitted = ts;
      totalCounted += 1;
      if (ts > options.afterMs) {
        results.push(ts);
        if (results.length >= limit) return true;
      }
      if (parsed.count !== null && totalCounted >= parsed.count) return true;
    }
    return false;
  };

  const maxIterations = 200_000;

  if (parsed.freq === "MINUTELY") {
    const filtered = parsed.byMonth || parsed.byMonthDay || parsed.byDay ||
      parsed.byHour || parsed.byMinute || parsed.bySetPos;
    const second = parsed.bySecond.length || parsed.secondRounded ? 0 : anchorLocal.second;
    if (filtered) {
      // The scheduler steps through civil minutes for rules with BY filters.
      // Resolve each matching slot once, including during a repeated hour.
      const base = localTupleMs({ ...anchorLocal, second });
      const stepMs = parsed.interval * 60_000;
      minGapMs = (options.floorMinutes ?? 0) * 60_000;
      const slotAt = (i: number): LocalDateTime => {
        const slot = new Date(base + i * stepMs);
        return {
          year: slot.getUTCFullYear(), month: slot.getUTCMonth() + 1, day: slot.getUTCDate(),
          hour: slot.getUTCHours(), minute: slot.getUTCMinutes(), second,
        };
      };
      const matchesDate = (loc: LocalDateTime) =>
        (!parsed.byMonth || parsed.byMonth.includes(loc.month)) &&
        (!parsed.byMonthDay || matchingMonthDays(loc.year, loc.month, parsed, anchorLocal.day).includes(loc.day)) &&
        (!parsed.byDay || parsed.byDay.some((d) => d.day === weekdayCodeOf(loc.year, loc.month, loc.day)));
      const matchesTime = (loc: LocalDateTime) =>
        (!parsed.byHour || parsed.byHour.includes(loc.hour)) &&
        (!parsed.byMinute || parsed.byMinute.includes(loc.minute));
      const toUtcMs = slotResolver(effectiveTz);
      let startStep = 0;
      let skipped = 0;
      if (parsed.count === null && options.afterMs > anchorMs) {
        const after = localTupleMs(utcToLocal(options.afterMs, effectiveTz));
        const near = Math.max(0, Math.floor((after - base - 2 * 86_400_000) / stepMs));
        if (stepMs >= minGapMs) {
          startStep = near;
        } else {
          // Below the floor, which slots are kept depends on those before them. The scheduler keeps a
          // slot that is at least the floor after the one before it whatever came earlier: start at
          // the last such slot before `after`. When there is no such gap, replay from the anchor
          // to preserve the phase. The replay before the look-back window does not use its budget.
          skipped = near;
          let later: { i: number; loc: LocalDateTime } | null = null;
          for (let i = near; i >= 0 && i > near - maxIterations; i--) {
            const loc = slotAt(i);
            if (!matchesDate(loc) || !matchesTime(loc)) continue;
            if (later && (later.i - i) * stepMs >= minGapMs &&
              localToUtcMs(later.loc, effectiveTz) - localToUtcMs(loc, effectiveTz) >= minGapMs) {
              startStep = later.i;
              skipped = near - startStep;
              break;
            }
            later = { i, loc };
          }
        }
      }
      let i = startStep;
      for (let visited = 0; visited < skipped + maxIterations; visited++) {
        const loc = slotAt(i);
        if (!matchesDate(loc)) {
          // No slot on this civil day can match. Keep the interval aligned to the anchor.
          const nextDay = (Math.floor((base + i * stepMs) / 86_400_000) + 1) * 86_400_000;
          i = Math.ceil((nextDay - base) / stepMs);
          continue;
        }
        if (matchesTime(loc) && acceptPeriodCandidates([toUtcMs(loc, base + i * stepMs)])) break;
        i++;
      }
    } else {
      const stepMs = interval * 60_000;
      const base = Math.floor(anchorMs / 60_000) * 60_000;
      const startStep = parsed.count === null
        ? Math.max(0, Math.floor((options.afterMs - base) / stepMs) - 2)
        : 0;
      for (let i = startStep; i < startStep + maxIterations; i++) {
        if (acceptPeriodCandidates([base + i * stepMs])) break;
      }
    }
  } else if (parsed.freq === "HOURLY") {
    // The hours are those of the wall clock, as in the runner: cut in UTC they would be half an
    // hour off in a zone such as Asia/Kolkata. `localHours` counts wall-clock hours since 1970.
    const localHours = (l: LocalDateTime) => dayEpochDays(l.year, l.month, l.day) * 24 + l.hour;
    const baseHour = localHours(anchorLocal);
    let startStep = 0;
    if (parsed.count === null && options.afterMs > anchorMs) {
      const afterHour = localHours(utcToLocal(options.afterMs, effectiveTz));
      startStep = Math.max(0, Math.floor((afterHour - baseHour) / interval) - 2);
    }
    const mins = parsed.byMinute ?? [anchorLocal.minute];
    for (let i = startStep; i < startStep + maxIterations; i++) {
      const slot = baseHour + i * interval;
      const loc = { ...fromEpochDays(Math.floor(slot / 24)), hour: ((slot % 24) + 24) % 24 };
      if (parsed.byMonth && !parsed.byMonth.includes(loc.month)) continue;
      if (parsed.byMonthDay && !matchingMonthDays(loc.year, loc.month, parsed, anchorLocal.day).includes(loc.day)) continue;
      if (parsed.byDay && !parsed.byDay.some((d) => d.day === weekdayCodeOf(loc.year, loc.month, loc.day))) continue;
      if (parsed.byHour && !parsed.byHour.includes(loc.hour)) continue;
      const candidates = expandTimesOnDay(loc.year, loc.month, loc.day, [loc.hour], mins, effectiveTz);
      if (acceptPeriodCandidates(candidates)) break;
    }
  } else if (parsed.freq === "DAILY") {
    const anchorDays = dayEpochDays(anchorLocal.year, anchorLocal.month, anchorLocal.day);
    let startStep = 0;
    if (parsed.count === null) {
      const afterLocal = utcToLocal(options.afterMs, effectiveTz);
      const afterDays = dayEpochDays(afterLocal.year, afterLocal.month, afterLocal.day);
      if (afterDays > anchorDays) {
        startStep = Math.max(0, Math.floor((afterDays - anchorDays) / interval) - 2);
      }
    }
    for (let i = startStep; i < startStep + maxIterations; i++) {
      const { year, month, day } = fromEpochDays(anchorDays + i * interval);
      if (parsed.byMonth && !parsed.byMonth.includes(month)) continue;
      if (parsed.byMonthDay && !matchingMonthDays(year, month, parsed, anchorLocal.day).includes(day)) continue;
      if (parsed.byDay && !parsed.byDay.some((d) => d.day === weekdayCodeOf(year, month, day))) continue;
      const candidates = expandTimesOnDay(year, month, day, defaultHours, defaultMinutes, effectiveTz);
      if (acceptPeriodCandidates(candidates)) break;
    }
  } else if (parsed.freq === "WEEKLY") {
    const wkstIdx = WEEKDAY_CODES.indexOf(parsed.wkst);
    const anchorDayEpoch = dayEpochDays(anchorLocal.year, anchorLocal.month, anchorLocal.day);
    const anchorWd = weekdayIndex(anchorLocal.year, anchorLocal.month, anchorLocal.day);
    const deltaToWeekStart = (anchorWd - wkstIdx + 7) % 7;
    const anchorWeekStart = anchorDayEpoch - deltaToWeekStart;

    const targetDays = parsed.byDay
      ? [...new Set(parsed.byDay.map((d) => d.day))]
      : [weekdayCodeOf(anchorLocal.year, anchorLocal.month, anchorLocal.day)];
    const offsetsInWeek = targetDays
      .map((code) => (WEEKDAY_CODES.indexOf(code) - wkstIdx + 7) % 7)
      .sort((a, b) => a - b);

    let startStep = 0;
    if (parsed.count === null) {
      const afterLocal = utcToLocal(options.afterMs, effectiveTz);
      const afterDayEpoch = dayEpochDays(afterLocal.year, afterLocal.month, afterLocal.day);
      if (afterDayEpoch > anchorWeekStart) {
        startStep = Math.max(0, Math.floor((afterDayEpoch - anchorWeekStart) / (7 * interval)) - 2);
      }
    }

    for (let w = startStep; w < startStep + 20_000; w++) {
      const weekBase = anchorWeekStart + w * 7 * interval;
      const periodCandidates: number[] = [];
      for (const offset of offsetsInWeek) {
        const { year, month, day } = fromEpochDays(weekBase + offset);
        if (parsed.byMonth && !parsed.byMonth.includes(month)) continue;
        periodCandidates.push(...expandTimesOnDay(year, month, day, defaultHours, defaultMinutes, effectiveTz));
      }
      if (acceptPeriodCandidates(periodCandidates)) break;
    }
  } else if (parsed.freq === "MONTHLY") {
    const anchorMonths = anchorLocal.year * 12 + (anchorLocal.month - 1);
    let startStep = 0;
    if (parsed.count === null) {
      const afterLocal = utcToLocal(options.afterMs, effectiveTz);
      const afterMonths = afterLocal.year * 12 + (afterLocal.month - 1);
      if (afterMonths > anchorMonths) {
        startStep = Math.max(0, Math.floor((afterMonths - anchorMonths) / interval) - 2);
      }
    }
    for (let mStep = startStep; mStep < startStep + 5000; mStep++) {
      const totalMonths = anchorMonths + mStep * interval;
      const year = Math.floor(totalMonths / 12);
      const month = (totalMonths % 12) + 1;
      if (parsed.byMonth && !parsed.byMonth.includes(month)) continue;
      const days = matchingMonthDays(year, month, parsed, anchorLocal.day);
      const periodCandidates: number[] = [];
      for (const d of days) {
        periodCandidates.push(...expandTimesOnDay(year, month, d, defaultHours, defaultMinutes, effectiveTz));
      }
      if (acceptPeriodCandidates(periodCandidates)) break;
    }
  } else if (parsed.freq === "YEARLY") {
    for (let yStep = 0; yStep < 500; yStep++) {
      const year = anchorLocal.year + yStep * interval;
      const periodCandidates = matchingYearDates(year, parsed, anchorLocal).flatMap(({ month, day }) =>
        expandTimesOnDay(year, month, day, defaultHours, defaultMinutes, effectiveTz));
      if (acceptPeriodCandidates(periodCandidates)) break;
    }
  }

  return {
    occurrencesMs: results,
    occurrencesUtc: results.map(formatUtcIso),
    floorApplied,
    secondRounded: parsed.secondRounded,
  };
}

// -- Form Presets & Human Summary -------------------------------------------------------------

export function buildPresetRrule(options: {
  preset: Exclude<SchedulePreset, "custom">;
  hour: number;
  minute: number;
  hourlyInterval?: number;
  weekdays?: WeekdayCode[];
  monthDay?: number;
}): string {
  const h = Math.max(0, Math.min(23, Math.trunc(options.hour)));
  const m = Math.max(0, Math.min(59, Math.trunc(options.minute)));
  switch (options.preset) {
    case "hourly": {
      const every = Math.max(1, Math.min(24, Math.trunc(options.hourlyInterval ?? 1)));
      return every === 1 ? `RRULE:FREQ=HOURLY;BYMINUTE=${m}` : `RRULE:FREQ=HOURLY;INTERVAL=${every};BYMINUTE=${m}`;
    }
    case "daily":
      return `RRULE:FREQ=DAILY;BYHOUR=${h};BYMINUTE=${m}`;
    case "weekdays":
      return `RRULE:FREQ=WEEKLY;BYDAY=MO,TU,WE,TH,FR;BYHOUR=${h};BYMINUTE=${m}`;
    case "weekly": {
      const days = options.weekdays?.length ? options.weekdays : (["MO"] as WeekdayCode[]);
      return `RRULE:FREQ=WEEKLY;BYDAY=${days.join(",")};BYHOUR=${h};BYMINUTE=${m}`;
    }
    case "monthly": {
      const md = Math.max(1, Math.min(31, Math.trunc(options.monthDay ?? 1)));
      if (md > 28) {
        const span = Array.from({ length: md - 27 }, (_, idx) => 28 + idx).join(",");
        return `RRULE:FREQ=MONTHLY;BYMONTHDAY=${span};BYSETPOS=-1;BYHOUR=${h};BYMINUTE=${m}`;
      }
      return `RRULE:FREQ=MONTHLY;BYMONTHDAY=${md};BYHOUR=${h};BYMINUTE=${m}`;
    }
  }
}

function pad2(n: number): string {
  return String(n).padStart(2, "0");
}

export function describeRrule(raw: string, heartbeat = false): string {
  try {
    const parsed = parseRrule(raw);
    const time = parsed.byHour?.length === 1 && parsed.byMinute?.length === 1
      ? ` at ${pad2(parsed.byHour[0])}:${pad2(parsed.byMinute[0])}`
      : "";
    if (parsed.freq === "MINUTELY") {
      if (heartbeat && parsed.interval < 5) return `Every ${parsed.interval} min (runs every 5 min on Ragon)`;
      return parsed.interval === 1 ? "Every minute" : `Every ${parsed.interval} minutes`;
    }
    if (parsed.freq === "HOURLY") {
      return parsed.interval === 1 ? "Every hour" : `Every ${parsed.interval} hours`;
    }
    if (parsed.freq === "DAILY") {
      return (parsed.interval === 1 ? "Every day" : `Every ${parsed.interval} days`) + time;
    }
    if (parsed.freq === "WEEKLY") {
      const codes = parsed.byDay?.map((d) => d.day) ?? [];
      if (codes.join(",") === "MO,TU,WE,TH,FR" && parsed.interval === 1) return `Weekdays${time}`;
      const names = codes.map((c) => WEEKDAY_LABELS[c].slice(0, 3)).join(", ");
      const prefix = parsed.interval === 1 ? "Weekly" : `Every ${parsed.interval} weeks`;
      return `${prefix}${names ? ` on ${names}` : ""}${time}`;
    }
    if (parsed.freq === "MONTHLY") {
      if (parsed.byMonthDay?.length === 1 && parsed.byMonthDay[0] === -1) return `Last day of month${time}`;
      if (parsed.byMonthDay?.length && parsed.bySetPos?.includes(-1)) {
        const maxDay = Math.max(...parsed.byMonthDay);
        return `Monthly on day ${maxDay}${time}`;
      }
      const dayText = parsed.byMonthDay?.length === 1 ? ` on day ${parsed.byMonthDay[0]}` : "";
      return `${parsed.interval === 1 ? "Monthly" : `Every ${parsed.interval} months`}${dayText}${time}`;
    }
    return `Yearly${time}`;
  } catch {
    return raw;
  }
}
