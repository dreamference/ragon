// @vitest-environment happy-dom
// Unit tests for CommandMenu rendering, filtering, keyboard navigation, and mouse callbacks.
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { CommandMenu } from "./CommandMenu";
import type { MenuEntry } from "./shell";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const ENTRIES: MenuEntry[] = [
  { id: "new-chat", kind: "command", label: "New chat", detail: "Start a fresh conversation", shortcut: "Ctrl+N" },
  { id: "t-build", kind: "thread", label: "Build pipeline", detail: "Recent chat", shortcut: null },
  { id: "p-core", kind: "project", label: "Core library", detail: "Workspace project", shortcut: null },
  { id: "s-theme", kind: "settings", label: "Theme options", detail: "Appearance page", shortcut: "Ctrl+," },
];

let host: HTMLDivElement;
let root: Root;

beforeEach(() => {
  host = document.body.appendChild(document.createElement("div"));
  root = createRoot(host);
});
afterEach(() => {
  act(() => root.unmount());
  host.remove();
});

function renderMenu(entries: MenuEntry[] = ENTRIES) {
  const onRun = vi.fn<(entry: MenuEntry) => void>();
  const onClose = vi.fn<() => void>();
  act(() => root.render(<CommandMenu entries={entries} onRun={onRun} onClose={onClose} />));
  const input = host.querySelector<HTMLInputElement>('input[aria-label="Command"]');
  if (!input) throw new Error("Command input missing");
  return { input, onRun, onClose };
}

function setQuery(input: HTMLInputElement, value: string): void {
  const setter = Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, "value")?.set;
  act(() => {
    if (setter) setter.call(input, value);
    else input.value = value;
    input.dispatchEvent(new window.Event("input", { bubbles: true }));
  });
}

function pressKey(input: HTMLInputElement, key: string, isComposing = false): KeyboardEvent {
  const event = new window.KeyboardEvent("keydown", { key, isComposing, bubbles: true, cancelable: true });
  act(() => { input.dispatchEvent(event); });
  return event;
}

describe("CommandMenu", () => {
  it.fails.each(["Enter", "Escape"])("bug #5748: composing %s leaves the command menu open", (key) => {
    const { input, onClose, onRun } = renderMenu();
    expect(pressKey(input, key, true).defaultPrevented).toBe(false);
    expect(onClose).not.toHaveBeenCalled();
    expect(onRun).not.toHaveBeenCalled();

    pressKey(input, key);
    expect(onClose).toHaveBeenCalledOnce();
    expect(onRun).toHaveBeenCalledTimes(key === "Enter" ? 1 : 0);
  });

  it("renders kind badges, shortcuts, initial highlight, and caps visible results at 60", () => {
    renderMenu();
    expect(host.querySelector('[role="dialog"][aria-label="Command menu"]')).not.toBeNull();
    const options = Array.from(host.querySelectorAll<HTMLLIElement>('ul[role="listbox"] > li[role="option"]'));
    expect(options.map((li) => li.querySelector(".kind")?.textContent)).toEqual(["Command", "Chat", "Project", "Settings"]);
    expect(options.map((li) => li.querySelector(".command-label")?.textContent)).toEqual([
      "New chat", "Build pipeline", "Core library", "Theme options",
    ]);
    expect(options[0].querySelector(".command-detail")?.textContent).toBe("Start a fresh conversation");
    expect(options[0].querySelector("kbd")?.textContent).toBe("Ctrl+N");
    expect(options[1].querySelector("kbd")).toBeNull();
    expect(options[0].getAttribute("aria-selected")).toBe("true");
    expect(options[1].getAttribute("aria-selected")).toBe("false");
    const many: MenuEntry[] = Array.from({ length: 65 }, (_, idx) => ({
      id: `cmd-${idx}`, kind: "command", label: `Action ${idx}`, detail: "Batch item", shortcut: null,
    }));
    renderMenu(many);
    expect(host.querySelectorAll('li[role="option"]')).toHaveLength(60);
  });

  it("filters entries, resets highlight on query change, and handles empty results safely", () => {
    const { input, onRun, onClose } = renderMenu();
    pressKey(input, "ArrowDown");
    expect(host.querySelectorAll('li[role="option"]')[1].classList.contains("selected")).toBe(true);
    setQuery(input, "core");
    const filtered = host.querySelectorAll<HTMLLIElement>('li[role="option"]');
    expect(filtered).toHaveLength(1);
    expect(filtered[0].querySelector(".command-label")?.textContent).toBe("Core library");
    expect(filtered[0].classList.contains("selected")).toBe(true);
    setQuery(input, "unmatched-token");
    expect(host.querySelectorAll('li[role="option"]')).toHaveLength(0);
    expect(host.querySelector("li.empty.small")?.textContent).toBe("Nothing matches.");
    pressKey(input, "ArrowDown");
    pressKey(input, "Enter");
    expect(onRun).not.toHaveBeenCalled();
    expect(onClose).not.toHaveBeenCalled();
  });

  it("navigates with ArrowDown/ArrowUp wrapping, scrolls selected item, and runs or closes via keyboard", () => {
    const scrollSpy = vi.fn();
    window.HTMLElement.prototype.scrollIntoView = scrollSpy;
    const { input, onRun, onClose } = renderMenu();
    expect(pressKey(input, "ArrowUp").defaultPrevented).toBe(true);
    expect(host.querySelectorAll('li[role="option"]')[3].getAttribute("aria-selected")).toBe("true");
    expect(scrollSpy).toHaveBeenCalledWith({ block: "nearest" });
    pressKey(input, "ArrowDown");
    expect(host.querySelectorAll('li[role="option"]')[0].getAttribute("aria-selected")).toBe("true");
    pressKey(input, "ArrowDown");
    expect(pressKey(input, "Enter").defaultPrevented).toBe(true);
    expect(onClose).toHaveBeenCalledTimes(1);
    expect(onRun).toHaveBeenCalledWith(ENTRIES[1]);
    expect(pressKey(input, "Escape").defaultPrevented).toBe(true);
    expect(onClose).toHaveBeenCalledTimes(2);
    expect(onRun).toHaveBeenCalledTimes(1);
  });

  it("updates highlight on hover, runs entry on mousedown, and closes only on backdrop clicks", () => {
    const { onRun, onClose } = renderMenu();
    const options = host.querySelectorAll<HTMLLIElement>('li[role="option"]');
    act(() => { options[2].dispatchEvent(new window.MouseEvent("mouseover", { bubbles: true })); });
    expect(options[2].getAttribute("aria-selected")).toBe("true");
    const down = new window.MouseEvent("mousedown", { bubbles: true, cancelable: true });
    act(() => { options[2].dispatchEvent(down); });
    expect(down.defaultPrevented).toBe(true);
    expect(onClose).toHaveBeenCalledTimes(1);
    expect(onRun).toHaveBeenCalledWith(ENTRIES[2]);
    act(() => { host.querySelector<HTMLElement>(".command-menu")?.click(); });
    expect(onClose).toHaveBeenCalledTimes(1);
    act(() => { host.querySelector<HTMLElement>(".command-backdrop")?.click(); });
    expect(onClose).toHaveBeenCalledTimes(2);
  });
});
