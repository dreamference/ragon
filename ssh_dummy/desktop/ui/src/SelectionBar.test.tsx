// @vitest-environment happy-dom
// Unit tests for the multi-chat SelectionBar toolbar and project move menu.
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { SelectionBar, type SelectionBarProps } from "./SelectionBar";
import type { Project } from "./protocol/v2/Project";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

function makeProject(id: string, name: string, position = 0): Project {
  return {
    id,
    name,
    roots: [],
    metadata: {},
    position,
    createdAt: 1_700_000_000,
    updatedAt: 1_700_000_000,
    recencyAt: null,
  };
}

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

function renderBar(overrides: Partial<SelectionBarProps> = {}) {
  const props: SelectionBarProps = {
    count: 3,
    projects: [],
    inProject: false,
    busy: false,
    onArchive: vi.fn(),
    onMove: vi.fn(),
    onDelete: vi.fn(),
    onClear: vi.fn(),
    ...overrides,
  };
  act(() => {
    root.render(<SelectionBar {...props} />);
  });
  return props;
}

function buttonByText(label: string): HTMLButtonElement {
  const buttons = Array.from(host.querySelectorAll("button"));
  const found = buttons.find((btn) => btn.textContent?.trim() === label);
  if (!found) {
    throw new Error(`Button not found: ${label}`);
  }
  return found;
}

describe("SelectionBar", () => {
  it("renders toolbar count and triggers Archive, Delete, and Clear actions", () => {
    const props = renderBar({ count: 4 });

    const toolbar = host.querySelector('[role="toolbar"][aria-label="Chosen chats"]');
    expect(toolbar).not.toBeNull();
    expect(host.querySelector(".selection-count")?.textContent).toBe("4 selected");

    act(() => buttonByText("Archive").click());
    expect(props.onArchive).toHaveBeenCalledTimes(1);

    act(() => buttonByText("Delete…").click());
    expect(props.onDelete).toHaveBeenCalledTimes(1);

    const clearButton = host.querySelector<HTMLButtonElement>('button[aria-label="Clear the choice"]');
    expect(clearButton).not.toBeNull();
    act(() => clearButton!.click());
    expect(props.onClear).toHaveBeenCalledTimes(1);
  });

  it("disables Move when projects list is empty and selection is not in a project", () => {
    renderBar({ projects: [], inProject: false });

    const moveButton = buttonByText("Move");
    expect(moveButton.disabled).toBe(true);
    expect(host.querySelector('[role="menu"]')).toBeNull();
  });

  it("opens Move menu with projects, hides Out of their project when !inProject, and calls onMove(id)", () => {
    const projects = [makeProject("proj-1", "Alpha", 0), makeProject("proj-2", "Beta", 1)];
    const props = renderBar({ projects, inProject: false });

    const moveButton = buttonByText("Move");
    expect(moveButton.disabled).toBe(false);
    expect(host.querySelector('[role="menu"]')).toBeNull();

    act(() => moveButton.click());

    const menu = host.querySelector('[role="menu"][aria-label="Move chosen"]');
    expect(menu).not.toBeNull();
    const items = Array.from(menu!.querySelectorAll<HTMLButtonElement>('[role="menuitem"]'));
    expect(items.map((item) => item.textContent)).toEqual([
      "Move to project Alpha",
      "Move to project Beta",
    ]);

    act(() => buttonByText("Move to project Beta").click());
    expect(props.onMove).toHaveBeenCalledTimes(1);
    expect(props.onMove).toHaveBeenCalledWith("proj-2");
    expect(host.querySelector('[role="menu"]')).toBeNull();
  });

  it("lists Out of their project when inProject is true and calls onMove(null)", () => {
    const projects = [makeProject("proj-1", "Alpha")];
    const props = renderBar({ projects, inProject: true });

    const moveButton = buttonByText("Move");
    expect(moveButton.disabled).toBe(false);

    act(() => moveButton.click());

    const items = Array.from(host.querySelectorAll<HTMLButtonElement>('[role="menuitem"]'));
    expect(items.map((item) => item.textContent)).toEqual([
      "Move to project Alpha",
      "Out of their project",
    ]);

    act(() => buttonByText("Out of their project").click());
    expect(props.onMove).toHaveBeenCalledTimes(1);
    expect(props.onMove).toHaveBeenCalledWith(null);
    expect(host.querySelector('[role="menu"]')).toBeNull();
  });

  it("enables Move when projects is empty if inProject is true", () => {
    const props = renderBar({ projects: [], inProject: true });

    const moveButton = buttonByText("Move");
    expect(moveButton.disabled).toBe(false);

    act(() => moveButton.click());
    act(() => buttonByText("Out of their project").click());
    expect(props.onMove).toHaveBeenCalledWith(null);
  });

  it("disables Archive, Move, and Delete when busy is true while keeping Clear enabled", () => {
    const props = renderBar({
      projects: [makeProject("proj-1", "Alpha")],
      inProject: true,
      busy: true,
    });

    expect(buttonByText("Archive").disabled).toBe(true);
    expect(buttonByText("Move").disabled).toBe(true);
    expect(buttonByText("Delete…").disabled).toBe(true);

    const clearButton = host.querySelector<HTMLButtonElement>('button[aria-label="Clear the choice"]')!;
    expect(clearButton.disabled).toBe(false);
    act(() => clearButton.click());
    expect(props.onClear).toHaveBeenCalledTimes(1);
  });
});
