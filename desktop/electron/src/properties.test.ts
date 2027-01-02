// Properties of functions on the ranked list (docs/dev/contracts-and-properties.md, tracker #7362).
// The release run uses a fixed seed; RAGON_PROPERTY_SEARCH=wide searches new examples.

import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import * as fc from "fast-check";
import { parse as parseToml } from "smol-toml";
import { afterAll, describe, expect, it } from "vitest";
import { patchTomlPreservingFormat } from "./automations";
import { parseStatus } from "./git";
import { pathKey, samePath } from "./platform";

const wide = process.env.RAGON_PROPERTY_SEARCH === "wide";
const run = wide ? { numRuns: 5000 } : { numRuns: 100, seed: 7362 };

/** A file name as Git prints it with -z: any characters but NUL, unquoted. */
const gitPath = fc.string({ unit: "grapheme", minLength: 1, maxLength: 20 }).filter((name) => !name.includes("\0"));
const xy = fc.constantFrom(".", "M", "A", "D", "R", "C", "T");
const oid = "0".repeat(40);

const entry = fc.oneof(
  fc.record({ kind: fc.constant("1" as const), name: gitPath, x: xy, y: xy }),
  fc.record({ kind: fc.constant("2" as const), name: gitPath, from: gitPath, x: xy, y: xy }),
  fc.record({ kind: fc.constant("?" as const), name: gitPath }),
);

describe("parseStatus", () => {
  // Invariant: every record of `git status --porcelain=v2 -z` comes back with its path unchanged.
  it("gives back every path exactly as Git printed it", () => {
    fc.assert(
      fc.property(fc.array(entry, { maxLength: 8 }), (entries) => {
        const fields = entries.flatMap((e) =>
          e.kind === "1"
            ? [`1 ${e.x}${e.y} N... 100644 100644 100644 ${oid} ${oid} ${e.name}`]
            : e.kind === "2"
              ? [`2 ${e.x}${e.y} N... 100644 100644 100644 ${oid} ${oid} R100 ${e.name}`, e.from]
              : [`? ${e.name}`],
        );
        const files = parseStatus("/repo", fields.map((field) => `${field}\0`).join("")).files;
        expect(files.map((file) => [file.path, file.from])).toEqual(entries.map((e) => [e.name, e.kind === "2" ? e.from : null]));
      }),
      run,
    );
  });
});

// `other` is the name of the table below the top-level keys.
const key = fc.stringMatching(/^[a-z][a-z_]{0,8}$/).filter((name) => name !== "other");
const value = fc.oneof(fc.boolean(), fc.integer(), fc.string({ maxLength: 20 }), fc.array(fc.string({ maxLength: 8 }), { maxLength: 3 }));
const table = fc.dictionary(key, value, { maxKeys: 4, noNullPrototype: true });

/** The TOML of top-level keys, each with a comment above it, and one table below them. */
function toml(top: Record<string, unknown>, inner: Record<string, unknown>): string {
  const lines = (record: Record<string, unknown>) => Object.entries(record).map(([k, v]) => `# about ${k}\n${k} = ${JSON.stringify(v).replaceAll("\u007f", "\\u007f")}\n`);
  return `${lines(top).join("")}[other]\n${lines(inner).join("")}`;
}

describe("patchTomlPreservingFormat", () => {
  // Invariant: a patch sets the updated keys, drops the removed ones and changes no other value or comment.
  it("changes only what it was asked to change", () => {
    fc.assert(
      fc.property(table, table, table, fc.array(key, { maxLength: 2 }), (top, inner, updates, removed) => {
        const removals = new Set(removed);
        const patched = patchTomlPreservingFormat(toml(top, inner), updates, removals);
        const expected: Record<string, unknown> = { ...top, ...updates };
        for (const name of removals) delete expected[name];
        delete expected.other;
        const read = parseToml(patched) as Record<string, unknown>;
        const { other, ...rest } = read;
        expect(rest).toEqual(expected);
        expect(other).toEqual(inner);
        for (const name of Object.keys(top)) {
          if (!removals.has(name) && !(name in updates)) expect(patched).toContain(`# about ${name}\n`);
        }
      }),
      run,
    );
  });
});

describe("pathKey", () => {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-property-"));
  fs.mkdirSync(path.join(root, "a", "b"), { recursive: true });
  fs.symlinkSync(path.join(root, "a"), path.join(root, "link"), "junction");
  afterAll(() => fs.rmSync(root, { recursive: true, force: true }));

  // Invariant: however a folder is spelled (through a link, `.`, `..`, extra separators), it has one key.
  it("is one key for every spelling of one folder", () => {
    const detour = fc.constantFrom([], ["."], ["b", ".."], [""]);
    fc.assert(
      fc.property(fc.constantFrom("a", "link"), detour, fc.constantFrom("", path.sep), (first, middle, tail) => {
        const spelled = [root, first, ...middle, "b"].join(path.sep) + tail;
        const plain = path.join(root, "a", "b");
        expect(pathKey(spelled)).toBe(pathKey(plain));
        expect(samePath(spelled, plain)).toBe(true);
      }),
      run,
    );
  });
});
