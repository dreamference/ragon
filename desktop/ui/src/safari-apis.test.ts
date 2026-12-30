import { describe, expect, it } from "vitest";
import { canParseUrl, groupBy } from "./safari-apis";

describe("Safari 15.4 stand-ins for newer browser functions", () => {
  it("says whether an address parses, with or without a base", () => {
    expect(canParseUrl("https://example.test/a")).toBe(true);
    expect(canParseUrl("/a", "https://example.test")).toBe(true);
    expect(canParseUrl(new URL("https://example.test"))).toBe(true);
    expect(canParseUrl("/a")).toBe(false);
    expect(canParseUrl("")).toBe(false);
  });

  it("groups in order, counting positions, into an object without a prototype", () => {
    const groups = groupBy(new Set(["a", "bb", "c"]), (item, index) => `${item.length}:${index < 2}`);
    expect(Object.getPrototypeOf(groups)).toBe(null);
    expect({ ...groups }).toEqual({ "1:true": ["a"], "2:true": ["bb"], "1:false": ["c"] });
    expect(groupBy([1, 2, 3], (n) => n % 2)).toEqual({ 0: [2], 1: [1, 3] });
    expect(groupBy(["x"], () => "constructor").constructor).toEqual(["x"]);
  });
});
