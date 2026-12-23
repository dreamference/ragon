import { createElement as h } from "react";
import { renderToStaticMarkup as render } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { AdminShell } from "../../AdminShell";
import { mockPrimary, type AdminTransport, type Result, type StepUpRequired } from "../../transport";
import { EnergyLayout, EnergyPage, EnergyStatusNotice, EnergyTables, QuietHoursSection } from "./EnergyPage";
import { loadEnergy, parseEnergy, saveQuietHours, validQuietHours } from "./energy";

const span = { from: "22:00", to: "06:00" };
const fields = {
  current: { ts: 120, watts: null, temp_c: -2 },
  series: [{ ts: 60, watts: 0, temp_c: null }],
  energy_per_day: [{ day: 0, estimated_wh: 4800, measured_wh: 50, covered_secs: 900 }],
  quiet_hours: span,
};
const success = { ok: true, summary: "Energy readings", fields };
const stub = (answer: Result | StepUpRequired, seen: unknown[] = []): AdminTransport => ({
  ...mockPrimary(), run: async request => { seen.push(request); return answer; },
});

describe("A56 energy", () => {
  it("uses A7 fields, keeping null sensors distinct from zero", () => {
    expect(parseEnergy(fields)).toEqual({
      telemetry: {
        current: { at: 120, watts: null, celsius: -2 },
        readings: [{ at: 60, watts: 0, celsius: null }],
        perDay: [{ day: 0, wh: 4800 }],
      },
      quietHours: span,
    });
    expect(() => parseEnergy({})).toThrow();
    expect(parseEnergy({ ...fields, series: [{}] })).toEqual({ telemetry: null, quietHours: span });
  });

  it("asks the runner for the selected node and period", async () => {
    const seen: unknown[] = [];
    expect(await loadEnergy(stub(success, seen), "n1", "7d")).toEqual(parseEnergy(fields));
    expect(seen).toEqual([{ node: "n1", action: "energy.show", inputs: { node: "n1", period: "7d" } }]);
    await expect(loadEnergy(stub(success, seen), "n1", "1y" as never)).rejects.toThrow();
    expect(seen).toHaveLength(1);
  });

  it("saves a different pair of HH:MM times and clears with equal endpoints", async () => {
    expect(validQuietHours(span.from, span.to)).toBe(true);
    for (const [a, b] of [["22:00", "22:00"], ["24:00", "01:00"], ["9:00", "10:00"], ["", ""]]) {
      expect(validQuietHours(a, b)).toBe(false);
    }
    const seen: unknown[] = [];
    await saveQuietHours(stub(success, seen), "n1", span);
    await saveQuietHours(stub(success, seen), "n1", null);
    expect(seen).toEqual([
      { node: "n1", action: "quiet-hours.set", inputs: { node: "n1", ...span } },
      { node: "n1", action: "quiet-hours.set", inputs: { node: "n1", from: "00:00", to: "00:00" } },
    ]);
  });

  it("loads the saved schedule and can clear it when telemetry is unavailable", async () => {
    const seen: unknown[] = [];
    const transport = stub({
      ok: true, summary: "Energy readings unavailable",
      fields: { quiet_hours: span, telemetry_unavailable: true },
    }, seen);
    expect(await loadEnergy(transport, "n1", "24h")).toEqual({
      telemetry: null,
      telemetryUnavailable: true,
      quietHours: span,
      unavailableReason: "Power and temperature readings are unavailable on this node.",
      quietHoursUnavailable: false,
    });
    await saveQuietHours(transport, "n1", null);
    expect(seen).toEqual([
      { node: "n1", action: "energy.show", inputs: { node: "n1", period: "24h" } },
      { node: "n1", action: "quiet-hours.set", inputs: { node: "n1", from: "00:00", to: "00:00" } },
    ]);
  });

  it("S06 surfaces structured member unavailable and greyed reasons without generic load-error alert", async () => {
    const expectedReason = "This node could not be reached, so power and temperature readings are unavailable.";
    const memberUnavailable = await loadEnergy(stub({
      ok: true,
      summary: "Untranslated server prose",
      fields: {
        quiet_hours: null,
        telemetry_unavailable: true,
        telemetry_reason_code: "node_unreachable",
        quiet_hours_unavailable: true,
      },
    }), "node-beta", "24h");
    expect(memberUnavailable).toEqual({
      telemetry: null,
      telemetryUnavailable: true,
      quietHours: null,
      unavailableReason: expectedReason,
      quietHoursUnavailable: true,
    });
    const greyed = await loadEnergy(stub({
      summary: "Power telemetry is unavailable on this platform.",
      greyed: true,
    }), "node-mac", "24h");
    expect(greyed.unavailableReason).toBe("Power and temperature readings are not supported on this node.");
    expect(greyed.quietHoursUnavailable).toBe(true);

    const notice = render(h(EnergyStatusNotice, { unavailableReason: expectedReason, error: "" }));
    expect(notice).toContain(expectedReason);
    expect(notice).toContain('role="status"');
    expect(notice).not.toContain('role="alert"');
  });

  it("refuses a failed action or unexpected step-up on either request", async () => {
    for (const answer of [{ stepUp: "required", risk: "risky" } as const, { ok: false, summary: "Refused" }]) {
      await expect(loadEnergy(stub(answer), "n1", "24h")).rejects.toThrow();
      await expect(saveQuietHours(stub(answer), "n1", span)).rejects.toThrow();
    }
  });

  it("renders current values, availability, estimates and a separate UTC form", () => {
    const tables = render(h(EnergyTables, { view: parseEnergy(fields).telemetry! }));
    expect(tables).toContain("Current watts");
    expect(tables).toContain("Unavailable");
    expect(tables).toContain("1970-01-01");
    const page = render(h(EnergyPage, { transport: stub(success), node: "n1" }));
    expect(page).toContain("Background quiet hours");
    expect(page).toContain("not the phone quiet hours");
    expect(page).toContain("Quiet hours (UTC)");
    const shell = render(h(AdminShell, {
      session: { reachable: true, accounts: true, local: false, signedIn: true, user: "sample-account", role: "admin", apiKey: false },
      transport: stub(success), modes: null, initialArea: "energy", initialNode: "member",
    }));
    expect(shell).toContain("<h1>Energy on Member</h1>");
    expect(shell).toContain("Background quiet hours");
  });

  it("F14: adopts the shared table toolbar on energy history readings with sort, count and paging", () => {
    const readings = Array.from({ length: 30 }, (_, index) => ({
      at: 1_700_000_000 + index * 60,
      watts: 40 + index,
      celsius: 50 + (index % 5),
    }));
    const html = render(h(EnergyTables, {
      view: {
        current: { at: 1_700_001_800, watts: 68, celsius: 53 },
        readings,
        perDay: [{ day: 1_700_000_000, wh: 1200 }],
      },
    }));
    expect(html).toContain('data-admin-control="energy-readings.filter"');
    expect(html).toContain('data-admin-control="energy-readings.sort.time"');
    expect(html).toContain("Showing 1–25 of 30 readings");
    expect(html).toContain("Page 1 of 2");
    expect(html).not.toContain('type="checkbox"');
  });
});

describe("F19 energy quiet hours near the summary", () => {
  it("puts the quiet-hours settings with the current UTC interval after the summary and before the long readings", () => {
    const view = parseEnergy(fields).telemetry!;
    const html = render(h(EnergyLayout, {
      view, error: "", controls: h("span", null, "period-controls"),
      quiet: h(QuietHoursSection, { saved: { from: "22:00", to: "06:00" }, children: h("span", null, "quiet-form") }),
    }));
    expect(html).toContain('<section class="admin-quiet-hours" aria-label="Background quiet hours"><h3 aria-level="2">Background quiet hours</h3><p role="status">Current quiet hours: 22:00 to 06:00 UTC.</p>');
    const at = (needle: string) => { const index = html.indexOf(needle); expect(index, needle).toBeGreaterThanOrEqual(0); return index; };
    expect(at("Current watts")).toBeLessThan(at("Background quiet hours"));
    expect(at("quiet-form")).toBeLessThan(at("period-controls"));
    expect(at("period-controls")).toBeLessThan(at("<table"));
    expect(render(h(QuietHoursSection, { saved: null, children: null }))).toContain("Quiet hours are off.");
  });
});

describe("energy heading order", () => {
  it("puts the sections one level below the page heading", () => {
    const html = render(h(EnergyLayout, {
      view: null, error: "", controls: null, quiet: h(QuietHoursSection, { saved: null, children: null }),
    }));
    const levels = [...html.matchAll(/<h3([^>]*)>/g)].map(match => match[1]);
    expect(levels).toEqual([' aria-level="2"', ' aria-level="2"']);
  });
});

describe("saving quiet hours on a node that answers greyed", () => {
  it("refuses a greyed answer instead of reporting the hours as saved", async () => {
    const greyed = { ok: true, greyed: true, summary: "Quiet hours are not available on this node." } as Result;
    await expect(saveQuietHours(stub(greyed), "primary", span)).rejects.toThrow();
  });
});
