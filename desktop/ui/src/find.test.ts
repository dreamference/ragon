// @vitest-environment happy-dom
import { afterEach, describe, expect, it } from "vitest";
import { findRanges, occurrences } from "./find";

afterEach(() => {
  document.body.innerHTML = "";
});

describe("occurrences", () => {
  it("returns an empty array for an empty query", () => {
    expect(occurrences("hello world", "")).toEqual([]);
    expect(occurrences("", "")).toEqual([]);
  });

  it("finds multiple case-insensitive offsets", () => {
    expect(occurrences("Ragon runs ragon and RAGON", "ragon")).toEqual([0, 11, 21]);
    expect(occurrences("alpha Beta BETA beta", "BETA")).toEqual([6, 11, 16]);
  });

  it("escapes regex metacharacters", () => {
    const query = "a.b*c?([x])";
    expect(occurrences("aZbbcx a.b*c?([x]) A.B*C?([X])", query)).toEqual([7, 19]);
    expect(occurrences("x ^$+{2}|\\ y", "^$+{2}|\\")).toEqual([2]);
  });
});

describe("findRanges", () => {
  it.fails("bug #5754: bounds matches within a single output text node", () => {
    const root = document.body.appendChild(document.createElement("pre"));
    root.textContent = "x".repeat(10_000);
    const ranges = findRanges(root, "x");
    expect(ranges).toHaveLength(2_000);
    expect(ranges.at(-1)?.startOffset).toBe(1_999);
  });

  it("returns an empty array for empty or whitespace-only queries", () => {
    const root = document.body.appendChild(document.createElement("div"));
    root.textContent = "some   spaced   text";
    expect(findRanges(root, "")).toEqual([]);
    expect(findRanges(root, "   ")).toEqual([]);
    expect(findRanges(root, "\t\n ")).toEqual([]);
  });

  it("collects Range matches in document order across nested DOM elements", () => {
    const root = document.body.appendChild(document.createElement("div"));
    root.innerHTML =
      "<p>First token and TOKEN</p><section><span>nested <em>Token</em></span> tail token</section>";

    const ranges = findRanges(root, "token");
    expect(ranges).toHaveLength(4);
    for (const range of ranges) {
      expect(range).toBeInstanceOf(Range);
      expect(range.startContainer).toBe(range.endContainer);
    }
    expect(ranges.map((range) => range.toString())).toEqual(["token", "TOKEN", "Token", "token"]);
    expect(
      ranges.map((range) => [
        range.startContainer.parentElement?.tagName,
        range.startOffset,
        range.endOffset,
      ]),
    ).toEqual([
      ["P", 6, 11],
      ["P", 16, 21],
      ["EM", 0, 5],
      ["SECTION", 6, 11],
    ]);
  });
});
