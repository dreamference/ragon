// @vitest-environment happy-dom
// Unit tests for ChatMenu rendered states, submenus, keyboard navigation, and dismiss handlers.
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { ChatMenu } from "./ChatMenu";
import type { ChatMenuEntry } from "./chatMenuItems";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

let host: HTMLDivElement;
let root: Root;

beforeEach(() => { host = document.body.appendChild(document.createElement("div")); root = createRoot(host); });
afterEach(() => { act(() => root.unmount()); host.remove(); });

function renderMenu(entries: ChatMenuEntry[], keyOf: (action: string) => string = () => "") {
  act(() => root.render(<ChatMenu entries={entries} keyOf={keyOf} />));
}

function trigger(): HTMLButtonElement {
  const btn = host.querySelector<HTMLButtonElement>('button[aria-label="More"]');
  if (!btn) throw new Error("More trigger button not found");
  return btn;
}

function itemByLabel(label: string): HTMLButtonElement {
  const found = Array.from(host.querySelectorAll<HTMLButtonElement>('[role="menuitem"]')).find((b) => b.querySelector("span")?.textContent === label);
  if (!found) throw new Error(`Menu item not found: ${label}`);
  return found;
}

describe("ChatMenu", () => {
  it("toggles open on trigger click, focuses first item, and renders shortcuts, separators, danger, and chevron markers", () => {
    const keyOf = vi.fn((action: string) => (action === "renameChat" ? "F2" : ""));
    renderMenu([
      { id: "rename", label: "Rename", action: "renameChat", run: vi.fn() },
      { id: "pin", label: "Pin", action: "pinChat", run: vi.fn() },
      { id: "copy", label: "Copy", children: [{ id: "copy-link", label: "Copy link", run: vi.fn() }] },
      { id: "delete", label: "Delete", separator: true, danger: true },
    ], keyOf);
    expect(trigger().getAttribute("aria-expanded")).toBe("false");
    expect(trigger().getAttribute("title")).toBe("Chat actions");
    expect(host.querySelector('[role="menu"]')).toBeNull();
    act(() => trigger().click());
    expect(trigger().getAttribute("aria-expanded")).toBe("true");
    expect(host.querySelector('.menu.chat-actions[role="menu"][aria-label="Chat actions"]')).not.toBeNull();
    expect(document.activeElement).toBe(itemByLabel("Rename"));
    expect(keyOf).toHaveBeenCalledWith("renameChat");
    expect(keyOf).toHaveBeenCalledWith("pinChat");
    expect(itemByLabel("Rename").querySelector("kbd")?.textContent).toBe("F2");
    expect(itemByLabel("Pin").querySelector("kbd")).toBeNull();
    expect(itemByLabel("Rename").getAttribute("aria-haspopup")).toBeNull();
    expect(itemByLabel("Copy").getAttribute("aria-haspopup")).toBe("menu");
    expect(itemByLabel("Copy").getAttribute("aria-expanded")).toBe("false");
    expect(itemByLabel("Copy").querySelector("svg")).not.toBeNull();
    expect(host.querySelectorAll('hr.chat-menu-sep[role="separator"]')).toHaveLength(1);
    expect(itemByLabel("Delete").classList.contains("danger-item")).toBe(true);
    act(() => trigger().click());
    expect(host.querySelector('[role="menu"]')).toBeNull();
  });

  it("runs leaf callbacks, toggles and switches submenus, and resets submenu state on close", () => {
    const onRename = vi.fn();
    const onCopyLink = vi.fn();
    renderMenu([
      { id: "rename", label: "Rename", run: onRename },
      { id: "noop", label: "Noop" },
      { id: "fork", label: "Fork", children: [{ id: "fork-copy", label: "Duplicate chat", run: vi.fn() }] },
      { id: "copy", label: "Copy", children: [{ id: "copy-link", label: "Copy link", run: onCopyLink }] },
    ]);
    act(() => trigger().click());
    act(() => itemByLabel("Rename").click());
    expect(onRename).toHaveBeenCalledTimes(1);
    expect(host.querySelector('[role="menu"]')).toBeNull();
    act(() => trigger().click());
    act(() => itemByLabel("Noop").click());
    expect(host.querySelector('[role="menu"]')).toBeNull();
    act(() => trigger().click());
    act(() => itemByLabel("Fork").click());
    expect(itemByLabel("Fork").getAttribute("aria-expanded")).toBe("true");
    expect(host.querySelector('.chat-submenu[role="menu"][aria-label="Fork"]')).not.toBeNull();
    act(() => itemByLabel("Copy").click());
    expect(host.querySelector('[aria-label="Fork"]')).toBeNull();
    expect(host.querySelector('.chat-submenu[aria-label="Copy"]')).not.toBeNull();
    act(() => trigger().click()); act(() => trigger().click());
    expect(host.querySelector(".chat-submenu")).toBeNull();
    act(() => itemByLabel("Copy").click()); act(() => itemByLabel("Copy").click());
    expect(host.querySelector(".chat-submenu")).toBeNull();
    act(() => itemByLabel("Copy").click());
    act(() => itemByLabel("Copy link").click());
    expect(onCopyLink).toHaveBeenCalledTimes(1);
    expect(host.querySelector('[role="menu"]')).toBeNull();
  });

  it("cycles focus with ArrowDown/ArrowUp and closes on Escape or outside mousedown", () => {
    renderMenu([{ id: "first", label: "First" }, { id: "second", label: "Second" }]);
    act(() => trigger().click());
    const menu = host.querySelector<HTMLDivElement>(".menu.chat-actions")!;
    const down = new window.KeyboardEvent("keydown", { key: "ArrowDown", bubbles: true, cancelable: true });
    act(() => { menu.dispatchEvent(down); });
    expect(down.defaultPrevented).toBe(true);
    expect(document.activeElement).toBe(itemByLabel("Second"));
    act(() => { menu.dispatchEvent(new window.KeyboardEvent("keydown", { key: "ArrowDown", bubbles: true })); });
    expect(document.activeElement).toBe(itemByLabel("First"));
    act(() => { menu.dispatchEvent(new window.KeyboardEvent("keydown", { key: "ArrowUp", bubbles: true })); });
    expect(document.activeElement).toBe(itemByLabel("Second"));
    act(() => { menu.dispatchEvent(new window.KeyboardEvent("keydown", { key: "Tab", bubbles: true })); });
    expect(document.activeElement).toBe(itemByLabel("Second"));
    act(() => { itemByLabel("Second").dispatchEvent(new window.MouseEvent("mousedown", { bubbles: true })); });
    expect(host.querySelector('[role="menu"]')).not.toBeNull();
    act(() => { document.body.dispatchEvent(new window.MouseEvent("mousedown", { bubbles: true })); });
    expect(host.querySelector('[role="menu"]')).toBeNull();
    act(() => trigger().click());
    act(() => { host.querySelector(".menu.chat-actions")!.dispatchEvent(new window.KeyboardEvent("keydown", { key: "Escape", bubbles: true })); });
    expect(host.querySelector('[role="menu"]')).toBeNull();
    act(() => trigger().click());
    act(() => { window.dispatchEvent(new window.KeyboardEvent("keydown", { key: "Enter" })); });
    expect(host.querySelector('[role="menu"]')).not.toBeNull();
    act(() => { window.dispatchEvent(new window.KeyboardEvent("keydown", { key: "Escape" })); });
    expect(host.querySelector('[role="menu"]')).toBeNull();
  });
});
