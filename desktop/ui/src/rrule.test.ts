// Verifies the desktop Scheduled form's RRULE parser, presets and next-runs preview against the
// shared vector file `ragon-rs/vectors/automations/rrule_vectors.json` (AUTOMATIONS §6.1).

import { describe, expect, it } from "vitest";

import vectorDoc from "../../../ragon-rs/vectors/automations/rrule_vectors.json";
import { buildPresetRrule, describeRrule, formatUtcIso, localToUtcMs, parseRrule, previewRrule } from "./rrule";

describe("shared RFC 5545 RRULE vectors (§6.1)", () => {
  for (const vec of vectorDoc.vectors) {
    it(`matches vector ${vec.name}`, () => {
      const result = previewRrule({
        rrule: vec.rrule,
        timezone: vec.timezone,
        createdAtMs: Date.parse(vec.created_at),
        afterMs: Date.parse(vec.after),
        limit: vec.limit,
        floorMinutes: vec.floor_minutes,
      });
      expect(result.occurrencesUtc).toEqual(vec.expected_utc);
      expect(result.floorApplied).toBe(vec.floor_applied);
      expect(result.secondRounded).toBe(vec.second_rounded);
    });
  }

  for (const inv of vectorDoc.invalid) {
    it(`refuses invalid vector ${inv.name} mentioning ${inv.error_mentions}`, () => {
      expect(() =>
        previewRrule({
          rrule: inv.rrule,
          timezone: inv.timezone,
          createdAtMs: Date.parse(inv.created_at),
          afterMs: Date.parse(inv.after),
          limit: 5,
        }),
      ).toThrow(new RegExp(inv.error_mentions, "i"));
    });
  }

  it("counts a BYDAY ordinal of a yearly rule over the whole year, as the runner does", () => {
    const from = Date.parse("2026-01-01T00:00:00Z");
    const next = (rrule: string) =>
      previewRrule({ rrule, timezone: "UTC", createdAtMs: from, afterMs: from, limit: 2 }).occurrencesUtc;
    expect(next("FREQ=YEARLY;BYDAY=20MO;BYHOUR=9;BYMINUTE=0")).toEqual(["2026-05-18T09:00:00Z", "2027-05-17T09:00:00Z"]);
    expect(next("FREQ=YEARLY;BYDAY=-1FR;BYHOUR=9;BYMINUTE=0")).toEqual(["2026-12-25T09:00:00Z", "2027-12-31T09:00:00Z"]);
  });

  it("builds form presets that round-trip cleanly through parseRrule and describeRrule", () => {
    const daily = buildPresetRrule({ preset: "daily", hour: 9, minute: 0 });
    expect(daily).toBe("RRULE:FREQ=DAILY;BYHOUR=9;BYMINUTE=0");
    expect(describeRrule(daily)).toBe("Every day at 09:00");

    const weekdays = buildPresetRrule({ preset: "weekdays", hour: 8, minute: 30 });
    expect(weekdays).toBe("RRULE:FREQ=WEEKLY;BYDAY=MO,TU,WE,TH,FR;BYHOUR=8;BYMINUTE=30");
    expect(describeRrule(weekdays)).toBe("Weekdays at 08:30");

    const monthly31 = buildPresetRrule({ preset: "monthly", hour: 22, minute: 0, monthDay: 31 });
    expect(monthly31).toBe("RRULE:FREQ=MONTHLY;BYMONTHDAY=28,29,30,31;BYSETPOS=-1;BYHOUR=22;BYMINUTE=0");
    expect(parseRrule(monthly31).bySetPos).toEqual([-1]);
    expect(describeRrule("FREQ=MINUTELY;INTERVAL=1", true)).toContain("runs every 5 min on Ragon");
  });
});

describe("numbered weekday beside BYMONTHDAY (#6550)", () => {
  const preview = (rrule: string, limit: number) =>
    previewRrule({
      rrule,
      timezone: "UTC",
      createdAtMs: Date.parse("2025-01-01T00:00:00Z"),
      afterMs: Date.parse("2025-01-01T00:00:00Z"),
      limit,
    }).occurrencesUtc;

  it("keeps only the month days that are that weekday", () => {
    expect(preview("FREQ=MONTHLY;BYMONTHDAY=-1,-8;BYDAY=-1FR;BYHOUR=9;BYMINUTE=0", 2)).toEqual([
      "2025-01-31T09:00:00Z",
      "2025-02-28T09:00:00Z",
    ]);
    expect(preview("FREQ=YEARLY;BYMONTHDAY=-1,-8;BYDAY=-1FR;BYHOUR=9;BYMINUTE=0", 1)).toEqual(["2027-12-31T09:00:00Z"]);
  });
});

describe("the form reads a stored rule as the scheduler does (#6783)", () => {
  const from = Date.parse("2026-01-01T00:00:00Z");
  const next = (rrule: string) =>
    previewRrule({ rrule, timezone: "UTC", createdAtMs: from, afterMs: from, limit: 2 }).occurrencesUtc;
  const daily = ["2026-01-01T09:00:00Z", "2026-01-02T09:00:00Z"];

  it("bug #6783: spaces around keys and values", () => {
    expect(next("FREQ=DAILY; BYHOUR =9 ;BYMINUTE= 0")).toEqual(daily);
  });

  it("bug #6783: lower-case keys, FREQ, WKST and rrule: prefix", () => {
    expect(next("rrule:freq=daily;byhour=9;byminute=0;wkst=su")).toEqual(daily);
  });

  it("bug #6783: spaces and lower case in BYDAY", () => {
    expect(next("FREQ=WEEKLY;BYDAY=th, fr;BYHOUR=9;BYMINUTE=0")).toEqual(daily);
  });

  it("bug #6783: lower-case UNTIL", () => {
    expect(next("FREQ=DAILY;BYHOUR=9;BYMINUTE=0;UNTIL=20260102t090000z")).toEqual(daily);
  });

  it("bug #6783: WEEKLY with BYMONTHDAY is refused", () => {
    expect(() => next("FREQ=WEEKLY;BYMONTHDAY=1")).toThrow(/BYMONTHDAY is not valid/);
  });

  it("bug #6783: an UNTIL date that is in no calendar is refused", () => {
    expect(() => next("FREQ=DAILY;BYHOUR=9;UNTIL=20261340")).toThrow(/invalid UNTIL calendar date/);
  });

  it("bug #6783: a part the scheduler does not know is called unknown", () => {
    expect(() => next("FREQ=YEARLY;BYYEARDAY=1")).toThrow(/unknown RRULE property/);
  });

  it("still refuses a space inside a list of numbers, as the scheduler does", () => {
    expect(() => next("FREQ=DAILY;BYHOUR=9, 10")).toThrow(/invalid BYHOUR value/);
  });
});

describe("an old heartbeat with a filtered minutely rule (#6788)", () => {
  const next = (rrule: string, after: string) =>
    previewRrule({
      rrule,
      timezone: "UTC",
      createdAtMs: Date.parse("2026-01-01T00:00:00Z"),
      afterMs: Date.parse(after),
      limit: 3,
      floorMinutes: 5,
    }).occurrencesUtc;

  it("bug #6788: shows the coming runs", () => {
    expect(next("FREQ=MINUTELY;BYHOUR=9;BYMINUTE=0", "2026-08-01T00:00:00Z")).toEqual([
      "2026-08-01T09:00:00Z",
      "2026-08-02T09:00:00Z",
      "2026-08-03T09:00:00Z",
    ]);
  });

  it("bug #6788: an all-hours heartbeat keeps its anchor phase past the replay limit", () => {
    const allHours = Array.from({ length: 24 }, (_, hour) => hour).join(",");
    expect(next(`FREQ=MINUTELY;INTERVAL=2;BYHOUR=${allHours}`, "2026-12-01T00:02:00Z")).toEqual([
      "2026-12-01T00:06:00Z",
      "2026-12-01T00:12:00Z",
      "2026-12-01T00:18:00Z",
    ]);
  });

  const berlin = (createdAt: string, after: string) =>
    previewRrule({
      rrule: `FREQ=MINUTELY;INTERVAL=4;BYHOUR=${Array.from({ length: 24 }, (_, hour) => hour).join(",")}`,
      timezone: "Europe/Berlin",
      createdAtMs: Date.parse(createdAt),
      afterMs: Date.parse(after),
      limit: 3,
      floorMinutes: 5,
    }).occurrencesUtc;

  it("bug #6788: the replay of an old heartbeat asks for the zone's offset per day, not per slot", () => {
    const original = Intl.DateTimeFormat.prototype.formatToParts;
    let calls = 0;
    Intl.DateTimeFormat.prototype.formatToParts = function (date) {
      calls += 1;
      return original.call(this, date);
    };
    try {
      expect(berlin("2026-01-01T00:04:00Z", "2028-07-01T00:00:00Z")).toHaveLength(3);
    } finally {
      Intl.DateTimeFormat.prototype.formatToParts = original;
    }
    // 912 days of 360 slots. Two questions a day, and three a slot on the days beside an offset change.
    expect(calls).toBeLessThan(20_000);
  }, 60_000);

  it("bug #6788: the replay keeps the runner's phase across an offset change", () => {
    // The repeated hour is run once, so the eight-minute spacing starts again at 03:00 local time.
    const created = "2026-10-01T00:04:00Z";
    const after = Date.parse("2027-04-01T00:00:00Z");
    const local = Date.parse("2026-10-01T02:04:00Z"); // the same instant on the clock in Berlin
    const expected: string[] = [];
    let last = -Infinity;
    for (let civil = local; expected.length < 3; civil += 4 * 60_000) {
      const slot = new Date(civil);
      const ts = localToUtcMs({
        year: slot.getUTCFullYear(), month: slot.getUTCMonth() + 1, day: slot.getUTCDate(),
        hour: slot.getUTCHours(), minute: slot.getUTCMinutes(), second: 0,
      }, "Europe/Berlin");
      if (ts - last < 5 * 60_000) continue;
      last = ts;
      if (ts > after) expected.push(formatUtcIso(ts));
    }
    // Without the offset change it would be 00:04, 00:12 and 00:20.
    expect(expected).toEqual(["2027-04-01T00:08:00Z", "2027-04-01T00:16:00Z", "2027-04-01T00:24:00Z"]);
    expect(berlin(created, "2027-04-01T00:00:00Z")).toEqual(expected);
  }, 60_000);

  // The runner walks from the anchor: the five-minute spacing starts again on Monday at 00:00.
  it("bug #6788: keeps the spacing of the run of slots it is in", () => {
    expect(next("FREQ=MINUTELY;BYDAY=MO,TU,WE,TH,FR", "2026-08-05T12:02:00Z")).toEqual([
      "2026-08-05T12:05:00Z",
      "2026-08-05T12:10:00Z",
      "2026-08-05T12:15:00Z",
    ]);
  });
});

it("bug #7049: previews the next January slot after March", () => {
  const result = previewRrule({
    rrule: "FREQ=MINUTELY;BYMONTH=1",
    timezone: "UTC",
    createdAtMs: Date.parse("2025-01-01T00:00:00Z"),
    afterMs: Date.parse("2026-03-01T00:00:00Z"),
    limit: 1,
  });

  expect(result.occurrencesUtc).toEqual(["2027-01-01T00:00:00Z"]);
});
