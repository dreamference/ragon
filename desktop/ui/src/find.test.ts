// @vitest-environment happy-dom
import { afterEach, describe, expect, it } from "vitest";
import { findRanges, occurrences } from "./find";
import { renderMarkdown } from "./markdown";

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
  it("bug #5754: bounds matches within a single output text node", () => {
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

describe("findRanges across formatting", () => {
  const rangesIn = (html: string, query: string) => {
    const root = document.body.appendChild(document.createElement("div"));
    root.innerHTML = html;
    return findRanges(root, query);
  };

  it("finds a phrase across an inline code span (bug #6564)", () => {
    const ranges = rangesIn("<p>Deploy <code>staging</code> today.</p>", "Deploy staging today");
    expect(ranges.map((range) => range.toString())).toEqual(["Deploy staging today"]);
  });

  it("finds a phrase across bold, a link and nested formatting (bug #6564)", () => {
    const ranges = rangesIn('<ul><li>the <strong>very <em>last</em></strong> <span class="link">step</span></li></ul>', "very last step");
    expect(ranges.map((range) => range.toString())).toEqual(["very last step"]);
  });

  it("finds a phrase across a Markdown soft break and inline code (bug #6564)", () => {
    const ranges = rangesIn(renderMarkdown("First: Deploy\n`staging` today. Then stop."), "Deploy staging today");
    expect(ranges.map((range) => range.toString())).toEqual(["Deploy\nstaging today"]);
  });

  it.each([
    ["a tight bullet item", "- First: Deploy\n  `staging` today.", "Deploy\nstaging today"],
    ["a tight numbered item", "1. First: Deploy\n   **staging** today.", "Deploy\nstaging today"],
    ["a table header", "| First: Deploy   **staging** today. |\n| --- |", "Deploy   staging today"],
    ["a table cell", "| Steps |\n| --- |\n| First: Deploy   `staging` today. |", "Deploy   staging today"],
    ["a heading", "## First: Deploy   **staging** today.", "Deploy   staging today"],
  ])("finds rendered whitespace inside %s (bug #6564)", (_name, markdown, selectedText) => {
    const ranges = rangesIn(renderMarkdown(markdown), "Deploy staging today");
    expect(ranges.map((range) => range.toString())).toEqual([selectedText]);
  });

  it("keeps preformatted code and user message whitespace literal (bug #6564)", () => {
    const markdown = renderMarkdown("- Example:\n\n  ```\n  Deploy   staging today\n  ```");
    const user = '<div class="item user">Deploy   staging today</div>';
    for (const html of [markdown, user]) {
      expect(rangesIn(html, "Deploy staging today")).toEqual([]);
      expect(rangesIn(html, "Deploy   staging today").map((range) => range.toString())).toEqual([
        "Deploy   staging today",
      ]);
    }
  });

  it("never joins the text of two blocks, two messages or two lines", () => {
    expect(rangesIn("<p>alpha</p><p>beta</p>", "alphabeta")).toEqual([]);
    expect(rangesIn('<div class="item">alpha</div><div class="item">beta</div>', "alphabeta")).toEqual([]);
    expect(rangesIn("<p>alpha<br>beta</p>", "alphabeta")).toEqual([]);
    expect(rangesIn("<ul><li>alpha<ul><li>x</li></ul>beta</li></ul>", "alphabeta")).toEqual([]);
  });
});
