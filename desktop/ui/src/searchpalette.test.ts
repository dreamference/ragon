import { describe, expect, it } from "vitest";

import { moveHighlight, paletteOrder } from "./searchpalette";

describe("the search palette", () => {
  const all = [
    { id: "a", ask: true, updatedAt: 1 }, { id: "w1", ask: false, updatedAt: 5 }, { id: "w2", ask: false, updatedAt: 9 }, { id: "b", ask: true, updatedAt: 3 },
  ];
  it("lists the mode on screen first, then the other mode's chats newest first (F030)", () => {
    expect(paletteOrder(["b", "a"], all, true)).toEqual(["b", "a", "w2", "w1"]);
    expect(paletteOrder(["w1"], all, false)).toEqual(["w1", "b", "a"]);
  });
  it("walks the rows with the arrow keys and wraps", () => {
    expect(moveHighlight(-1, 3, "ArrowDown")).toBe(0);
    expect(moveHighlight(2, 3, "ArrowDown")).toBe(0);
    expect(moveHighlight(0, 3, "ArrowUp")).toBe(2);
    expect(moveHighlight(1, 3, "End")).toBe(2);
    expect(moveHighlight(5, 3, "x")).toBe(2);
    expect(moveHighlight(0, 0, "ArrowDown")).toBe(-1);
  });
});
