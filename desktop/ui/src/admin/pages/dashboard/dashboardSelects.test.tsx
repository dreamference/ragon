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
