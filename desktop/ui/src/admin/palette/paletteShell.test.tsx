// @vitest-environment happy-dom
// The command palette driven inside the real Admin shell: keys and clicks must bring up the page they name, not
// only move a state.
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it } from "vitest";

import { AdminShell } from "../AdminShell";
import { typeInto } from "../pages/fakeNode.testkit";
import { mockFleet } from "../pages/dashboard/mockFleet";
import type { Session } from "../transport";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const admin: Session = { reachable: true, accounts: true, local: false, signedIn: true, user: "sample-account", role: "admin", apiKey: false };

let host: HTMLElement;
let root: Root;

const settle = () => act(async () => { await new Promise(resolve => setTimeout(resolve, 20)); });
const heading = () => host.querySelector("main h1")!.textContent;
const query = () => document.body.querySelector<HTMLInputElement>('[data-admin-control="palette-query"]');
const options = () => [...document.body.querySelectorAll<HTMLElement>("dialog [role=option]")];
const labels = () => options().map(option => option.textContent);
/** The option a screen reader is told about, which must be the one that looks chosen. */
const active = () => {
  const chosen = options().filter(option => option.getAttribute("aria-selected") === "true");
  expect(chosen).toHaveLength(1);
  expect(query()!.getAttribute("aria-activedescendant")).toBe(chosen[0].id);
  return chosen[0].textContent;
};
const opener = () => host.querySelector<HTMLButtonElement>('[data-admin-control="palette-open"]')!;
const open = () => act(async () => { opener().focus(); opener().click(); });
async function key(name: string): Promise<void> {
  await act(async () => { query()!.dispatchEvent(new KeyboardEvent("keydown", { key: name, bubbles: true, cancelable: true })); });
  await settle();
}

beforeEach(async () => {
  window.history.replaceState(null, "", "/");
  host = document.body.appendChild(document.createElement("div"));
  root = createRoot(host);
  const { transport } = mockFleet(1);
  await act(async () => root.render(<AdminShell session={admin} transport={transport} modes={null} />));
  await settle();
  expect(heading()).toBe("Fleet overview");
  await open();
});

afterEach(async () => {
  await act(async () => root.unmount());
  host.remove();
  window.history.replaceState(null, "", "/");
});

describe("the command palette", () => {
  it("opens the page that the arrows reached when Enter is pressed", async () => {
    expect(document.activeElement).toBe(query());
    const all = labels();
    expect(active()).toBe("Go to Dashboard");
    await key("ArrowUp"); // wraps to the last
    expect(active()).toBe(all.at(-1));
    await key("ArrowDown");
    expect(active()).toBe("Go to Dashboard");
    const steps = all.indexOf("Go to Storage");
    expect(steps).toBeGreaterThan(1);
    for (let step = 0; step < steps; step++) await key("ArrowDown");
    expect(active()).toBe("Go to Storage");
    await key("Enter");
    expect(query()).toBeNull();
    expect(heading()).toMatch(/^Storage/);
  });

  it("narrows the list to what is typed, starts again at its top, and Enter opens that", async () => {
    await key("End");
    await typeInto(query()!, "go backups");
    expect(labels()).toEqual(["Go to Backups"]);
    expect(active()).toBe("Go to Backups");
    await key("Enter");
    expect(heading()).toMatch(/^Backups/);
  });

  it("opens nothing on Enter when no command matches", async () => {
    await typeInto(query()!, "zzzz-nothing");
    expect(labels()).toEqual([]);
    expect(document.body.querySelector("dialog")!.textContent).toContain("No command matches.");
    await key("Enter");
    expect(query()).not.toBeNull();
    expect(heading()).toBe("Fleet overview");
  });

  it("opens the page of the command that is clicked", async () => {
    await act(async () => options().find(option => option.textContent === "Go to Jobs")!.click());
    await settle();
    expect(query()).toBeNull();
    expect(heading()).toMatch(/^Jobs/);
  });

  it("puts the focus on the chosen action's own control", async () => {
    await typeInto(query()!, "clean storage");
    expect(active()).toBe("Clean storage · Storage");
    await key("Enter");
    expect(heading()).toMatch(/^Storage/);
    expect(document.activeElement?.closest("[data-admin-action]")?.getAttribute("data-admin-action")).toBe("storage.clean");
  });

  it("goes nowhere on Escape or Close and gives the focus back to its button", async () => {
    await key("ArrowDown");
    await key("Escape");
    expect(query()).toBeNull();
    expect(heading()).toBe("Fleet overview");
    expect(document.activeElement).toBe(opener());
    await open();
    expect(active()).toBe("Go to Dashboard"); // opened anew, not where it was left
    await act(async () => document.body.querySelector<HTMLButtonElement>('[data-admin-control="palette-close"]')!.click());
    expect(query()).toBeNull();
    expect(document.activeElement).toBe(opener());
  });
});
