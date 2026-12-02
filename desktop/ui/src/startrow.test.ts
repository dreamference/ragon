import { describe, expect, it } from "vitest";

import { HOME_SUGGESTIONS, locationLabel, locationRows } from "./StartRow";
import { otherNodeChoices } from "./nodechoice";
import type { NodeEntry } from "./bridge";

const node = (over: Partial<NodeEntry>): NodeEntry => ({ name: "n", id: "abcdef123456", choice: "n", inUse: false, model: null, contextTokens: null, state: "up", version: "1", coding: true, ...over });

describe("the location menu", () => {
  it("offers Local, then Worktree only where git is there, then other nodes; never Cloud", () => {
    expect(locationRows({ worktree: false, nodes: [] }).map((row) => row.label)).toEqual(["Local"]);
    const rows = locationRows({ worktree: true, nodes: [{ name: "studio", choice: "studio" }] });
    expect(rows.map((row) => row.label)).toEqual(["Local", "Worktree", "Node: studio"]);
    expect(rows.some((row) => /cloud/i.test(row.label))).toBe(false);
  });
  it("names the chip after the place", () => {
    expect(locationLabel("local")).toBe("Local");
    expect(locationLabel("worktree")).toBe("Worktree");
  });
  it("lists only nodes not in use that can be chosen", () => {
    const list = [node({ inUse: true }), node({ name: "b", choice: "b" }), node({ name: "c", choice: null })];
    expect(otherNodeChoices(list)).toEqual([{ name: "b", choice: "b" }]);
  });
  it("has three home suggestions with prompts", () => {
    expect(HOME_SUGGESTIONS).toHaveLength(3);
    expect(HOME_SUGGESTIONS.every((item) => item.label && item.prompt)).toBe(true);
  });
});
