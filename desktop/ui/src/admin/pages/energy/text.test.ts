// Unit tests for the Energy page text source: literal strings, message helpers, locale switching, and rendered states.
import { createElement as h } from "react";
import { renderToStaticMarkup as render } from "react-dom/server";
import { afterEach, beforeAll, describe, expect, it } from "vitest";
import { loadAdminLocale, setAdminLocale } from "../../../i18n";
import { energyText } from "./text";

beforeAll(async () => {
  await loadAdminLocale("fr");
  await loadAdminLocale("ar");
});
afterEach(() => setAdminLocale("en"));

describe("energyText", () => {
  it("exposes every literal English label, column header, and status notice", () => {
    expect(energyText.title).toBe("Energy");
    expect(energyText.period).toBe("Period");
    expect(energyText.day).toBe("Last day");
    expect(energyText.week).toBe("Last 7 days");
    expect(energyText.month).toBe("Last 30 days");
    expect(energyText.refresh).toBe("Refresh readings");
    expect(energyText.watts).toBe("Watts");
    expect(energyText.temperature).toBe("Temperature (°C)");
    expect(energyText.time).toBe("Time");
    expect(energyText.perDay).toBe("Energy per day (Wh)");
    expect(energyText.day_col).toBe("Day");
    expect(energyText.nowWatts).toBe("Current watts");
    expect(energyText.nowTemperature).toBe("Current temperature (°C)");
    expect(energyText.sampledAt).toBe("Sampled at (UTC)");
    expect(energyText.unavailable).toBe("Unavailable");
    expect(energyText.telemetryUnavailable).toBe("Power and temperature readings are unavailable on this node.");
    expect(energyText.nodeUnreachable).toBe(
      "This node could not be reached, so power and temperature readings are unavailable.",
    );
    expect(energyText.nodeUnpaired).toBe(
      "Pair this node from the primary first to read power and temperature telemetry.",
    );
    expect(energyText.telemetryUnsupported).toBe("Power and temperature readings are not supported on this node.");
    expect(energyText.none).toBe("No readings in this period.");
    expect(energyText.failed).toBe("The energy view could not be loaded.");
    expect(energyText.readingsToolbar).toBe("Energy readings controls");
    expect(energyText.filterReadings).toBe("Filter readings");
    expect(energyText.filterPlaceholder).toBe("Time, watts or temperature");
    expect(energyText.clearFilters).toBe("Clear filters");
    expect(energyText.noMatchingReadings).toBe("No readings match this filter.");
    expect(energyText.dailyToolbar).toBe("Daily energy estimate controls");
    expect(energyText.filterDaily).toBe("Filter days");
    expect(energyText.filterDailyPlaceholder).toBe("Date or Wh");
    expect(energyText.noMatchingDays).toBe("No daily estimates match this filter.");
    expect(energyText.estimate).toBe("Energy per day is an estimate from the sampled watts.");
    expect(energyText.quietTitle).toBe("Background quiet hours");
    expect(energyText.quietNote).toBe(
      "Indexing, Night Shift and benchmarks do not start inside these hours. They are not the phone quiet hours of the alerts.",
    );
    expect(energyText.quietUtc).toBe("Quiet hours (UTC)");
    expect(energyText.off).toBe("Quiet hours are off.");
    expect(energyText.clear).toBe("Clear quiet hours");
    expect(energyText.history).toBe("Readings");
    expect(energyText.quietFrom).toBe("From (HH:MM)");
    expect(energyText.quietTo).toBe("To (HH:MM)");
    expect(energyText.save).toBe("Save quiet hours");
    expect(energyText.badTime).toBe("Enter both times as HH:MM, and not the same time twice.");
    expect(energyText.saveFailed).toBe("The background quiet hours could not be saved.");
  });

  it("formats reading counts, daily counts, and quiet hours across all helper branches and detached callbacks", () => {
    const { showingReadings, showingDays, quietNow } = energyText;
    expect(showingReadings(0, 0, 0, 12)).toBe("0 of 12 readings");
    expect(showingReadings(1, 1, 1, 1)).toBe("Showing 1 reading");
    expect(showingReadings(1, 5, 5, 5)).toBe("Showing 5 readings");
    expect(showingReadings(1, 3, 3, 10)).toBe("Showing 3 of 10 readings");
    expect(showingReadings(1, 5, 12, 20)).toBe("Showing 1–5 of 12 readings");
    expect(showingReadings(6, 12, 12, 12)).toBe("Showing 6–12 of 12 readings");

    expect(showingDays(0, 0, 0, 7)).toBe("0 of 7 days");
    expect(showingDays(1, 1, 1, 1)).toBe("Showing 1 day");
    expect(showingDays(1, 7, 7, 7)).toBe("Showing 7 days");
    expect(showingDays(1, 2, 2, 30)).toBe("Showing 2 of 30 days");
    expect(showingDays(1, 5, 14, 30)).toBe("Showing 1–5 of 14 days");
    expect(showingDays(6, 14, 14, 14)).toBe("Showing 6–14 of 14 days");

    expect(quietNow("22:00", "06:00")).toBe("Current quiet hours: 22:00 to 06:00 UTC.");
  });

  it("switches literal strings and helper outputs with the active Admin locale", () => {
    setAdminLocale("fr");
    expect(energyText.title).not.toBe("Energy");
    expect(energyText.quietNow("22:00", "06:00")).toContain("22:00");
    setAdminLocale("ar");
    expect(energyText.title).not.toBe("Energy");
    expect(energyText.showingReadings(1, 3, 3, 10)).not.toContain("Showing");
    expect(energyText.showingDays(0, 0, 0, 7)).not.toContain("days");
    setAdminLocale("en");
    expect(energyText.title).toBe("Energy");
  });

  it("renders energy regions, status notices, and quiet-hours controls cleanly", () => {
    const html = render(
      h("section", { "aria-label": energyText.title },
        h("div", { "aria-label": energyText.readingsToolbar },
          h("span", null, energyText.showingReadings(1, 4, 4, 8)),
          h("button", { type: "button" }, energyText.refresh)),
        h("div", { "aria-label": energyText.dailyToolbar },
          h("span", null, energyText.showingDays(1, 2, 2, 2)),
          h("p", null, energyText.estimate)),
        h("section", { "aria-label": energyText.quietTitle },
          h("p", null, energyText.quietNow("23:00", "05:00")),
          h("button", { type: "button" }, energyText.save),
          h("button", { type: "button" }, energyText.clear))),
    );
    const visible = html.replace(/<[^>]+>/g, " ");
    for (const phrase of [
      "Showing 4 of 8 readings",
      "Refresh readings",
      "Showing 2 days",
      "Energy per day is an estimate from the sampled watts.",
      "Current quiet hours: 23:00 to 05:00 UTC.",
      "Save quiet hours",
      "Clear quiet hours",
    ]) {
      expect(visible).toContain(phrase);
    }
  });
});
