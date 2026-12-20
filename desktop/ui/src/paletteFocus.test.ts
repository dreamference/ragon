import { expect, it } from "vitest";
import { paletteFocusTarget } from "./SidebarParts";

it("Tab wraps inside the open palette instead of leaving it", () => {
  expect(paletteFocusTarget(5, 4, "Tab", false)).toBe(0);
  expect(paletteFocusTarget(5, 0, "Tab", true)).toBe(4);
  expect(paletteFocusTarget(5, 2, "Tab", false)).toBeNull();
  expect(paletteFocusTarget(5, 2, "Tab", true)).toBeNull();
});

it("the options are reachable by the arrow keys, from the search field down", () => {
  expect(paletteFocusTarget(5, 0, "ArrowDown", false)).toBe(1);
  expect(paletteFocusTarget(5, 4, "ArrowDown", false)).toBe(4);
  expect(paletteFocusTarget(5, 3, "ArrowUp", false)).toBe(2);
  expect(paletteFocusTarget(5, 0, "ArrowUp", false)).toBe(0);
  expect(paletteFocusTarget(0, 0, "ArrowDown", false)).toBeNull();
});
