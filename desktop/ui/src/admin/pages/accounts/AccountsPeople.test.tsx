// @vitest-environment happy-dom
// The People table's own controls (search, role, group, column headings, pages, Clear filters) on the real
// Accounts page over the app's own transport; only the node's answers are stood in for.
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { connectAdmin } from "../../production";
import type { NodeInfo, Session } from "../../transport";
import { fakeNode, PRIMARY, typeInto } from "../fakeNode.testkit";
import { AccountsPage } from "./AccountsPage";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const node: NodeInfo = { id: PRIMARY, name: "Primary", state: "online" };
const session = { reachable: true, accounts: true, local: false, signedIn: true, user: "root", role: "admin", apiKey: false } as Session;
const none = { sessions: null, tokensPerDay: null };
interface Person { username: string; role: "user" | "admin"; group: string | null; lastUse: number | null }
// As the node sends them; no column has them in order, and dan has neither a group nor a last use.
const four: Person[] = [
  { username: "eve", role: "admin", group: "ops", lastUse: 1_700_000_300 },
  { username: "dan", role: "user", group: null, lastUse: null },
  { username: "ann", role: "user", group: "lab", lastUse: 1_700_000_100 },
  { username: "bob", role: "admin", group: null, lastUse: 1_700_000_200 },
];
// Three pages of 25: person1 … person60, every tenth one an administrator in the group lab.
const sixty: Person[] = Array.from({ length: 60 }, (_, index) => ({ username: `person${index + 1}`, lastUse: null,
  ...((index + 1) % 10 === 0 ? { role: "admin", group: "lab" } : { role: "user", group: "ops" }) } as Person));
const tenth = ["person10", "person20", "person30", "person40", "person50", "person60"];
const people = (from: number, to: number) => Array.from({ length: to - from + 1 }, (_, index) => `person${from + index}`);

let host: HTMLDivElement;
let root: Root;

const find = <E extends HTMLElement = HTMLElement>(id: string) => host.querySelector<E>(`[data-admin-control="accounts-people.${id}"]`);
async function click(id: string): Promise<void> {
  expect(find(id), `control ${id}`).not.toBeNull();
  await act(async () => find(id)!.click());
}
async function choose(id: string, label: string): Promise<void> {
  const select = find<HTMLSelectElement>(id)!;
  const option = [...select.options].filter(item => item.textContent === label);
  expect(option, `option ${label}`).toHaveLength(1);
  await act(async () => {
    select.value = option[0].value;
    select.dispatchEvent(new Event("change", { bubbles: true }));
  });
}
const search = (text: string) => typeInto(find<HTMLInputElement>("filter")!, text);
const names = () => [...host.querySelectorAll("[data-person]")].map(row => row.getAttribute("data-person"));
const count = () => find("count")!.textContent;
const pageShown = () => find("pager")?.querySelector("span")?.textContent ?? null;
const headings = () => [...host.querySelectorAll(".admin-people-table th[aria-sort]")].map(cell => cell.getAttribute("aria-sort"));
const chosen = () => [find<HTMLInputElement>("filter")!.value, ...["filter-role", "filter-group"].map(id =>
  find<HTMLSelectElement>(id)!.selectedOptions[0].textContent)];

async function show(list: Person[]): Promise<void> {
  const groups = ["lab", "ops"].map(name => ({ name, ...none, members: list.filter(p => p.group === name).map(p => p.username) }));
  const fake = fakeNode({
    risks: { "node.user.list": "read", "node.user.invites": "read", "node.group.list": "read" },
    read(action) {
      if (action === "node.user.list") return { removed: [], keys: [], fleetLimits: none,
        users: list.map(p => ({ ...p, created: 1_700_000_000, limits: none, effectiveLimits: none })) };
      if (action === "node.user.invites") return { invites: [] };
      if (action === "node.group.list") return { groups, fleet: none };
      return undefined;
    },
    act: () => { throw new Error("a table control changes nothing on the node"); },
  });
  const transport = await connectAdmin(fake.send, true);
  await act(async () => root.render(<AccountsPage node={node} session={session} transport={transport} openJob={() => {}} />));
  await vi.waitFor(async () => { await act(async () => {}); expect(names()).not.toHaveLength(0); });
}

beforeEach(() => {
  host = document.body.appendChild(document.createElement("div"));
  root = createRoot(host);
});
afterEach(async () => {
  await act(async () => root.unmount());
  host.remove();
});

describe("the People table's controls", () => {
  it.each([
    ["name", ["ann", "bob", "dan", "eve"], ["eve", "dan", "bob", "ann"]],
    ["role", ["eve", "bob", "dan", "ann"], ["dan", "ann", "eve", "bob"]],
    ["group", ["dan", "bob", "ann", "eve"], ["eve", "ann", "dan", "bob"]],
    ["lastUse", ["ann", "bob", "eve", "dan"], ["eve", "bob", "ann", "dan"]], // never used stays last both ways
  ])("sorts by the %s heading, up on the first click and down on the second", async (column, up, down) => {
    await show(four);
    const marked = (value: string) => ["name", "role", "group", "lastUse"].map(name => name === column ? value : "none");
    expect(names()).toEqual(["eve", "dan", "ann", "bob"]);
    expect(headings()).toEqual(marked("none"));
    await click(`sort.${column}`);
    expect(names()).toEqual(up);
    expect(headings()).toEqual(marked("ascending"));
    await click(`sort.${column}`);
    expect(names()).toEqual(down);
    expect(headings()).toEqual(marked("descending"));
  });

  it.each([["AN", ["dan", "ann"]], [" admin ", ["eve", "bob"]], ["lab", ["ann"]]])(
    "finds people by %j in the name, the role or the group", async (text, found) => {
      await show(four);
      await search(text);
      expect(names()).toEqual(found);
      expect(count()).toBe(`Showing ${found.length} of 4 people`);
    });

  it("keeps the role and the group that are chosen, together with the search", async () => {
    await show(four);
    await choose("filter-role", "admin");
    expect(names()).toEqual(["eve", "bob"]);
    await choose("filter-role", "user");
    expect(names()).toEqual(["dan", "ann"]);
    await choose("filter-group", "lab");
    expect(names()).toEqual(["ann"]);
    await choose("filter-group", "No group");
    expect(names()).toEqual(["dan"]);
    await choose("filter-role", "All roles");
    expect(names()).toEqual(["dan", "bob"]);
    await search("b");
    expect(names()).toEqual(["bob"]);
    await choose("filter-group", "All groups");
    expect(names()).toEqual(["ann", "bob"]); // lab and bob
  });

  it("puts every filter back with Clear filters, above the table and where nobody is left", async () => {
    await show(four);
    expect(find("clear-filters")).toBeNull();
    for (const narrow of [() => search("ann"), () => choose("filter-role", "user"), () => choose("filter-group", "lab")]) {
      await narrow();
      await click("clear-filters");
      expect(names()).toHaveLength(4);
      expect(chosen()).toEqual(["", "All roles", "All groups"]);
      expect(find("clear-filters")).toBeNull();
    }
    await search("ann");
    await choose("filter-role", "admin");
    await choose("filter-group", "ops");
    expect(host.querySelector(".admin-people-table")).toBeNull();
    expect(count()).toBe("0 of 4 people");
    expect(host.textContent).toContain("No people match the current filter.");
    await click("empty-clear-filters");
    expect(names()).toHaveLength(4);
    expect(chosen()).toEqual(["", "All roles", "All groups"]);
  });

  it("goes through the pages and back", async () => {
    await show(sixty);
    expect([names(), pageShown(), count()]).toEqual([people(1, 25), "Page 1 of 3", "Showing 1–25 of 60 people"]);
    await click("next-page");
    expect([names(), pageShown(), count()]).toEqual([people(26, 50), "Page 2 of 3", "Showing 26–50 of 60 people"]);
    await click("next-page");
    expect([names(), pageShown(), count()]).toEqual([people(51, 60), "Page 3 of 3", "Showing 51–60 of 60 people"]);
    await click("prev-page");
    expect([names(), pageShown()]).toEqual([people(26, 50), "Page 2 of 3"]);
  });

  it.each([
    ["a sort by name", () => click("sort.name"), people(1, 25)], ["a sort by role", () => click("sort.role"), null],
    ["a sort by group", () => click("sort.group"), null], ["a sort by last use", () => click("sort.lastUse"), people(1, 25)],
    ["a search", () => search("person"), people(1, 25)],
    ["a role", () => choose("filter-role", "user"), null], ["a group", () => choose("filter-group", "ops"), null],
  ])("starts at the first page again after %s", async (_, change, first) => {
    await show(sixty);
    await click("next-page");
    await change();
    expect(pageShown()).toMatch(/^Page 1 of /);
    if (first) expect(names()).toEqual(first);
  });

  it("starts at the first page again after Clear filters, and shows no pager for one page", async () => {
    await show(sixty);
    await search("ops");
    await click("next-page");
    await click("clear-filters");
    expect(pageShown()).toBe("Page 1 of 3");
    await choose("filter-role", "admin");
    expect(names()).toEqual(tenth);
    expect(pageShown()).toBeNull();
  });
});
