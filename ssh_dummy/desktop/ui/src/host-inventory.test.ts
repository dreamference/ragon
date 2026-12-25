// The host inventory (specs/DREAMFERENCE_RAGON_IDE_EXTENSION.md §3.3, §8.3) must name every host
// message type in bridge.ts and every place that tests the host, so a new one is a decision, not a surprise.
import { describe, expect, it } from "vitest";
import inventory from "./host-inventory.json";

// Every source file of the page, as text (Vite resolves the glob; the tests themselves are left out).
const sources = import.meta.glob(["./*.ts", "./*.tsx", "!./*.test.ts", "!./*.test.tsx"], { query: "?raw", import: "default", eager: true }) as Record<string, string>;
const bridge = sources["./bridge.ts"];

describe("host inventory", () => {
  it("names every message type bridge.ts sends", () => {
    const found = new Set([...bridge.matchAll(/type: "([a-zA-Z/_-]+)"/g)].map((m) => m[1]).filter((t) => t !== "string"));
    expect([...found].sort()).toEqual(Object.keys(inventory.messages).sort());
  });
  it("keeps the ide answers within the 25-message risk limit", () => {
    const answered = Object.values(inventory.messages).filter((m) => m.ide === "real");
    expect(answered.length).toBeLessThanOrEqual(25);
  });
  it("lists every host test, each with a decision", () => {
    const re = /(bridge\.host\(\)|\bhost\(\)|page\.host|window\.ragonWindowType|activeHost|\bhost) [!=]== "(electron|web|ide)"/;
    const actual: string[] = [];
    for (const path of Object.keys(sources).sort()) {
      for (const line of sources[path].split("\n")) {
        if (re.test(line)) actual.push(`${path.slice(2)}: ${line.trim().slice(0, 100)}`);
      }
    }
    expect(inventory.sites.map((s) => `${s.file}: ${s.text}`)).toEqual(actual);
    for (const site of inventory.sites) {
      expect(["keep", "ide"], site.text).toContain(site.decision);
      expect(site.note.length, site.text).toBeGreaterThan(10);
      if (site.decision === "ide") expect(site.text, "an ide site must not be an Electron-only test").toMatch(/!== "(web|electron)"|=== "ide"/);
    }
  });
  it("gives every message a known ide answer", () => {
    for (const [type, entry] of Object.entries(inventory.messages)) expect(["real", "stub", "none"], type).toContain(entry.ide);
  });
});
