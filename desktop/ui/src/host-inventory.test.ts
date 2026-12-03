// The host inventory (specs/DREAMFERENCE_RAGON_IDE_EXTENSION.md §3.3, §8.3) must name every host
// message type in bridge.ts and every place that tests the host, so a new one is a decision, not a surprise.
import { readdirSync, readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";
import inventory from "./host-inventory.json";

const bridge = readFileSync(new URL("./bridge.ts", import.meta.url), "utf8");

describe("host inventory", () => {
  it("names every message type bridge.ts sends", () => {
    const found = new Set([...bridge.matchAll(/type: "([a-zA-Z/_-]+)"/g)].map((m) => m[1]).filter((t) => t !== "string"));
    expect([...found].sort()).toEqual(Object.keys(inventory.messages).sort());
  });
  it("keeps the ide answers within the 25-message risk limit", () => {
    const answered = Object.values(inventory.messages).filter((m) => m.ide === "real");
    expect(answered.length).toBeLessThanOrEqual(25);
  });
  it("names every host() site", () => {
    const re = /(bridge\.host\(\)|\bhost\(\)|page\.host|window\.ragonWindowType|activeHost|\bhost) [!=]== "(electron|web)"/;
    const per = new Map<string, number>();
    for (const s of inventory.sites) per.set(s.file, (per.get(s.file) ?? 0) + 1);
    const actual = new Map<string, number>();
    for (const file of readdirSync(new URL("./", import.meta.url))) {
      if (!/\.tsx?$/.test(file) || file.includes(".test.") || file === "approvals.ts" || file === "PreviewTab.tsx") continue;
      const n = readFileSync(new URL(`./${file}`, import.meta.url), "utf8").split("\n").filter((l) => re.test(l)).length;
      if (n > 0) actual.set(file, n);
    }
    expect(Object.fromEntries([...actual].sort())).toEqual(Object.fromEntries([...per].sort()));
  });
});
