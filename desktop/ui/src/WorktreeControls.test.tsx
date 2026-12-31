// @vitest-environment happy-dom
// The worktree header's menus: a choice closes the menu it was made in.
import { act } from "react";
import { createRoot } from "react-dom/client";
import { describe, expect, it, vi } from "vitest";

import { WorktreeHeader } from "./WorktreeControls";

vi.mock("./bridge", () => ({ host: () => "electron" }));

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

describe("the Hand off menu (bug #6475)", () => {
  it.fails("closes when an entry is chosen (bug #6475)", () => {
    const host = document.createElement("div");
    document.body.appendChild(host);
    const root = createRoot(host);
    const onHandOff = vi.fn();
    const worktree = { location: "worktree", checkout: "/scratch/tree", source: "/project" } as never;
    const button = (label: string) => [...host.querySelectorAll("button")].find((entry) => entry.textContent === label)!;
    const menu = () => host.querySelector('[role="menu"][aria-label="Hand off"]');
    for (const [link, entry, direction] of [[worktree, "To the local checkout", "toLocal"], [undefined, "To a new worktree", "toWorktree"]] as const) {
      act(() => root.render(
        <WorktreeHeader link={link} branch="main" canHandOff inGit environment={null} branchPrefix="ragon/"
          onCreateBranch={() => {}} onHandOff={onHandOff} onOpen={() => {}} onAction={() => {}} />,
      ));
      act(() => { button("Hand off").click(); });
      act(() => { button(entry).click(); });
      expect(onHandOff).toHaveBeenLastCalledWith(direction);
      expect(menu()).toBeNull();
    }
    expect(onHandOff).toHaveBeenCalledTimes(2);
    act(() => root.unmount());
    host.remove();
  });
});
