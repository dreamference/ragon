import { describe, expect, it } from "vitest";

// macOS and Windows file systems ignore case, so an import of "./browserCard" there can load
// BrowserCard.tsx instead of browserCard.ts (tracker #424, dreamference/ragon#1163).
// Nothing imports a test file, so test files are left out.
const paths = Object.keys(import.meta.glob(["./**/*.{ts,tsx,js,jsx,mjs}", "!./**/*.test.*"]));

describe("source module names", () => {
  it("never differ only by case", () => {
    const spellings = new Map<string, Set<string>>();
    for (const path of paths) {
      const stem = path.replace(/\.[^./]+$/, "");
      const key = stem.toLowerCase();
      spellings.set(key, (spellings.get(key) ?? new Set()).add(stem));
    }
    expect(paths.length).toBeGreaterThan(100);
    expect([...spellings.values()].filter((set) => set.size > 1).map((set) => [...set])).toEqual([]);
  });
});
