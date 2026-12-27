// @vitest-environment happy-dom
import { act, createElement as h } from "react";
import { createRoot } from "react-dom/client";
import { renderToStaticMarkup as render } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { mockPrimary, type AdminTransport } from "../../transport";
import { UsagePage, UsageTable } from "./UsagePage";
import { countedSince, csvCell, loadUsage, parseReport, toCsv, validDate, validPeriod } from "./usage";
// Loaded here, before any test's time is counted, not inside the one test that needs them.
import { AdminPage } from "../../AdminShell";
import { connectAdmin } from "../../production";

const report = JSON.stringify({ rows: [
  { key: "sample-a", devices: 2, sessions: 1, tokens: 1500, keys: 1, message: "secret text", prompt: "x" },
  { key: "=cmd|calc", devices: 0, sessions: 0, tokens: 7, keys: 0 },
] });
const stub = (summary: string, seen: unknown[] = []): AdminTransport => ({
  ...mockPrimary(), run: async request => { seen.push(request); return { summary }; },
});
const headers = { key: "Name", devices: "D", sessions: "S", tokens: "T", keys: "K" };

describe("T15 usage", () => {
  it("accepts real calendar days and ordered periods only", () => {
    expect(validDate("2024-02-29")).toBe(true);
    expect(validDate("2023-02-29")).toBe(false);
    expect(validPeriod({ from: "2026-12-02", to: "2026-12-01", by: "user" })).toBe(false);
    expect(validPeriod({ from: "2026-12-01", to: "2026-12-01", by: "group" })).toBe(true);
    expect(validPeriod({ from: "2026-12-01", to: "2026-12-01", by: "x" as never })).toBe(false);
  });

  it("asks node.user.usage for the picked period and grouping, and refuses a bad one unsent", async () => {
    const seen: unknown[] = [];
    const { rows, since } = await loadUsage(stub(report, seen), "n1", { from: "2026-11-01", to: "2026-11-30", by: "group" });
    expect(seen).toEqual([{ node: "n1", action: "node.user.usage", inputs: { from: "2026-11-01", to: "2026-11-30", by: "group" } }]);
    expect(rows).toHaveLength(2);
    expect(since).toBe("");
    await expect(loadUsage(stub(report, seen), "n1", { from: "2026-11-30", to: "2026-11-01", by: "user" })).rejects.toThrow();
    expect(seen).toHaveLength(1);
  });

  it("keeps counts only: extra fields never reach rows, table or export", () => {
    const rows = parseReport(report);
    expect(Object.keys(rows[0])).toEqual(["key", "devices", "sessions", "tokens", "keys"]);
    const html = render(h(UsageTable, { rows }));
    const csv = toCsv(rows, headers);
    for (const out of [html, csv]) { expect(out).not.toContain("secret text"); expect(out).not.toContain("prompt"); }
    expect(csv.split("\r\n")[0]).toBe("Name,D,S,T,K");
    expect(csv).toContain("sample-a,2,1,1500,1");
  });

  it("neutralises spreadsheet formulas and quotes in the export", () => {
    expect(csvCell("=cmd|calc")).toBe("'=cmd|calc");
    expect(csvCell('a"b,c')).toBe('"a""b,c"');
    expect(toCsv(parseReport(report), headers)).toContain("'=cmd|calc,0,0,7,0");
  });

  it("reads the time from which a rotated log counts, and nothing else in its place", async () => {
    const partial = JSON.stringify({ rows: [], since: "2026-12-15T10:20:30Z" });
    const query = { from: "2026-12-15", to: "2026-12-15", by: "user" } as const;
    expect((await loadUsage(stub(partial), "n1", query)).since).toBe("2026-12-15 10:20:30");
    for (const since of [undefined, 5, "secret text", "2026-12-15"]) expect(countedSince({ since })).toBe("");
  });

  it("clamps bad counts and rejects a malformed answer", () => {
    expect(parseReport(JSON.stringify({ rows: [{ key: "a", devices: -1, sessions: "3", tokens: 1.5, keys: 2 }] }))[0])
      .toEqual({ key: "a", devices: 0, sessions: 0, tokens: 0, keys: 2 });
    expect(() => parseReport("not json")).toThrow();
    expect(() => parseReport("{}")).toThrow();
  });

  it("renders the page with the counts-only note, three groupings and a disabled export", () => {
    const html = render(h(UsagePage, { transport: mockPrimary(), node: "n1", today: "2026-12-03" }));
    expect(html).toContain("Counts only");
    for (const g of ["User", "Group", "Day"]) expect(html).toContain(`>${g}</option>`);
    expect(html).toMatch(/<button[^>]* disabled="">Export CSV<\/button>/);
    expect(render(h(UsageTable, { rows: [] }))).toContain("No usage in this period.");
  });
});

it("renders Usage through the primary catalogue and reads a typed count response", async () => {
  const transport = await connectAdmin(async msg => {
    if (msg.type === "admin/nodes") return { status: 200, body: { primary: "p", nodes: [{ id: "p", name: "Primary" }, { id: "m", name: "Member" }] } };
    if (msg.type === "admin/catalogue") return { status: 200, body: { actions: { "node.user.usage": { risk: "read" } } } };
    expect(msg.node).toBe("p");
    return { status: 200, body: { ok: true, result: { fields: JSON.parse(report) } } };
  }, true);
  const page = render(h(AdminPage, { area: "usage", node: transport.nodes[1], session: { signedIn: true, role: "admin", accounts: true,
    local: false, reachable: true, user: "sample", apiKey: false }, transport, openJob() {} }));
  expect(page).toContain("<h1>Fleet usage</h1>");
  expect(page).toContain("Show usage");
  const accountsOff = render(h(AdminPage, { area: "usage", node: transport.nodes[0],
    session: { signedIn: false, role: null, accounts: false, local: true, reachable: true, user: null, apiKey: false },
    transport, openJob() {} }));
  expect(accountsOff).not.toContain("<button");
  expect(accountsOff).not.toContain("Show command");
  expect(await loadUsage(transport, transport.primary, { from: "2026-12-01", to: "2026-12-02", by: "group" })).toEqual({ rows: parseReport(report), since: "" });
});

it("says on the page from when requests are counted, only when the report says so", async () => {
  (globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
  const shown = async (summary: string) => {
    const box = document.createElement("div");
    const root = createRoot(box);
    await act(async () => root.render(h(UsagePage, { transport: stub(summary), node: "n1", today: "2026-12-15" })));
    await act(async () => box.querySelector<HTMLButtonElement>('[data-admin-control="usage.show"]')!.click());
    const text = box.textContent;
    act(() => root.unmount());
    return text;
  };
  const partial = JSON.stringify({ ...JSON.parse(report), since: "2026-12-15T10:20:30Z" });
  expect(await shown(partial)).toContain("Requests through the FrontDoor are counted since 2026-12-15 10:20:30 UTC.");
  const whole = await shown(report);
  expect(whole).toContain("sample-a");
  expect(whole).not.toContain("counted since");
});
