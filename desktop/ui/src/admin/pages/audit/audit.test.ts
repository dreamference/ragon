import { createElement as h } from "react";
import { renderToStaticMarkup as render } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { AuditPage } from "./AuditPage";
import { auditController, searched } from "./auditController";
import { exportName, exportText, matches, mockAudit, validRange } from "./auditSource";

const noop = () => {};

describe("T15 audit cases", () => {
  it("searches by who, action, node, period and result", async () => {
    const source = mockAudit();
    const base = { from: "2026-12-01", to: "2026-12-02", result: "any" as const };
    expect(await source.search(base)).toHaveLength(4);
    expect(await source.search({ ...base, who: "sample-key" })).toHaveLength(1);
    expect(await source.search({ ...base, action: "node.user" })).toHaveLength(2);
    expect(await source.search({ ...base, node: "member" })).toHaveLength(2);
    expect(await source.search({ ...base, result: "refused" })).toHaveLength(1);
    expect(await source.search({ ...base, from: "2026-12-02" })).toHaveLength(2);
    expect(await source.search({ ...base, to: "2026-12-01" })).toHaveLength(2);
  });

  it("refuses open or reversed ranges", () => {
    expect(validRange("2026-12-01", "2026-12-02")).toBe(true);
    for (const [a, b] of [["", "2026-12-02"], ["2026-12-03", "2026-12-02"], ["x", "y"], ["2026-13-40", "2026-13-41"]]) expect(validRange(a, b)).toBe(false);
  });

  it("renders results with node names, outcome and origin", () => {
    const lines = [{ when: "2026-12-02T08:15:00Z", who: "sample-key", what: "status", node: "member", result: "ok" as const, via: "key" as const }];
    const html = render(h(AuditPage, { source: mockAudit(), save: noop, initial: { lines } }));
    for (const text of ["sample-key", "Member", "Succeeded", "Admin API key", "1 line</p>", "Lines older than 90 days"]) expect(html).toContain(text);
    expect(render(h(AuditPage, { source: mockAudit(), save: noop, initial: { lines: [] } }))).toContain("No audit lines match.");
  });

  it("escapes what a line holds", () => {
    const lines = [{ when: "2026-12-02T08:15:00Z", who: "<b>x</b>", what: "status", node: "primary", result: "ok" as const, via: "page" as const }];
    const html = render(h(AuditPage, { source: mockAudit(), save: noop, initial: { lines } }));
    expect(html).not.toContain("<b>x</b>");
  });
});

describe("T19 export through the page", () => {
  it("exports exactly the period as one line per record with the six fields", async () => {
    const source = mockAudit();
    const found = await source.exportLines("2026-12-02", "2026-12-02");
    const text = exportText(found);
    const rows = text.trim().split("\n").map(row => JSON.parse(row));
    expect(rows).toHaveLength(2);
    expect(Object.keys(rows[0]).sort()).toEqual(["node", "result", "via", "what", "when", "who"]);
    expect(exportName("2026-12-02", "2026-12-02")).toBe("admin-audit-2026-12-02_2026-12-02.jsonl");
    expect(exportText([])).toBe("");
  });

  it("the page's export button saves one file and says how many lines", async () => {
    const saved: [string, string][] = [];
    const run = auditController(mockAudit(), (name, text) => saved.push([name, text]));
    const query = { from: "2026-12-01", to: "2026-12-02", result: "any" as const };
    expect((await run.exportPeriod(query)).note).toBe("Saved 4 lines to admin-audit-2026-12-01_2026-12-02.jsonl.");
    expect(saved).toHaveLength(1);
    expect(saved[0][0]).toBe("admin-audit-2026-12-01_2026-12-02.jsonl");
    expect(saved[0][1].trim().split("\n")).toHaveLength(4);
    expect((await run.exportPeriod({ ...query, from: "" })).note).toContain("YYYY-MM-DD");
    expect(saved).toHaveLength(1);
    const broken = auditController({ ...mockAudit(), exportLines: async () => { throw new Error("x"); } }, () => saved.push(["", ""]));
    expect((await broken.exportPeriod(query)).note).toBe("The audit could not be read.");
    expect(saved).toHaveLength(1);
  });

  it("matches is inclusive of both end days", () => {
    const line = { when: "2026-12-02T23:59:59Z", who: "a", what: "b", node: "primary", result: "ok" as const, via: "page" as const };
    expect(matches(line, { from: "2026-12-02", to: "2026-12-02", result: "any" })).toBe(true);
  });

  it("F14: adopts the shared table toolbar with scoped filter, sortable columns, paging and no bulk checkboxes", () => {
    const lines = Array.from({ length: 30 }, (_, index) => ({
      when: `2026-12-02T08:${String(index % 60).padStart(2, "0")}:00Z`,
      who: `admin-${String(index).padStart(2, "0")}`,
      what: index % 2 === 0 ? "status" : "backup.now",
      node: index % 2 === 0 ? "primary" : "member",
      result: "ok" as const,
      via: "page" as const,
    }));
    const html = render(h(AuditPage, { source: mockAudit(), save: noop, initial: { lines } }));
    expect(html).toContain('data-admin-control="audit-results.filter"');
    expect(html).toContain('data-admin-control="audit-results.sort.when"');
    expect(html).toContain("Showing 1–25 of 30 lines");
    expect(html).toContain("Page 1 of 2");
    expect(html).not.toContain('type="checkbox"');
  });
});

it("labels the date zone and distinguishes the applied results from a whole-period export", () => {
  const html = render(h(AuditPage, { source: mockAudit(), save: noop,
    initial: { lines: [], from: "2026-12-01", to: "2026-12-02", who: "sample-key" } }));
  expect(html.match(/type="date"/g)).toHaveLength(2);
  for (const label of ["UTC", "Export these results", "Export all events in period", "Applied filters", "sample-key"]) expect(html).toContain(label);
});

it("keeps the previous filters on failure and exports exactly the displayed snapshot", async () => {
  const source = mockAudit();
  const saved: string[] = [];
  const run = auditController(source, (_name, text) => saved.push(text));
  const query = { from: "2026-12-01", to: "2026-12-02", result: "refused" as const };
  const applied = searched(undefined, query, (await run.search(query)).lines);
  const later = { ...query, result: "failed" as const };
  const failing = auditController({ ...source, search: async () => { throw Error(); } }, noop);
  const next = searched(applied, later, (await failing.search(later)).lines);
  expect(next).toMatchObject({ stale: true, query });
  run.exportResults(next!);
  await run.exportPeriod(later);
  expect(saved[0].trim().split("\n").map(line => JSON.parse(line).result)).toEqual(["refused"]);
  expect(saved[1].trim().split("\n")).toHaveLength(4);
});
