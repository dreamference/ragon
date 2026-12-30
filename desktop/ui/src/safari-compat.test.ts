import { describe, expect, it } from "vitest";
import { incompatibleRegExps } from "../safari-compat";

describe("Safari 15.4 bundle checks", () => {
  it.each([
    ["const re = /(?<=x)y/;", "RegExp lookbehind"],
    ["const re = /(?<!x)y/;", "RegExp lookbehind"],
    ['const re = new RegExp("(?<=1)(?<!1)");', "RegExp lookbehind"],
    ["const re = /[a&&b]/v;", "RegExp Unicode sets"],
    ['const re = new RegExp("x", "v");', "RegExp Unicode sets"],
    ["const re = /(?<a>x)|(?<a>y)/;", "duplicate RegExp group names"],
    ["const re = /(?i:x)/;", "RegExp modifiers"],
  ])("rejects %s", (source, message) => {
    expect(incompatibleRegExps(source)).toEqual([expect.stringContaining(message)]);
  });

  it("allows Marked's caught feature probe but rejects an unparseable literal in a try block", () => {
    expect(incompatibleRegExps('try { RegExp("(?<=1)(?<!1)"); } catch {}')).toEqual([]);
    expect(incompatibleRegExps('try { /(?<=1)(?<!1)/; } catch {}')).toEqual([
      expect.stringContaining("RegExp lookbehind"),
    ]);
  });

  it("allows supported named capture groups and escaped lookbehind-like text", () => {
    expect(incompatibleRegExps(String.raw`const re = /(?<name>x)\k<name>|\(\?<!|[(?<!]/;`)).toEqual([]);
  });
});
