// Choice of Python for the real Admin runner UI tests: skips without one, except under
// RAGON_REQUIRE_REAL=1 (release-build.yml), where a missing or unusable Python fails the run.
import fs from "node:fs";
import os from "node:os";
import path from "node:path";

import { afterAll, beforeAll, describe, expect, it } from "vitest";

import { findPython } from "./pythonAdmin";

let root = "";

function script(folder: string, name: string, code: number): string {
  const dir = path.join(root, folder);
  fs.mkdirSync(dir, { recursive: true });
  const file = path.join(dir, name);
  fs.writeFileSync(file, `#!/bin/sh\nexit ${code}\n`);
  fs.chmodSync(file, 0o755);
  return file;
}

beforeAll(() => {
  root = fs.mkdtempSync(path.join(os.tmpdir(), "python-admin-"));
});
afterAll(() => fs.rmSync(root, { recursive: true, force: true }));

describe("findPython", () => {
  it("returns undefined when absent unless RAGON_REQUIRE_REAL=1 demands a failure", () => {
    const empty = path.join(root, "empty");
    fs.mkdirSync(empty, { recursive: true });
    expect(findPython({ PATH: empty }, empty)).toBeUndefined();
    expect(() => findPython({ PATH: empty, RAGON_REQUIRE_REAL: "1" }, empty)).toThrow(/RAGON_REQUIRE_REAL=1/);
  });

  it("takes a usable Python on PATH or .venv, and refuses an unusable RAGON_PYTHON without falling back", () => {
    const repo = path.join(root, "repo");
    const good = script("good-bin", "python3", 0);
    const bad = script("bad-bin", "python3", 1);
    expect(findPython({ PATH: path.dirname(good) }, repo)).toBe("python3");
    expect(findPython({ PATH: path.dirname(good), RAGON_PYTHON: bad }, repo)).toBeUndefined();
    expect(() => findPython({ PATH: path.dirname(good), RAGON_PYTHON: bad, RAGON_REQUIRE_REAL: "1" }, repo))
      .toThrow(/RAGON_REQUIRE_REAL=1/);
    const venvPython = script("repo/.venv/bin", "python", 0);
    expect(findPython({ PATH: path.dirname(bad) }, repo)).toBe(venvPython);
  });
});
