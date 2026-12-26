// @vitest-environment happy-dom
// The Audit results' own controls (filter, column headings, pages, Clear filters), used in the whole
// Admin shell after a real search; only the node's audit lines are stood in for.
import { act, createElement as h } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it } from "vitest";

import { AdminShell } from "../../AdminShell";
import { navigateAdmin } from "../../navigation";
import { mockPrimary, type Session } from "../../transport";
import type { AuditLine } from "./auditSource";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const session: Session = { reachable: true, accounts: true, local: false, signedIn: true, user: "admin1", role: "admin", apiKey: false };
// As the node sends them; no column has them in order, and most have an order of their own.
const four: AuditLine[] = [
  { when: "2026-12-03T09:00:00Z", who: "dora", what: "host.check", node: "member", result: "ok", via: "phone" },
  { when: "2026-12-01T09:00:00Z", who: "carl", what: "status", node: "primary", result: "refused", via: "key" },
  { when: "2026-12-04T09:00:00Z", who: "ana", what: "server.stop", node: "member", result: "failed", via: "page" },
  { when: "2026-12-02T09:00:00Z", who: "bea", what: "backup.now", node: "primary", result: "cancelled", via: "page" },
];
// Three pages of 25: user1 … user60, every tenth one refused.
const sixty: AuditLine[] = Array.from({ length: 60 }, (_, index) => ({
  when: `2026-12-05T10:${String(index).padStart(2, "0")}:00Z`, who: `user${index + 1}`, what: "status", node: "primary",
  result: (index + 1) % 10 === 0 ? "refused" : "ok", via: "page",
}));
const users = (from: number, to: number) => Array.from({ length: to - from + 1 }, (_, index) => `user${from + index}`);

let host: HTMLDivElement;
let root: Root;

const find = <E extends HTMLElement = HTMLElement>(id: string) => host.querySelector<E>(`[data-admin-control="${id}"]`);
const settle = () => act(async () => { for (let i = 0; i < 20; i += 1) await Promise.resolve(); });
async function click(id: string): Promise<void> {
  expect(find(id), `control ${id}`).not.toBeNull();
  await act(async () => find(id)!.click());
  await settle();
}
async function type(input: HTMLInputElement, text: string): Promise<void> {
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(input, text);
    input.dispatchEvent(new Event("input", { bubbles: true }));
  });
}
const filter = (text: string) => type(find<HTMLInputElement>("audit-results.filter")!, text);
const who = () => [...host.querySelectorAll(".admin-audit-table tbody tr")].map(row => row.children[1].textContent);
const count = () => find("audit-results.count")!.textContent;
const pageShown = () => find("audit-results.pager")?.querySelector("span")?.textContent ?? null;
const headings = () => [...host.querySelectorAll(".admin-audit-table th")].map(cell => cell.getAttribute("aria-sort"));

async function searchIn(lines: AuditLine[]): Promise<void> {
  const primary = mockPrimary();
  const transport: typeof primary = { ...primary, preview: false,
    read: async (node, action, args) => action === "audit.search" ? { events: lines } : primary.read(node, action, args) };
  await act(async () => root.render(h(AdminShell, { session, transport, modes: null })));
  const [from, to] = host.querySelectorAll<HTMLInputElement>(".admin-audit input[type=date]");
  await type(from, "2026-12-01");
  await type(to, "2026-12-31");
  await click("audit.search");
}

beforeEach(() => {
  localStorage.clear();
  sessionStorage.clear();
  window.history.replaceState(null, "", "/");
  navigateAdmin({ area: "audit" });
  host = document.body.appendChild(document.createElement("div"));
  root = createRoot(host);
});
afterEach(() => {
  act(() => root.unmount());
  host.remove();
});

describe("the Audit results' controls in the Admin shell", () => {
  it.each([
    ["when", ["carl", "bea", "dora", "ana"], ["ana", "dora", "bea", "carl"]],
    ["who", ["ana", "bea", "carl", "dora"], ["dora", "carl", "bea", "ana"]],
    ["what", ["bea", "dora", "ana", "carl"], ["carl", "ana", "dora", "bea"]],
    ["node", ["dora", "ana", "carl", "bea"], ["carl", "bea", "dora", "ana"]],
    ["result", ["bea", "ana", "carl", "dora"], ["dora", "carl", "ana", "bea"]],
    ["via", ["carl", "ana", "bea", "dora"], ["dora", "ana", "bea", "carl"]],
  ])("sorts by the %s heading, up on the first click and down on the second", async (column, up, down) => {
    await searchIn(four);
    const place = ["when", "who", "what", "node", "result", "via"].indexOf(column);
    const marked = (value: string) => Array.from({ length: 6 }, (_, index) => index === place ? value : "none");
    expect(who()).toEqual(["dora", "carl", "ana", "bea"]);
    expect(headings()).toEqual(marked("none"));
    await click(`audit-results.sort.${column}`);
    expect(who()).toEqual(up);
    expect(headings()).toEqual(marked("ascending"));
    await click(`audit-results.sort.${column}`);
    expect(who()).toEqual(down);
    expect(headings()).toEqual(marked("descending"));
  });

  it.each([
    ["12-04T", ["ana"]], ["DORA", ["dora"]], ["backup", ["bea"]], ["member", ["dora", "ana"]],
    ["cancelled", ["bea"]], [" admin api key ", ["carl"]],
  ])("keeps the lines that hold %j in any column", async (text, kept) => {
    await searchIn(four);
    await filter(text);
    expect(who()).toEqual(kept);
    expect(count()).toBe(`Showing ${kept.length} of 4 lines`);
    await click("audit-results.clear-filters");
    expect(find<HTMLInputElement>("audit-results.filter")!.value).toBe("");
    expect(who()).toHaveLength(4);
    expect(find("audit-results.clear-filters")).toBeNull();
  });

  it("goes through the pages and back, and stops at both ends", async () => {
    await searchIn(sixty);
    const ends = () => ["prev", "next"].map(way => find<HTMLButtonElement>(`audit-results.${way}-page`)!.disabled);
    expect([who(), pageShown(), count(), ends()]).toEqual([users(1, 25), "Page 1 of 3", "Showing 1–25 of 60 lines", [true, false]]);
    await click("audit-results.next-page");
    expect([who(), pageShown(), count(), ends()]).toEqual([users(26, 50), "Page 2 of 3", "Showing 26–50 of 60 lines", [false, false]]);
    await click("audit-results.next-page");
    expect([who(), pageShown(), count(), ends()]).toEqual([users(51, 60), "Page 3 of 3", "Showing 51–60 of 60 lines", [false, true]]);
    await click("audit-results.prev-page");
    expect([who(), pageShown()]).toEqual([users(26, 50), "Page 2 of 3"]);
  });

  it("starts again at the first page after a sort, a filter and Clear filters", async () => {
    await searchIn(sixty);
    await click("audit-results.next-page");
    await click("audit-results.sort.who");
    expect([who(), pageShown()]).toEqual([users(1, 25), "Page 1 of 3"]); // user2 before user10
    await click("audit-results.next-page");
    await filter("status");
    expect(pageShown()).toBe("Page 1 of 3");
    await click("audit-results.next-page");
    await click("audit-results.clear-filters");
    expect(pageShown()).toBe("Page 1 of 3");
    await filter("refused");
    expect(who()).toEqual(["user10", "user20", "user30", "user40", "user50", "user60"]);
    expect(pageShown()).toBeNull(); // one page needs no pager
  });

  it("offers the way back when no line is left", async () => {
    await searchIn(four);
    await filter("nothing like this");
    expect(host.querySelector(".admin-audit-table")).toBeNull();
    expect(count()).toBe("0 of 4 lines");
    expect(host.textContent).toContain("No loaded audit lines match this filter.");
    await click("audit-results.empty-clear-filters");
    expect(who()).toHaveLength(4);
    expect(find<HTMLInputElement>("audit-results.filter")!.value).toBe("");
  });
});
