// @vitest-environment happy-dom
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it } from "vitest";
import type { Session } from "../../transport";
import { DashboardPage } from "./DashboardPage";
import { mockFleet } from "./mockFleet";

const admin: Session = {
  reachable: true, accounts: true, local: false,
  signedIn: true, user: "sample-account", role: "admin", apiKey: false,
};

let host: HTMLDivElement;
let root: Root;

beforeEach(() => {
  (globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true;
  host = document.createElement("div");
  document.body.appendChild(host);
  root = createRoot(host);
});

afterEach(async () => {
  await act(async () => { root.unmount(); });
  host.remove();
  (globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = false;
});

/** Picks an option the way a person does: the page only hears the select's own change event. */
async function pick(control: string, value: string) {
  const select = host.querySelector<HTMLSelectElement>(`select[data-ask-id="${control}"]`)!;
  await act(async () => {
    select.value = value;
    select.dispatchEvent(new Event("change", { bubbles: true }));
  });
  expect(host.querySelector<HTMLSelectElement>(`select[data-ask-id="${control}"]`)!.value).toBe(value);
}

/** Every chart on the page as [label with its latest value, number of plotted points]. */
function charts() {
  return [...host.querySelectorAll("svg.admin-sparkline")].map(svg => [
    svg.getAttribute("aria-label"),
    svg.querySelector("polyline")?.getAttribute("points")?.split(" ").length,
  ]);
}

it("picking another metric and period re-plots the fleet chart and every node's chart", async () => {
  const { transport, readCalls } = mockFleet(3);
  await act(async () => {
    root.render(<DashboardPage node={transport.nodes[0]} session={admin} transport={transport}
      openJob={() => {}} openArea={() => {}} />);
  });
  expect(charts()).toEqual([
    ["Primary Sessions chart: 2", 8],
    ["Node 01 Sessions chart: 3", 8],
    ["Node 02 Sessions chart: 4", 8],
    ["Fleet Sessions over 24h: 9", 8],
  ]);

  // The metric alone: same samples, other reading; nothing is fetched again.
  const beforeMetric = readCalls.length;
  await pick("dashboard.metric", "watts");
  expect(readCalls.length).toBe(beforeMetric);
  expect(charts()).toEqual([
    ["Primary Watts chart: 83", 8],
    ["Node 01 Watts chart: 87", 8],
    ["Node 02 Watts chart: 91", 8],
    ["Fleet Watts over 24h: 261", 8],
  ]);

  // The period: each node is asked for the longer history, and all charts plot its 24 samples.
  const beforePeriod = readCalls.length;
  await pick("dashboard.period", "30d");
  expect(readCalls.slice(beforePeriod)).toEqual(transport.nodes.map(node => (
    { node: node.id, action: "metrics.history", args: { node: node.id, period: "30d" } })));
  expect(charts()).toEqual([
    ["Primary Watts chart: 59", 24],
    ["Node 01 Watts chart: 63", 24],
    ["Node 02 Watts chart: 67", 24],
    ["Fleet Watts over 30d: 189", 24],
  ]);
});

/** Types into the toolbar's search box: the page only hears the input's own event. */
async function typeSearch(value: string) {
  const input = host.querySelector<HTMLInputElement>('input[data-ask-id="dashboard.search"]')!;
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(input, value);
    input.dispatchEvent(new Event("input", { bubbles: true }));
  });
  expect(host.querySelector<HTMLInputElement>('input[data-ask-id="dashboard.search"]')!.value).toBe(value);
}

/** Clicks a toolbar, header or pager button. */
async function press(control: string) {
  const button = host.querySelector<HTMLButtonElement>(`button[data-admin-control="${control}"]`)!;
  await act(async () => { button.click(); });
}

/** The fleet table's nodes, in the order the page painted them. */
function rowNames() {
  return [...host.querySelectorAll("tr[data-node]")].map(row => row.getAttribute("data-node"));
}

function countText() {
  return host.querySelector('[data-admin-control="dashboard.count"]')?.textContent?.trim();
}

/** What the state filter, the tag filter and the search box show. */
function filterValues() {
  return ["dashboard.filter-state", "dashboard.filter-tag", "dashboard.search"].map(id =>
    host.querySelector<HTMLSelectElement | HTMLInputElement>(`[data-ask-id="${id}"]`)!.value);
}

async function openDashboard(transport: ReturnType<typeof mockFleet>["transport"]) {
  await act(async () => {
    root.render(<DashboardPage node={transport.nodes[0]} session={admin} transport={transport}
      openJob={() => {}} openArea={() => {}} />);
  });
}

it("the fleet table shows the nodes the filters and the search leave, in the order the headers sort them", async () => {
  const { transport } = mockFleet(3, {
    overrides: {
      0: { tags: ["core", "lab"], sessions: 5, temperatureC: 49, problems: [] },
      1: { tags: ["core"], sessions: 1, temperatureC: 50, problems: [{ kind: "low-disk" }] },
      2: { tags: ["lab"], state: "offline", up: false, serverUp: false },
    },
  });
  await openDashboard(transport);
  // Three nodes open as cards.
  const table = [...host.querySelectorAll("button")].find(button => button.textContent === "Table")!;
  await act(async () => { table.click(); });
  const all = ["primary", "node-01", "node-02"];
  expect(rowNames()).toEqual(all);
  expect(countText()).toBe("Showing 3 of 3 nodes");

  await pick("dashboard.filter-state", "offline");
  expect(rowNames()).toEqual(["node-02"]);
  expect(countText()).toBe("Showing 1 of 3 nodes");
  await pick("dashboard.filter-state", "problems");
  expect(rowNames()).toEqual(["node-01", "node-02"]);
  await pick("dashboard.filter-state", "online");
  expect(rowNames()).toEqual(["primary", "node-01"]);

  // The filters and the search narrow together.
  await pick("dashboard.filter-tag", "lab");
  expect(rowNames()).toEqual(["primary"]);
  await pick("dashboard.filter-tag", "core");
  expect(rowNames()).toEqual(["primary", "node-01"]);
  await typeSearch("node-01");
  expect(rowNames()).toEqual(["node-01"]);
  expect(filterValues()).toEqual(["online", "core", "node-01"]);

  // Clear filters in the toolbar takes all three away.
  await press("dashboard.clear-filters");
  expect(filterValues()).toEqual(["all", "", ""]);
  expect(rowNames()).toEqual(all);
  expect(countText()).toBe("Showing 3 of 3 nodes");

  // So does the button on the empty result.
  await pick("dashboard.filter-state", "online");
  await pick("dashboard.filter-tag", "lab");
  await typeSearch("no-such-node");
  expect(rowNames()).toEqual([]);
  expect(countText()).toBe("Showing 0 of 3 nodes");
  await press("dashboard.empty-clear-filters");
  expect(filterValues()).toEqual(["all", "", ""]);
  expect(rowNames()).toEqual(all);

  // A header sorts upwards first and downwards on the second press; a node without a reading stays last.
  await press("dashboard.sort.temperature");
  expect(rowNames()).toEqual(["primary", "node-01", "node-02"]);
  await press("dashboard.sort.temperature");
  expect(rowNames()).toEqual(["node-01", "primary", "node-02"]);
  await press("dashboard.sort.name");
  expect(rowNames()).toEqual(["node-01", "node-02", "primary"]);
  await press("dashboard.sort.sessions");
  expect(rowNames()).toEqual(["node-01", "primary", "node-02"]);
});

it("every sortable header of the fleet table orders the rows by its own column, both ways", async () => {
  // Each column puts the six nodes in an order no other column gives. Nodes 1 and 4 cannot be reached and have no readings.
  const { transport } = mockFleet(6, {
    overrides: {
      0: { model: "model-c", usedGb: 64, version: "0.9.10", backupWhen: "2026-12-03", sessions: 3, temperatureC: 60 },
      1: { state: "offline" },
      2: { model: "model-d", usedGb: 100, version: "0.9.9", backupWhen: "2026-12-01", up: false, temperatureC: 50 },
      3: { model: "model-a", usedGb: 90, version: "0.9.11", backupWhen: "2026-12-02", sessions: 0, temperatureC: null },
      4: { state: "offline" },
      5: { model: "model-b", usedGb: 9, version: "0.9.2", backupWhen: "2026-12-04", sessions: 1, temperatureC: 55 },
    },
  });
  await openDashboard(transport);
  const table = [...host.querySelectorAll("button")].find(button => button.textContent === "Table")!;
  await act(async () => { table.click(); });
  const ids = transport.nodes.map(node => node.id);
  expect(rowNames()).toEqual(ids);

  const orders: Record<string, [up: number[], down: number[]]> = {
    name: [[1, 2, 3, 4, 5, 0], [0, 5, 4, 3, 2, 1]],
    state: [[1, 2, 4, 0, 3, 5], [0, 3, 5, 1, 2, 4]],
    model: [[1, 4, 3, 5, 0, 2], [2, 0, 5, 3, 1, 4]],
    sessions: [[3, 5, 0, 1, 2, 4], [0, 5, 3, 1, 2, 4]],
    memory: [[5, 0, 3, 2, 1, 4], [2, 3, 0, 5, 1, 4]],
    temperature: [[2, 5, 0, 1, 3, 4], [0, 5, 2, 1, 3, 4]],
    version: [[1, 4, 5, 2, 0, 3], [3, 0, 2, 5, 1, 4]],
    backup: [[1, 4, 2, 3, 0, 5], [5, 0, 3, 2, 1, 4]],
  };
  const headers = [...host.querySelectorAll('[data-admin-control^="dashboard.sort."]')]
    .map(header => header.getAttribute("data-admin-control")!.slice("dashboard.sort.".length));
  expect(headers).toEqual(Object.keys(orders));
  for (const [column, [up, down]] of Object.entries(orders)) {
    await press(`dashboard.sort.${column}`);
    expect(rowNames(), `${column}, first press`).toEqual(up.map(index => ids[index]));
    await press(`dashboard.sort.${column}`);
    expect(rowNames(), `${column}, second press`).toEqual(down.map(index => ids[index]));
  }
});

it("the pager turns the fleet table, and a filter, a search or a sort goes back to the first page", async () => {
  const { transport } = mockFleet(55);
  await openDashboard(transport);
  const ids = transport.nodes.map(node => node.id);
  const onFirst = (nodes: string[], count: string) => {
    expect(countText()).toBe(count);
    expect(rowNames()).toEqual(nodes);
  };
  const toSecond = async (nodes: string[], count: string) => {
    await press("dashboard.next-page");
    expect(countText()).toBe(count);
    expect(rowNames()).toEqual(nodes);
  };
  onFirst(ids.slice(0, 50), "Showing 1–50 of 55 nodes");
  await toSecond(ids.slice(50), "Showing 51–55 of 55 nodes");
  await press("dashboard.prev-page");
  onFirst(ids.slice(0, 50), "Showing 1–50 of 55 nodes");

  await toSecond(ids.slice(50), "Showing 51–55 of 55 nodes");
  await pick("dashboard.filter-state", "online");
  onFirst(ids.slice(0, 50), "Showing 1–50 of 55 nodes");

  await toSecond(ids.slice(50), "Showing 51–55 of 55 nodes");
  await typeSearch("node-");
  onFirst(ids.slice(1, 51), "Showing 1–50 of 54 matching nodes (55 total)");

  await toSecond(ids.slice(51), "Showing 51–54 of 54 matching nodes (55 total)");
  await press("dashboard.clear-filters");
  onFirst(ids.slice(0, 50), "Showing 1–50 of 55 nodes");

  await toSecond(ids.slice(50), "Showing 51–55 of 55 nodes");
  await press("dashboard.sort.name");
  onFirst(ids.slice(1, 51), "Showing 1–50 of 55 nodes");
});

it("the pager under the fleet table turns the page too, and a tag with two pages of nodes starts at its first", async () => {
  // Eight nodes carry one tag, the other 52 another.
  const { transport } = mockFleet(60, {
    overrides: Object.fromEntries(Array.from({ length: 60 }, (_, index) => [index, { tags: [index < 8 ? "lab" : "batch"] }])),
  });
  await openDashboard(transport);
  const ids = transport.nodes.map(node => node.id);
  const shows = (nodes: string[], count: string) => {
    expect(countText()).toBe(count);
    expect(rowNames()).toEqual(nodes);
  };
  shows(ids.slice(0, 50), "Showing 1–50 of 60 nodes");
  await press("dashboard-bottom.next-page");
  shows(ids.slice(50), "Showing 51–60 of 60 nodes");
  await press("dashboard-bottom.prev-page");
  shows(ids.slice(0, 50), "Showing 1–50 of 60 nodes");

  await press("dashboard-bottom.next-page");
  shows(ids.slice(50), "Showing 51–60 of 60 nodes");
  await pick("dashboard.filter-tag", "batch");
  shows(ids.slice(8, 58), "Showing 1–50 of 52 matching nodes (60 total)");
  await press("dashboard-bottom.next-page");
  shows(ids.slice(58), "Showing 51–52 of 52 matching nodes (60 total)");

  // One page of nodes needs no pager.
  await pick("dashboard.filter-tag", "lab");
  shows(ids.slice(0, 8), "Showing 8 of 60 nodes");
  expect(host.querySelector('[data-admin-control="dashboard-bottom.pager"]')).toBeNull();
});

it("Run sends one fleet.run for exactly the ticked nodes, or for the tag, once the dialog is confirmed", async () => {
  const { transport, calls } = mockFleet(4, {
    overrides: { 1: { tags: ["core"] }, 2: { tags: ["interactive"] }, 3: { tags: ["interactive"] } },
  });
  await openDashboard(transport);
  const table = [...host.querySelectorAll("button")].find(button => button.textContent === "Table")!;
  await act(async () => { table.click(); });

  const box = (id: string) => host.querySelector<HTMLInputElement>(`tr[data-node="${id}"] input[type="checkbox"]`)!;
  const tick = async (id: string) => { await act(async () => { box(id).click(); }); };
  const ticked = () => rowNames().filter(id => box(id!).checked);
  const bar = () => host.querySelector('[data-admin-control="dashboard.bulk"]')!;
  const summary = () => bar().querySelector('[role="status"]')?.textContent;
  const barButton = (text: string) => [...bar().querySelectorAll("button")].find(button => button.textContent === text);
  const clickBar = async (text: string) => { await act(async () => { barButton(text)!.click(); }); };
  const dialog = () => host.querySelector("dialog.admin-dialog");
  const confirm = async () => {
    await act(async () => { dialog()!.querySelector<HTMLButtonElement>(".primary")!.click(); });
    expect(dialog()).toBeNull();
  };
  const log = () => transport.jobs("primary").at(-1)?.log;

  // Nothing ticked and no tag: there is nothing to run on.
  expect(summary()).toBeUndefined();
  expect(bar().querySelectorAll("button")).toHaveLength(0);

  // Each box ticks its own row, and a second click takes it back.
  await tick("node-01");
  await tick("node-02");
  await tick("node-03");
  expect(ticked()).toEqual(["node-01", "node-02", "node-03"]);
  await tick("node-02");
  expect(ticked()).toEqual(["node-01", "node-03"]);
  expect(summary()).toBe("2 of 4 fleet nodes selected");

  // Run only asks: nothing reaches the fleet before the dialog's own button, and Cancel sends nothing.
  await pick("fleet.run.action", "host.check");
  await clickBar("Run on 2 selected nodes");
  expect(dialog()!.textContent).toContain("Run host.check across selected nodes as one job with one line per node.");
  expect(calls).toEqual([]);
  const cancel = [...dialog()!.querySelectorAll("button")].find(button => button.textContent === "Cancel")!;
  await act(async () => { cancel.click(); });
  expect(dialog()).toBeNull();
  expect(calls).toEqual([]);

  await clickBar("Run on 2 selected nodes");
  await confirm();
  expect(calls.splice(0)).toEqual([{ primary: "primary", node: "primary", action: "fleet.run",
    inputs: { action: "host.check", inputs: {}, nodes: ["node-01", "node-03"] } }]);
  expect(log()).toEqual(["Node 01: host.check ok", "Node 03: host.check ok"]);

  // A ticked node the filter hides is left out of the run.
  await pick("dashboard.filter-tag", "interactive");
  expect(summary()).toBe("1 of 2 matching nodes selected (1 outside filter excluded)");
  await pick("fleet.run.action", "status");
  await clickBar("Run on 1 selected matching node");
  await confirm();
  expect(calls.splice(0)).toEqual([{ primary: "primary", node: "primary", action: "fleet.run",
    inputs: { action: "status", inputs: {}, nodes: ["node-03"] } }]);

  // Run on tag sends the tag itself, whatever is ticked.
  await pick("fleet.run.action", "host.check");
  await clickBar("Run on tag interactive");
  expect(dialog()!.textContent).toContain("Run host.check across interactive as one job with one line per node.");
  expect(calls).toEqual([]);
  await confirm();
  expect(calls.splice(0)).toEqual([{ primary: "primary", node: "primary", action: "fleet.run",
    inputs: { action: "host.check", inputs: {}, tag: "interactive" } }]);
  expect(log()).toEqual(["Node 02: host.check ok", "Node 03: host.check ok"]);

  // The header's box ticks and unticks the rows on show; Clear selection drops the rest.
  const header = () => host.querySelector<HTMLInputElement>('[data-admin-control="dashboard.select-visible"]')!;
  expect(header().checked).toBe(false);
  await act(async () => { header().click(); });
  expect(ticked()).toEqual(["node-02", "node-03"]);
  expect(header().checked).toBe(true);
  await act(async () => { header().click(); });
  expect(ticked()).toEqual([]);
  await pick("dashboard.filter-tag", "");
  expect(ticked()).toEqual(["node-01"]);
  await press("dashboard.clear-selection");
  expect(ticked()).toEqual([]);
  expect(summary()).toBeUndefined();
  expect(calls).toEqual([]);
});
