import { describe, expect, it } from "vitest";

import { locationLabel, locationRows } from "./StartRow";

describe("the location menu", () => {
  it("offers Local, then Worktree only where git is there; never Cloud, and never a node", () => {
    expect(locationRows({ worktree: false }).map((row) => row.label)).toEqual(["Local"]);
    const rows = locationRows({ worktree: true });
    expect(rows.map((row) => row.label)).toEqual(["Local", "Worktree"]);
    expect(rows.some((row) => /cloud/i.test(row.label))).toBe(false);
  });
  it("names the chip after the place", () => {
    expect(locationLabel("local")).toBe("Local");
    expect(locationLabel("worktree")).toBe("Worktree");
  });
});
