// @vitest-environment happy-dom
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { mockPrimary, type AdminTransport, type Result } from "../../transport";
import { EnergyPage } from "./EnergyPage";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

let host: HTMLDivElement;
let root: Root;
beforeEach(() => { host = document.body.appendChild(document.createElement("div")); root = createRoot(host); });
afterEach(() => { act(() => root.unmount()); host.remove(); });

type Fields = Record<string, unknown>;
const answer = (fields: Fields): Result => ({ ok: true, summary: "Energy readings", fields: { quiet_hours: null, ...fields } });

/** Opens the page on node n1; only the node itself is replaced: `reply` is what it answers. */
async function open(reply: (period: string) => Result | Promise<Result>) {
  const seen: unknown[] = [];
  const transport: AdminTransport = {
    ...mockPrimary(),
    run: async request => { seen.push(request); return reply(String(request.inputs?.period)); },
  };
  await act(async () => { root.render(<EnergyPage transport={transport} node="n1" />); });
  return seen;
}
const asked = (period: string) => ({ node: "n1", action: "energy.show", inputs: { node: "n1", period } });

const control = <E extends HTMLElement = HTMLButtonElement>(name: string) =>
  host.querySelector<E>(`[data-admin-control="${name}"]`);
const click = (name: string) => act(async () => { control(name)!.click(); });
const text = (name: string) => control(name)?.textContent;

/** Types into a filter box the way the browser does: React only hears the input event. */
async function type(name: string, value: string) {
  const box = control<HTMLInputElement>(name)!;
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(box, value);
    box.dispatchEvent(new Event("input", { bubbles: true }));
  });
  expect(control<HTMLInputElement>(name)!.value).toBe(value);
}

/** The table's rows as shown, each as the text of its cells. */
const rows = (table: string) => [...host.querySelectorAll(`.${table} tbody tr`)]
  .map(row => [...row.children].map(cell => cell.textContent));
const summary = () => [...host.querySelectorAll("dl dd")].map(cell => cell.textContent);

describe("the period selector", () => {
  const periods: Record<string, Fields> = {
    "24h": { current: { ts: 86_400, watts: 41, temp_c: 51 }, series: [{ ts: 60, watts: 42, temp_c: 52 }], energy_per_day: [{ day: 0, estimated_wh: 100 }] },
    "7d": { current: { ts: 172_800, watts: 71, temp_c: 61 }, series: [{ ts: 120, watts: 72, temp_c: 62 }, { ts: 180, watts: 73, temp_c: 63 }], energy_per_day: [{ day: 86_400, estimated_wh: 700 }] },
    "30d": { current: { ts: 259_200, watts: 31, temp_c: 33 }, series: [{ ts: 240, watts: 32, temp_c: 34 }], energy_per_day: [{ day: 172_800, estimated_wh: 3000 }] },
  };
  const select = () => host.querySelector<HTMLSelectElement>('select[data-ask-id="energy.show.period"]')!;
  const pick = (value: string) => act(async () => {
    select().value = value;
    select().dispatchEvent(new Event("change", { bubbles: true }));
  });
  const shown = () => ({
    summary: summary(), readings: rows("admin-energy-readings-table"), daily: rows("admin-energy-daily-table"),
  });
  const day = {
    summary: ["41", "51", "1970-01-02T00:00:00.000Z"],
    readings: [["1970-01-01T00:01:00.000Z", "42", "52"]],
    daily: [["1970-01-01", "100"]],
  };
  const week = {
    summary: ["71", "61", "1970-01-03T00:00:00.000Z"],
    readings: [["1970-01-01T00:02:00.000Z", "72", "62"], ["1970-01-01T00:03:00.000Z", "73", "63"]],
    daily: [["1970-01-02", "700"]],
  };
  const month = {
    summary: ["31", "33", "1970-01-04T00:00:00.000Z"],
    readings: [["1970-01-01T00:04:00.000Z", "32", "34"]],
    daily: [["1970-01-03", "3,000"]],
  };

  it("asks the node for the chosen period and shows that period's values", async () => {
    const seen = await open(period => answer(periods[period]));
    expect([...select().options].map(option => [option.value, option.textContent]))
      .toEqual([["24h", "Last day"], ["7d", "Last 7 days"], ["30d", "Last 30 days"]]);
    expect(select().value).toBe("24h");
    expect(seen).toEqual([asked("24h")]);
    expect(shown()).toEqual(day);

    await pick("7d");
    expect(select().value).toBe("7d");
    expect(seen).toEqual([asked("24h"), asked("7d")]);
    expect(shown()).toEqual(week);

    // Refresh reads the chosen period again, not the one the page opened with.
    await click("refresh-energy");
    expect(seen).toEqual([asked("24h"), asked("7d"), asked("7d")]);
    expect(shown()).toEqual(week);

    await pick("30d");
    expect(seen.slice(3)).toEqual([asked("30d")]);
    expect(shown()).toEqual(month);
    await pick("24h");
    expect(seen.slice(4)).toEqual([asked("24h")]);
    expect(shown()).toEqual(day);
  });

  it("never shows the old period's values under the new choice, even when its answer comes late", async () => {
    const waiting: Record<string, (result: Result) => void> = {};
    await open(period => period === "24h"
      ? answer(periods[period])
      : new Promise<Result>(resolve => { waiting[period] = resolve; }));
    expect(shown()).toEqual(day);

    await pick("7d");
    const nothing = { summary: [], readings: [], daily: [] };
    expect(shown()).toEqual(nothing);
    await pick("30d");
    await act(async () => { waiting["7d"](answer(periods["7d"])); });
    expect(shown()).toEqual(nothing);
    await act(async () => { waiting["30d"](answer(periods["30d"])); });
    expect(shown()).toEqual(month);
  });
});

// 30 rows in a mixed order, so every sort moves rows and the second page holds five.
const mixed = Array.from({ length: 30 }, (_, index) => (index * 13 + 4) % 30);
const hour = (n: number) => new Date(Date.UTC(2026, 2, 1 + Math.floor(n / 24), n % 24)).toISOString();
const date = (n: number) => new Date(Date.UTC(2026, 2, 1 + n)).toISOString().slice(0, 10);
const seconds = (iso: string) => Date.parse(iso) / 1000;
const watts = (n: number) => n === 4 || n === 7 ? null : 400.5 + (n * 7) % 30;
const celsius = (n: number) => n === 4 || n === 11 ? null : 60.25 + (n * 11) % 30;
const wh = (n: number) => n === 4 || n === 7 ? null : 500.5 + (n * 7) % 30;
const cell = (value: number | null) => value === null ? "Unavailable" : String(value);

const fields: Fields = {
  current: null,
  series: mixed.map(n => ({ ts: seconds(hour(n)), watts: watts(n), temp_c: celsius(n) })),
  energy_per_day: mixed.map(n => ({ day: seconds(date(n)), estimated_wh: wh(n) })),
};

/** The numbers 0..29 by a value, ascending or descending; a missing value stays last both ways. */
const by = (value: (n: number) => number | null, sign: 1 | -1) => [...mixed].sort((a, b) => {
  const [x, y] = [value(a), value(b)];
  return x === y ? 0 : x === null ? 1 : y === null ? -1 : sign * (x - y);
});

const tables = [
  {
    name: "readings", prefix: "energy-readings", table: "admin-energy-readings-table", other: "admin-energy-daily-table",
    row: (n: number) => [hour(n), cell(watts(n)), cell(celsius(n))],
    count: (from: number, to: number, matching: number) =>
      matching === 30 ? `Showing ${from}–${to} of 30 readings` : `Showing ${matching} of 30 readings`,
    sorts: [["time", (n: number) => n], ["watts", watts], ["temperature", celsius]] as const,
    // One needle per column (time, watts, temperature), a missing value, and spaces and capitals.
    needles: [["2026-03-02t0", (n: number) => n >= 24], ["  402.5 ", (n: number) => watts(n) === 402.5],
      ["63.25", (n: number) => celsius(n) === 63.25], ["UNAVAIL", (n: number) => [4, 7, 11].includes(n)]] as const,
    none: "No readings match this filter.",
  },
  {
    name: "daily totals", prefix: "energy-daily", table: "admin-energy-daily-table", other: "admin-energy-readings-table",
    row: (n: number) => [date(n), cell(wh(n))],
    count: (from: number, to: number, matching: number) =>
      matching === 30 ? `Showing ${from}–${to} of 30 days` : `Showing ${matching} of 30 days`,
    sorts: [["day", (n: number) => n], ["wh", wh]] as const,
    needles: [["2026-03-1", (n: number) => n >= 9 && n <= 18], ["  502.5 ", (n: number) => wh(n) === 502.5],
      ["UNAVAIL", (n: number) => n === 4 || n === 7]] as const,
    none: "No daily estimates match this filter.",
  },
];

describe.each(tables)("the $name table", ({ prefix, table, other, row, count, sorts, needles, none }) => {
  const page = (order: number[], from = 0) => order.slice(from, from + 25).map(row);
  const expectAll = () => {
    expect(rows(table)).toEqual(page(mixed));
    expect(text(`${prefix}.count`)).toBe(count(1, 25, 30));
    expect(control(`${prefix}.clear-filters`)).toBeNull();
    expect(control<HTMLInputElement>(`${prefix}.filter`)!.value).toBe("");
  };

  it("pages forward and back and stops at both ends", async () => {
    await open(() => answer(fields));
    const rest = rows(other);
    expectAll();
    expect(control(`${prefix}.prev-page`)!.disabled).toBe(true);
    await click(`${prefix}.next-page`);
    expect(rows(table)).toEqual(page(mixed, 25));
    expect(text(`${prefix}.count`)).toBe(count(26, 30, 30));
    expect(text(`${prefix}.pager`)).toContain("Page 2 of 2");
    expect(control(`${prefix}.next-page`)!.disabled).toBe(true);
    // The other table keeps its own page.
    expect(rows(other)).toEqual(rest);
    await click(`${prefix}.prev-page`);
    expectAll();
  });

  it.each(sorts.map(([column, value]) => ({ column, value })))("sorts by $column both ways, from the first page", async ({ column, value }) => {
    await open(() => answer(fields));
    const header = () => control(`${prefix}.sort.${column}`)!.closest("th")!.getAttribute("aria-sort");
    expect(header()).toBe("none");
    for (const [sign, direction] of [[1, "ascending"], [-1, "descending"]] as const) {
      await click(`${prefix}.next-page`);
      await click(`${prefix}.sort.${column}`);
      expect(header()).toBe(direction);
      expect(rows(table)).toEqual(page(by(value, sign)));
      expect(text(`${prefix}.pager`)).toContain("Page 1 of 2");
      await click(`${prefix}.next-page`);
      expect(rows(table)).toEqual(page(by(value, sign), 25));
      await click(`${prefix}.prev-page`);
    }
  });

  it("filters by every column, and Clear filters brings all rows back", async () => {
    await open(() => answer(fields));
    const rest = rows(other);
    for (const [needle, matches] of needles) {
      const expected = mixed.filter(matches);
      expect(expected.length).toBeGreaterThan(0);
      await click(`${prefix}.next-page`);
      await type(`${prefix}.filter`, needle);
      expect(rows(table)).toEqual(expected.map(row));
      expect(text(`${prefix}.count`)).toBe(count(1, expected.length, expected.length));
      expect(rows(other)).toEqual(rest);
      await click(`${prefix}.clear-filters`);
      expectAll();
    }
    // Only spaces is no filter.
    await type(`${prefix}.filter`, "  ");
    expect(rows(table)).toEqual(page(mixed));
    expect(control(`${prefix}.clear-filters`)).toBeNull();
  });

  it("says when nothing matches and offers Clear filters there too", async () => {
    await open(() => answer(fields));
    await type(`${prefix}.filter`, "no such row");
    expect(host.querySelector(`.${table}`)).toBeNull();
    const button = control(`${prefix}.empty-clear-filters`)!;
    expect(button.closest('[role="status"]')!.querySelector("p")!.textContent).toBe(none);
    await click(`${prefix}.empty-clear-filters`);
    expectAll();
  });

  it("starts again at the first page after a filter change or Clear filters", async () => {
    await open(() => answer(fields));
    // "2026" matches all 30 rows, so the second page exists while the filter is on.
    await click(`${prefix}.next-page`);
    await type(`${prefix}.filter`, "2026");
    expect(rows(table)).toEqual(page(mixed));
    await click(`${prefix}.next-page`);
    expect(rows(table)).toEqual(page(mixed, 25));
    await click(`${prefix}.clear-filters`);
    expectAll();
  });
});
