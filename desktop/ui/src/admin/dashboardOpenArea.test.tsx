// @vitest-environment happy-dom
// The Dashboard's "Open area" buttons pressed inside the real Admin shell: each one must bring up the
// area and the node it names, not only call a handler (test-gap #3485).
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { Action, AdminTransport, Session } from "./transport";
import { AdminShell } from "./AdminShell";
import { areas, en, type Area } from "./english";
import { dashboardText } from "./pages/dashboard/dashboardText";
import { mockFleet } from "./pages/dashboard/mockFleet";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const admin: Session = {
  reachable: true, accounts: true, local: false, signedIn: true, user: "sample-account", role: "admin", apiKey: false,
};

let host: HTMLElement;
let root: Root;

const settle = () => act(async () => { await new Promise(resolve => setTimeout(resolve, 20)); });
const currentNode = () => host.querySelector<HTMLSelectElement>('[data-admin-control="target-node"]')!.value;
const heading = () => host.querySelector("main h1")?.textContent;

async function openDashboard(answering: (fleet: AdminTransport) => AdminTransport = fleet => fleet) {
  const { transport } = mockFleet(3, {
    overrides: {
      1: { problems: [{ kind: "disk-full", freeGb: 3 }] },
      2: { state: "offline", up: false },
    },
  });
  await act(async () => root.render(<AdminShell session={admin} transport={answering(transport)} modes={null} />));
  await settle();
  expect(heading()).toBe(en.fleetOverview);
  expect(currentNode()).toBe("primary");
}

async function press(scope: string, label: string) {
  const within = host.querySelector(scope);
  expect(within, scope).not.toBeNull();
  const button = [...within!.querySelectorAll("button")].find(item => item.textContent === label);
  expect(button, `${label} in ${scope}`).toBeDefined();
  await act(async () => button!.click());
  await settle();
}

function expectShown(area: Area, node: string, nodeName: string) {
  expect(currentNode()).toBe(node);
  expect(heading()).toBe(en.page(areas[area], nodeName));
  expect(host.querySelector(".admin-dashboard")).toBeNull();
}

beforeEach(() => {
  window.history.replaceState(null, "", "/");
  host = document.body.appendChild(document.createElement("div"));
  root = createRoot(host);
});

afterEach(async () => {
  await act(async () => root.unmount());
  host.remove();
  vi.restoreAllMocks();
  window.history.replaceState(null, "", "/");
});

describe("Dashboard Open area buttons", () => {
  it("opens a problem's own area on the node that has it", async () => {
    await openDashboard();
    await press('[data-problem-kind="disk-full"]', "Open Storage");
    expectShown("storage", "node-01", "Node 01");
  });

  it.fails("disk_warning_opens_storage_for_the_warned_volume: Storage shows the system disk beside home (#6561)", async () => {
    const kinds = { models: 1, caches: 1, logs: 1, indexes: 1, sessions: 1 };
    // The page of a node that lists `storage.usage`, with the answer of one whose home is its own volume.
    const usage: Action = { id: "storage.usage", area: "storage", label: "Disk use by kind", risk: "read",
      inputs: {}, effect: () => "", command: () => "" };
    await openDashboard(fleet => ({
      ...fleet,
      catalogue: node => [...fleet.catalogue(node), usage],
      run: async (request, token) => request.action === "storage.usage"
        ? { summary: "", fields: { kinds, freeBytes: 900e9, totalBytes: 2000e9, systemFreeBytes: 3e9, systemTotalBytes: 100e9 } }
        : fleet.run(request, token),
    }));
    await press('[data-problem-kind="disk-full"]', "Open Storage");
    expect(host.textContent).toContain("/: 3.0 GB free of 100.0 GB");
    expect(host.querySelector('.admin-storage [role="alert"]')?.textContent).toContain("(/) has only 3.0 GB free");
  });

  it("opens Nodes from a node's short card on a phone", async () => {
    // Only the screen width is stubbed: the short card is the phone's form of the table view.
    vi.spyOn(window, "matchMedia").mockImplementation(query => ({
      matches: query === "not all and (min-width: 700px)", media: query, onchange: null,
      addEventListener() {}, removeEventListener() {}, addListener() {}, removeListener() {},
      dispatchEvent: () => false,
    }) as MediaQueryList);
    await openDashboard();
    await press(".admin-dashboard", dashboardText.tableView);
    await press('[data-node="node-01"]', "Open Nodes");
    expectShown("nodes", "node-01", "Node 01");
  });

  it("opens Nodes from the card of a node that is offline", async () => {
    await openDashboard();
    await press('[data-node="node-02"]', "Open Nodes");
    expectShown("nodes", "node-02", "Node 02");
  });

  it("opens a tile's area on the node in view", async () => {
    await openDashboard();
    const select = host.querySelector<HTMLSelectElement>('[data-admin-control="target-node"]')!;
    await act(async () => {
      select.value = "node-01";
      select.dispatchEvent(new Event("change", { bubbles: true }));
    });
    await settle();
    expect(heading()).toBe(en.fleetOverview);
    await press(".admin-fleet-tiles", "Open Jobs");
    expectShown("jobs", "node-01", "Node 01");
  });
});
