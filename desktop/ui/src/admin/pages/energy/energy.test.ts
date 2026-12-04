import { createElement as h } from "react";
import { renderToStaticMarkup as render } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { mockPrimary, type AdminTransport } from "../../transport";
import { EnergyPage, EnergyTables } from "./EnergyPage";
import { loadEnergy, parseEnergy, saveQuietHours, validQuietHours } from "./energy";

const body = JSON.stringify({
  readings: [{ at: "2026-12-04T10:00", watts: 210, celsius: 61, prompt: "secret" }],
  perDay: [{ day: "2026-12-03", wh: 4800, user: "x" }],
});
const stub = (summary: string, seen: unknown[] = []): AdminTransport => ({
  ...mockPrimary(), run: async request => { seen.push(request); return { summary }; },
});

describe("A56 energy", () => {
  it("keeps only time, watts, temperature and day energy", () => {
    const v = parseEnergy(body);
    expect(v.readings).toEqual([{ at: "2026-12-04T10:00", watts: 210, celsius: 61 }]);
    expect(v.perDay).toEqual([{ day: "2026-12-03", wh: 4800 }]);
    expect(() => parseEnergy("nope")).toThrow();
    expect(() => parseEnergy("{}")).toThrow();
  });
  it("asks energy.show for the node and period, and refuses a bad period unsent", async () => {
    const seen: unknown[] = [];
    await loadEnergy(stub(body, seen), "n1", "7d");
    expect(seen).toEqual([{ node: "n1", action: "energy.show", inputs: { node: "n1", period: "7d" } }]);
    await expect(loadEnergy(stub(body, seen), "n1", "1y" as never)).rejects.toThrow();
    expect(seen).toHaveLength(1);
  });
  it("sets background quiet hours only for two different HH:MM times", async () => {
    expect(validQuietHours("22:00", "06:00")).toBe(true);
    for (const [a, b] of [["22:00", "22:00"], ["24:00", "01:00"], ["9:00", "10:00"], ["", ""]]) expect(validQuietHours(a, b)).toBe(false);
    const seen: unknown[] = [];
    await saveQuietHours(stub("{}", seen), "n1", "22:00", "06:00");
    expect(seen).toEqual([{ node: "n1", action: "quiet-hours.set", inputs: { node: "n1", from: "22:00", to: "06:00" } }]);
    await expect(saveQuietHours(stub("{}", seen), "n1", "22:00", "22:00")).rejects.toThrow();
    expect(seen).toHaveLength(1);
  });
  it("renders the tables, the empty state and the separate quiet-hours form", () => {
    expect(render(h(EnergyTables, { view: parseEnergy(body) }))).toContain("4800");
    expect(render(h(EnergyTables, { view: { readings: [], perDay: [] } }))).toContain("No readings");
    const page = render(h(EnergyPage, { transport: stub(body), node: "n1" }));
    expect(page).toContain("Background quiet hours");
    expect(page).toContain("not the phone quiet hours");
  });
});
