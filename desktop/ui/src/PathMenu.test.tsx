// @vitest-environment happy-dom
// Unit tests for PathMenu helpers, rendered menu items, positioning, focus, and dismissal callbacks.
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { menuPosition, PathMenu, type PathAction, type PathMenuState, pathOf } from "./PathMenu";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const SAMPLE_MENU: PathMenuState = { x: 120, y: 90, path: "/workspace/project/src/module.ts" };

interface RenderOptions {
  menu?: PathMenuState;
  canAttach?: boolean;
  canReveal?: boolean;
  onAction?: (action: PathAction) => void;
  onClose?: () => void;
}

let host: HTMLDivElement;
let root: Root;

beforeEach(() => {
  Object.defineProperty(window, "innerWidth", { value: 800, configurable: true, writable: true });
  Object.defineProperty(window, "innerHeight", { value: 600, configurable: true, writable: true });
  host = document.body.appendChild(document.createElement("div"));
  root = createRoot(host);
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
});

function renderMenu(options: RenderOptions = {}) {
  const onAction: (action: PathAction) => void = options.onAction ?? vi.fn();
  const onClose: () => void = options.onClose ?? vi.fn();
  act(() => {
    root.render(
      <PathMenu
        menu={options.menu ?? SAMPLE_MENU}
        canAttach={options.canAttach ?? true}
        canReveal={options.canReveal ?? true}
        onAction={onAction}
        onClose={onClose}
      />,
    );
  });
  return { onAction, onClose };
}

describe("pathOf and menuPosition", () => {
  it("resolves POSIX and Windows absolute data-path from element or ancestor and rejects others", () => {
    const outer = document.createElement("div");
    outer.dataset.path = "/workspace/project/README.md";
    expect(pathOf(outer.appendChild(document.createElement("span")))).toBe("/workspace/project/README.md");

    for (const valid of ["C:\\workspace\\project\\main.ts", "d:/workspace/project/main.ts"]) {
      const el = document.createElement("div");
      el.dataset.path = valid;
      expect(pathOf(el)).toBe(valid);
    }
    const relative = document.createElement("div");
    relative.dataset.path = "src/relative.ts";
    for (const invalid of [relative, document.createElement("div"), document.createTextNode("plain"), null]) {
      expect(pathOf(invalid)).toBeNull();
    }
  });

  it("clamps menu coordinates within a 4px viewport margin", () => {
    expect(menuPosition(100, 80, 220, 150, { width: 800, height: 600 })).toEqual({ left: 100, top: 80 });
    expect(menuPosition(-20, 1, 220, 150, { width: 800, height: 600 })).toEqual({ left: 4, top: 4 });
    expect(menuPosition(700, 520, 220, 150, { width: 800, height: 600 })).toEqual({ left: 576, top: 446 });
    expect(menuPosition(50, 50, 220, 150, { width: 180, height: 120 })).toEqual({ left: 4, top: 4 });
  });
});

describe("PathMenu", () => {
  it("renders conditional items, clamps fixed position, focuses first item, and fires actions", () => {
    const order: string[] = [];
    const onClose = vi.fn(() => { order.push("close"); });
    const onAction = vi.fn((action: PathAction) => { order.push(action); });
    renderMenu({ menu: { x: 750, y: 550, path: SAMPLE_MENU.path }, onAction, onClose });

    const menuEl = host.querySelector<HTMLDivElement>('[role="menu"]');
    expect(menuEl?.getAttribute("aria-label")).toBe(SAMPLE_MENU.path);
    expect([menuEl?.style.position, menuEl?.style.left, menuEl?.style.top]).toEqual(["fixed", "576px", "446px"]);

    const buttons = Array.from(host.querySelectorAll<HTMLButtonElement>('[role="menuitem"]'));
    expect(buttons.map((b) => b.textContent)).toEqual([
      "Attach to the message", "Open in the editor", "Show in the folder", "Copy path",
    ]);
    expect(document.activeElement).toBe(buttons[0]);

    (["attach", "editor", "folder", "copy"] as const).forEach((expected, idx) => {
      act(() => buttons[idx].click());
      expect(onAction).toHaveBeenLastCalledWith(expected);
    });
    expect(onClose).toHaveBeenCalledTimes(4);
    expect(order.slice(0, 2)).toEqual(["close", "attach"]);
  });

  it("toggles attach and folder items independently via canAttach and canReveal", () => {
    renderMenu({ canAttach: false, canReveal: false });
    expect(Array.from(host.querySelectorAll('[role="menuitem"]')).map((b) => b.textContent)).toEqual(["Open in the editor", "Copy path"]);
    renderMenu({ canAttach: true, canReveal: false });
    expect(Array.from(host.querySelectorAll('[role="menuitem"]')).map((b) => b.textContent)).toEqual(["Attach to the message", "Open in the editor", "Copy path"]);
    renderMenu({ canAttach: false, canReveal: true });
    expect(Array.from(host.querySelectorAll('[role="menuitem"]')).map((b) => b.textContent)).toEqual(["Open in the editor", "Show in the folder", "Copy path"]);
  });

  it("closes on Escape, outside mousedown, and window blur, ignoring other keys and inside mousedown", () => {
    const { onClose } = renderMenu();
    const insideButton = host.querySelector<HTMLButtonElement>('[role="menuitem"]');
    act(() => {
      window.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowDown", bubbles: true }));
      insideButton?.dispatchEvent(new MouseEvent("mousedown", { bubbles: true }));
    });
    expect(onClose).not.toHaveBeenCalled();
    act(() => {
      window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true }));
      document.body.dispatchEvent(new MouseEvent("mousedown", { bubbles: true }));
      window.dispatchEvent(new Event("blur"));
    });
    expect(onClose).toHaveBeenCalledTimes(3);
    act(() => root.unmount());
    window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true }));
    expect(onClose).toHaveBeenCalledTimes(3);
  });
});
