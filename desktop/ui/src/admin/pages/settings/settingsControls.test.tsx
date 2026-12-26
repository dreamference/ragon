// @vitest-environment happy-dom
// The Settings page's own controls (group, search, switches, Save, Cancel, Reload) over the app's own
// transport to a stand-in node that keeps the settings, so a save shows only when the node took it.
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { connectAdmin } from "../../production";
import { fakeNode, PRIMARY, typeInto } from "../fakeNode.testkit";
import type { SettingField } from "./model";
import { SettingsPage } from "./SettingsPage";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const field = (name: string, value: number | boolean, help: string, restart: boolean): SettingField =>
  ({ name, value, default: value, help, restart, kind: typeof value === "boolean" ? "bool" : "int:1..64" });

let host: HTMLDivElement;
let root: Root;
let stored: Record<string, SettingField[]>;
let unreadable: boolean;
let refuses: false | "refused" | "greyed";
let node: ReturnType<typeof fakeNode>;

const find = <E extends HTMLElement = HTMLElement>(id: string) => host.querySelector<E>(`[data-admin-control="${id}"]`);
const input = (name: string) => host.querySelector<HTMLInputElement>(`input[data-admin-control$="-${name}"]`)!;
const settle = () => act(async () => { for (let i = 0; i < 40; i += 1) await Promise.resolve(); });
async function click(element: HTMLElement | null): Promise<void> {
  expect(element).not.toBeNull();
  await act(async () => element!.click());
  await settle();
}
async function choose(group: string): Promise<void> {
  const select = find<HTMLSelectElement>("settings.group")!;
  const option = [...select.options].find(item => item.textContent === group)!;
  await act(async () => {
    select.value = option.value;
    select.dispatchEvent(new Event("change", { bubbles: true }));
  });
  await settle();
}
const names = () => [...host.querySelectorAll(".admin-field label")].map(label => label.textContent);
const said = () => [...host.querySelectorAll("[role=status]")].map(item => item.textContent);
const enabled = (id: string) => !find<HTMLButtonElement>(id)!.disabled;
const saves = () => node.received.map(request => request.inputs);

beforeEach(async () => {
  unreadable = false;
  refuses = false;
  stored = {
    server: [field("sessions", 8, "How many answers run at once.", true), field("prefix_cache", true, "Keeps shared beginnings.", true),
      field("quiet", false, "Writes fewer log lines.", false)],
    web: [field("signups", false, "Lets people register.", false)],
    nightShift: [], indexes: [], sidecars: [],
  };
  node = fakeNode({
    risks: { "settings.get": "read", "settings.set": "change" },
    read(action, inputs) {
      return action === "settings.get" && !unreadable
        ? { fields: stored[String(inputs.section)], raw: `[${String(inputs.section)}]`, note: "" } : undefined;
    },
    act(_, inputs) {
      if (refuses === "greyed") return { ok: false, greyed: true, reason: "not here", summary: "not here" };
      if (refuses) return { ok: false, summary: "refused" };
      const values = inputs.values as Record<string, number | boolean>;
      const section = String(inputs.section);
      const restart = stored[section].some(item => item.name in values && item.restart);
      stored[section] = stored[section].map(item => item.name in values ? { ...item, value: values[item.name] } : item);
      return { summary: restart ? "Saved. Restart the server to use it." : "Saved." };
    },
  });
  const transport = await connectAdmin(node.send, true);
  host = document.body.appendChild(document.createElement("div"));
  root = createRoot(host);
  await act(async () => root.render(<SettingsPage node={PRIMARY} transport={transport} editable />));
  await vi.waitFor(async () => { await settle(); expect(names()).toHaveLength(3); });
});
afterEach(async () => {
  await act(async () => root.unmount());
  host.remove();
});

describe("the Settings page's controls", () => {
  it("shows only the chosen group's settings, and says when a group has none", async () => {
    expect(names()).toEqual(["sessions", "prefix_cache", "quiet"]);
    await choose("Web");
    expect(names()).toEqual(["signups"]);
    expect(host.querySelector("textarea")!.value).toBe("[web]");
    await choose("Night Shift");
    expect(names()).toEqual([]);
    expect(host.textContent).toContain("This section has no settings yet.");
    await choose("Server");
    expect(names()).toEqual(["sessions", "prefix_cache", "quiet"]);
  });

  it("lists the settings whose name or help holds the words, and says when none does", async () => {
    const search = find<HTMLInputElement>("settings.search")!;
    await typeInto(search, " PREFIX ");
    expect(names()).toEqual(["prefix_cache"]);
    await typeInto(search, "log lines");
    expect(names()).toEqual(["quiet"]);
    await typeInto(search, "no such setting");
    expect(names()).toEqual([]);
    expect(host.textContent).toContain("No settings match your search.");
    await typeInto(search, "");
    expect(names()).toHaveLength(3);
  });

  it("sends a switch that was turned, and only that, and shows the node's new value", async () => {
    expect(input("prefix_cache").checked).toBe(true);
    expect(enabled("settings.save")).toBe(false);
    await click(input("prefix_cache"));
    expect(input("prefix_cache").checked).toBe(false);
    expect(saves()).toEqual([]); // nothing is sent before Save
    await click(find("settings.save"));
    expect(saves()).toEqual([{ section: "server", values: { prefix_cache: false } }]);
    expect(stored.server[1].value).toBe(false);
    expect(input("prefix_cache").checked).toBe(false);
    expect(enabled("settings.save")).toBe(false);

    await click(input("quiet"));
    await click(input("quiet")); // turned back: no change to send
    expect(enabled("settings.save")).toBe(false);
  });

  it("marks the settings that need a restart, and passes on what the node says after a save", async () => {
    const marked = () => [...host.querySelectorAll(".admin-restart")].map(note => note.closest(".admin-field")!.querySelector("label")!.textContent);
    expect(marked()).toEqual(["sessions", "prefix_cache"]);
    expect(host.querySelector(".admin-restart")!.textContent).toBe("Needs a restart");
    await typeInto(input("sessions"), "12");
    await click(find("settings.save"));
    expect(saves()).toEqual([{ section: "server", values: { sessions: 12 } }]);
    expect(said()).toEqual(["Saved. Restart the server to use it."]);
    expect(input("sessions").value).toBe("12");

    await click(input("quiet"));
    expect(said()).toEqual([]); // the last save's note does not stand beside a new change
    await click(find("settings.save"));
    expect(said()).toEqual(["Saved."]);
  });

  it.each(["refused", "greyed"] as const)("keeps the change and says so when the node answers %s", async how => {
    refuses = how;
    await click(input("quiet"));
    await click(find("settings.save"));
    expect(said()).toEqual(["The settings could not be loaded or saved."]);
    expect(input("quiet").checked).toBe(true);
    expect(enabled("settings.save")).toBe(true);
    expect(stored.server[2].value).toBe(false);
  });

  it("puts the node's values back on Cancel and sends nothing", async () => {
    expect(enabled("settings.cancel")).toBe(false);
    await typeInto(input("sessions"), "99"); // outside 1 to 64: it cannot be saved, only dropped
    await click(input("quiet"));
    expect(enabled("settings.save")).toBe(false);
    await click(find("settings.cancel"));
    expect(input("sessions").value).toBe("8");
    expect(input("quiet").checked).toBe(false);
    expect(enabled("settings.cancel")).toBe(false);
    expect(saves()).toEqual([]);
  });

  it("reads the settings again with Reload after a save that could not be read back", async () => {
    await click(input("quiet"));
    unreadable = true;
    await click(find("settings.save"));
    expect(said()).toEqual(["Settings saved. The displayed configuration could not be refreshed."]);
    expect(input("quiet").checked).toBe(false); // the old value: the new one was not read
    expect(find("settings.save")).toBeNull(); // nothing to save on top of old values

    unreadable = false;
    stored.server[0] = { ...stored.server[0], value: 16 };
    await click(find("settings.reload.server"));
    expect(input("quiet").checked).toBe(true);
    expect(input("sessions").value).toBe("16");
    expect(find("settings.reload.server")).toBeNull();
    await click(input("quiet"));
    expect(enabled("settings.save")).toBe(true);
  });
});
