// External agent import (DESKTOP_PARITY Phase 3 item 8): what starts ticked, what is refused, how results read.
import { describe, expect, it } from "vitest";

import { incompatibleRegExps } from "../safari-compat";
import { caveat, itemTitle, resultLines, shortPaths, startsTicked } from "./imports";

describe("importing another agent's configuration", () => {
  it("ticks what is cheap and local; leaves past sessions and plugins to the user", () => {
    expect(startsTicked({ itemType: "AGENTS_MD" })).toBe(true);
    expect(startsTicked({ itemType: "SKILLS" })).toBe(true);
    expect(startsTicked({ itemType: "SESSIONS" })).toBe(false);
    expect(startsTicked({ itemType: "PLUGINS" })).toBe(false);
    expect(caveat({ itemType: "PLUGINS" })).toContain("airgapped is on");
    expect(caveat({ itemType: "MCP_SERVER_CONFIG" })).toBeNull();
  });

  it("says where an item applies and what an import did", () => {
    expect(itemTitle({ itemType: "SKILLS", cwd: null })).toBe("Skills for every project");
    expect(itemTitle({ itemType: "SKILLS", cwd: "/home/u/src/fetcher" })).toBe("Skills for fetcher");
    expect(resultLines([
      { itemType: "SKILLS", successes: [{}, {}] as never, failures: [] },
      { itemType: "HOOKS", successes: [], failures: [{ message: "unknown event" }] as never },
    ])).toEqual(["Skills: 2 imported", "Hooks: 0 imported, 1 failed (unknown event)"]);
  });
});

describe("shortPaths", () => {
  it.each([
    ["/one/two/three", "two/three"],
    ["Open /one/two/three and /four/five/six", "Open two/three and five/six"],
    ["/one/two/three,/four/five/six", "two/three,five/six"],
    ["https://example.test/one/two/three", "https://example.test/one/two/three"],
    [String.raw`Open C:\one\two\three`, "Open two/three"],
    ["See ~/one/two/three", "See two/three"],
    ["(relative/one/two/three),./one/two/three", "(relative/one/two/three),./one/two/three"],
    ["relative/one+/two/three/four", "relative/one+three/four"],
    ["/one/two", "/one/two"],
    ["Open (/one/two/three); then '/four/five/six'", "Open (two/three); then 'five/six'"],
  ])("shortens %s to %s", (source, expected) => {
    expect(shortPaths(source)).toBe(expected);
  });

  it("uses Safari 15 compatible syntax", () => {
    expect(incompatibleRegExps(shortPaths.toString())).toEqual([]);
  });
});
