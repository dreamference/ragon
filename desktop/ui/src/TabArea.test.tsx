// @vitest-environment happy-dom
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { TabArea, type TabAreaProps } from "./TabArea";
import { REVIEW_TAB, fileTab, terminalTab } from "./tabs";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

let host: HTMLDivElement;
let root: Root;

beforeEach(() => {
  host = document.body.appendChild(document.createElement("div"));
  root = createRoot(host);
  Element.prototype.scrollIntoView = vi.fn();
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
});

function show(overrides: Partial<TabAreaProps> = {}): TabAreaProps {
  const props: TabAreaProps = {
    tabs: [REVIEW_TAB, fileTab("src/main.ts")], active: "review",
    onSelect: vi.fn(), onClose: vi.fn(), tree: null, treeShown: false, onToggleTree: null,
    workspaceLayout: "split", setWorkspaceLayout: vi.fn(),
    render: (tab) => <i className="body">{tab.key}</i>, ...overrides,
  };
  act(() => root.render(<TabArea {...props} />));
  return props;
}

const click = (el: Element | null | undefined) => {
  if (!el) throw new Error("missing element");
  act(() => { el.dispatchEvent(new MouseEvent("click", { bubbles: true })); });
};
const q = (sel: string) => host.querySelector(sel);

describe("TabArea", () => {
  it("bug #5802: the tab strip selects the tenth workspace tab from the keyboard", () => {
    const tabs = Array.from({ length: 10 }, (_, index) => fileTab(`file-${index + 1}.ts`));
    const onClose = vi.fn();
    const props = show({ tabs, active: tabs[0].key, onClose, onSelect: (key) => root.render(<TabArea {...props} active={key} />) });
    const labels = [...host.querySelectorAll<HTMLElement>("[role=tab]")];
    const press = (key: string) => act(() => {
      document.activeElement?.dispatchEvent(new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true }));
    });
    expect(labels.map((label) => label.tabIndex)).toEqual([0, ...Array(9).fill(-1)]);
    labels[0].focus();
    press("End");
    expect(document.activeElement).toBe(labels[9]);
    expect(labels[9].getAttribute("aria-selected")).toBe("true");
    expect(host.querySelector("[role=tabpanel]:not([hidden])")?.textContent).toBe(tabs[9].key);
    press("ArrowRight");
    expect(document.activeElement).toBe(labels[0]);
    press("ArrowLeft");
    expect(document.activeElement).toBe(labels[9]);
    press("Home");
    expect(document.activeElement).toBe(labels[0]);
    const close = host.querySelector<HTMLButtonElement>('button[aria-label="Close the file-10.ts tab"]')!;
    expect(labels[9].contains(close)).toBe(false);
    click(close);
    expect(onClose).toHaveBeenCalledWith(tabs[9].key);
  });

  it("renders every tab mounted and hides all but the front one", () => {
    show();
    expect(host.querySelectorAll("[role=tab]")).toHaveLength(2);
    const bodies = [...host.querySelectorAll<HTMLElement>("[role=tabpanel]")];
    expect(bodies.map((body) => body.hidden)).toEqual([false, true]);
    expect(q(".tab.selected [role=tab]")?.getAttribute("aria-selected")).toBe("true");
  });

  it("falls back to the first tab when active is unknown", () => {
    show({ active: "nope" });
    expect(q("[role=tab]")?.getAttribute("aria-selected")).toBe("true");
  });

  it("shows the empty hint and a Files label with no tabs", () => {
    show({ tabs: [], active: null });
    expect(q(".empty")?.textContent).toBe("Open a file from the tree.");
    expect(q("aside")?.getAttribute("aria-label")).toBe("Files");
  });

  it("sets the file path as title and data-path", () => {
    show();
    const file = host.querySelectorAll("[role=tab]")[1];
    expect(file.getAttribute("title")).toBe("src/main.ts");
    expect(file.getAttribute("data-path")).toBe("src/main.ts");
  });

  it("selects on click and closes on the close button and middle click", () => {
    const props = show();
    const tabs = host.querySelectorAll("[role=tab]");
    click(tabs[1]);
    expect(props.onSelect).toHaveBeenCalledWith("file:src/main.ts");
    click(tabs[1].nextElementSibling);
    expect(props.onClose).toHaveBeenCalledWith("file:src/main.ts");
    expect(props.onSelect).toHaveBeenCalledTimes(1);
    act(() => { tabs[0].dispatchEvent(new MouseEvent("auxclick", { bubbles: true, button: 1 })); });
    expect(props.onClose).toHaveBeenCalledWith("review");
  });

  it("toggles the file tree and shows the tree node", () => {
    const onToggleTree = vi.fn();
    show({ onToggleTree, treeShown: true, tree: <nav className="tree" /> });
    const button = q("button[aria-label='File tree']");
    expect(button?.getAttribute("aria-pressed")).toBe("true");
    expect(q("aside")?.className).toContain("with-tree");
    expect(q(".tree")).not.toBeNull();
    click(button);
    expect(onToggleTree).toHaveBeenCalledTimes(1);
  });

  it("marks the layout radio and switches layouts", () => {
    const props = show({ workspaceLayout: "tabs" });
    const radios = [...host.querySelectorAll("[role=radio]")];
    expect(radios.map((radio) => radio.getAttribute("aria-checked"))).toEqual(["false", "true", "false"]);
    click(radios[0]);
    click(radios[2]);
    expect(props.setWorkspaceLayout).toHaveBeenNthCalledWith(1, "split");
    expect(props.setWorkspaceLayout).toHaveBeenNthCalledWith(2, "chat");
  });

  it("offers the new-tab menu only for choices this window can open", () => {
    show();
    expect(q("button[aria-label='New tab']")).toBeNull();
    const terminal = vi.fn();
    show({ onNewTab: { terminal, preview: null }, tabs: [terminalTab("p1", "Shell")] });
    click(q("button[aria-label='New tab']"));
    const items = host.querySelectorAll("[role=menuitem]");
    expect(items).toHaveLength(1);
    click(items[0]);
    expect(terminal).toHaveBeenCalledTimes(1);
    expect(q("[role=menu]")).toBeNull();
    click(q("button[aria-label='New tab']"));
    act(() => { document.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", cancelable: true })); });
    expect(q("[role=menu]")).toBeNull();
  });
});
