// The panel's build puts absent.tsx in the place of some modules (vite.ide.config.ts). A name it lacks stops that
// build, and only that build: these tests find it before the extension is packed (tracker #4078).
import { existsSync, readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { expect, test } from "vitest";
import { ABSENT } from "../../vite.ide.config";
import * as transport from "../admin/transport";
import * as absent from "./absent";

test("the stand-in has every name the real Admin transport exports", () => {
  expect(Object.keys(transport).filter((name) => !(name in absent))).toEqual([]);
});

/** Each `import`, `export ... from` and `import()` of a source: the module, and the values taken from it by name. */
function imports(source: string): { from: string; names: string[] }[] {
  const later = [...source.matchAll(/\bimport\(\s*["']([^"']+)["']\s*\)/g)].map(([, from]) => ({ from, names: [] }));
  const named = [...source.matchAll(/^(?:import|export)\s+(?!type\b)([^"';]*?)\s*from\s*["']([^"']+)["']/gm)].map(([, what, from]) => {
    const inner = /\{([^}]*)\}/.exec(what)?.[1] ?? "";
    const list = inner.split(",").map((name) => name.trim()).filter((name) => name && !name.startsWith("type "))
      .map((name) => name.split(/\s+as\s+/)[0]);
    const whole = what.replace(/\{[^}]*\}/, "").replace(/[,\s]/g, "");
    return { from, names: whole && !whole.startsWith("*") ? ["default", ...list] : list };
  });
  return [...named, ...later];
}

test("the stand-in has every name the panel's own modules take from a module it replaces", () => {
  const src = join(dirname(fileURLToPath(import.meta.url)), "..");
  const files = [join(src, "main.tsx")];
  const taken: string[] = [];
  const missing: string[] = [];
  for (const file of files) {
    for (const { from, names } of imports(readFileSync(file, "utf8"))) {
      if (ABSENT.test(from)) {
        taken.push(...names);
        missing.push(...names.filter((name) => !(name in absent)).map((name) => `${name} of ${from} in ${file.slice(src.length + 1)}`));
      } else if (from.startsWith(".")) {
        const path = [".ts", ".tsx", "/index.ts", "/index.tsx"].map((end) => join(dirname(file), from) + end).find((path) => existsSync(path));
        if (path && !files.includes(path)) files.push(path);
      }
    }
  }
  expect(files.length).toBeGreaterThan(50);
  expect(taken).toEqual(expect.arrayContaining(["adminOnlyInBrowser", "TerminalView", "DOCS_URL", "ExploreView"]));
  expect(missing).toEqual([]);
});
