// The tab area's list rules (tabs.ts): one tab per file, the neighbour takes the focus when the
// active tab closes, Ctrl+Tab wraps, labels of Windows and macOS paths, and what Ctrl+Shift+T remembers.

import { describe, expect, it } from "vitest";

import {
  PR_TAB, REVIEW_TAB, baseName, fileTab, previewTab, stepTab, surfaceOf, tabLabel, tabbedTerminals, terminalTab, withTab, withoutTab,
} from "./tabs";

describe("withTab", () => {
  it("appends a new tab and updates the same file in place", () => {
    const a = fileTab("/r/a.ts");
    const b = fileTab("/r/b.ts");
    const opened = withTab(withTab([REVIEW_TAB], a), b);
    expect(opened.map((tab) => tab.key)).toEqual(["review", "file:/r/a.ts", "file:/r/b.ts"]);
    const again = withTab(opened, fileTab("/r/a.ts", 42));
    expect(again.map((tab) => tab.key)).toEqual(opened.map((tab) => tab.key));
    expect(again[1]).toMatchObject({ kind: "file", line: 42 });
  });
});

describe("withoutTab", () => {
  const tabs = [fileTab("/a"), fileTab("/b"), fileTab("/c")];

  it("moves the focus to the right neighbour, else the left, else nothing", () => {
    expect(withoutTab(tabs, "file:/b", "file:/b").active).toBe("file:/c");
    expect(withoutTab(tabs, "file:/c", "file:/c").active).toBe("file:/b");
    expect(withoutTab([fileTab("/a")], "file:/a", "file:/a")).toEqual({ tabs: [], active: null });
  });

  it("keeps the focus when another tab closes", () => {
    expect(withoutTab(tabs, "file:/a", "file:/c").active).toBe("file:/c");
  });

  it("leaves the list and the focus alone for a key that is not open", () => {
    expect(withoutTab(tabs, "file:/zzz", "file:/a")).toEqual({ tabs, active: "file:/a" });
  });
});

describe("stepTab", () => {
  const tabs = [REVIEW_TAB, fileTab("/a"), PR_TAB];

  it("wraps in both directions", () => {
    expect(stepTab(tabs, "prs", 1)).toBe("review");
    expect(stepTab(tabs, "review", -1)).toBe("prs");
    expect(stepTab(tabs, "review", 1)).toBe("file:/a");
  });

  it("starts from the first tab when the active key is gone or null", () => {
    expect(stepTab(tabs, null, 1)).toBe("file:/a");
    expect(stepTab(tabs, "closed", 1)).toBe("file:/a");
  });

  it("answers null for an empty tab area", () => {
    expect(stepTab([], null, 1)).toBeNull();
  });
});

describe("labels", () => {
  it("names a file by its base name on POSIX and Windows paths, and with a trailing separator", () => {
    expect(baseName("/home/u/src/app.ts")).toBe("app.ts");
    expect(baseName("C:\\Users\\u\\src\\app.ts")).toBe("app.ts");
    expect(baseName("/Users/u/Library/Application Support/x.md")).toBe("x.md");
    expect(baseName("/home/u/dir/")).toBe("dir");
    expect(baseName("")).toBe("");
  });

  it("labels a preview by title, else host, else a fallback for an empty or unparsable URL", () => {
    const base = previewTab("https://example.org/page");
    expect(tabLabel(base)).toBe("example.org");
    expect(tabLabel({ ...base, title: "Docs" } as typeof base)).toBe("Docs");
    expect(tabLabel(previewTab(""))).toBe("New preview");
    expect(tabLabel(previewTab("not a url"))).toBe("Preview");
    expect(tabLabel(previewTab("file:///tmp/x.html"))).toBe("Preview");
  });

  it("labels the fixed tabs and a terminal", () => {
    expect(tabLabel(REVIEW_TAB)).toBe("Review");
    expect(tabLabel(PR_TAB)).toBe("Pull requests");
    expect(tabLabel(terminalTab("7", "zsh"))).toBe("zsh");
  });
});

describe("previews and terminals", () => {
  it("gives every preview a distinct key, so two previews of one URL stay two tabs", () => {
    const one = previewTab("https://a.test/");
    const two = previewTab("https://a.test/");
    expect(one.key).not.toBe(two.key);
    expect(withTab([one], two)).toHaveLength(2);
  });

  it("lists the terminals shown as tabs", () => {
    const tabs = [REVIEW_TAB, terminalTab("1", "sh"), terminalTab("2", "sh"), fileTab("/a")];
    expect([...tabbedTerminals(tabs)].sort()).toEqual(["1", "2"]);
  });
});

describe("surfaceOf", () => {
  it("remembers a closed tab for reopening, except a terminal", () => {
    expect(surfaceOf(REVIEW_TAB)).toBe("review");
    expect(surfaceOf(PR_TAB)).toBe("prs");
    expect(surfaceOf(fileTab("C:\\r\\a.ts"))).toBe("file:C:\\r\\a.ts");
    expect(surfaceOf(previewTab("https://a.test/"))).toBe("preview:https://a.test/");
    expect(surfaceOf(terminalTab("1", "sh"))).toBeNull();
  });
});
