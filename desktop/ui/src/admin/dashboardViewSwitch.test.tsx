// @vitest-environment happy-dom
// The Dashboard's Cards / Table switch pressed inside the real Admin shell: each button must bring up
// its own form of the fleet with every node in it, and take the other form away (test-gap #3482).
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it } from "vitest";
import type { Session } from "./transport";
import { AdminShell } from "./AdminShell";
import { dashboardText } from "./pages/dashboard/dashboardText";
import { mockFleet } from "./pages/dashboard/mockFleet";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const admin: Session = {
  reachable: true, accounts: true, local: false, signedIn: true, user: "sample-account", role: "admin", apiKey: false,
};
const names = ["Node 01", "Node 02"];

let host: HTMLElement;
let root: Root;

const settle = () => act(async () => { await new Promise(resolve => setTimeout(resolve, 20)); });

function switchButton(label: string) {
  const group = host.querySelector(`[role="group"][aria-label="${dashboardText.layoutGroup}"]`);
  const button = [...group?.querySelectorAll("button") ?? []].find(item => item.textContent === label);
  expect(button, label).toBeDefined();
  return button!;
}

async function press(label: string) {
  await act(async () => switchButton(label).click());
  await settle();
}

function expectView(view: "cards" | "table") {
  const cards = host.querySelector(".admin-node-cards");
  const table = host.querySelector(".admin-fleet-table");
  expect(cards !== null, "cards shown").toBe(view === "cards");
  expect(table !== null, "table shown").toBe(view === "table");
  const shown = (cards ?? table)!;
  for (const name of names) expect(shown.textContent).toContain(name);
  if (table) expect(table.querySelectorAll("tbody tr")).toHaveLength(3);
  expect(switchButton(dashboardText.cardsView).getAttribute("aria-pressed")).toBe(String(view === "cards"));
  expect(switchButton(dashboardText.tableView).getAttribute("aria-pressed")).toBe(String(view === "table"));
}

beforeEach(() => {
  window.history.replaceState(null, "", "/");
  host = document.body.appendChild(document.createElement("div"));
  root = createRoot(host);
});

afterEach(async () => {
  await act(async () => root.unmount());
  host.remove();
  window.history.replaceState(null, "", "/");
});

it("changes the fleet from cards to a table and back when the switch is pressed", async () => {
  await act(async () => root.render(<AdminShell session={admin} transport={mockFleet(3).transport} modes={null} />));
  await settle();
  expectView("cards");
  await press(dashboardText.tableView);
  expectView("table");
  await press(dashboardText.cardsView);
  expectView("cards");
});
