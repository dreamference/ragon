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
