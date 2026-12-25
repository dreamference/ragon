// @vitest-environment happy-dom
// N5: Ctrl+K and Cmd+K on the window open the mounted palette; other combinations do not.
import { act, createElement as h } from "react";
import { createRoot } from "react-dom/client";
import { describe, expect, it } from "vitest";
import { mockPrimary } from "../transport";
import { CommandPalette } from "./Palette";
import { commandsFor } from "./commands";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

describe("N5 palette shortcut on a mounted page", () => {
  it("opens on Ctrl+K and on Meta+K, not on plain K or Ctrl+Shift+K", async () => {
    const transport = mockPrimary();
    const catalogue = transport.catalogue(transport.nodes[0].id);
    const visibleAreas = [...new Set(commandsFor(catalogue).map(command => command.area))];
    const host = document.body.appendChild(document.createElement("div"));
    const root = createRoot(host);
    await act(async () => { root.render(h(CommandPalette, { catalogue, visibleAreas, choose: () => {} })); });
    const isOpen = () => !!document.querySelector("dialog.admin-palette[open]");
    const press = async (init: KeyboardEventInit) => { await act(async () => { window.dispatchEvent(new KeyboardEvent("keydown", { bubbles: true, cancelable: true, ...init })); }); };
    await press({ key: "k" });
    await press({ key: "K", ctrlKey: true, shiftKey: true });
    expect(isOpen()).toBe(false);
    await press({ key: "k", ctrlKey: true });
    expect(isOpen()).toBe(true);
    await press({ key: "k", ctrlKey: true });
    expect(isOpen()).toBe(false);
    await press({ key: "k", metaKey: true });
    expect(isOpen()).toBe(true);
  });
});
