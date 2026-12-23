// The Audit page's English source: the "Showing …" count line and the range/period helpers.
import { describe, expect, it } from "vitest";

import { auditText } from "./auditText";

describe("auditText.showingCount", () => {
  it("says 0 of N when nothing matches the filter", () => {
    expect(auditText.showingCount(0, 0, 0, 5)).toBe("0 of 5 lines");
  });

  it("gives the bare total when everything is shown", () => {
    expect(auditText.showingCount(1, 5, 5, 5)).toBe("5 lines");
    expect(auditText.showingCount(1, 1, 1, 1)).toBe("1 line");
  });

  it("says Showing M of N when a filter keeps only some lines from the first", () => {
    expect(auditText.showingCount(1, 3, 3, 10)).toBe("Showing 3 of 10 lines");
  });

  it("gives the window when it does not start at the first line", () => {
    expect(auditText.showingCount(11, 20, 35, 50)).toBe("Showing 11–20 of 35 lines");
  });
});

describe("auditText counts and messages", () => {
  it("pluralises the line count", () => {
    expect(auditText.count(1)).toBe("1 line");
    expect(auditText.count(2)).toBe("2 lines");
    expect(auditText.count(0)).toBe("0 lines");
  });

  it("names the period and the saved export", () => {
    expect(auditText.periodScope("2026-01-01", "2026-01-31")).toContain("2026-01-01 through 2026-01-31 (UTC)");
    expect(auditText.exported(3, "audit.csv")).toBe("Saved 3 lines to audit.csv.");
  });

  it("keeps a label for every result and route an audit line can carry", () => {
    expect(Object.keys(auditText.results).sort()).toEqual(["any", "failed", "ok", "refused"]);
    expect(Object.keys(auditText.via).sort()).toEqual(["key", "page", "phone"]);
    expect(Object.keys(auditText.columns)).toEqual(["when", "who", "what", "node", "result", "via"]);
  });
});
